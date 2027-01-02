//! One window per data directory: the first instance listens on loopback, and later launches
//! (with or without a `stremio://` link) hand it over and exit. The port and a random token (from the OS RNG via `getrandom`) sit in a file
//! only this user can read, so other local users can't push links.
//!
//! The file outlives the app, and by then any program may hold the port. So the listener proves first that it knows the
//! token: the launch sends `<nonce>`, gets `HMAC(token, nonce)`, and only then sends `<token> <link>`, answered by `ok`.

use crate::deadline::Deadline;
use aws_lc_rs::hmac;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const FILE: &str = "instance";
// Leave room for long magnet tracker lists and the token, while bounding each loopback read.
const MAX_LINE: u64 = 256 * 1024;
/// For a whole handover.
const TIMEOUT: Duration = Duration::from_secs(2);
/// Bytes of a nonce, token or proof line, with room to spare.
const MAX_HELLO: u64 = 128;
/// Launches answered at once; more are turned away.
const MAX_CONNECTIONS: usize = 16;

/// Hand `link` to a running instance; true if it took it.
pub fn forward(dir: &Path, link: &str) -> bool {
    let Ok(s) = std::fs::read_to_string(dir.join(FILE)) else { return false };
    let Some((port, token)) = s.trim().split_once(' ') else { return false };
    let Ok(port) = port.parse::<u16>() else { return false };
    let Ok(c) = TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), TIMEOUT) else { return false };
    let Ok(nonce) = self::token() else { return false };
    if Deadline::new(&c, TIMEOUT).write_all(format!("{nonce}\n").as_bytes()).is_err() {
        return false;
    }
    let mut r = BufReader::new(Deadline::new(&c, TIMEOUT));
    let mut proof = String::new();
    if r.by_ref().take(MAX_HELLO).read_line(&mut proof).is_err() || !proves(token, &nonce, proof.trim_end()) {
        return false;
    }
    let mut reply = String::new();
    let link = link.replace(['\r', '\n'], "");
    Deadline::new(&c, TIMEOUT).write_all(format!("{token} {link}\n").as_bytes()).is_ok() && r.take(8).read_to_string(&mut reply).is_ok() && reply == "ok\n"
}

fn key(token: &str) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes())
}

fn proves(token: &str, nonce: &str, proof: &str) -> bool {
    data_encoding::HEXLOWER.decode(proof.as_bytes()).is_ok_and(|p| hmac::verify(&key(token), nonce.as_bytes(), &p).is_ok())
}

/// Accept links from later launches on a background thread; each goes to `on_link`.
pub fn listen(dir: &Path, on_link: impl Fn(String) + Send + 'static) -> std::io::Result<()> {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let token = token()?;
    write_private(&dir.join(FILE), &format!("{} {token}", l.local_addr()?.port()))?;
    std::thread::spawn(move || {
        // A thread each, so a program that connects and stays silent doesn't hold up a real launch.
        let (on_link, token, open) = (Arc::new(Mutex::new(on_link)), Arc::new(token), Arc::new(AtomicUsize::new(0)));
        for c in l.incoming().flatten() {
            if open.load(Ordering::Relaxed) >= MAX_CONNECTIONS {
                continue;
            }
            let (on_link, token, slot) = (on_link.clone(), token.clone(), open.clone());
            open.fetch_add(1, Ordering::Relaxed);
            let started = std::thread::Builder::new().spawn(move || {
                if let Some(link) = receive(&c, &token) {
                    on_link.lock().unwrap_or_else(|e| e.into_inner())(link);
                    let _ = Deadline::new(&c, TIMEOUT).write_all(b"ok\n");
                }
                slot.fetch_sub(1, Ordering::Relaxed);
            });
            if started.is_err() {
                open.fetch_sub(1, Ordering::Relaxed);
            }
        }
    });
    Ok(())
}

/// The link of one later launch; `None` unless it knows `token` and sent the whole line.
fn receive(c: &TcpStream, token: &str) -> Option<String> {
    let mut r = BufReader::new(Deadline::new(c, TIMEOUT));
    let mut nonce = String::new();
    r.by_ref().take(MAX_HELLO).read_line(&mut nonce).ok()?;
    let nonce = nonce.strip_suffix('\n')?;
    let proof = data_encoding::HEXLOWER.encode(hmac::sign(&key(token), nonce.as_bytes()).as_ref());
    Deadline::new(c, TIMEOUT).write_all(format!("{proof}\n").as_bytes()).ok()?;
    // The token before the rest, so nobody else gets to send a long line.
    let mut given = vec![0; token.len() + 1];
    r.read_exact(&mut given).ok()?;
    if given != format!("{token} ").as_bytes() {
        return None;
    }
    let mut link = String::new();
    r.take(MAX_LINE).read_line(&mut link).ok()?;
    // EOF or the size limit can cut off the file selection at the end of a magnet.
    Some(link.strip_suffix('\n')?.trim_end_matches('\r').to_owned())
}

/// 128-bit token from the OS RNG, as 32 hex digits.
fn token() -> std::io::Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(std::io::Error::other)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn write_private(path: &Path, s: &str) -> std::io::Result<()> {
    // Publish by rename so a concurrent `forward` never reads a half-written file.
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    crate::private::create_file(&tmp)?.write_all(s.as_bytes())?;
    std::fs::rename(tmp, path)
}

/// Make this exe the `stremio://` handler for the current user, unless another app (Stremio) owns it.
#[cfg(windows)]
pub fn register_scheme() {
    use std::os::windows::process::CommandExt;
    const NO_WINDOW: u32 = 0x0800_0000;
    let reg = |args: &[&str]| std::process::Command::new("reg").args(args).creation_flags(NO_WINDOW).output();
    let Ok(exe) = std::env::current_exe() else { return };
    let cmd = format!("\"{}\" \"%1\"", exe.display());
    // HKCR merges the machine-wide and per-user keys.
    if let Ok(out) = reg(&["query", r"HKCR\stremio\shell\open\command", "/ve"]) {
        let cur = String::from_utf8_lossy(&out.stdout);
        if out.status.success() && (cur.contains(&cmd) || !cur.contains("stremflix-rs")) {
            return;
        }
    }
    let key = r"HKCU\Software\Classes\stremio";
    for args in [
        &["add", key, "/ve", "/d", "URL:Stremio", "/f"][..],
        &["add", key, "/v", "URL Protocol", "/d", "", "/f"],
        &["add", &format!(r"{key}\shell\open\command"), "/ve", "/d", &cmd, "/f"],
    ] {
        if !reg(args).is_ok_and(|o| o.status.success()) {
            crate::elog!("error: registering stremio:// links failed");
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn token_is_32_random_hex() {
        let (a, b) = (super::token().unwrap(), super::token().unwrap());
        assert!(a.len() == 32 && a.bytes().all(|c| c.is_ascii_hexdigit()) && a != b);
    }
}
