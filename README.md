<div align="center">
<img src="assets/icon.png" width="64" height="64" alt="">

# Stremflix-rs
![Stremflix home page featuring Big Buck Bunny and the Blender Open Movies catalog](assets/screenshot.png)

<small>Screenshot artwork uses cropped and resized stills from Big Buck Bunny, Sintel and Tears of Steel (Blender Foundation, CC BY 3.0) and Elephants Dream (Blender Foundation and Netherlands Media Art Institute, CC BY 2.5).</small>

</div>

A Rust desktop client for [Stremio addons](https://github.com/Stremio/stremio-addon-sdk/blob/master/docs/protocol.md). Install addons by manifest URL, browse and search their catalogs, and play their HTTP and torrent streams or local video files. Playback progress is saved in SQLite.

Stremflix-rs comes with one addon, Cinemeta, Stremio's catalog of movies and series. It lists titles but has no streams. You choose which other addons to install, and you can remove Cinemeta.

## Install

Download a build from [GitHub Releases](https://github.com/theoneand33/stremflix-rs/releases) (`stremflix-rs-<tag>-<target>`, or `stremflix-rs-setup.exe`):

| Target | Archive |
|---|---|
| `linux-x86_64`, `linux-arm64` | `.AppImage` (bundles libmpv), `.tar.gz` (needs system libmpv) |
| `macos-arm64`, `macos-x86_64` | `.tar.gz` with `Stremflix-rs.app` |
| `windows-x86_64` | `stremflix-rs-setup.exe` (installer), `.zip` (portable); both include `libmpv-2.dll` |

The Windows installer needs no admin rights: it installs for the current user in `%LOCALAPPDATA%\Programs\Stremflix-rs`. Uninstalling keeps your data in `%APPDATA%\stremflix-rs`. The builds are unsigned, so SmartScreen may warn on first run.

A nightly build runs every 3 hours when `main` has new commits; tagged releases are cut manually. Release builds check their channel on startup and offer to install a newer build in place (it runs after a restart).

## Get started

1. Open **Addons** in the profile menu to add a source of streams. Pick one in **Store**, or in **Installed** paste a manifest URL or [import your addons from Stremio](docs/profiles.md#import-from-stremio).
2. Browse **Discover** or press **/** to search. Open a title and choose **Play** to start watching or pick a stream.
3. Return to **Continue Watching** on Home to resume playback.

To play a local file without addons, open **Library → Local files**.

## Comparison with Stremio

Stremflix-rs against the official Stremio desktop app (Flathub `com.stremio.Stremio` 1.2.2), each launched 10 times on Linux with an i7-10700KF, 32 GB RAM, a GeForce GTX 1070 Ti (driver 580.196.07), and a 1920x1080 Wayland desktop (both apps ran through XWayland). Stremflix-rs was a release build of commit `9308832` with a fresh data directory. Stremio was signed out. Values are medians.

| | Stremflix-rs | Stremio | Difference |
|---|---|---|---|
| Time to first visible window | 0.08 s | 0.58 s | 7x faster |
| Memory 15 s after launch, RSS | 136 MB | 1229 MB | 9x less |
| Memory 15 s after launch, PSS | 86 MB | 1018 MB | 12x less |
| Processes | 1 | 8 | 8x fewer |
| CPU time in the first 15 s | 0.2 s | 4.5 s | 26x less |
| On disk | 42 MB binary (plus libmpv) | 134 MB Flatpak app (plus runtime) | 3x smaller |

Memory sums every process the app started. PSS splits shared pages between the processes that map them, so it is the fairer figure for Stremio's multi-process layout. "First visible window" is when a new window larger than 300x300 pixels is mapped, not when the first frame is painted, so it understates the time to a usable UI for both apps. Stremio loads its interface from the web, so its numbers also depend on the network. Stremio does more than this client: it bundles a streaming server and a full web UI. Nothing here measures playback, scrolling, search latency, or GPU load.

## Guides

- [Addons, search and library](docs/library.md) covers addon priority, folders and Home rows.
- [Playback and casting](docs/playback.md) covers the queue, [keyboard shortcuts](docs/playback.md#player-controls), subtitles and TV support.
- [Downloads and torrents](docs/downloads.md) explains automatic episode downloads, caching and seeding.
- [Profiles and settings](docs/profiles.md) covers child-safe profiles, local imports and Stremio account sync.
- [Building and running](docs/setup.md) includes environment variables, `stremio://` links and a [local demo](docs/setup.md#end-to-end-demo).

For development, see the [architecture](ARCHITECTURE.md), [glossary](GLOSSARY.md) and [local API](API.md).

## Star History

<a href="https://www.star-history.com/?repos=theoneand33%2Fstremflix-rs&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=theoneand33/stremflix-rs&type=date&theme=dark&legend=bottom-right" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=theoneand33/stremflix-rs&type=date&legend=bottom-right" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=theoneand33/stremflix-rs&type=date&legend=bottom-right" />
 </picture>
</a>

## Legal

The bundled Cinemeta addon provides metadata only. No hardcoded stream addons, trackers, or other content sources, and no DRM circumvention. Demo media is generated by `ffmpeg testsrc2`. Install only addons and play only content you have the rights to.

Stremflix-rs is an independent, community-developed project. It is not affiliated with, authorized, maintained, sponsored, or endorsed by SmartCode Ltd (the creators of the official Stremio application).
