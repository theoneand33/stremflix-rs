# Playback and casting

[Back to README](../README.md)

## Playing

**Settings → Watch statistics** shows time spent watching and distinct movies and episodes watched. Tracking starts off for each profile. Turn it on to measure active playback in the built-in player, including casting. Pauses, buffering, seeks, trailers and earlier resume positions add no time. Playback must cross 90% to count a movie or episode. The counts use the addon types `movie` and `series`, respectively. Other addon types (such as `anime`), local files and raw magnets contribute time only. Replays add time without increasing the counts. Turning tracking off preserves the totals. They stay in the profile on this device, outside account sync and exports.

Hover a row of posters and press the arrow on its edge to see the next page of titles. Hover a poster and press its play button. Continue Watching shows each series once, at the episode watched last, and resumes the saved stream. At 90% of a series episode, the next unwatched episode takes its place and starts from the beginning unless it already has saved progress. Clicking elsewhere on a poster opens the stream picker. The × in a Continue Watching card's corner removes it from the row, a series with all its saved positions (Undo shows for 10 seconds), and the arrow beside it starts over from the beginning; so does the arrow beside Play on a started title's page.

On a title's page, **Play** starts the only stream; when there are several it opens a pop-up to choose one, and when there are none the pop-up says whether an addon that provides streams is missing. For a series, Play names the episode it starts: the one in progress, else the next unwatched. When a series has regular seasons, marking specials or unnumbered extras watched leaves your place in those seasons unchanged. The arrow beside Play opens the pop-up even when Play wouldn't need to ask.

In **Streams** and in the pop-up, filter by resolution, maximum size (decimal GB), and minimum seeders. **Sort by** orders all addons together, with ties in their original order and unknown values last. Choose **Unknown** to see streams with missing or conflicting values. **Reset** restores every stream in the initial order, including any preferred resolution. These controls apply only to the current picker and leave autoplay unchanged.

For series, pick a season and episode. ⏭ in the player opens the next episode, or the next item of the [queue](#queue). If the current stream has a `bingeGroup`, the next episode autoplays a stream from the same group (toggle in Settings); otherwise the app plays the only stream or asks in the pop-up.

## Queue

The queue button (a list with a play sign) on a movie's page, an episode row, and a local or downloaded file in Library offers **Play next**, which puts the item at the front, and **Add to queue**, which puts it at the end. Adding an item again moves it. The queue button in the header, or at the top right of the player, lists the items to play now, move up or down, remove, or clear.

When a video ends, the next queued item plays, also with "Play next episode automatically" off. The queue goes before the next episode: ⏭, N, the media key for next, and the card at the end of a video all lead to the queued item. With an empty queue nothing changes, so after a queued episode the series goes on by itself if autoplay is on.

- A title plays the stream it was last played from, if its addon still offers it. Otherwise it plays from the series' `bingeGroup` or its only stream; when there is a choice, its stream picker opens. It leaves the queue once its video opens, so when none of its streams plays it stays first in the list: play another item, or remove it. ⏭ while an item is still opening skips it for good.
- An item added after a video has already ended waits for ⏭ or its play button.
- Timed sleep continues through the queue. **End of episode** pauses at the end of the current video before the queue or autoplay can advance. Repeat and an A-B loop hold the queue until you press ⏭. A trailer doesn't start it.
- A TV, the mini player and the separate window go on to the next item.
- A file that is missing is skipped and stays listed.
- The queue is kept per profile across restarts, and isn't part of an export. A child-safe profile doesn't see titles that none of its visible addons handle, and plays only streams those addons offer.

## Stream failures

When a stream fails, a card offers Try next stream, which goes on from the position reached, and Choose source, which opens the title's stream list. Streams of the same `bingeGroup` come first, then the rest of the list from the failed one down and around. No stream is tried twice, and the card says when none is left. Settings → Try the next stream automatically when one fails does this without asking (off by default). Trailers, local files, and pasted magnets have no other streams, so they only show the error.

## Player controls

Change the default keys in **Settings → Keyboard shortcuts**.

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

Settings → Keyboard shortcuts lists every action with its key, for the current profile. The pencil button records the next key you press, with Ctrl, Alt or Shift if you hold them. The buttons beside it reset the action to its default key or leave it without one, and Reset all brings back every default. If the key already belongs to another action, the app asks before moving it. The player and the other pages have separate keys, so one key can do something in each. Esc, Tab and Enter can't be changed, so there is always a way back and to every button. Copy, paste, select all, undo, zoom and quit with Ctrl can't be used either. Right-click a text field to cut, copy or paste with the mouse.

## Seeking and skipping

Hovering or dragging the seek bar shows a preview frame of that moment (not for YouTube). For a torrent, parts not downloaded yet show a placeholder; rest the pointer there and the frame is fetched when playback has at least 10 s buffered. A Skip button appears over intros, recaps, and credits; over a series episode's credits it plays the next episode instead. Spans come from the addon, chapter names, or TheIntroDB (looked up by IMDb id; a Settings switch turns it off, since it sends what you watch).

## Playback options

The player menu has a sleep timer (15, 30, 60, or 90 min) that pauses playback, and Settings can pause playback while the window is minimized. Settings can also hide subtitles while the audio is in the same language (off by default): they return when you switch to audio in another language, picking the track in the Subtitles panel shows them anyway, and subtitles marked as forced always show. The bottom-right buttons open the Audio, Subtitles, Playback, and Cast panels. Playback sets speed, repeat file, an A-B loop (set A and B at the current position), rotation and deinterlacing (for this video), brightness and contrast (kept for later videos), hardware decoding, and can hand the stream to an external player (command set in Settings; quote paths with spaces). For torrents, stay on the player screen while the external player streams: going back stops the torrent.

In Playback, **Undo seek** returns to the position before the last jump in this video. **Previous frame** and **Next frame** pause and step locally. **Copy title** copies the playing title and episode information. The sleep timer also offers **End of episode**.

When a file has chapters, the previous and next chapter buttons are beside Next episode (in a window at least about 650 px wide).

## Subtitles

When you save a subtitle for a local video, the player puts it beside the video and loads it the next time you open it. Repeated saves get numbered copies such as `Movie.en (2).srt`. When choosing among those copies, the player prefers the highest number. If the filename is too long, the player saves by title instead and you may need to load the subtitle manually. Subtitles for online streams go to the downloads folder.

For local videos, put subtitle files in the same folder as the video. For example, `Movie.mkv` picks up `Movie.srt`, `Movie.en.ass` and `Movie.pt-BR.vtt`. A language preference of `pt` matches both `pt-BR` and `pt_BR`.

For add-on and local subtitle files, `pt-BR` prefers Brazilian Portuguese, including OpenSubtitles’ `pob` tag. If that variant is missing, the player tries other Portuguese tracks before moving to the next language in your list. Equivalent codes such as `pt` and `por` or `en` and `eng` match, with the requested code winning ties.

The Subtitles panel loads a subtitle file by path, and so does dropping one (SRT, ASS, SSA, VTT, SUB) on the player. It also sets the font; Settings → Subtitles → Subtitle font takes the name of any installed one. Subtitles with a style of their own (ASS) keep their font. Subtitle and audio delay are remembered for each video (each episode on its own); others start at 0.

## Player settings

Settings → Player → **Preferred stream quality** remembers a resolution for this profile. Matching labels in new stream lists come first, including 4K for 2160p. Quick play still respects a saved source or binge group. Choose **Addon order** to restore the default.

These switches in Settings → Player are off by default:

- **Remember audio, subtitles and speed per series** saves audio, primary subtitle and speed choices from the player menus and shortcuts for future episodes in this profile, including subtitles Off. The player matches tracks by language and title, even if track numbers change. It recognizes regional variants across equivalent tags such as `pt-BR` and `pob`. Missing tracks fall back to your usual settings. Movies and other series keep their own defaults. Turning this off restores the usual behavior from the next video, keeping saved series choices for later.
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

## Mini player and separate window

The mini player button (top right) moves the video to a small window that stays on top while you browse. Drag it to move it and its bottom-right corner to resize it; double-click, F (or your full screen key) or Esc goes back to the full player. A tiling Wayland compositor decides where it goes, and Wayland has no way to ask for a window on top.

Settings → Player → Play in a separate window opens every video in its own window, so the main one stays free. It moves on to the next episode by itself, whatever the main window shows. Closing it stops playback.

## Audio, buffering and shaders

The Audio panel offers these options.

- **Even out loud and quiet scenes** and **Boost** (+3, +6 or +12 dB, with a limiter against clipping). They don't apply to passed-through sound or on a TV.
- **Output device**: where the sound plays. If the device is gone, the sound goes to the system's default.

Settings → Player also sets, from the next video on:

- **Buffer size** and **Read ahead**: how much of a stream to load ahead of playback, in memory (default: one minute, up to 150 MB; a buffer size you pick is filled unless you also pick a read-ahead). 32 MB of what was played is kept for seeking back.
- **Audio passthrough**: sends AC3, DTS and E-AC3 undecoded to a soundbar or receiver. Pick the choice without E-AC3 for an optical cable. The app's volume and mute don't affect passed-through sound, and it may stutter at speeds other than 1x.
- **Video shaders**: your own mpv GLSL shader files (CRT effects, upscalers), run in the order listed. None are included, and they don't run on a software OpenGL renderer.

## Casting to a TV

The cast button in the player lists the Chromecast and DLNA TVs on your network. Pick one and playback moves there from the current position; the player page becomes its remote (pause, seek, volume, skip, next episode), and progress is saved as usual. Stop casting returns to the window, paused where the TV was. The next episode plays on the same TV; leaving the player stops it.

The TV downloads from this computer, so keep the app running, and allow incoming connections if a firewall asks. Things that don't work:

- Files are sent as they are. Chromecasts officially play MP4 and WebM with H.264, VP8/VP9 or, on newer models, HEVC; MKV files and AC3 or DTS sound depend on the device.
- The TV receives the separate SRT or WebVTT file selected when casting starts. Use UTF-8 or UTF-16 with a byte order mark. The TV does not receive embedded subtitles, the audio track selection, or the playback speed.
- YouTube, DASH, and HLS streams that need special headers or your proxy can't be cast. The TV opens other HLS streams itself, without this computer.
