//! The certificates mpv checks https hosts against. Its own default is not to check, and a bundled ffmpeg may look for the
//! system's certificates where this system doesn't keep them. So they are written to a file it can read on any system.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static DIR: OnceLock<PathBuf> = OnceLock::new();
static FILE: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Writes the file to `dir`, on a thread: reading the certificates takes a moment.
pub fn init(dir: &Path) {
    let _ = DIR.set(dir.into());
    std::thread::spawn(file);
}

/// Waits for [`init`]'s thread if it is not done.
fn file() -> Option<&'static Path> {
    DIR.get()?;
    FILE.get_or_init(|| {
        let path = DIR.get()?.join("ca-certificates.pem");
        write(&path).inspect_err(|e| crate::elog!("certificates for the player: {e}")).ok()?.then_some(path)
    })
    .as_deref()
}

/// False without any certificates.
fn write(path: &Path) -> std::io::Result<bool> {
    #[cfg_attr(not(windows), expect(unused_mut))]
    let mut certs = rustls_native_certs::load_native_certs().certs;
    // Windows adds many of its roots only when something first needs them, so a fresh system's list lacks common ones.
    #[cfg(windows)]
    certs.extend_from_slice(webpki_root_certs::TLS_SERVER_ROOT_CERTS);
    let mut f = std::io::BufWriter::new(crate::private::create_file(path)?);
    for c in &certs {
        writeln!(f, "-----BEGIN CERTIFICATE-----")?;
        for line in data_encoding::BASE64.encode(c).as_bytes().chunks(64) {
            f.write_all(line)?;
            writeln!(f)?;
        }
        writeln!(f, "-----END CERTIFICATE-----")?;
    }
    f.flush()?;
    Ok(!certs.is_empty())
}

/// mpv's options for opening `source`; plain http can redirect to https. Hosts on this computer or network often have certificates of their own making.
pub fn options(source: &str) -> Vec<(String, String)> {
    if !url::Url::parse(source).is_ok_and(|u| matches!(u.scheme(), "http" | "https") && !crate::public_net::is_local_url(&u)) {
        return vec![];
    }
    let mut o = vec![("tls-verify".to_string(), "yes".to_string())];
    o.extend(file().map(|f| ("tls-ca-file".into(), f.to_string_lossy().into_owned())));
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_https_is_checked() {
        for s in ["https://a.example/v.mkv", "http://a.example/v.mkv"] {
            assert_eq!(options(s)[0], ("tls-verify".into(), "yes".into()), "{s}");
        }
        for s in ["https://192.168.1.2/v.mkv", "/v/a.mkv"] {
            assert!(options(s).is_empty(), "{s}");
        }
    }
}
