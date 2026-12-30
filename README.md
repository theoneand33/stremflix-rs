<div align="center">
<img src="assets/icon.png" width="64" height="64" alt="">

# Stremflix-rs
![Stremflix home page featuring Big Buck Bunny and the Blender Open Movies catalog](assets/screenshot.png)

<small>Screenshot artwork uses cropped and resized stills from Big Buck Bunny, Sintel and Tears of Steel (Blender Foundation, CC BY 3.0) and Elephants Dream (Blender Foundation and Netherlands Media Art Institute, CC BY 2.5).</small>

</div>

A Rust desktop client for [Stremio addons](https://github.com/Stremio/stremio-addon-sdk/blob/master/docs/protocol.md). Install addons by manifest URL, browse and search their catalogs, and play their HTTP and torrent streams or local video files. Playback progress is saved in SQLite.

The client ships with no content sources; you install every addon yourself. Design: [ARCHITECTURE.md](ARCHITECTURE.md) (egui, libmpv, librqbit). Planned work: [TODO.md](TODO.md).

## Install

Download a build from GitHub Releases (`stremflix-rs-<tag>-<target>`, or `stremflix-rs-setup.exe`):

| Target | Archive |
|---|---|
| `linux-x86_64`, `linux-arm64` | `.AppImage` (bundles libmpv), `.tar.gz` (needs system libmpv) |
| `macos-arm64`, `macos-x86_64` | `.tar.gz` with `Stremflix-rs.app` |
| `windows-x86_64` | `stremflix-rs-setup.exe` (installer), `.zip` (portable); both include `libmpv-2.dll` |

The Windows installer needs no admin rights: it installs for the current user in `%LOCALAPPDATA%\Programs\Stremflix-rs`. Uninstalling keeps your data in `%APPDATA%\stremflix-rs`. The builds are unsigned, so SmartScreen may warn on first run.

A nightly build runs every 3 hours when `main` has new commits; tagged releases are cut manually. Release builds check their channel on startup and offer to install a newer build in place (it runs after a restart).

## Build from source

Requirements:

- Rust 1.95+ (edition 2024)
- libmpv at runtime and for `cargo test` (`pacman -S mpv`, `apt install libmpv2`). On Windows, put `libmpv-2.dll` next to the exe or on `PATH`.
- Optional: `yt-dlp` on `PATH` for YouTube (`ytId`) streams and trailers, `ffmpeg` for demo media

```sh
cargo build                     # app (stremflix-rs) and test-addon
cargo run --bin stremflix-rs
cargo test
```

| Variable | Purpose |
|---|---|
| `STREMFLIX_RS_DATA` | Data directory for the DB and torrents. Default: `$XDG_DATA_HOME/stremflix-rs` (`~/.local/share/stremflix-rs`), or `%APPDATA%\stremflix-rs` on Windows |
| `STREMFLIX_RS_MPV_ARGS` | Extra mpv options, e.g. `--ao=null` for headless runs |
| `STREMFLIX_RS_IPC` | mpv IPC endpoint. Default: `$TMPDIR/stremflix-rs-mpv.sock`, or `\\.\pipe\stremflix-rs-mpv` on Windows; with `STREMFLIX_RS_DATA` set, `<data>/mpv.sock` (pipe `stremflix-rs-mpv-<data path, non-alphanumerics hex-escaped>`) |
| `STREMFLIX_RS_NO_DHT` | Disable the BitTorrent DHT (offline/CI) |
| `STREMFLIX_RS_API` | Address of the [local API](API.md) for other apps. Default: `127.0.0.1:11471`; `off` disables it |
| `STREMFLIX_RS_STREMIO_API` | Base URL of the Stremio account API, for testing against a local server. Default: `https://api.strem.io/api/` |

## Usage

### Addons and search

**Addons → Store** combines Official, Community and other addon catalogs from installed Stremio providers such as Cinemeta. To add a directory, open **Installed** and paste its manifest URL or import your addons from Stremio. Search by name, description, ID or host and filter by capability. Check the host before installing. Refresh reloads the catalogs if a provider is unavailable.

**Addons → Installed** lets you configure, update, remove and reorder addons. The up and down arrows change the priority used by the stream list and Home rows. The All/Movies/Series switch orders metadata, streams, and subtitles per type; catalog rows and search keep the global order. Each addon shows whether it is reachable, timed out, or unreachable. Details shows an addon's id, types, resources, and catalogs. By default, streams are grouped by addon. `externalUrl` streams open in the browser; `ytId` streams play through yt-dlp, as do the trailer buttons on a title's detail page (from `trailerStreams` or legacy `trailers`).

A new profile opens on Home. If there are no catalogs, use Get addons there or Addons in the profile menu to install one. You can also drop a video or paste a video path on the welcome screen or in Library → Local files.

The header shows Home, Discover and Library. Discover keeps the same name at every window size. Choose the type (Movies, Series or another available type) above the catalog. Pick a catalog and filters in the rows above the posters. Addons and Settings are in the profile menu (the round avatar at the right). Settings → Appearance → Customize navigation hides Discover, Library, or the Library page's Calendar. The search button, `/` or Ctrl+F (both can be changed in Settings) opens the search palette, which lists recent searches. As you type, it suggests titles from loaded Home catalogs and sends your query to searchable addons after a short pause. Closer matches come first, with catalog position and appearances across catalogs used to estimate popularity. Click a suggestion or select it with the arrow keys and press Enter to open the title. Press Enter without a selection to open a results page with one row for each catalog that supports the `search` extra. Rows fill in as addons reply. Esc closes the palette. The header’s Back button, Esc and the mouse’s back button retrace one step at a time, from episode streams to the episode list, then to the previous title, search results or browsing tab. Errors and notices show as cards in the bottom-right corner (top right, under the top bar, during playback).

### Library and Home rows

Right-click a title's card to choose a source, mark it watched or unwatched, save or remove it, or change its membership in existing folders. For a series, Choose source opens the episode list.

Settings → Customize Home offers three Library options, all off by default.

- **Show a menu button on posters** adds a three-dot button that opens the same menu.
- **Show unwatched filter and episode counts in Library** adds an Unwatched filter to Saved titles. Badges show how many episodes remain out of the total listed by the addon. Series without an episode list stay visible without a badge.
- **Show storage usage in Library downloads** adds **Check storage usage** to Library → Downloads. Press it to measure completed movies, episodes, other downloads and partial files on disk. Press again to refresh the snapshot.

Library separates Saved titles, Calendar, Downloads and Local files. Saved titles and Local files have independent filters. Back from a title returns to the page you opened it from.

Saved titles shows folders first, followed by posters. Existing lists become top-level folders. Open a folder to create another inside it, and use the breadcrumbs to return to any parent. Enter a name and choose **New folder** or **Rename**. Deleting a folder requires confirmation and removes its subfolders too. All titles stay saved.

Drag a folder onto another folder to move it there with all its titles and subfolders. Drop it on a breadcrumb to move it up, or on **All saved** to return it to the top level. A matching folder name at the destination blocks the move.

Drag a saved title onto another title to create **New folder** in the current view, or onto a folder to add it there. Dragging a selected title carries the whole selection, including hidden titles. Dropping onto another selected title does nothing. Titles keep their existing folder memberships. The card you drag follows the pointer at half size, with a count when it carries several titles. Press **Esc** to cancel a drag.

Choose **Select** to pick titles, or **Select all** for every title shown. Changing filters keeps hidden selections and shows their count. Enter a name and choose **New folder from selection** to copy those titles into a folder. **Merge into group** collapses two or more selected titles behind a single card in the current view. Deleting the group reveals them again.

**Add to folder** on a title or selection opens a picker. Use › to browse inside a folder, check or uncheck a destination to change membership, or create a folder there with the selected titles. **Remove from folder** keeps titles saved. **Remove from library** removes them everywhere after confirmation. **Done** leaves selection.

Sorting, type and title filters apply to the open folder’s titles. **Surprise me** opens a random title from those shown.

Settings → Customize Home moves, hides, and renames the catalog rows on Home for the current profile. Saving an empty name, or Reset, restores the original title.

On a title page, **Pin to Home** adds the title to the Pinned row. **Unpin from Home** removes it. **Copy title** copies the name, including the season, episode number and episode title when an episode is selected.

Settings → Customize Home also controls watched and recently viewed titles. **Show recently viewed titles** remembers the last 20 title pages opened while enabled, newest first. **Hide watched titles on Home and Discover** filters the banner, personal rows and catalogs and hides Watch It Again. Continue Watching, search and the Library stay available. A series stays visible until every episode in its known episode list is marked watched. An imported episode count alone cannot establish completion.

### Playing

**Settings → Watch statistics** shows time spent watching and distinct movies and episodes watched. Tracking starts off for each profile. Turn it on to measure active playback in the built-in player, including casting. Pauses, buffering, seeks, trailers and earlier resume positions add no time. Playback must cross 90% to count a movie or episode. The counts use the addon types `movie` and `series`, respectively. Other addon types (such as `anime`), local files and raw magnets contribute time only. Replays add time without increasing the counts. Turning tracking off preserves the totals. They stay in the profile on this device, outside account sync and exports.

Hover a row of posters and press the arrow on its edge to see the next page of titles. Hover a poster and press its play button. Continue Watching resumes the saved stream. At 90% of a series episode, the next unwatched episode takes its place and starts from the beginning unless it already has saved progress. Clicking elsewhere on a poster opens the stream picker. The × in a Continue Watching card's corner removes it from the row (Undo shows for 10 seconds), and the arrow beside it starts over from the beginning; so does the arrow beside Play on a started title's page.

On a title's page, **Play** starts the only stream; when there are several it opens a pop-up to choose one, and when there are none the pop-up says whether an addon that provides streams is missing. For a series, Play names the episode it starts: the one in progress, else the next unwatched. The arrow beside Play opens the pop-up even when Play wouldn't need to ask.

In **Streams** and in the pop-up, filter by resolution, maximum size (decimal GB), and minimum seeders. **Sort by** orders all addons together, with ties in their original order and unknown values last. Choose **Unknown** to see streams with missing or conflicting values. **Reset** restores every stream in the initial order, including any preferred resolution. These controls apply only to the current picker and leave autoplay unchanged.

For series, pick a season and episode. ⏭ in the player opens the next episode, or the next item of the [queue](#queue). If the current stream has a `bingeGroup`, the next episode autoplays a stream from the same group (toggle in Settings); otherwise the app plays the only stream or asks in the pop-up.

### Queue

The queue button (a list with a play sign) on a movie's page, an episode row, and a local or downloaded file in Library offers **Play next**, which puts the item at the front, and **Add to queue**, which puts it at the end. Adding an item again moves it. The queue button in the header, or at the top right of the player, lists the items to play now, move up or down, remove, or clear.

When a video ends, the next queued item plays, also with "Play next episode automatically" off. The queue goes before the next episode: ⏭, N, the media key for next, and the card at the end of a video all lead to the queued item. With an empty queue nothing changes, so after a queued episode the series goes on by itself if autoplay is on.

- A title plays the stream it was last played from, if its addon still offers it. Otherwise it plays from the series' `bingeGroup` or its only stream; when there is a choice, its stream picker opens. It leaves the queue once its video opens, so when none of its streams plays it stays first in the list: play another item, or remove it. ⏭ while an item is still opening skips it for good.
- An item added after a video has already ended waits for ⏭ or its play button.
- Timed sleep continues through the queue. **End of episode** pauses at the end of the current video before the queue or autoplay can advance. Repeat and an A-B loop hold the queue until you press ⏭. A trailer doesn't start it.
- A TV, the mini player and the separate window go on to the next item.
- A file that is missing is skipped and stays listed.
- The queue is kept per profile across restarts, and isn't part of an export. A child-safe profile doesn't see titles that none of its visible addons handle, and plays only streams those addons offer.

When a stream fails, a card offers Try next stream, which goes on from the position reached, and Choose source, which opens the title's stream list. Streams of the same `bingeGroup` come first, then the rest of the list from the failed one down and around. No stream is tried twice, and the card says when none is left. Settings → Try the next stream automatically when one fails does this without asking (off by default). Trailers, local files, and pasted magnets have no other streams, so they only show the error.

### Automatic episode downloads

A series' page has a **Download next episodes** button, off for every series. Turn it on and pick how many episodes to keep ready (1, 2, 3, 5 or 10). The app downloads the next aired episodes after the last one you watched, and more as you watch. Downloads show in Library → Downloads. Turning it off cancels the series' unfinished downloads and keeps the finished files.

- **Stream**: from the source (`bingeGroup`) you last played or downloaded for that series, else the only stream. With several streams and no source the app doesn't guess: it asks you to open the episode and pick one.
- **New episodes** are looked for at startup and every 6 hours. Specials are not downloaded.
- **Removing** or cancelling an episode's download skips that episode.
- **Failures**: a failed download is tried again at those checks with a newly looked up link, 3 times in all; Resume tries once more. When the disk is full, automatic downloads stop until you press Resume on, or remove, the one that says "Disk full" (or turn its series off).
- **Child-safe profile**: series turned on before locking go on, using only the addons the lock allows. The button is hidden while locked.

An episode that is downloaded, automatically or by you, plays from its file, with the subtitles your addons offer (it waits at most 4 seconds for them). **Show streams** on its page lists the online ones.

Settings → Downloads → **Delete watched episodes** (off by default) deletes an episode's file 24 hours after you finish it here (90%) or press its own Mark watched. Library shows the time left. The file stays if:

- you downloaded it yourself, or it is in a folder you added to the library
- the mark came with a whole season or series, a Stremio account sync, or an import
- you mark it unwatched or open it again (finishing it again starts another 24 hours)
- it is playing, casting, next to play, or in the play queue

Turning the switch on starts the 24 hours anew for episodes watched before.

Your own downloads go before automatic ones in the queue.

### Player controls

These are the default keys; Settings → Keyboard shortcuts changes them.

| Key | Action |
|---|---|
| Space, K, click | Pause (hold Space or the mouse button for 2x speed) |
| ←/→, Shift+←/→ | Skip 10 s / 30 s (Settings) |
| 0–9 | Jump to 0–90% |
| G | Jump to a typed time (field in the Playback panel) |
| ↑/↓, wheel, M | Volume, mute |
| N | Next item of the queue, or next episode |
| [ / ] | Slower / faster (sets the starting speed for future videos, or just this series when enabled) |
| V, B | Next subtitle track (then off), next audio track |
| Z/X | Subtitles 0.1 s earlier / later |
| I | Playback stats (codec, dropped frames, buffer; peers and speed for torrents) |
| ,/. | Step one frame back / forward (pauses) |
| S | Save the current frame, without subtitles, to `screenshots` in the data directory |
| C | Copy the current frame, without subtitles, to the clipboard |
| F, double-click | Full screen |
| ? | List of these shortcuts (also the ? button, top right) |
| Tab, Shift+Tab | Go through the controls; Enter presses the focused one, ←/→/↑/↓ turn a focused slider |
| Esc | Leave the focused control / leave full screen / back |

Settings → Keyboard shortcuts lists every action with its key, for the current profile. Change records the next key you press, with Ctrl, Alt or Shift if you hold them; Clear leaves the action without a key; Reset and Reset all bring back the defaults. If the key already belongs to another action, the app asks before moving it. The player and the other pages have separate keys, so one key can do something in each. Esc, Tab and Enter can't be changed, so there is always a way back and to every button. Copy, paste, select all, undo, zoom and quit with Ctrl can't be used either. Right-click a text field to cut, copy or paste with the mouse.

Hovering or dragging the seek bar shows a preview frame of that moment (not for YouTube). For a torrent, parts not downloaded yet show a placeholder; rest the pointer there and the frame is fetched when playback has at least 10 s buffered. A Skip button appears over intros, recaps, and credits; over a series episode's credits it plays the next episode instead. Spans come from the addon, chapter names, or TheIntroDB (looked up by IMDb id; a Settings switch turns it off, since it sends what you watch). The player menu has a sleep timer (15, 30, 60, or 90 min) that pauses playback, and Settings can pause playback while the window is minimized. Settings can also hide subtitles while the audio is in the same language (off by default): they return when you switch to audio in another language, picking the track in the Subtitles panel shows them anyway, and subtitles marked as forced always show. The bottom-right buttons open the Audio, Subtitles, Playback, and Cast panels. Playback sets speed, repeat file, an A-B loop (set A and B at the current position), rotation and deinterlacing (for this video), brightness and contrast (kept for later videos), hardware decoding, and can hand the stream to an external player (command set in Settings; quote paths with spaces). For torrents, stay on the player screen while the external player streams: going back stops the torrent.

In Playback, **Undo seek** returns to the position before the last jump in this video. **Previous frame** and **Next frame** pause and step locally. **Copy title** copies the playing title and episode information. The sleep timer also offers **End of episode**.

When a file has chapters, the previous and next chapter buttons are beside Next episode (in a window at least about 650 px wide).

The Subtitles panel loads a subtitle file by path, and so does dropping one (SRT, ASS, SSA, VTT, SUB) on the player. It also sets the font; Settings → Subtitles → Subtitle font takes the name of any installed one. Subtitles with a style of their own (ASS) keep their font. Subtitle and audio delay are remembered for each video (each episode on its own); others start at 0.

Settings → Player → **Preferred stream quality** remembers a resolution for this profile. Matching labels in new stream lists come first, including 4K for 2160p. Quick play still respects a saved source or binge group. Choose **Addon order** to restore the default.

These switches in Settings → Player are off by default:

- **Remember audio, subtitles and speed per series** saves audio, primary subtitle and speed choices from the player menus and shortcuts for future episodes in this profile, including subtitles Off. The player matches tracks by language and title, even if track numbers change. Missing tracks fall back to your usual settings. Movies and other series keep their own defaults. Turning this off restores the usual behavior from the next video, keeping saved series choices for later.
- **Show bookmarks in Playback** lets you name and save the current position. Click a saved name to jump back or × to delete it. Bookmarks are local to the profile and video.
- **Show second track in Subtitles** adds a second selector to the local player. Choose two different tracks. Select Off in the second list to return to one.
- **Discord Rich Presence** requires a running Discord desktop client. Save your Discord application's public numeric ID, then turn on sharing. The app sends a fixed “Watching a video” or “Paused” status over local Discord IPC, along with the application ID and process ID. It sends no titles, paths, stream URLs or credentials. Stopping playback or disabling sharing disconnects.

- **Skip intros and recaps automatically**: uses the same spans as the Skip button, each once, so you can go back into one.
- **Ask "Are you still watching?" after 3 episodes**: when three episodes in a row started by themselves and you pressed or moved nothing, the player asks before the next one. Items of the queue count too.
- **Show time left and when the video ends**: the end is in local time and follows the playback speed.
- **Show chapter marks on the seek bar**.
- **Rewind 5 seconds when resuming** backs up from a saved position. Switching streams after a failure keeps your place.
- **Hide cursor after 1 second** leaves the controls on their usual three-second timeout.
- **Cinema mode** dims the player controls and, when the video has its own window, the browser behind it.
- **Hide pictures of unwatched episodes**: the up-next card shows the series' artwork instead of the episode's still.

The mini player button (top right) moves the video to a small window that stays on top while you browse. Drag it to move it and its bottom-right corner to resize it; double-click, F (or your full screen key) or Esc goes back to the full player. A tiling Wayland compositor decides where it goes, and Wayland has no way to ask for a window on top.

Settings → Player → Play in a separate window opens every video in its own window, so the main one stays free. It moves on to the next episode by itself, whatever the main window shows. Closing it stops playback.

The Audio panel also has:

- **Even out loud and quiet scenes** and **Boost** (+3, +6 or +12 dB, with a limiter against clipping). They don't apply to passed-through sound or on a TV.
- **Output device**: where the sound plays. If the device is gone, the sound goes to the system's default.

Settings → Player also sets, from the next video on:

- **Buffer size** and **Read ahead**: how much of a stream to load ahead of playback, in memory (default: one minute, up to 150 MB; a buffer size you pick is filled unless you also pick a read-ahead). 32 MB of what was played is kept for seeking back.
- **Audio passthrough**: sends AC3, DTS and E-AC3 undecoded to a soundbar or receiver. Pick the choice without E-AC3 for an optical cable. The app's volume and mute don't affect passed-through sound, and it may stutter at speeds other than 1x.
- **Video shaders**: your own mpv GLSL shader files (CRT effects, upscalers), run in the order listed. None are included, and they don't run on a software OpenGL renderer.

### Casting to a TV

The cast button in the player lists the Chromecast and DLNA TVs on your network. Pick one and playback moves there from the current position; the player page becomes its remote (pause, seek, volume, skip, next episode), and progress is saved as usual. Stop casting returns to the window, paused where the TV was. The next episode plays on the same TV; leaving the player stops it.

The TV downloads from this computer, so keep the app running, and allow incoming connections if a firewall asks. Things that don't work:

- Files are sent as they are. Chromecasts officially play MP4 and WebM with H.264, VP8/VP9 or, on newer models, HEVC; MKV files and AC3 or DTS sound depend on the device.
- Only separate subtitle files (SRT, WebVTT) are sent, the one selected when casting starts. Subtitles inside the video, the choice of audio track, and playback speed are not.
- YouTube, DASH, and HLS streams that need special headers or your proxy can't be cast. The TV opens other HLS streams itself, without this computer.

### Torrents

A torrent with several videos, like a season pack, asks which file to play. Tick files there to download them instead; only the ticked ones, or the one playing, are fetched. A `.torrent` file plays its largest video without asking.

Settings → Torrents → Listen port lets peers connect to you, and can have the router forward the port (UPnP, NAT-PMP). It is off by default and not used with a SOCKS5 proxy. Changes need a restart once a torrent has played.

Play a magnet or `.torrent` from Library → Torrent, drop a `.torrent` (or a video or audio file) on the window, or paste a magnet with no text field focused (dragging magnet links doesn't work). Settings sets the torrent folder, a cache size, a connection profile (Soft 40 / Default 128 / Fast 300 peers), and download/upload speed limits. With no cache (the default), a torrent's files are deleted when playback stops. Finished torrents keep seeding after playback until a ratio or time limit is reached (both Off by default: stop at once). Settings lists torrents with a Delete button.

### `stremio://` links

The app takes a `stremio://` link as its first argument; a running instance receives it and comes to the front.

- `stremio://<host>/…/manifest.json` opens Addons with the URL filled in (https, or http for localhost). Confirm with Install.
- `stremio:///detail/<type>/<id>[/<episode id>]` opens the title, or the episode's stream picker.

```sh
stremflix-rs 'stremio:///detail/movie/tt0111161'
```

The same argument can be a magnet link, a `.torrent` path, or a local media file path: it plays in the running window (or a new one). `--help` prints usage; unknown flags exit with status 2. Use `--` before a file name that starts with `-`. Local media files open from the command line only (Finder file-open and non-UTF8 paths are not supported yet).

Scheme registration: the Linux AppImage declares it (installed by AppImageLauncher or appimaged); macOS picks it up once `Stremflix-rs.app` is in Applications or opened; Windows registers it per user at start unless another app (e.g. Stremio) owns it.

### Settings and recovery

Choose a section in the Settings sidebar. In narrow windows, the sections appear across the top. Appearance includes theme previews, accent colors, and UI scale. Enable Reduce motion for shorter fades without sliding or scaling when artwork loads, notifications close, or you save a title. If the controls would no longer fit, the app temporarily reduces the scale until you enlarge the window. Subtitles has its own section for styling and defaults.

In Settings → Profile, choose a household profile and click **Switch**, or enter a name and click **Create**. The selected profile opens in the same window and becomes the choice for the next launch. Switching saves playback progress, stops playback and casting, and pauses active manual downloads. Each profile has its own addons, library, progress, settings, and downloads, in `<data>/profiles/<name>` (the Default profile is the data folder itself). A child-safe PIN locks the current profile: the Addons page, every other setting, and addons whose manifest flags them `adult` are hidden (addons installed by an older version are checked again on locking and stay hidden if that fetch fails), no addon can be added, and the profile can't be switched until the PIN is entered in Settings. The lock doesn't rate titles (addons don't supply ratings), reads the `adult` flag from the manifest as last installed or updated (an addon that adds the flag later stays visible until it is updated), doesn't hide titles already in that profile's library or history (lock a profile made for the child, not one you watched in), doesn't block magnets or local files, doesn't limit PIN guesses (pick a long PIN), and doesn't stop someone who can edit the data folder.

Settings → Appearance → Language sets the language of the app: English, Deutsch, Español, Français or Português (Brasil). By default it follows the system. Technical error messages stay English.

By default, the app reopens on the last tab you used. In Settings → Appearance → Customize navigation, set Startup tab to Home, Discover or Library. Hiding the chosen tab resets this preference to Last used tab. Settings → Network lets you set the HTTP User-Agent and proxy. If the last run did not exit cleanly, the next launch shows a notice. Startup also checks the database and reports corruption; neither blocks startup.

### Import from Stremio

Addons → Import from Stremio copies addons, library titles (saved titles), watched titles (Watch It Again), and progress (Continue Watching) from a local Stremio install. It reads a temp copy and never changes Stremio's files. Re-importing keeps newer local progress. Leave the path empty to auto-detect:

| OS | Location (format) |
|---|---|
| Linux | `~/.var/app/com.stremio.Stremio`, `~/.local/share/*stremio*` (WebKit SQLite) |
| macOS | `~/Library/WebKit/*stremio*`, `~/Library/Application Support/*stremio*` (WebKit SQLite / Chromium LevelDB) |
| Windows | `*stremio*` folders in `%APPDATA%`, `%LOCALAPPDATA%`, `%LOCALAPPDATA%\Programs` (Chromium LevelDB) |

Only the Linux Flatpak (Stremio 5) is tested against a real install; fixtures cover the rest. `cargo test --test stremio_import -- --ignored --nocapture` reads this machine's Stremio into a temp DB.

### Stremio account

Settings → Profile → Stremio account signs in to api.strem.io and keeps addons, library (saved titles), watched marks and resume points in sync with it, like Stremio's own apps. A sync uploads what changed here, then downloads the rest. It runs at startup, a few seconds after a change, every 5 minutes while playing and when playback ends, before quitting, and with Sync now.

Where both sides changed the same title, the newer change wins, including removals. Addons added or removed on either side are added or removed on the other, in the order changed last; Stremio's protected addons can be removed here but stay on the account. Signing in merges both sides: what you removed here before that stays hidden here and is not removed from the account.

The account doesn't hold streams, so a resume point from another device asks for a stream first (its play button picks one) and then starts at the saved position. Watched episodes are merged when the series' episode list loads. The auth key is stored in the local DB (owner-only on Linux and macOS); Sign out clears it there and tries to sign the key out on the server.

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

## End-to-end demo

```sh
./scripts/make-fixtures.sh   # writes demo-media/ (ffmpeg test pattern + 440 Hz tone)
cargo run -p test-addon -- --port 7070 --media-dir demo-media/addon --seed   # serves HTTP and seeds a torrent; prints the magnet
STREMFLIX_RS_DATA=/tmp/stremflix-rs-demo STREMFLIX_RS_NO_DHT=1 cargo run --bin stremflix-rs
```

1. Addons (in the profile menu): install `http://127.0.0.1:7070/manifest.json`.
2. Home: open Test Pattern in the Test Addon - Test Movies row and play the HTTP stream (subtitle loads), then the torrent stream. Or paste the printed magnet into Library → Torrent.
3. Library: add the absolute path of `demo-media/library` and play test-pattern-local.
4. Close and restart with the same command: Continue Watching resumes at the saved position.
5. Failing streams: install `http://127.0.0.1:7070/flaky/manifest.json` instead. Its first two streams don't play, so Try next stream has something to do.
6. Casting without a TV: `cargo test --test cast -- --ignored --nocapture serve_fakes` puts a fake Chromecast and a fake DLNA TV on your network and prints what they are told.

Query player state while it runs: `printf '{"command":["get_property","time-pos"]}\n' | socat - /tmp/stremflix-rs-mpv.sock`. With `STREMFLIX_RS_DATA` set, use `<data>/mpv.sock`.

Other apps can drive the window through the [local API](API.md): `curl 'http://127.0.0.1:11471/api/search?q=test'`, then `curl -X POST 'http://127.0.0.1:11471/api/play?type=movie&id=<id>'`.

## Star History

<a href="https://www.star-history.com/?repos=theoneand33%2Fstremflix-rs&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=theoneand33/stremflix-rs&type=date&theme=dark&legend=bottom-right" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=theoneand33/stremflix-rs&type=date&legend=bottom-right" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=theoneand33/stremflix-rs&type=date&legend=bottom-right" />
 </picture>
</a>

## Legal

No hardcoded addons, catalogs, trackers, or other content sources, and no DRM circumvention. Demo media is generated by `ffmpeg testsrc2`. Install only addons and play only content you have the rights to.

Stremflix-rs is an independent, community-developed project. It is not affiliated with, authorized, maintained, sponsored, or endorsed by SmartCode Ltd (the creators of the official Stremio application).
