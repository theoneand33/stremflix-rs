//! Discord desktop IPC. No media metadata crosses this interface.
use serde_json::json;
use std::time::Duration;
use tokio::{io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt}, sync::watch};

#[derive(Default)]
pub(crate) struct Presence {
    session: Option<(String, watch::Sender<bool>, tokio::task::JoinHandle<()>)>,
}

pub(crate) fn valid_id(id: &str) -> bool {
    (17..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()) && id.parse::<u64>().is_ok_and(|n| n > 0)
}

impl Drop for Presence {
    fn drop(&mut self) {
        self.disconnect();
    }
}

impl Presence {
    fn disconnect(&mut self) {
        // Dropping a JoinHandle would leave the reconnect loop sharing the last status.
        if let Some((_, _, task)) = self.session.take() {
            task.abort();
        }
    }

    pub(crate) fn update(&mut self, rt: &tokio::runtime::Runtime, enabled: bool, id: &str, paused: Option<bool>) {
        let status = paused.filter(|_| enabled && valid_id(id));
        if let Some((current, tx, _)) = &self.session {
            if let Some(value) = status && current == id {
                tx.send_if_modified(|old| std::mem::replace(old, value) != value);
                return;
            }
            self.disconnect();
        }
        if let Some(value) = status {
            let (tx, mut rx) = watch::channel(value);
            let client = id.to_owned();
            let task = rt.spawn(async move {
                loop {
                    if let Some(socket) = connect().await && let Err(e) = run(socket, &client, &mut rx).await {
                        stremflix_rs::elog!("Discord IPC: {e}");
                    }
                    // Discord may be launched or restarted during playback.
                    tokio::time::sleep(Duration::from_secs(15)).await;
                }
            });
            self.session = Some((id.to_owned(), tx, task));
        }
    }
}

#[cfg(unix)]
async fn connect() -> Option<tokio::net::UnixStream> {
    // Both belong to this user. Not the shared /tmp, where anyone can pose as Discord.
    let dir = std::env::var_os("XDG_RUNTIME_DIR").or_else(|| cfg!(target_os = "macos").then(|| std::env::var_os("TMPDIR")).flatten()).map(std::path::PathBuf::from)?;
    for root in [&dir, &dir.join("app/com.discordapp.Discord"), &dir.join("snap.discord")] {
        for n in 0..10 {
            if let Ok(socket) = tokio::net::UnixStream::connect(root.join(format!("discord-ipc-{n}"))).await {
                return Some(socket);
            }
        }
    }
    None
}

#[cfg(windows)]
async fn connect() -> Option<tokio::net::windows::named_pipe::NamedPipeClient> {
    (0..10).find_map(|n| tokio::net::windows::named_pipe::ClientOptions::new().open(format!(r"\\.\pipe\discord-ipc-{n}")).ok().filter(same_session))
}

/// Whether the program behind `pipe` runs in this user's session: pipe names are shared by everyone on the computer.
#[cfg(windows)]
fn same_session(pipe: &tokio::net::windows::named_pipe::NamedPipeClient) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::{Pipes::GetNamedPipeServerProcessId, RemoteDesktop::ProcessIdToSessionId};
    let session = |pid| {
        let mut id = 0;
        // SAFETY: `id` is valid for the write.
        (unsafe { ProcessIdToSessionId(pid, &mut id) } != 0).then_some(id)
    };
    let mut server = 0;
    // SAFETY: the handle is open for as long as `pipe` is borrowed, and `server` is valid for the write.
    let known = unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle() as _, &mut server) } != 0;
    known && session(server).is_some_and(|s| session(std::process::id()) == Some(s))
}

async fn send(w: &mut (impl AsyncWrite + Unpin), op: u32, body: &[u8]) -> anyhow::Result<()> {
    w.write_u32_le(op).await?;
    w.write_u32_le(body.len() as u32).await?;
    w.write_all(body).await?;
    Ok(())
}

async fn read(r: &mut (impl AsyncRead + Unpin)) -> anyhow::Result<(u32, Vec<u8>)> {
    let op = r.read_u32_le().await?;
    let size = r.read_u32_le().await?;
    anyhow::ensure!(size <= 64 * 1024, "oversized IPC frame");
    let mut body = vec![0; size as usize];
    r.read_exact(&mut body).await?;
    Ok((op, body))
}

async fn run(socket: impl AsyncRead + AsyncWrite + Unpin, id: &str, rx: &mut watch::Receiver<bool>) -> anyhow::Result<()> {
    let (mut r, mut w) = tokio::io::split(socket);
    send(&mut w, 0, json!({"v":1,"client_id":id}).to_string().as_bytes()).await?;
    let (op, body) = tokio::time::timeout(Duration::from_secs(5), read(&mut r)).await??;
    anyhow::ensure!(op == 1 && serde_json::from_slice::<serde_json::Value>(&body)?["evt"] == "READY", "handshake failed");
    let mut nonce = 0u64;
    let mut publish = true;
    loop {
        // Preserve a partially read frame across pause changes.
        let frame = read(&mut r);
        tokio::pin!(frame);
        loop {
            if publish {
                nonce += 1;
                let details = if *rx.borrow_and_update() { "Paused" } else { "Watching a video" };
                let body = json!({"cmd":"SET_ACTIVITY","nonce":nonce.to_string(),"args":{"pid":std::process::id(),"activity":{"type":3,"details":details}}});
                send(&mut w, 1, body.to_string().as_bytes()).await?;
                publish = false;
            }
            tokio::select! {
                change = rx.changed() => { change?; publish = true; }
                result = &mut frame => {
                    let (op, body) = result?;
                    match op {
                        2 => return Ok(()),
                        3 => send(&mut w, 4, &body).await?,
                        1 => anyhow::ensure!(serde_json::from_slice::<serde_json::Value>(&body)?["evt"] != "ERROR", "activity rejected"),
                        _ => {}
                    }
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_connection_without_consent_and_public_id() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let mut p = Presence::default();
        p.update(&rt, false, "123456789012345678", Some(false));
        assert!(p.session.is_none());
        p.update(&rt, true, "https://private/token", Some(false));
        assert!(p.session.is_none());
        p.update(&rt, true, "123456789012345678", Some(false));
        assert!(p.session.is_some());
        p.update(&rt, false, "123456789012345678", Some(false));
        assert!(p.session.is_none());
    }

    #[tokio::test]
    async fn dropping_presence_cancels_the_worker_while_the_runtime_lives() {
        let (tx, _rx) = watch::channel(false);
        let (guard, closed) = tokio::sync::oneshot::channel::<()>();
        let task = tokio::spawn(async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        });
        let presence = Presence { session: Some(("123456789012345678".into(), tx, task)) };
        drop(presence);
        assert!(tokio::time::timeout(Duration::from_secs(1), closed).await.expect("worker was detached").is_err());
    }

    #[tokio::test]
    async fn desktop_receives_only_fixed_status_and_pause_changes() {
        let (mut peer, socket) = tokio::io::duplex(4096);
        let (tx, mut rx) = watch::channel(false);
        let task = tokio::spawn(async move { run(socket, "123456789012345678", &mut rx).await });
        assert_eq!(read(&mut peer).await.unwrap().0, 0);
        send(&mut peer, 1, br#"{"evt":"READY"}"#).await.unwrap();
        for details in ["Watching a video", "Paused"] {
            let (_, body) = read(&mut peer).await.unwrap();
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(value["args"], json!({"pid":std::process::id(),"activity":{"type":3,"details":details}}));
            tx.send_if_modified(|v| !std::mem::replace(v, true));
        }
        send(&mut peer, 2, b"{}").await.unwrap();
        task.await.unwrap().unwrap();
    }
}
