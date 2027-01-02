# Profiles, settings and Stremio sync

[Back to README](../README.md)

## Settings and recovery

Choose a section in the Settings sidebar. In narrow windows, the sections appear across the top. Appearance includes theme previews, accent colors, and UI scale. Enable Reduce motion to make controls, cards and page turns jump into place instead of sliding or growing; only short fades stay. Addon details then expand and collapse immediately. If the controls would no longer fit, the app temporarily reduces the scale until you enlarge the window. Subtitles has its own section for styling and defaults.

## Household profiles

In Settings → Profile, choose a household profile and click **Switch**, or enter a name and click **Create**. The selected profile opens in the same window and becomes the choice for the next launch. Switching saves playback progress, stops playback and casting, and pauses active manual downloads. Each profile has its own addons, library, progress, settings, and downloads, in `<data>/profiles/<name>` (the Default profile is the data folder itself).

A child-safe PIN locks the current profile: the Addons page, every other setting, and addons whose manifest flags them `adult` are hidden (addons installed by an older version are checked again on locking and stay hidden if that fetch fails), no addon can be added, and the profile can't be switched until the PIN is entered in Settings. The lock doesn't rate titles (addons don't supply ratings), reads the `adult` flag from the manifest as last installed or updated (an addon that adds the flag later stays visible until it is updated), doesn't hide titles already in that profile's library or history (lock a profile made for the child, not one you watched in), doesn't block magnets or local files, doesn't limit PIN guesses (pick a long PIN), and doesn't stop someone who can edit the data folder.

## Language and startup

Settings → Appearance → Language sets the language of the app: English, Deutsch, Español, Français or Português (Brasil). By default it follows the system. Technical error messages stay English.

By default, the app reopens on the last tab you used. In Settings → Appearance → Customize navigation, set Startup tab to Home, Discover or Library. Hiding the chosen tab resets this preference to Last used tab. Settings → Network lets you set the HTTP User-Agent and proxy. If the last run did not exit cleanly, the next launch shows a notice. Startup also checks the database and reports corruption; neither blocks startup.

## Import from Stremio

Addons on this computer itself (`127.0.0.1`, such as Stremio's own local server) are left out of the import and of account sync; add those by URL. Addons → Import from Stremio copies addons, library titles (saved titles), watched titles (Watch It Again), and progress (Continue Watching) from a local Stremio install. It reads a temp copy and never changes Stremio's files. Re-importing keeps newer local progress. Leave the path empty to auto-detect:

| OS | Location (format) |
|---|---|
| Linux | `~/.var/app/com.stremio.Stremio`, `~/.local/share/*stremio*` (WebKit SQLite) |
| macOS | `~/Library/WebKit/*stremio*`, `~/Library/Application Support/*stremio*` (WebKit SQLite / Chromium LevelDB) |
| Windows | `*stremio*` folders in `%APPDATA%`, `%LOCALAPPDATA%`, `%LOCALAPPDATA%\Programs` (Chromium LevelDB) |

Only the Linux Flatpak (Stremio 5) is tested against a real install; fixtures cover the rest. `cargo test --test stremio_import -- --ignored --nocapture` reads this machine's Stremio into a temp DB.

## Stremio account

Settings → Profile → Stremio account (or **Sign in to Stremio** in the profile menu) signs in to api.strem.io and keeps addons, library (saved titles), watched marks and resume points in sync with it, like Stremio's own apps. A sync uploads what changed here, then downloads the rest. It runs at startup, a few seconds after a change, every 5 minutes while playing and when playback ends, before quitting, and with Sync now.

Where both sides changed the same title, the newer change wins, including removals. Addons added or removed on either side are added or removed on the other, in the order changed last; Stremio's protected addons can be removed here but stay on the account. Signing in merges both sides: what you removed here before that stays hidden here and is not removed from the account.

The account doesn't hold streams, so a resume point from another device asks for a stream first (its play button picks one) and then starts at the saved position. Watched episodes are merged when the series' episode list loads. The auth key is stored in the local DB (owner-only on Linux and macOS); Sign out, also in the profile menu, clears it there and tries to sign the key out on the server.
