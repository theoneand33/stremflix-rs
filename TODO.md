# TODO

Priority: **P0** blocks common use · **P1** expected by Stremio users · **P2** nice to have · **P3** low value or large scope.
Size: **S** under a day · **M** a few days · **L** a week or more · **XL** a major project.

## Windows builds

| Item | Priority | Size | Notes |
|---|---|---|---|
| Signed Windows exe and installer | P3 | M | Without signing, SmartScreen shows a warning. |

## Stremio features this client lacks

### Settings and streaming server

| Item | Priority | Size | Notes |
|---|---|---|---|
| Transcoding for formats a TV can't play | P3 | L | mpv plays almost everything here; casting sends files as they are, so MKV, HEVC, AC3 or DTS fail on some TVs. |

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
| Android, iOS, TV clients | P3 | XL | Out of scope for an egui desktop app. |
