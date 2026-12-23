# TODO

Priority: **P0** blocks common use · **P1** expected by Stremio users · **P2** nice to have · **P3** low value or large scope.
Size: **S** under a day · **M** a few days · **L** a week or more · **XL** a major project.

## Windows builds

| Item | Priority | Size | Notes |
|---|---|---|---|
| Signed Windows exe and installer | P3 | M | Without signing, SmartScreen shows a warning. |

## Stremio features this client lacks

### Player

| Item | Priority | Size | Notes |
|---|---|---|---|
| Picture-in-picture / mini player | P3 | M | egui viewport or a second native window. |
| Audio output device selection | P3 | M | mpv `audio-device`. |
| Volume normalization / boost | P3 | M | mpv audio filter (`dynaudnorm`). |
| Video shaders and picture filters (brightness, contrast, CRT) | P3 | S | mpv `glsl-shaders` and `brightness`/`contrast`; user-chosen shader paths only. #1789, #1961. |
| Audio passthrough (AC3/DTS/E-AC3) | P3 | S | mpv `audio-spdif`; for soundbars. |
| Buffer size and read-ahead setting | P2 | S | mpv `demuxer-max-bytes` and `cache-secs`; Stremio users ask for it (#1610, #1783). |

### Downloads and torrents

| Item | Priority | Size | Notes |
|---|---|---|---|
| Custom listen port / UPnP / NAT-PMP | P3 | M | |
| Per-file selection for multi-file torrents (season packs) | P3 | M | Pick which files to download; check what the picker already does first. |

### Settings and streaming server

| Item | Priority | Size | Notes |
|---|---|---|---|
| Transcoding for formats a TV can't play | P3 | L | mpv plays almost everything here; casting sends files as they are, so MKV, HEVC, AC3 or DTS fail on some TVs. |
| Launch playback in a separate window | P3 | M | Stremio setting; egui multi-viewport. |

### Addons

| Item | Priority | Size | Notes |
|---|---|---|---|
| Remote/LAN streaming server | P2 | L | Stremio serves the library to other devices; `cast/relay.rs` serves only the item being cast. |

### Accounts and sync

| Item | Priority | Size | Notes |
|---|---|---|---|
| Trakt integration (scrobbling, watched sync) | P3 | L | |
| Simkl / MyAnimeList / Letterboxd sync | P3 | L | After Trakt. |

### Platform and app

| Item | Priority | Size | Notes |
|---|---|---|---|
| UI translations (i18n) | P3 | M | |
| Android, iOS, TV clients | P3 | XL | Out of scope for an egui desktop app. |
| Screen-reader labels and focus-order polish | P3 | M | Icon-only buttons, hint-only fields, and glyph-prefixed pills are named. Left: the seek and volume bars are not keyboard-focusable, and the "Add to list" menu pill still speaks its icon glyph. |
