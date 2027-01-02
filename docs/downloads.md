# Downloads and torrents

[Back to README](../README.md)

## Automatic episode downloads

A series' page has a **Download next episodes** button, off for every series. Turn it on and pick how many episodes to keep ready (1, 2, 3, 5 or 10). The app downloads the next aired episodes after the last one you watched, and more as you watch. Downloads show in Library → Downloads. Turning it off cancels the series' unfinished downloads and keeps the finished files.

- **Stream**: from the source (`bingeGroup`) you last played or downloaded for that series, else the only stream. With several streams and no source the app doesn't guess: it asks you to open the episode and pick one.
- **New episodes** are looked for at startup and every 6 hours. Specials are not downloaded.
- **Removing** or cancelling an episode's download skips that episode.
- **Failures**: a failed download is tried again at those checks with a newly looked up link, 3 times in all; Resume tries once more. A server that sends less than 10 KB/s for five minutes counts as failed. Files over 50 GB, or larger than the free space, are not downloaded automatically. Unwatched downloads of episodes the addon no longer lists count toward the number to keep ready. Downloads leave 512 MB of the disk free. When it is that full, automatic downloads stop until you press Resume on, or remove, the one that says "Disk full" (or turn its series off).
- **Child-safe profile**: series turned on before locking go on, using only the addons the lock allows. The button is hidden while locked.

An episode that is downloaded, automatically or by you, plays from its file, with the subtitles your addons offer (it waits at most 4 seconds for them). **Show streams** on its page lists the online ones.

Settings → Downloads → **Delete watched episodes** (off by default) deletes an episode's file 24 hours after you finish it here (90%) or press its own Mark watched. Library shows the time left. The file stays if:

- you downloaded it yourself, or it is in a folder you added to the library
- the mark came with a whole season or series, a Stremio account sync, or an import
- you mark it unwatched or open it again (finishing it again starts another 24 hours)
- it is playing, casting, next to play, or in the play queue

Turning the switch on starts the 24 hours anew for episodes watched before.

Your own downloads go before automatic ones in the queue.

## Torrents

A torrent with several videos, like a season pack, asks which file to play. Tick files there to download them instead; only the ticked ones, or the one playing, are fetched. A `.torrent` file plays its largest video without asking.

Settings → Torrents → Listen port lets peers connect to you, and can have the router forward the port (UPnP, NAT-PMP). It is off by default and not used with a SOCKS5 proxy. Changes need a restart once a torrent has played.

Play a magnet or `.torrent` from Library → Torrent, drop a `.torrent` (or a video or audio file) on the window, or paste a magnet with no text field focused (dragging magnet links doesn't work). Settings sets the torrent folder, a cache size, a connection profile (Soft 40 / Default 128 / Fast 300 peers), and download/upload speed limits. With no cache (the default), a torrent's files are deleted when playback stops. Finished torrents keep seeding after playback until a ratio or time limit is reached (both Off by default: stop at once). Settings lists torrents with a Delete button.
