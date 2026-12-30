# Building and running Stremflix-rs

[Back to README](../README.md)

## Build from source

You’ll need the following dependencies.

- Rust 1.95+ (edition 2024)
- libmpv at runtime and for `cargo test` (`pacman -S mpv`, `apt install libmpv2`). On Windows, put `libmpv-2.dll` next to the exe or on `PATH`.
- Optional: `yt-dlp` on `PATH` for YouTube (`ytId`) streams and trailers, `ffmpeg` for demo media

```sh
cargo build                     # app (stremflix-rs) and test-addon
cargo run --bin stremflix-rs
cargo test
```

## Environment variables

| Variable | Purpose |
|---|---|
| `STREMFLIX_RS_DATA` | Data directory for the DB and torrents. Default: `$XDG_DATA_HOME/stremflix-rs` (`~/.local/share/stremflix-rs`), or `%APPDATA%\stremflix-rs` on Windows |
| `STREMFLIX_RS_MPV_ARGS` | Extra mpv options, e.g. `--ao=null` for headless runs |
| `STREMFLIX_RS_IPC` | mpv IPC endpoint. Default: `$TMPDIR/stremflix-rs-mpv.sock`, or `\\.\pipe\stremflix-rs-mpv` on Windows; with `STREMFLIX_RS_DATA` set, `<data>/mpv.sock` (pipe `stremflix-rs-mpv-<data path, non-alphanumerics hex-escaped>`) |
| `STREMFLIX_RS_NO_DHT` | Disable the BitTorrent DHT (offline/CI) |
| `STREMFLIX_RS_API` | Address of the [local API](../API.md) for other apps. Default: `127.0.0.1:11471`; `off` disables it |
| `STREMFLIX_RS_STREMIO_API` | Base URL of the Stremio account API, for testing against a local server. Default: `https://api.strem.io/api/` |

## `stremio://` links

The app takes a `stremio://` link as its first argument; a running instance receives it and comes to the front.

- `stremio://<host>/…/manifest.json` opens Addons with the URL filled in (https, or http for localhost). Confirm with Install.
- `stremio:///detail/<type>/<id>[/<episode id>]` opens the title, or the episode's stream picker.

```sh
stremflix-rs 'stremio:///detail/movie/tt0111161'
```

The same argument can be a magnet link, a `.torrent` path, or a local media file path: it plays in the running window (or a new one). `--help` prints usage; unknown flags exit with status 2. Use `--` before a file name that starts with `-`. Local media files open from the command line only (Finder file-open and non-UTF8 paths are not supported yet).

Scheme registration: the Linux AppImage declares it (installed by AppImageLauncher or appimaged); macOS picks it up once `Stremflix-rs.app` is in Applications or opened; Windows registers it per user at start unless another app (e.g. Stremio) owns it.

## End-to-end demo

```sh
./scripts/make-fixtures.sh   # writes demo-media/ (ffmpeg test pattern + 440 Hz tone)
cargo run -p test-addon -- --port 7070 --media-dir demo-media/addon --seed
```

Leave the addon running. It serves HTTP, seeds a torrent and prints the magnet link. In another terminal, run the client from the repository root.

```sh
STREMFLIX_RS_DATA=/tmp/stremflix-rs-demo STREMFLIX_RS_NO_DHT=1 cargo run --bin stremflix-rs
```

1. Addons (in the profile menu): install `http://127.0.0.1:7070/manifest.json`.
2. Home: open Test Pattern in the Test Addon - Test Movies row and play the HTTP stream (subtitle loads), then the torrent stream. Or paste the printed magnet into Library → Torrent.
3. Library: add the absolute path of `demo-media/library` and play test-pattern-local.
4. Close and restart with the same command: Continue Watching resumes at the saved position.
5. Failing streams: install `http://127.0.0.1:7070/flaky/manifest.json` instead. Its first two streams don't play, so Try next stream has something to do.
6. Casting without a TV: `cargo test --test cast -- --ignored --nocapture serve_fakes` puts a fake Chromecast and a fake DLNA TV on your network and prints what they are told.

Query player state while it runs: `printf '{"command":["get_property","time-pos"]}\n' | socat - /tmp/stremflix-rs-mpv.sock`. With `STREMFLIX_RS_DATA` set, use `<data>/mpv.sock`.

Other apps can drive the window through the [local API](../API.md): `curl 'http://127.0.0.1:11471/api/search?q=test'`, then `curl -X POST 'http://127.0.0.1:11471/api/play?type=movie&id=<id>'`.
