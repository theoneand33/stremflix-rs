//! The command line and the inputs it, a drop or a paste can open: links, magnets, `.torrent` and media files.

use anyhow::Context;
use std::time::{Duration, Instant};
use stremflix_rs::addon::{parse_magnet_hash, sanitize_text};
use stremflix_rs::player::command_words;

/// A local `.torrent` file path (not a URL or magnet).
pub(crate) fn is_torrent_file(s: &str) -> bool {
    !s.contains("://") && !s.starts_with("magnet:") && parse_magnet_hash(s).is_none() && std::path::Path::new(s).extension().is_some_and(|e| e.eq_ignore_ascii_case("torrent"))
}

/// Played through the torrent engine: a valid magnet (any scheme case, padding trimmed like `Url::parse`) or a `.torrent` file.
pub(crate) fn is_torrent_source(s: &str) -> bool {
    parse_magnet_hash(s).is_some() || is_torrent_file(s)
}

/// What to play or open from a magnet, `stremio://` link or local file: valid magnet, or an existing file.
pub(crate) fn is_open_input(s: &str) -> bool {
    parse_magnet_hash(s).is_some() || (!s.contains("://") && std::path::Path::new(s).is_file())
}

pub(crate) const USAGE: &str = "usage: stremflix-rs [--help] [<stremio:// link | magnet link | .torrent file | media file>]";

pub(crate) enum Cli {
    /// Optional link to hand to the (running or new) window; files are made absolute.
    Open(Option<String>),
    Help,
    Bad(String),
}

/// Parse the command line (without argv[0]). Reads the filesystem only to check that a file exists.
pub(crate) fn parse_cli(args: &[String]) -> Cli {
    // macOS Finder adds `-psn_…`.
    // Only before `--`: after it, every argument is a file name.
    let mut seen_end = false;
    let mut args = args.iter().filter(|a| {
        let drop = !seen_end && a.starts_with("-psn_");
        seen_end |= a.as_str() == "--";
        !drop
    });
    let Some(a) = args.next() else { return Cli::Open(None) };
    if matches!(a.as_str(), "-h" | "--help") {
        return Cli::Help;
    }
    // `--` ends the flags so a file named `-movie.mkv` can be opened.
    let end_of_flags = a == "--";
    let Some(a) = (if end_of_flags { args.next() } else { Some(a) }) else { return Cli::Open(None) };
    if args.next().is_some() {
        return Cli::Bad("only one argument is accepted".into());
    }
    if a.starts_with('-') && !end_of_flags {
        return Cli::Bad(format!("unknown flag: {}", sanitize_text(a, 100)));
    }
    if a.get(..10).is_some_and(|p| p.eq_ignore_ascii_case("stremio://")) {
        return Cli::Open(Some(a.clone()));
    }
    if parse_magnet_hash(a).is_some() {
        return Cli::Open(Some(a.clone()));
    }
    if a.contains("://") || a.trim_start().get(..7).is_some_and(|p| p.eq_ignore_ascii_case("magnet:")) {
        return Cli::Bad(format!("unsupported link: {}", sanitize_text(a, 100)));
    }
    match std::path::absolute(a) {
        Ok(p) if p.is_file() => match p.to_str() {
            Some(p) => Cli::Open(Some(p.into())),
            None => Cli::Bad("file path is not valid UTF-8".into()),
        },
        _ => Cli::Bad(format!("no such file: {}", sanitize_text(a, 100))),
    }
}

/// How long an external player has to open its playlist. Some only hand it to a window that is already open, and exit.
const PLAYLIST_READ: Duration = Duration::from_secs(60);

/// Start `command` (program and its arguments) with `url` as the last argument. No shell is involved.
/// Other users of a Unix system can read a program's arguments, and a link can hold an account token. So there the argument
/// is a playlist in `dir` with the link in it.
/// A command that is an existing file is the program alone, so an unquoted path with spaces works.
pub(crate) fn open_external(command: &str, url: &str, dir: &std::path::Path) -> anyhow::Result<()> {
    let command = command.trim();
    let words = if std::path::Path::new(command).is_file() { vec![command.to_string()] } else { command_words(command) };
    let mut words = words.iter();
    let prog = words.next().context("set an external player in Settings")?;
    let list = if cfg!(unix) && stremflix_rs::addon::safe_http_url(url).is_some() { Some(playlist(dir, url).context("write a playlist")?) } else { None };
    let arg = list.as_ref().map_or(url.as_ref(), |l| l.as_os_str());
    let mut child = std::process::Command::new(prog).args(words).arg(arg).spawn().with_context(|| format!("start {prog}"))?;
    // Reap it when it exits, so it never lingers as a zombie.
    std::thread::spawn(move || {
        let started = Instant::now();
        let _ = child.wait();
        if list.is_some() {
            std::thread::sleep(PLAYLIST_READ.saturating_sub(started.elapsed()));
        }
        drop(list);
    });
    Ok(())
}

/// An owner-only playlist of just `url`, deleted when dropped. In the data folder: sandboxed players often can't see the temporary one.
fn playlist(dir: &std::path::Path, url: &str) -> std::io::Result<tempfile::TempPath> {
    const PREFIX: &str = "external-";
    // Left by a run that ended before its player did.
    for e in std::fs::read_dir(dir)?.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(PREFIX)) {
        if e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(24 * 3600)) {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let mut f = tempfile::Builder::new().prefix(PREFIX).suffix(".m3u").tempfile_in(dir)?;
    std::io::Write::write_all(&mut f, format!("#EXTM3U\n{url}\n").as_bytes())?;
    Ok(f.into_temp_path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn an_external_player_gets_the_link_in_a_private_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("args");
        let script = dir.path().join("player.sh");
        std::fs::write(&script, format!("#!/bin/sh\nprintf %s \"$1\" > '{0}.tmp' && mv '{0}.tmp' '{0}'\n", out.display())).unwrap();
        open_external(&format!("sh '{}'", script.display()), "https://a.example/SECRET/v.mkv", dir.path()).unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while !out.exists() {
            assert!(Instant::now() < until, "the player never ran");
            std::thread::sleep(Duration::from_millis(20));
        }
        let arg = std::fs::read_to_string(&out).unwrap();
        assert!(arg.ends_with(".m3u") && !arg.contains("SECRET"), "{arg}");
        assert_eq!(std::fs::read_to_string(&arg).unwrap(), "#EXTM3U\nhttps://a.example/SECRET/v.mkv\n");
        assert_eq!(std::fs::metadata(&arg).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn cli_args() {
        let cli = |a: &[&str]| parse_cli(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let magnet = format!("magnet:?xt=urn:btih:{}", "a".repeat(40));
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        assert!(matches!(cli(&[]), Cli::Open(None)) && matches!(cli(&["-psn_0_1"]), Cli::Open(None)));
        assert!(matches!(cli(&["--help"]), Cli::Help));
        assert!(matches!(cli(&["stremio:///detail/movie/tt1"]), Cli::Open(Some(_))));
        assert!(matches!(cli(&["-h"]), Cli::Help));
        assert!(matches!(cli(&["--", "-psn_0_1"]), Cli::Bad(m) if m.starts_with("no such file")));
        assert!(matches!(cli(&["--", &magnet]), Cli::Open(Some(m)) if m == magnet));
        assert!(matches!(cli(&["--"]), Cli::Open(None)) && matches!(cli(&["--", "-no-such.mkv"]), Cli::Bad(m) if m.starts_with("no such file")));
        assert!(matches!(cli(&["MAGNET:?xt=bad"]), Cli::Bad(m) if m.starts_with("unsupported link")));
        assert!(matches!(cli(&[&magnet]), Cli::Open(Some(m)) if m == magnet));
        assert!(matches!(cli(&[file]), Cli::Open(Some(p)) if std::path::Path::new(&p) == std::path::absolute(file).unwrap()));
        // Url::parse accepts an upper-case scheme; Msg::Link routing uses the same predicate.
        let upper = magnet.replacen("magnet", "MAGNET", 1);
        assert!(matches!(cli(&[&upper]), Cli::Open(Some(_))) && parse_magnet_hash(&upper).is_some());
        for bad in [&["--nope"][..], &["magnet:?xt=bad"], &["https://x.example/a.torrent"], &["/no/such.mkv"], &[file, file]] {
            assert!(matches!(cli(bad), Cli::Bad(_)), "{bad:?}");
        }
    }

    #[test]
    fn torrent_source_routing() {
        let m = format!("magnet:?xt=urn:btih:{}", "a".repeat(40));
        for yes in [m.clone(), m.replacen("magnet", "MAGNET", 1), format!("  {m}"), "/m/a.torrent".into()] {
            assert!(is_torrent_source(&yes), "{yes}");
        }
        for no in ["magnet:?xt=bad", "/m/a.mkv", "https://x.example/a.torrent"] {
            assert!(!is_torrent_source(no), "{no}");
        }
    }

    #[test]
    fn torrent_file_detection() {
        assert!(is_torrent_file("/m/a.torrent") && is_torrent_file(r"C:\m\A.TORRENT"));
        for not in ["https://x.example/a.torrent", "magnet:?xt=urn:btih:a.torrent", "/m/a.mkv", "/m/torrent"] {
            assert!(!is_torrent_file(not), "{not}");
        }
    }
}
