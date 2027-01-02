//! Stremflix-rs desktop GUI (egui/eframe). Network and torrent work runs on a tokio
//! runtime; results come back to the UI thread over a channel.

use eframe::egui;
use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};
use egui::{Align, Color32, Layout, RichText, Sense, UiBuilder, pos2, vec2};
use stremflix_rs::addon::{AddonClient, Skip, SkipKind, AddonEntry, CatalogDef, DeepLink, Manifest, Meta, MetaPreview, Stream, Video, flags_to_codes, parse_magnet_hash, sanitize_text};
use stremflix_rs::{api, image_cache::ImageCache, instance, key, memory, trf};
use stremflix_rs::bundled::{self, Bundled};
use stremflix_rs::i18n::{LANGUAGES, mark, tr, tr_choices};
use stremflix_rs::shortcuts::{Action, Chord, Scope, Shortcuts, is_modifier};
use stremflix_rs::settings::{self, Setting, SEEK_STEP_RANGE};
use stremflix_rs::db::{Db, Download, List, Progress, SavedTitle, Watched};
use stremflix_rs::download::{self, State};
use stremflix_rs::library::{LibraryItem, LibraryScan, is_media, scan};
use eframe::glow;
use stremflix_rs::play_queue::PlayQueue;
use stremflix_rs::profile;
use stremflix_rs::player::{self, AUTO_DEVICE, Asked, BOOSTS, BUFFER_SIZES, PASSTHROUGHS, PICTURE_RANGE, READ_AHEADS, ROTATIONS, SUB_FONTS, Tuning, chapter_skips, shader_path, GlProc, Player, ASPECTS, SPEEDS, VOLUME_MAX, SUB_COLORS, SUB_OUTLINES, ZOOM_RANGE, SubStyle, hwdec_value, valid_langs, zoom_value};
use stremflix_rs::stremio_account::{Account, Synced};
use stremflix_rs::stremio_import::{self, Import};
use stremflix_rs::torrent::{self, Listen, NetStats, Profile, SeedLimit, TorrentEngine, fmt_rate};
use stremflix_rs::tray::{self, Tray};

mod app;
mod widgets;
use app::profiles;
use app::{account::*, auto_download::*, casting::*, catalog::*, cli::*, episodes::*, fallback::*, file_picker::*, geo::*, playback::*, series_playback::PlaybackChoices, player_window::*, posters::*, queue_page::*, request::*, saved::*, shortcut_settings::*, shortcuts::*, still_watching::*, streams::*, video::*};
use widgets::*;

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Home,
    Discover,
    Addons,
    Library,
    Settings,
}

impl Tab {
    fn name(self) -> &'static str {
        match self { Tab::Home => "home", Tab::Discover => "discover", Tab::Addons => "addons", Tab::Library => "library", Tab::Settings => "settings" }
    }

    fn from_name(s: &str) -> Option<Tab> {
        [Tab::Home, Tab::Discover, Tab::Addons, Tab::Library, Tab::Settings].into_iter().find(|t| t.name() == s)
    }
}

/// Tab shown at the last exit; missing or unknown is Home.
const TAB: Setting<Tab> = Setting::new("tab", || Tab::Home, Tab::from_name, |t| t.name().into());
/// None restores the last tab, including pages reached through the profile menu.
const STARTUP_TAB: Setting<Option<Tab>> = Setting::new("startup_tab", || None, |s| Tab::from_name(s).map(Some), |t| t.map_or("", Tab::name).into());

/// Space beside every page, so titles stay put from tab to tab.
fn page_margin(width: f32) -> i8 {
    if width < 768.0 { 24 } else { 64 }
}

/// Speed limit choices in bytes/s; 0 is unlimited.
const SPEED_LIMITS: [(&str, u32); 6] = [(mark("Unlimited"), 0), ("500 KB/s", 500_000), ("1 MB/s", 1_000_000), ("2 MB/s", 2_000_000), ("5 MB/s", 5_000_000), ("10 MB/s", 10_000_000)];

/// Torrent cache size choices: label and bytes kept (0 = delete a torrent when its playback stops).
const CACHE_SIZES: [(&str, u64); 5] = [(mark("No cache"), 0), ("2 GB", 2_000_000_000), ("5 GB", 5_000_000_000), ("10 GB", 10_000_000_000), (mark("Unlimited"), u64::MAX)];

/// Seeding limit choices (0 = no limit of that kind): upload ratio, and seconds.
const SEED_RATIOS: [(&str, f64); 4] = [(mark("Off"), 0.0), ("1.0", 1.0), ("2.0", 2.0), ("5.0", 5.0)];
const SEED_TIMES: [(&str, u64); 4] = [(mark("Off"), 0), (mark("1 hour"), 3600), (mark("6 hours"), 21600), (mark("24 hours"), 86400)];

/// What to do once a series' episodes arrive.
enum OnEpisodes {
    Mark(bool),
    /// Show this video's streams (Continue Watching card, episode link).
    Pick(String),
    /// Resume this saved episode with its stream (Continue Watching play button).
    Resume(Progress),
    /// Resume the series' episode in progress, else start the next one.
    Next(Start),
}

/// How the next episode of a series gets its stream.
#[derive(Clone, Copy, PartialEq)]
enum Start {
    /// The top one (card play button).
    Top,
    /// The one of the last binge group or the only one, else the user picks (Play on the title).
    Ask,
    /// The user picks (Choose source).
    Choose,
}

enum Msg {
    PosterAction(MetaPreview, app::poster_menu::Action),
    Storage(app::storage::Usage),
    Error(String),
    /// No addon listed series `id`'s episodes: why, and the navigation it was for.
    NoEpisodes(String, String, u64),
    /// Play key and its TheIntroDB spans.
    IntroDb(String, Vec<Skip>),
    Installed(String, Manifest, Option<String>),
    /// The addon at this URL could not be installed: why.
    InstallFailed(String, String),
    ImportFailed(String),
    /// Manifests fetched again on locking a profile, for addons stored before the `adult` flag was kept.
    Rated(Vec<(String, Manifest)>),
    /// Fresh manifest (or error) per installed addon URL, from "Check for updates".
    UpdateCheck(Vec<(String, Result<Manifest, String>)>),
    /// Query, the catalog searched (addon URL, type, catalog id), and its results or error.
    Search(String, (String, String, String), Result<Vec<MetaPreview>, String>),
    /// Row source (addon URL, type, catalog id) and its items or error.
    Row((String, String, String), Result<Vec<MetaPreview>, String>),
    /// Row source, the `skip` it was requested with, and the next page or error.
    More((String, String, String), usize, Result<Vec<MetaPreview>, String>),
    /// Store generation, catalog index and its listings or error.
    AddonCatalog(u64, usize, Result<Vec<AddonEntry>, String>),
    /// Discover grid source and its items or error.
    Discover(DiscoverSrc, Result<Vec<MetaPreview>, String>),
    /// Next page of the Discover grid: selection, the `skip` it was requested with, items.
    DiscoverMore(DiscoverSrc, usize, Result<Vec<MetaPreview>, String>),
    /// meta, episode (series only), streams, subtitle URLs, what to autoplay on arrival, and the `nav` it was requested at
    Streams(MetaPreview, Option<Video>, Vec<Stream>, Subs, Autoplay, u64),
    /// Saved movie path checked off the UI thread, with its navigation and availability.
    MovieFile(u64, MetaPreview, Progress, bool),
    /// Next episode's id and its streams and subtitles, fetched ahead near the current one's end (`None` on failure).
    Preloaded(String, Option<(Vec<Stream>, Subs)>),
    /// series, its full meta (with episodes), and the `nav` it was requested at
    Episodes(MetaPreview, Meta, u64),
    /// Full meta of a movie (genres, cast, ...) for the detail page.
    Details(Meta),
    /// `new_eps_gen`, a saved series and its recently released episodes.
    NewEpisodes(u64, MetaPreview, Option<Vec<Video>>),
    /// Cache key, the scale its size was chosen for, and the decoded image (`None` on failure).
    Poster(String, f32, Option<egui::ColorImage>),
    /// What to play, its playable URL/path, and its torrent's id
    Play(Request, String, Option<usize>),
    /// What couldn't be opened, and why.
    PlayFailed(Request, String),
    /// What failed, why, and the streams and subtitles there are for it, or why there are none.
    OtherStreams(Request, String, Result<(Vec<Stream>, Subs), String>),
    /// A multi-file torrent to play and the media files to choose from
    PickFile(Request, Vec<MediaFile>),
    /// The episode the player's window goes on to, its streams and subtitles, the series' binge group, the sleep timer.
    NextStreams(Box<Origin>, Vec<Stream>, Subs, Option<String>, Option<Sleep>),
    /// What was looked up for a queued title.
    QueuedStreams(Box<QueuedStreams>),
    /// The navigation that requested a title in the main window, and why it couldn't open.
    OpenFailed(u64, String),
    /// Keys of the queued files that are missing.
    QueueFiles(std::collections::HashSet<String>),
    /// The episode with this key, which the player was going on to while the user browses, can't be opened.
    NextFailed(String, String),
    /// What to save, its magnet, the media files to choose from (none: save it as it is), and a file name for the extension.
    PickDownloads(Download, String, Vec<MediaFile>, Option<String>),
    /// progress key, poster URL found for a Continue Watching entry
    RecentPoster(String, String),
    /// Stremio storage that was read, and what it holds.
    Imported(Import),
    /// Stremio account email, and its auth key or the sign-in error.
    SignedIn(String, Result<String, String>),
    /// Account auth key a sync ran with, what the account holds now or the error, and whether the user asked for it.
    Synced(String, Result<Synced, String>, bool),
    /// Library folder and its scanned media files.
    /// Folder, whether it was a rescan of a listed folder (dropped if the folder was removed meanwhile), items.
    Scanned(PathBuf, bool, Result<LibraryScan, String>),
    /// Release page of a newer build and its download for this platform, if any.
    Update(Option<(String, Option<String>)>),
    /// The self-update finished installing, or failed.
    UpdateInstalled(Result<(), String>),
    /// A `stremio://` link from the command line, a later launch, or macOS.
    Link(String),
    /// A running download's progress or end.
    Download(download::Event),
    /// Streams looked up for an automatic download.
    AutoDownload(Box<Answer>),
    /// A tray menu item or icon click.
    Tray(tray::Action),
    /// Progress key and the subtitles every addon offered for it.
    SubSearch(String, Vec<SubFound>),
    /// A saved subtitle's path, or why saving failed.
    SubSaved(Result<PathBuf, String>),
    /// The frame asked for the clipboard, or why there is none.
    Frame(Result<egui::ColorImage, String>),
    /// A media key or OS media overlay button.
    Media(souvlaki::MediaControlEvent),
    /// A TV to cast to was found.
    Tv(stremflix_rs::cast::Device),
    /// The search for TVs is over.
    TvSearched,
    /// A local API request and where its reply goes.
    Api(api::Call, Sender<api::Reply>),
}

/// Content types that can have their own addon order.
const ADDON_ORDER_KINDS: [&str; 2] = ["movie", "series"];

/// Continue Watching and Watch It Again lengths.
const RECENT_SHOWN: usize = 20;
const WATCHED_SHOWN: usize = 50;

/// Player popover opened from its control-row button.
#[derive(Clone, Copy, PartialEq)]
enum Menu {
    Cast,
    Audio,
    Subtitles,
    Playback,
    /// In the top bar, unlike the others.
    Queue,
}

/// An update must keep the installed addon's id, or it would replace a different addon.
fn same_addon(installed: &Manifest, fetched: &Manifest) -> bool {
    installed.id == fetched.id
}

/// Health label for a failed addon check, classified from the typed error: only a transport
/// failure is "unreachable"; HTTP status and manifest parse errors mean the host answered.
fn health_error(e: &anyhow::Error) -> String {
    match e.chain().find_map(|c| c.downcast_ref::<reqwest::Error>()) {
        Some(r) if r.is_timeout() => tr("Timed out").into(),
        Some(_) => trf!("Unreachable: {why}", why = e.root_cause()),
        None => trf!("Error: {e}", e = e.root_cause()),
    }
}

/// Poster art rarely has readable text at card size, so the tooltip leads with the title.
/// Rating badge on the poster, and the title and year under it.
fn meta_caption(ui: &egui::Ui, r: &egui::Response, rect: egui::Rect, m: &MetaPreview) {
    if let Some(rating) = &m.imdb_rating {
        card_badge(ui, rect, rating);
    }
    card_caption(ui, r, &m.name, m.release_info.as_deref().unwrap_or(""));
}

fn card_tip(m: &MetaPreview) -> String {
    m.description.as_ref().map_or_else(|| m.name.clone(), |d| format!("{}\n\n{d}", m.name))
}

fn stream_row(ui: &mut egui::Ui, n: usize, s: &Stream, reserve: f32) -> egui::Response {
    let mut parts = [&s.name, &s.title, &s.description].into_iter().flatten().map(|x| flags_to_codes(x.trim())).filter(|x| !x.is_empty());
    let head = parts.next().map_or(tr("Stream").into(), |h| h.replace('\n', " "));
    let parts: Vec<String> = parts.collect();
    // Torrent addons already describe the file (name, size) in their text; don't repeat it.
    let stem = s.hints.filename.as_deref().map(|f| f.rsplit_once('.').map_or(f, |x| x.0)).filter(|f| !f.is_empty());
    let described = stem.is_some_and(|f| parts.iter().any(|p| p.contains(&flags_to_codes(f))));
    let file = if described { String::new() } else { [s.hints.filename.clone(), s.hints.video_size.map(fmt_size)].into_iter().flatten().collect::<Vec<_>>().join("  ·  ") };
    let external = (s.target().is_none()).then_some(tr("Opens in your browser"));
    let not_web_ready = s.hints.not_web_ready.then_some(tr("Not web-ready (plays directly here)"));
    let details: Vec<&str> = parts.iter().map(String::as_str).chain(Some(file.as_str()).filter(|f| !f.is_empty())).chain(not_web_ready).chain(external).collect();
    list_row(ui, n, head, details.join("\n"), reserve)
}

/// Byte count as decimal MB/GB, like addons label sizes.
fn fmt_size(b: u64) -> String {
    if b >= 1_000_000_000 { format!("{:.2} GB", b as f64 / 1e9) } else { format!("{:.0} MB", b as f64 / 1e6) }
}

/// Episode row: number, title, release date. `reserve`: as in `list_row`.
fn episode_row(ui: &mut egui::Ui, v: &Video, watched: bool, today: &str, reserve: f32) -> egui::Response {
    let n = v.episode.unwrap_or(0) as usize;
    let head = v.title.clone().unwrap_or_else(|| trf!("Episode {n}", n));
    let date = episode_date(v.released.as_deref(), today);
    list_row(ui, n, if watched { format!("{head}  {}", icons::CHECK) } else { head }, date, reserve)
}

/// Size of the "Mark watched" button overlaid on episode rows, left of the play circle.
const EPISODE_BUTTON: egui::Vec2 = egui::Vec2::new(150.0, 32.0);

/// OS media controls, sending their events to the UI thread; `None` (logged) where unavailable.
fn media_controls(cc: &eframe::CreationContext, tx: Sender<Msg>) -> Option<souvlaki::MediaControls> {
    #[cfg(windows)]
    let hwnd = match raw_window_handle::HasWindowHandle::window_handle(cc).map(|h| h.as_raw()) {
        Ok(raw_window_handle::RawWindowHandle::Win32(h)) => Some(h.hwnd.get() as *mut std::ffi::c_void),
        _ => {
            stremflix_rs::elog!("media controls: no window handle");
            return None;
        }
    };
    #[cfg(not(windows))]
    let hwnd = None;
    let config = souvlaki::PlatformConfig { display_name: "Stremflix-rs", dbus_name: "stremflix_rs", hwnd };
    let mut controls = souvlaki::MediaControls::new(config).inspect_err(|e| stremflix_rs::elog!("media controls: {e:?}")).ok()?;
    let ctx = cc.egui_ctx.clone();
    // shortcut: without a D-Bus session souvlaki's MPRIS thread panics (logged on stderr) and the app runs on without controls; pre-check the bus if that noise matters.
    let attached = controls.attach(move |e| {
        let _ = tx.send(Msg::Media(e));
        wake_main(&ctx);
    });
    attached.inspect_err(|e| stremflix_rs::elog!("media controls: {e:?}")).ok().map(|()| controls)
}

/// What the viewer opened or set in the player, for this video only.
#[derive(Default)]
struct PanelState {
    /// The list of shortcuts is up.
    help: bool,
    /// Time typed to jump to, and whether its field takes the focus in the next frame.
    jump: String,
    bookmarks: app::bookmarks::Bookmarks,
    focus_jump: bool,
    /// The field for a subtitle file is open, and the path in it.
    sub_open: bool,
    sub_path: String,
    /// Clockwise, in degrees.
    rotate: u32,
    deinterlace: bool,
    /// A frame is on its way to the clipboard.
    copying: bool,
}

struct Playing {
    watch_clock: app::watch_stats::Clock,
    choices: PlaybackChoices,
    player: Player,
    delays: player::Delays,
    panel: PanelState,
    /// Spans skipped without the button.
    auto_skipped: Vec<Skip>,
    /// Captured at launch so browsing another title cannot change what comes next.
    next: Option<(String, Progress)>,
    /// `None` for what has no page: files, magnets, trailers.
    origin: Option<Origin>,
    key: String,
    title: String,
    source: String,
    /// What mpv opened: `source`, or the local torrent stream URL.
    url: String,
    /// Request headers `url` needs.
    headers: Vec<(String, String)>,
    /// Torrent being streamed, if any.
    torrent: Option<usize>,
    /// The streams that failed before this one.
    attempt: Attempt,
    /// The TV has the file: `player` is suspended and its state is the TV's. Then `tv_note` is something to know about that.
    on_tv: bool,
    tv_note: Option<&'static str>,
    /// Paused by the viewer before the TV had the file, so for the TV to do.
    tv_paused: bool,
    pos: f64,
    dur: f64,
    poster: Option<String>,
    /// Controls stay visible until this time (seconds, egui clock).
    osd_until: f64,
    /// The player control with the keyboard focus (none of a popover's), as of the last frame.
    control_focus: Option<egui::Id>,
    /// Open player popover, if any.
    menu: Option<Menu>,
    /// Seek-bar position while dragging, in seconds.
    scrub: Option<f64>,
    undo_seek: Option<f64>,
    /// Seek-bar previews (none for YouTube) and the last one shown.
    thumbs: Option<player::Thumbs>,
    thumb: Option<egui::TextureHandle>,
    /// The part of a torrent under the pointer is not downloaded: a placeholder shows instead of `thumb`.
    thumb_missing: bool,
    /// Video held down: playing at 2x until release.
    fast: bool,
    /// Press start (egui clock) of a press that began on the video, while the button stays down.
    hold: Option<f64>,
    /// The key that pauses, or plays at 2x while held.
    hold_key: HeldKey,
    /// The last click on the video was a hold release, so the next one must not pair with it into a double-click.
    after_hold: bool,
    /// Short message over the video, and when it goes away (egui clock).
    flash: Option<(String, f64)>,
    /// Wheel scroll not yet turned into volume steps (points).
    wheel: f32,
    /// Volume the user asked for; the controls draw this because mpv's reported value lags behind.
    volume: f64,
    /// The up-next card was dismissed.
    next_dismissed: bool,
    /// Addon-marked spans of the playing stream (`behaviorHints.skip`).
    skips: Vec<Skip>,
    /// TheIntroDB spans; `None` until requested.
    db_skips: Option<Vec<Skip>>,
    /// End of the span whose skip button was pressed; hidden until the playhead leaves it.
    skip_done: Option<f64>,
    /// Stats overlay shown; `net` is its torrent line, refreshed by a task about once per second (`net_next`, egui clock).
    stats: bool,
    net: Arc<std::sync::Mutex<Option<NetStats>>>,
    net_next: f64,
    search: SubSearch,
    /// Per-session picture scaling: aspect override index into `ASPECTS`, fill (crop) instead of fit, zoom in tenths.
    aspect: usize,
    fill: bool,
    /// A-B loop points in seconds, as set from the menu.
    ab: [Option<f64>; 2],
    /// Repeat the current file.
    repeat: bool,
    zoom: i32,
    /// Screen/idle inhibit, attempted once per unpaused stretch (inner `None`: unavailable); embedded mpv can't do it itself.
    awake: Option<Option<keepawake::KeepAwake>>,
    /// Leaves the queue once its file is open.
    from_queue: bool,
    /// The end of the file was already acted on; see `poll_player`.
    ended: bool,
    /// Video track to restore once the window is shown again; video is off while hidden.
    hidden_vid: Option<String>,
    /// Paused by the pause-on-minimize setting, so only then resume on restore.
    auto_pause: AutoPause,
}

impl Drop for Playing {
    fn drop(&mut self) {
        release_awake(self.awake.take());
    }
}

struct App {
    sub_style: SubStyle,
    /// Subtitle font; empty is mpv's default.
    sub_font: String,
    /// Settings > Player: the font name being typed.
    font_entry: String,
    switches: settings::Switches,
    watch_totals: app::watch_stats::Totals,
    quality: String,
    unwatched_only: bool,
    storage: app::storage::Storage,
    discord_id: String,
    discord_input: String,
    presence: app::presence::Presence,
    pins: Vec<MetaPreview>,
    viewed_titles: Vec<MetaPreview>,
    series_keys: HashMap<String, Vec<String>>,
    attendance: Attendance,
    rt: tokio::runtime::Runtime,
    db: Db,
    /// The active profile's folder: `root` for the default profile.
    data_dir: PathBuf,
    /// The app's data folder, which holds every profile.
    root: PathBuf,
    /// Active profile; empty is the default one.
    profile: String,
    /// Profile selected in Settings, and the name typed for a new one.
    profile_next: String,
    profile_new: String,
    transition: Option<profiles::Transition>,
    /// OS events, deep links and API calls outlive a profile runtime.
    desktop: Receiver<Msg>,
    /// PIN of a child-safe profile; empty when it is not locked.
    // shortcut: kept as typed in the profile's database, which anyone who can read it can also edit; hash it if the lock must resist that.
    child_pin: String,
    pin_entry: String,
    client: AddonClient,
    torrent: Arc<tokio::sync::OnceCell<Arc<TorrentEngine>>>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    tab: Tab,
    startup_tab: Option<Tab>,
    addons: Vec<(String, Manifest)>,
    addon_url: String,
    /// Last "Check for updates" result per addon URL.
    addon_updates: Vec<(String, Result<Manifest, String>)>,
    checking_updates: bool,
    /// Addon being reconfigured (old transport URL) and the pasted result URL.
    configuring: Option<(String, String)>,
    store: app::addon_store::Store,
    rows: Vec<Row>,
    /// The visible search results page on Home.
    search_page: Option<SearchPage>,
    discover: Discover,
    selected: Option<(MetaPreview, Vec<Stream>, Subs)>,
    /// Episodes of the selected series (in `sort_episodes` order), the season shown,
    /// and the episode whose streams are in `selected`.
    episodes: Vec<Video>,
    season: Option<u32>,
    episode: Option<Video>,
    /// Series id whose episodes are loading, and what to do once they arrive.
    pending: Option<(String, OnEpisodes)>,
    /// Bumped by every navigation (open a title or episode, play, Back); replies for an older one are dropped.
    nav: u64,
    /// Navigation and title while fetching episodes, streams or the playable source.
    opening: Option<(u64, String)>,
    /// Full meta of the selected title, if an addon served one; checked against `selected` by id.
    details: Option<Meta>,
    /// Type and id of the movie whose details were last requested; older replies are dropped.
    details_want: Option<(String, String)>,
    scroll_top: bool,
    /// Section shown in Settings.
    settings_section: app::settings_page::Section,
    /// Scroll the stream picker into view on the next frame.
    show_streams: bool,
    /// Play's pop-up is open, or opens once the title being loaded arrives.
    choosing: bool,
    /// Play key of the title whose addons last answered with no streams; any other empty list was not asked for.
    no_streams: Option<String>,
    stream_picker: app::stream_picker::Picker,
    magnet: String,
    search: String,
    /// Recent submitted queries, newest first; persisted in settings as `search_history`.
    search_history: Vec<String>,
    /// The search palette is up.
    search_open: bool,
    suggestions: Option<app::suggestions::Suggestions>,
    /// Fetched images by URL, or `CARD_KEY` + URL for card-sized ones; a missing key has not been requested.
    posters: HashMap<String, Poster>,
    /// Frame being drawn, stamped on the posters it uses.
    poster_frame: u64,
    /// The last frame that drew a page rather than the player.
    page_frame: u64,
    /// Highest scale so far: card posters are sized for it, so zooming back in stays sharp.
    poster_ppp: f32,
    images: ImageCache,
    /// When to hand freed memory back to the system; see [`App::trim_soon`].
    trim_at: Option<Instant>,
    /// Limits concurrent poster decodes; a screenful arrives at once.
    poster_slots: Arc<tokio::sync::Semaphore>,
    /// Images being fetched, or fetched and waiting for one of `poster_slots`.
    poster_downloads: Arc<tokio::sync::Semaphore>,
    folder: String,
    /// Preferred audio / subtitle languages (mpv `alang` / `slang`), as edited; saved to the settings table only when valid.
    langs: [String; 2],
    /// Custom User-Agent as edited; saved and applied only when valid.
    user_agent: String,
    library: Vec<LibraryItem>,
    library_folders: Vec<String>,
    /// Titles saved with "Add to library", newest first.
    saved: Vec<SavedTitle>,
    /// Folders of saved titles; `lib_list` is the one shown in Library (`None` = all saved).
    lists: Vec<List>,
    lib_list: Option<i64>,
    /// Name typed for a new or renamed folder.
    list_name: String,
    folder_picker: app::folders::FolderPicker,
    /// Saved series with episodes released in the last `NEW_EPISODE_DAYS` days (watched ones are hidden when drawn).
    new_episodes: Vec<(MetaPreview, Vec<Video>)>,
    /// Saved series with episodes releasing within `CALENDAR_DAYS` days, for the Library calendar.
    upcoming: Vec<(MetaPreview, Vec<Video>)>,
    /// Bumped on each episode refresh; stale `Msg::NewEpisodes` replies are dropped.
    new_eps_gen: u64,
    /// "Notify about new episodes" setting, the keys already notified, the last check, and the in-app banner.
    notify_eps: bool,
    notified: Vec<String>,
    notify_check: Instant,
    notice: Option<String>,
    /// The resume points last taken out of Continue Watching (latest first), and until when (egui time) they can be put back.
    removed: Option<(Vec<Progress>, f64)>,
    /// Finished downloads, newest first.
    downloads: Vec<Download>,
    queue: download::Queue,
    /// What the user lined up to watch; `queue` is the downloads'.
    play_queue: PlayQueue,
    queue_files: QueueFiles,
    auto: AutoDownloads,
    lib_sort: LibSort,
    lib_kind: LibKind,
    /// Title filter of the Library tab.
    lib_query: String,
    local_query: String,
    video_path: String,
    library_section: app::library_page::LibrarySection,
    delete_list: Option<i64>,
    browse_origin: Option<Tab>,
    previous_pages: Vec<app::navigation::PreviousPage>,
    /// A new movie's details can arrive while the previous title is still visible.
    incoming_details: Option<Meta>,
    calendar_pending: usize,
    calendar_failed: bool,
    /// Saved titles picked for a bulk action; `None` while not selecting.
    lib_select: Option<Selection>,
    recent: Vec<Progress>,
    watched: Vec<Watched>,
    /// Keys (`<type>:<id>`) of movies and episodes marked watched.
    watched_keys: std::collections::HashSet<String>,
    /// Stremio data path to import from; empty = auto-detect.
    import_path: String,
    /// An import from Stremio is running.
    importing: bool,
    /// Pending installs and their optional pointer-triggered Store feedback.
    adding: HashMap<String, Option<motion::Transition>>,
    /// Stremio account sign-in form, and the signed-in email (set while a `stremio_auth` key is stored).
    login: (String, String),
    account: Option<String>,
    account_api: String,
    /// A sign-in or sync is running.
    account_busy: bool,
    auto_sync: AutoSync,
    /// Result of the last sync.
    account_note: Option<String>,
    /// Addon whose details are shown in the Addons tab.
    addon_details: Option<String>,
    /// Torrent download folder as edited (empty = in the data directory); saved when valid.
    torrent_dir: String,
    torrent_cache: u64,
    torrent_profile: Profile,
    /// Proxy type ("", "http", "socks5"), host:port, username, password as saved; applied at startup.
    proxy: [String; 4],
    /// (download, upload) in bytes/s; 0 is unlimited.
    torrent_limits: (u32, u32),
    torrent_seed: SeedLimit,
    torrent_listen: Listen,
    /// Settings > Torrents: the listen port as typed; empty is off.
    port_entry: String,
    /// Torrent row in the manager awaiting a delete confirmation.
    confirm_delete: Option<usize>,
    /// Downloaded file in Library awaiting a delete confirmation.
    confirm_delete_dl: Option<PathBuf>,
    /// Addon (transport URL) in Addons awaiting an uninstall confirmation.
    confirm_uninstall: Option<String>,
    /// A widget had keyboard focus last frame: egui drops focus on Escape before `ui` runs, so that Escape must not also go back.
    had_focus: bool,
    /// External player command, e.g. `vlc` or `mpv --fs`.
    external_player: String,
    /// Settings > Data: path typed for an import, and the last export/import result.
    data_import: String,
    data_msg: Option<String>,
    /// Settings > Diagnostics: where the last export went.
    diag_msg: Option<String>,
    /// mpv hardware decoding.
    hwdec: bool,
    /// Picture, shaders, buffering and audio options for the next video.
    tuning: Tuning,
    /// Settings > Player: the shader path being typed.
    shader_entry: String,
    /// Custom Home row order and hidden rows (row keys).
    home_order: Vec<String>,
    /// Addon priority per content type (movie, series): addon URLs, first = highest; a type without one follows the global order.
    addon_orders: HashMap<String, Vec<String>>,
    /// Type whose order the Addons tab edits; empty = the global order.
    addon_order_kind: String,
    home_hidden: Vec<String>,
    /// Titles the user gave Home rows, by row key.
    home_titles: HashMap<String, String>,
    /// The Home row being renamed in Settings.
    home_rename: Option<RowRename>,
    /// Every Home row as (key, default title) in display order, hidden ones included.
    home_all: Vec<(String, String)>,
    light: bool,
    /// Code of the UI's language; empty follows the system.
    language: String,
    /// The system's languages, preferred first.
    locales: Vec<String>,
    /// Addons a new profile starts with.
    bundled: &'static [Bundled],
    /// Index into `ACCENTS`.
    accent: usize,
    reduce_motion: bool,
    /// Play the next episode when one ends.
    autoplay_next: bool,
    auto_next_stream: bool,
    introdb: bool,
    /// Closing the window hides it to the tray instead of quitting.
    tray_on_close: bool,
    /// Pause playback while the window is minimized or hidden.
    pause_on_minimize: bool,
    /// Setting: the player opens in a window of its own.
    player_window: bool,
    /// The player is in the small window that stays on top.
    mini: bool,
    /// The player's own window, while open.
    window_out: Option<PlayerWindow>,
    /// Wakes the window that shows the player when mpv has something new.
    waker: Waker,
    /// eframe's GL context, which every window shares.
    gl: Option<Arc<glow::Context>>,
    show_discover: bool,
    show_library: bool,
    show_calendar: bool,
    tray: Option<Tray>,
    /// Window hidden to the tray.
    hidden: bool,
    /// Quit was picked in the tray: let the close through.
    quit: bool,
    ui_scale: f32,
    /// Playback speed every video starts at.
    default_speed: f64,
    /// Player volume (0-130) every video starts at; saved when the user changes it.
    volume: f64,
    /// Short and long seek, in seconds.
    seek_steps: [u32; 2],
    shortcuts: Shortcuts,
    /// The shortcut being changed in Settings.
    shortcut_edit: Option<ShortcutEdit>,
    /// Last error, shown in a dismissible red line until cleared.
    error: Option<String>,
    handover: Option<Handover>,
    /// A stream that failed, on a card over the page.
    failed: Option<Failed>,
    /// A multi-file torrent waiting for the user to pick files.
    file_pick: Option<FilePick>,
    /// Downloads to pick files for once no other picker is open.
    more_picks: std::collections::VecDeque<FilePick>,
    /// Torrents whose files are being listed for a download.
    listing: Vec<String>,
    /// Release page of a newer build and its download for this platform, shown until dismissed.
    update: Option<(String, Option<String>)>,
    /// A self-update is downloading and installing.
    installing: bool,
    /// Nav pill animation: tab it's heading to, start rect, target rect, start time.
    pill: Option<(egui::Id, egui::Rect, egui::Rect, f64)>,
    player: Option<Playing>,
    cast: Casting,
    last_poll: Instant,
    /// Survives autoplay-next (it rides `Autoplay::Next` and `Msg::Play`), cleared when the player is left.
    sleep: Option<Sleep>,
    /// Next episode id and its preloaded streams and subtitles (`None` while fetching or after a failure); cleared with the player.
    preload: Option<(String, Option<(Vec<Stream>, Subs)>)>,
    /// The sleep timer paused playback: `Some(false)` until mpv reports paused, then `Some(true)` until resumed.
    /// Autoplay must not fire while set (see `timer_pause_step`).
    timer_paused: Option<bool>,
    /// GL function loader of eframe's context, for libmpv's OpenGL renderer.
    gl_proc: Option<GlProc>,
    window: Geo,
    video: Option<VideoSurface>,
    media: Option<souvlaki::MediaControls>,
    /// Title, paused and duration (s) last published to the media controls.
    media_shown: Option<(String, bool, u64)>,
}

/// X11 takes the icon as raw pixels: at 512 px that is 1 MB, here and in the X server.
const WINDOW_ICON: &[u8] = if cfg!(target_os = "linux") { include_bytes!("../assets/icon-128.png") } else { include_bytes!("../assets/icon.png") };

/// `None` when nothing names a folder of this user. The shared temporary folder is no substitute: the database holds account
/// keys and the command of the external player, and anyone could have put one there.
fn data_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("STREMFLIX_RS_DATA") {
        return Some(d.into());
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| cfg!(windows).then(|| std::env::var_os("APPDATA").map(PathBuf::from)).flatten())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    Some(base.join("stremflix-rs"))
}

/// Password field for a child-safe PIN and its button; true when pressed (or Enter) with a PIN typed.
fn pin_row(g: &mut Group, note: &str, pin: &mut String, action: &str) -> bool {
    g.field((tr("Child-safe PIN"), note), |ui, l| {
        let width = ui.available_width() - small_button_width(ui, action) - ui.spacing().item_spacing.x;
        let r = password_field(ui, egui::TextEdit::singleline(pin).desired_width(width)).labelled_by(l);
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        (ui.add_enabled_ui(!pin.is_empty(), |ui| primary_button(ui, action)).inner.clicked() || enter) && !pin.is_empty()
    })
}

fn wayland() -> bool {
    cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// Episodes named in a new-episode notice; more are counted.
const NEW_EPISODES_SHOWN: usize = 8;

/// Show `e` in the UI and on stderr (headless runs, CI). Links are cut to their host, as in the log: a screenshot is shared as easily.
fn report(slot: &mut Option<String>, e: impl std::fmt::Display) {
    stremflix_rs::elog!("error: {e:#}");
    *slot = Some(stremflix_rs::diag::redact(&format!("{e:#}")));
}

/// A deep-linked title only knows its id until its meta arrives: take the name and artwork from `d`.
fn fill_deep_linked(sel: &mut MetaPreview, d: &Meta) {
    if sel.name == sel.id && (&sel.kind, &sel.id) == (&d.kind, &d.id) {
        sel.name = d.name.clone();
        (sel.poster, sel.background, sel.description) = (d.poster.clone(), d.background.clone(), d.description.clone());
    }
}

impl App {
    /// Without bundled addons, so tests start empty and stay off the network.
    #[cfg(test)]
    fn new(root: PathBuf, locales: Vec<String>) -> anyhow::Result<Self> {
        Self::open(root, locales, &[])
    }

    fn open(root: PathBuf, locales: Vec<String>, bundled: &'static [Bundled]) -> anyhow::Result<Self> {
        let profile = profile::active(&root);
        let mut app = Self::prepare_profile(root, profile, locales, bundled)?();
        app.activate_profile(app.db.begin_session().unwrap_or(false));
        Ok(app)
    }

    /// Read the database on a worker. Only the returned constructor creates thread-bound UI state.
    fn prepare_profile(root: PathBuf, profile: String, locales: Vec<String>, bundled: &'static [Bundled]) -> anyhow::Result<profiles::Prepared> {
        let data_dir = profile::dir(&root, &profile);
        let path = data_dir.join("stremflix-rs.db");
        let new_profile = !path.exists();
        let db = Db::open(&path)?;
        let language = settings::LANGUAGE.get(&db)?;
        // One for all profiles: it holds only what addon servers sent.
        let images = ImageCache::new(root.join("images"), stremflix_rs::image_cache::MAX_BYTES);
        let queue = download::Queue::load(&db, &data_dir)?;
        let search_history = settings::SEARCH_HISTORY.get(&db)?;
        let tab = TAB.get(&db)?;
        let startup_tab = STARTUP_TAB.get(&db)?;
        let (tx, rx) = channel();
        let ua = settings::USER_AGENT.get(&db)?;
        let sub_style = settings::SUB_STYLE.get(&db)?;
        let sub_font = settings::SUB_FONT.get(&db)?;
        let switches = settings::switches(&db)?;
        let watch_totals = app::watch_stats::Totals::load(&db)?;
        let quality = settings::QUALITY.get(&db)?;
        let discord_id = settings::DISCORD_ID.get(&db)?;
        let pins = settings::PINS.get(&db)?;
        let viewed_titles = settings::VIEWED_TITLES.get(&db)?;
        let series_keys = settings::SERIES_KEYS.all(&db)?.into_iter().collect();
        // Tasks mostly wait for the network; decoding and hashing run on blocking threads.
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(std::thread::available_parallelism().map_or(4, |n| n.get().min(4))).enable_all().build()?;
        let library = db.library_items()?;
        let library_folders = db.library_folders()?;
        let saved = db.saved_titles()?;
        let lists = db.lists()?;
        let notify_eps = settings::NOTIFY_EPS.get(&db)?;
        let notified = settings::NOTIFIED_EPS.get(&db)?;
        let downloads = db.downloads()?;
        let play_queue = settings::PLAY_QUEUE.get(&db)?;
        let auto = AutoDownloads::load(&db)?;
        let account = match settings::STREMIO_AUTH.get(&db)? {
            Some(_) => Some(Some(settings::STREMIO_EMAIL.get(&db)?).filter(|e| !e.is_empty()).unwrap_or_else(|| "a Stremio account".into())),
            None => None,
        };
        let torrent_dir = settings::TORRENT_DIR.get(&db)?;
        let torrent_cache = settings::TORRENT_CACHE.get(&db)?;
        let torrent_profile = settings::TORRENT_PROFILE.get(&db)?;
        let proxy = [settings::PROXY[0].get(&db)?, settings::PROXY[1].get(&db)?, settings::PROXY[2].get(&db)?, settings::PROXY[3].get(&db)?];
        let torrent_limits = (settings::TORRENT_DOWN_LIMIT.get(&db)?, settings::TORRENT_UP_LIMIT.get(&db)?);
        let torrent_seed = SeedLimit { ratio: settings::SEED_RATIO.get(&db)?, secs: settings::SEED_SECS.get(&db)? };
        let port_entry = Some(settings::TORRENT_PORT.get(&db)?).filter(|p| *p != 0).map(|p| p.to_string()).unwrap_or_default();
        let torrent_listen = Listen { port: settings::TORRENT_PORT.get(&db)?, forward: settings::TORRENT_FORWARD.get(&db)? };
        let external_player = settings::EXTERNAL_PLAYER.get(&db)?;
        let hwdec = settings::HWDEC.get(&db)?;
        let tuning = settings::tuning(&db)?;
        let home_order = settings::HOME_ORDER.get(&db)?;
        let addon_orders = ADDON_ORDER_KINDS.iter().map(|k| Ok((k.to_string(), settings::ADDON_ORDER.get_at(&db, k)?))).collect::<anyhow::Result<_>>()?;
        let home_hidden = settings::HOME_HIDDEN.get(&db)?;
        let home_titles = settings::HOME_TITLES.get(&db)?;
        let light = settings::THEME_LIGHT.get(&db)?;
        let reduce_motion = settings::REDUCE_MOTION.get(&db)?;
        let accent = accent_index(&settings::ACCENT.get(&db)?);
        let autoplay_next = settings::AUTOPLAY_NEXT.get(&db)?;
        let auto_next_stream = settings::AUTO_NEXT_STREAM.get(&db)?;
        let introdb = settings::INTRODB.get(&db)?;
        let tray_on_close = settings::TRAY_ON_CLOSE.get(&db)?;
        let pause_on_minimize = settings::PAUSE_ON_MINIMIZE.get(&db)?;
        let player_window = settings::PLAYER_WINDOW.get(&db)?;
        let show_discover = settings::SHOW_DISCOVER.get(&db)?;
        let show_library = settings::SHOW_LIBRARY.get(&db)?;
        let show_calendar = settings::SHOW_CALENDAR.get(&db)?;
        let volume = settings::VOLUME.get(&db)?;
        let ui_scale = settings::UI_SCALE.get(&db)?;
        let default_speed = settings::DEFAULT_SPEED.get(&db)?;
        let seek_steps = [settings::SEEK_STEP.get(&db)?, settings::SEEK_STEP_SHIFT.get(&db)?];
        let shortcuts = Shortcuts::load(&db)?;
        let folder = settings::LAST_FOLDER.get(&db)?;
        let langs = [settings::ALANG.get(&db)?, settings::SLANG.get(&db)?];
        let child_pin = settings::CHILD_PIN.get(&db)?;
        let mut error = match db.quick_check() {
            Ok(Some(e)) => Some(format!("database check failed: {e}")),
            Ok(None) => None,
            Err(e) => Some(format!("database check: {e:#}")),
        };
        if new_profile && let Err(e) = bundled::install(&db, bundled) {
            report(&mut error, format!("installing the bundled addons: {e:#}"));
        }
        // Unreadable lists stop a switch, but not a launch: Settings must stay reachable to leave a damaged profile.
        let addons = db.addons().unwrap_or_else(|e| { report(&mut error, format!("reading addons: {e:#}")); Vec::new() });
        let recent = db.recent_progress(RECENT_SHOWN).unwrap_or_else(|e| { report(&mut error, format!("reading progress: {e:#}")); Vec::new() });
        let watched = db.watched(WATCHED_SHOWN).unwrap_or_else(|e| { report(&mut error, format!("reading watched titles: {e:#}")); Vec::new() });
        Ok(Box::new(move || Self {
            sub_style,
            font_entry: sub_font.clone(),
            sub_font,
            switches,
            watch_totals,
            quality,
            unwatched_only: false,
            storage: Default::default(),
            discord_input: discord_id.clone(),
            discord_id,
            presence: Default::default(),
            pins,
            viewed_titles,
            series_keys,
            attendance: Attendance::default(),
            rt,
            addons,
            library,
            library_folders,
            saved,
            lists,
            lib_list: None,
            list_name: String::new(),
            folder_picker: Default::default(),
            new_episodes: Vec::new(),
            upcoming: Vec::new(),
            new_eps_gen: 0,
            notify_eps,
            notified,
            notify_check: Instant::now(),
            notice: None,
            removed: None,
            downloads,
            queue,
            play_queue,
            queue_files: QueueFiles::default(),
            auto,
            lib_sort: LibSort::Added,
            lib_kind: LibKind::All,
            lib_query: String::new(),
            local_query: String::new(),
            video_path: String::new(),
            library_section: Default::default(),
            delete_list: None,
            browse_origin: None,
            previous_pages: Vec::new(),
            incoming_details: None,
            calendar_pending: 0,
            calendar_failed: false,
            lib_select: None,
            recent,
            watched,
            watched_keys: Default::default(),
            import_path: String::new(),
            importing: false,
            adding: Default::default(),
            login: Default::default(),
            account,
            account_api: account_api(),
            account_busy: false,
            auto_sync: AutoSync::default(),
            account_note: None,
            addon_details: None,
            torrent_dir,
            torrent_cache,
            torrent_profile,
            proxy,
            torrent_limits,
            torrent_seed,
            port_entry,
            torrent_listen,
            confirm_delete: None,
            confirm_delete_dl: None,
            confirm_uninstall: None,
            had_focus: false,
            data_import: String::new(),
            data_msg: None,
            diag_msg: None,
            external_player,
            hwdec,
            tuning,
            shader_entry: String::new(),
            home_order,
            addon_orders,
            addon_order_kind: String::new(),
            home_hidden,
            home_titles,
            home_rename: None,
            home_all: Vec::new(),
            language,
            locales,
            bundled,
            light,
            reduce_motion,
            accent,
            autoplay_next,
            auto_next_stream,
            introdb,
            tray_on_close,
            pause_on_minimize,
            player_window,
            mini: false,
            window_out: None,
            waker: Waker::default(),
            gl: None,
            show_discover,
            show_library,
            show_calendar,
            tray: None,
            hidden: false,
            quit: false,
            volume,
            ui_scale,
            default_speed,
            seek_steps,
            shortcuts,
            shortcut_edit: None,
            error,
            handover: None,
            failed: None,
            file_pick: None,
            more_picks: Default::default(),
            listing: vec![],
            update: None,
            installing: false,
            folder,
            langs,
            user_agent: ua,
            child_pin,
            pin_entry: String::new(),
            profile_next: profile.clone(),
            profile_new: String::new(),
            transition: None,
            desktop: channel().1,
            profile,
            root,
            db,
            data_dir,
            client: AddonClient::new(),
            torrent: Default::default(),
            tx,
            rx,
            tab,
            startup_tab,
            addon_url: String::new(),
            addon_updates: Vec::new(),
            checking_updates: false,
            configuring: None,
            store: Default::default(),
            rows: Vec::new(),
            search_page: None,
            discover: Discover::default(),
            selected: None,
            episodes: Vec::new(),
            season: None,
            episode: None,
            pending: None,
            nav: 0,
            opening: None,
            details: None,
            details_want: None,
            scroll_top: false,
            settings_section: app::settings_page::Section::Appearance,
            show_streams: false,
            choosing: false,
            no_streams: None,
            stream_picker: Default::default(),
            magnet: String::new(),
            search: String::new(),
            search_history,
            search_open: false,
            suggestions: None,
            posters: HashMap::new(),
            poster_frame: 0,
            page_frame: 0,
            poster_ppp: 0.0,
            images,
            trim_at: None,
            poster_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            poster_downloads: Arc::new(tokio::sync::Semaphore::new(16)),
            player: None,
            cast: Casting::default(),
            pill: None,
            last_poll: Instant::now(),
            sleep: None,
            preload: None,
            timer_paused: None,
            gl_proc: None,
            window: Geo::default(),
            video: None,
            media: None,
            media_shown: None,
        }.loaded()))
    }

    fn loaded(mut self) -> Self {
        self.startup_tab = self.startup_tab.filter(|tab| self.main_tab_visible(*tab));
        self.tab = self.startup_tab.unwrap_or(self.tab);
        self.child_filter();
        self.reload_watched_keys();
        self
    }

    fn activate_profile(&mut self, crashed: bool) {
        use stremflix_rs::addon;
        stremflix_rs::i18n::set(&self.language, &self.locales);
        addon::set_user_agent(&addon::valid_user_agent(&self.user_agent).unwrap_or_default());
        let [kind, addr, user, pass] = &self.proxy;
        addon::set_proxy(addon::proxy_url(kind, addr, user, pass).unwrap_or_else(|e| {
            report(&mut self.error, format!("proxy setting ignored: {e}"));
            None
        }));
        if crashed {
            self.notice = Some(tr("Stremflix did not exit cleanly last time. Playback progress is saved every second.").into());
        }
    }

    fn start_profile(&mut self, ctx: &egui::Context) {
        apply_theme(ctx, self.light, ACCENTS[self.accent].1);
        motion::set_reduced(ctx, self.reduce_motion);
        self.build_rows(ctx);
        self.fetch_recent_posters(ctx);
        self.sync_account(ctx, false);
    }

    fn spawn<F: Future<Output = anyhow::Result<Msg>> + Send + 'static>(&self, ctx: &egui::Context, f: F) {
        self.spawn_or(ctx, Msg::Error, f);
    }

    /// Like `spawn`, with a message of its own for a failure.
    fn spawn_or<F: Future<Output = anyhow::Result<Msg>> + Send + 'static>(&self, ctx: &egui::Context, failed: impl FnOnce(String) -> Msg + Send + 'static, f: F) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        self.rt.spawn(async move {
            let _ = tx.send(f.await.unwrap_or_else(|e| failed(format!("{e:#}"))));
            wake_main(&ctx);
        });
    }

    /// A child-safe profile: no Addons tab, no settings but the unlock, no adult addons, no new addons.
    fn locked(&self) -> bool {
        !self.child_pin.is_empty()
    }

    fn child_filter(&mut self) {
        if self.locked() {
            // An addon whose stored row predates the flag stays hidden until its manifest is fetched again (`Msg::Rated`).
            let Ok(unrated) = self.db.unrated_addons() else { return self.addons.clear() };
            self.addons.retain(|(u, m)| !m.behavior_hints.adult && !unrated.contains(u));
        }
        self.limit_links();
    }

    /// Addons may only link to public hosts, unless one of them is on this computer or network itself.
    fn limit_links(&self) {
        let local = |u: &str| stremflix_rs::addon::safe_http_url(u).is_some_and(|u| stremflix_rs::public_net::is_local_url(&u));
        self.client.set_public_only(!self.addons.iter().any(|(u, _)| local(u)));
    }

    fn handle(&mut self, ctx: &egui::Context, msg: Msg) {
        match msg {
            Msg::PosterAction(m, action) => self.poster_action(ctx, m, action),
            Msg::Storage(usage) => self.storage = app::storage::Storage::Ready(usage),
            Msg::Error(e) => report(&mut self.error, e),
            Msg::NextFailed(key, e) => {
                if self.awaits(&key) {
                    report(&mut self.error, e);
                    self.end_handover();
                    self.release_unused();
                    self.show_main_for_player(ctx);
                }
            }
            // A resume still plays its saved stream, only without the next episode to autoplay.
            Msg::NoEpisodes(id, why, nav) => {
                if nav != self.nav {
                    return;
                }
                let play = self.pending.take_if(|(p, _)| *p == id).and_then(|(_, p)| if let OnEpisodes::Resume(p) = p { Some((self.resume_source(&p)?, p)) } else { None });
                match play {
                    Some((source, p)) => {
                        self.opening = None;
                        self.play(ctx, p.key, p.title, source, vec![]);
                    }
                    None => self.handle(ctx, Msg::OpenFailed(nav, why)),
                }
            }
            // Only while still locked: nothing can have been removed since the fetch began.
            Msg::Rated(found) if self.locked() => {
                for (u, m) in &found {
                    if let Err(e) = self.db.add_addon(u, m) {
                        report(&mut self.error, format!("saving addon: {e:#}"));
                    }
                }
                self.reload_addons();
                self.build_rows(ctx);
            }
            Msg::Rated(_) => {}
            Msg::InstallFailed(url, e) => {
                self.adding.remove(&url);
                report(&mut self.error, e);
            }
            Msg::ImportFailed(e) => {
                self.importing = false;
                report(&mut self.error, e);
            }
            Msg::Installed(url, ..) if self.locked() => {
                self.adding.remove(&url);
                report(&mut self.error, tr("this profile is child-safe: unlock it in Settings to add addons"));
            }
            Msg::Installed(url, m, replaces) => {
                let feedback = self.adding.remove(&url).flatten();
                // Keep the addon's priority: an update stays in place, a reconfigured one takes the old URL's place, a new one goes last.
                let is_slot = |u: &String| *u == url || replaces.as_ref() == Some(u);
                let slot = self.addons.iter().position(|(u, _)| is_slot(u)).unwrap_or(self.addons.len());
                let mut urls: Vec<_> = self.addons.iter().filter(|(u, _)| !is_slot(u)).map(|(u, _)| u.clone()).collect();
                urls.insert(slot, url.clone());
                if let Err(e) = self.db.install_addon(&url, &m, replaces.as_deref(), &urls) {
                    report(&mut self.error, format!("saving addon: {e:#}"));
                    return;
                }
                if let Some(feedback) = feedback {
                    feedback.start(ctx);
                }
                self.addon_updates.retain(|(u, _)| !is_slot(u));
                self.addons.retain(|(u, _)| !is_slot(u));
                if replaces.is_some() {
                    self.configuring = None;
                }
                // An install from Store keeps whatever is typed in the URL box.
                if self.addon_url.trim() == url {
                    self.addon_url.clear();
                }
                self.addons.insert(slot, (url, m));
                self.limit_links();
                self.build_rows(ctx);
                self.fetch_recent_posters(ctx);
            }
            Msg::IntroDb(key, skips) => {
                if let Some(p) = self.player.as_mut().filter(|p| p.key == key) {
                    p.db_skips = Some(skips);
                }
            }
            Msg::UpdateCheck(res) => {
                self.checking_updates = false;
                self.addon_updates = res;
            }
            Msg::Search(query, src, res) => {
                // A search beneath a title can still receive results.
                let Some(page) = self.search_results_mut(&query) else { return };
                let Some(row) = page.rows.iter_mut().find(|r| r.src == src && r.page.items.is_none()) else { return };
                row.page.first(res.unwrap_or_else(|e| {
                    page.failed.push(e);
                    Vec::new()
                }));
                if page.failed.len() == page.rows.len() {
                    let message = format!("search failed: {}", page.failed.join("; "));
                    report(&mut self.error, message);
                }
            }
            Msg::Row(src, res) => {
                let Some(row) = self.rows.iter_mut().find(|r| r.src == src) else { return };
                // A failure stays on its row (with a Retry), not in the page-wide error banner.
                let (items, error) = match res {
                    Ok(items) => (items, None),
                    Err(e) => (Vec::new(), Some(e)),
                };
                row.page.first(items);
                row.error = error;
                self.home_titles_changed();
            }
            Msg::More(src, skip, res) => {
                let Some(row) = self.rows.iter_mut().find(|r| r.src == src) else { return };
                match row.page.on_page(skip, res) {
                    Some(Ok(())) => self.home_titles_changed(),
                    Some(Err(e)) => report(&mut self.error, format!("loading more of {}: {e:#}", row.title)),
                    None => {}
                }
            }
            Msg::AddonCatalog(generation, index, res) => self.store.receive(generation, index, res),
            Msg::Discover(src, res) => {
                // Ignore replies for a selection the user has since changed.
                if self.discover.src.as_ref() == Some(&src) {
                    // A failure stays on the page (with a Retry), like a Home row's.
                    let (items, error) = match res {
                        Ok(items) => (items, None),
                        Err(e) => (Vec::new(), Some(e)),
                    };
                    self.discover.page.first(items);
                    self.discover.error = error;
                }
            }
            Msg::DiscoverMore(src, skip, res) => {
                // Ignore replies for a selection the user has since changed.
                if self.discover.src.as_ref() == Some(&src)
                    && let Some(Err(e)) = self.discover.page.on_page(skip, res)
                {
                    report(&mut self.error, format!("loading more of the catalog: {e:#}"));
                }
            }
            Msg::MovieFile(nav, meta, p, available) => {
                if nav != self.nav {
                    return;
                }
                if available {
                    self.play(ctx, p.key, p.title, p.source, vec![]);
                } else {
                    self.enter_title();
                    self.play_movie_stream(ctx, meta);
                }
            }
            Msg::Streams(meta, episode, streams, subs, autoplay, nav) => {
                // Stale reply for a title the user has since left.
                if nav != self.nav {
                    self.drop_page_handover();
                    return;
                }
                self.opening = None;
                if episode.is_none() {
                    self.remember_title_before(&meta);
                    if let Some(details) = self.incoming_details.take().filter(|d| d.kind == meta.kind && d.id == meta.id) {
                        self.set_details(details);
                    }
                    self.episodes.clear();
                    self.scroll_top = true;
                }
                let mut streams = streams;
                prefer_quality(&mut streams, &self.quality);
                let (src, group, sleep) = match &autoplay {
                    Autoplay::Off => (None, None, None),
                    Autoplay::Only => (only_source(&streams), None, None),
                    Autoplay::Top(binge) => (binge.as_ref().and_then(|g| binge_source(&streams, g)).or_else(|| streams.iter().find_map(Stream::source)), binge.as_deref(), None),
                    Autoplay::Next(binge, sleep) => (next_source(&streams, binge.as_deref()), binge.as_deref(), *sleep),
                };
                self.stream_picker = Default::default();
                let none = streams.is_empty();
                (self.selected, self.episode) = (Some((meta, streams, subs.clone())), episode);
                self.no_streams = self.play_key().map(|(k, _)| k).filter(|_| none);
                // Details may have arrived first; a deep-linked title only knew its id.
                if let (Some((sel, ..)), Some(d)) = (self.selected.as_mut(), &self.details) {
                    fill_deep_linked(sel, d);
                }
                if self.switches.viewed && self.episode.is_none() && let Some((m, ..)) = &self.selected {
                    self.remember_view(&m.clone());
                }
                // `Only` autoplays when there's no choice to make; otherwise show the stream picker.
                if autoplay == Autoplay::Off {
                    // An episode opened by a link: its streams are below the banner.
                    // A movie opens at the top.
                    self.show_streams |= self.episode.is_some();
                } else {
                    match (src, self.play_key()) {
                        (Some(source), Some((key, title))) => {
                            let origin = self.origin(&key, &source, group);
                            let nav = Some(self.begin_nav());
                            self.start_play(ctx, Request { key, title, source, subs, sleep, origin, nav, attempt: Attempt::default() });
                        }
                        _ => {
                            // The pop-up asks; under it, an episode's page is at its streams.
                            self.show_streams |= self.episode.is_some();
                            self.choosing = true;
                            self.end_page_handover();
                        }
                    }
                }
            }
            Msg::PlayFailed(r, e) => self.play_failed(ctx, r, e),
            Msg::OtherStreams(r, e, found) => self.other_streams(ctx, r, e, found),
            Msg::NextStreams(o, streams, subs, binge, sleep) => self.play_next_from(ctx, *o, streams, subs, binge, sleep),
            Msg::QueuedStreams(q) => self.play_queued_from(ctx, *q),
            Msg::OpenFailed(nav, e) => {
                self.end_lookup(nav);
                if nav == self.nav {
                    self.opening = None;
                    self.choosing = false;
                    report(&mut self.error, e);
                    self.drop_page_handover();
                }
            }
            Msg::QueueFiles(missing) => self.queue_files.found(missing),
            // A failure stays `None`, so it isn't retried and play_next fetches as before.
            Msg::Preloaded(id, found) => {
                if let (Some((want, slot)), Some(found)) = (&mut self.preload, found)
                    && *want == id
                {
                    *slot = Some(found);
                }
            }
            Msg::Episodes(mut meta, mut m, nav) => {
                if nav != self.nav {
                    return;
                }
                self.opening = None;
                fill_deep_linked(&mut meta, &m); // before the rename below, which the name guard depends on
                let mut videos = std::mem::take(&mut m.videos);
                // A Continue Watching entry only knows the episode title.
                let meta = MetaPreview { name: m.name.clone(), poster: meta.poster.or(m.poster.clone()), ..meta };
                // Some addons answer with another id. Its facts are not about the title that was asked for.
                if (&m.kind, &m.id) == (&meta.kind, &meta.id) {
                    self.backfill_saved_facts(&m);
                }
                self.remember_title_before(&meta);
                self.set_details(m);
                sort_episodes(&mut videos);
                self.remember_view(&meta);
                self.apply_imported_watched(&meta, &videos);
                self.auto_episodes(&meta, &videos);
                (self.episodes, self.episode) = (videos, None);
                self.selected = Some((meta.clone(), Vec::new(), Vec::new()));
                self.season = self.next_up().and_then(|(v, _)| v.season);
                self.scroll_top = true;
                let Some((_, show)) = self.pending.take().filter(|(id, _)| *id == meta.id) else { return };
                match show {
                    OnEpisodes::Mark(on) => {
                        let keys: Vec<_> = self.episodes.iter().map(|v| key::item(&meta.kind, &v.id)).collect();
                        self.set_watched_many(&keys, on);
                    }
                    OnEpisodes::Pick(id) => {
                        let Some(v) = self.episodes.iter().find(|v| v.id == id).cloned() else { return };
                        self.season = v.season;
                        self.open_streams(ctx, meta, Some(v), Autoplay::Off);
                    }
                    OnEpisodes::Resume(p) => self.play_series(ctx, Some(p), Start::Top),
                    OnEpisodes::Next(start) => self.play_series(ctx, None, start),
                }
            }
            Msg::Tray(tray::Action::Toggle) => self.show_window(ctx, self.hidden),
            Msg::Tray(tray::Action::PlayPause) => {
                if let Some(Err(e)) = self.player.as_mut().map(|p| p.command(self.cast.session.as_ref(), &["cycle", "pause"])) {
                    report(&mut self.error, e);
                }
            }
            Msg::Tray(tray::Action::Quit) => {
                self.quit = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Msg::Link(s) => {
                let link = stremflix_rs::addon::parse_deep_link(&s);
                if s.is_empty() {
                    self.show_window(ctx, true);
                } else if link.is_none() && !is_open_input(&s) {
                    report(&mut self.error, format!("unsupported link: {}", sanitize_text(&s, 200)));
                } else {
                    self.show_window(ctx, true);
                    self.leave_player(ctx);
                    match link {
                        Some(link) => self.open_link(ctx, link),
                        None if is_torrent_source(&s) => self.play_torrent(ctx, &s),
                        None => {
                            let name = std::path::Path::new(&s).file_stem().map_or("Video".into(), |n| n.to_string_lossy().into_owned());
                            self.play(ctx, key::file(&s), name, s, vec![]);
                        }
                    }
                }
            }
            Msg::NewEpisodes(epoch, meta, videos) => {
                if epoch == self.new_eps_gen {
                    self.calendar_pending -= 1;
                    let series_key = key::item("series", &meta.id);
                    let saved_series = self.saved.iter().any(|t| t.key == series_key);
                    let Some(mut videos) = videos else {
                        self.calendar_failed |= saved_series;
                        return;
                    };
                    sort_episodes(&mut videos);
                    self.apply_imported_watched(&meta, &videos);
                    self.auto_episodes(&meta, &videos);
                    self.upcoming.retain(|(m, _)| m.id != meta.id);
                    if saved_series {
                        let (videos, ahead) = episode_windows(videos, unix_days());
                        if !ahead.is_empty() {
                            self.upcoming.push((meta.clone(), ahead));
                        }
                        // Also with no recent episode: seeds the series' marker so its next one notifies.
                        let saved_ids: Vec<&str> = self.saved.iter().filter_map(|t| key::id_of(&t.key, "series")).collect();
                        prune_unsaved(&mut self.notified, &saved_ids);
                        let fresh = fresh_episodes(&mut self.notified, &meta.id, &videos);
                        if let Err(e) = settings::NOTIFIED_EPS.set(&self.db, &self.notified) {
                            report(&mut self.error, format!("saving notified episodes: {e:#}"));
                        }
                        if self.notify_eps {
                            let labels: Vec<String> = fresh.into_iter()
                                .filter(|v| !self.watched_keys.contains(&key::item(&meta.kind, &v.id)))
                                .map(|v| format!("S{}E{}", v.season.unwrap_or(0), v.episode.unwrap_or(0)))
                                .collect();
                            if !labels.is_empty() {
                                let more = labels.len().saturating_sub(NEW_EPISODES_SHOWN);
                                let mut episodes = labels[..labels.len() - more].join(", ");
                                if more > 0 {
                                    episodes.push_str(&format!(" +{more}"));
                                }
                                let body = trf!("New: {episodes}", episodes);
                                self.notice = Some(format!("{}: {}", meta.name, body));
                                os_notify(meta.name.clone(), body);
                            }
                        }
                        upsert_by_id(&mut self.new_episodes, meta, videos);
                    }
                }
            }
            Msg::Details(m) => {
                if self.details_want.as_ref().is_some_and(|(kind, id)| *kind == m.kind && *id == m.id) {
                    if let Some((sel, ..)) = self.selected.as_mut() {
                        let missing = sel.name == sel.id;
                        fill_deep_linked(sel, &m);
                        if self.switches.viewed && missing && sel.name != sel.id {
                            let title = sel.clone();
                            self.remember_view(&title);
                        }
                    }
                    self.backfill_saved_facts(&m);
                    if self.selected.as_ref().is_some_and(|(sel, ..)| sel.kind != m.kind || sel.id != m.id) {
                        self.incoming_details = Some(m);
                    } else {
                        self.set_details(m);
                    }
                } else {
                    self.finish_saved_details(m);
                }
            }
            Msg::RecentPoster(key, url) => {
                if let Err(e) = self.db.set_progress_poster(&key, &url) {
                    report(&mut self.error, format!("saving poster: {e:#}"));
                }
                for p in self.recent.iter_mut().filter(|p| p.key == key) {
                    p.poster = Some(url.clone());
                }
            }
            // Dropped if signed out (or into another account) while it ran.
            Msg::Synced(key, res, asked) => {
                if self.account().is_some_and(|a| a.auth_key == key) {
                    self.synced(ctx, res, asked);
                }
            }
            // An import that was running when the profile was locked.
            Msg::Imported(_) if self.locked() => self.importing = false,
            Msg::Imported(imp) => {
                self.importing = false;
                if let Err(e) = imp.save(&self.db) {
                    report(&mut self.error, format!("saving import: {e:#}"));
                    return;
                }
                self.reload_addons();
                self.saved = self.db.saved_titles().unwrap_or_default();
                self.reload_history();
                self.build_rows(ctx);
                self.fetch_recent_posters(ctx);
            }
            Msg::SignedIn(email, key) => {
                self.account_busy = false;
                let key = match key {
                    Ok(k) => k,
                    Err(e) => return report(&mut self.error, e),
                };
                let saved = self.db.transaction(|| {
                    self.db.start_account()?;
                    settings::STREMIO_AUTH.set(&self.db, &Some(key))?;
                    settings::STREMIO_EMAIL.set(&self.db, &email)
                });
                match saved {
                    Ok(()) => {
                        self.account = Some(email);
                        self.login = Default::default();
                        self.sync_account(ctx, true);
                    }
                    Err(e) => report(&mut self.error, format!("saving sign-in: {e:#}")),
                }
            }
            Msg::Update(url) => self.update = url,
            Msg::UpdateInstalled(res) => {
                self.installing = false;
                match res {
                    Ok(()) => {
                        self.update = None;
                        self.notice = Some(tr("Update installed. Restart Stremflix-rs to use it.").into());
                    }
                    Err(e) => self.error = Some(trf!("Update failed: {e}", e)),
                }
            }
            Msg::SubSearch(key, found) => {
                if let Some(p) = self.player.as_mut().filter(|p| p.key == key) {
                    p.search.busy = false;
                    p.search.results = found;
                }
            }
            Msg::SubSaved(res) => {
                if let Some(p) = &mut self.player {
                    p.search.status = match res {
                        Ok(path) => trf!("Saved {path}", path = path.display()),
                        Err(e) => trf!("Save failed: {e}", e),
                    };
                }
            }
            Msg::Frame(res) => {
                if let Some(p) = &mut self.player {
                    p.panel.copying = false;
                    if res.is_ok() {
                        p.flash = Some((tr("Frame copied").into(), ctx.input(|i| i.time) + 2.0));
                    }
                }
                match res {
                    Ok(image) => ctx.copy_image(image),
                    Err(e) => report(&mut self.error, format!("copying the frame: {e}")),
                }
            }
            Msg::Media(e) => self.media_event(ctx, e),
            Msg::Tv(d) => self.cast.found(d),
            Msg::TvSearched => self.cast.searching = false,
            Msg::Api(call, reply) => self.api_call(ctx, call, reply),
            Msg::AutoDownload(a) => self.auto_answer(ctx, *a),
            Msg::Download(e) => {
                let step = self.queue.on_event(&self.db, e);
                self.apply_downloads(ctx, step);
            }
            Msg::Scanned(dir, rescan, res) => {
                if rescan && !self.library_folders.contains(&dir.to_string_lossy().into_owned()) {
                    return;
                }
                let saved = res.map_err(anyhow::Error::msg).and_then(|scan| {
                    self.db.add_library_folder(&dir, &scan)?;
                    settings::LAST_FOLDER.set(&self.db, &dir.to_string_lossy().into_owned())?;
                    Ok(scan.skipped.into_values().next())
                });
                match saved {
                    Ok(warning) => {
                        self.reload_library();
                        if let Some(e) = warning {
                            report(&mut self.error, e);
                        }
                    }
                    Err(e) => report(&mut self.error, e),
                }
            }
            Msg::Poster(key, ppp, image) => {
                // Sized for a scale we have since passed (zoom, new monitor): drop it, keep drawing the old texture, and let the next draw ask again.
                if key.starts_with(CARD_KEY) && ppp != self.poster_ppp.max(1.0) {
                    if let Some(p) = self.posters.get_mut(&key).filter(|p| p.asked != self.poster_ppp.max(1.0)) {
                        p.loading = false;
                    }
                    return;
                }
                // A failed resize keeps the old texture, which is still a fine picture.
                let (old, old_bytes, arrived) = self.posters.remove(&key).map_or((None, 0, None), |p| (p.tex, p.bytes, p.arrived));
                let failed = image.is_none() && old.is_none();
                // The kept texture still occupies memory, so it still counts against the budget.
                let bytes = image.as_ref().map_or(old_bytes, |i| i.pixels().len() * 4);
                let tex = image.map(|i| ctx.load_texture(&key, i, egui::TextureOptions::LINEAR)).or(old);
                // A sharper copy of a picture already on screen doesn't fade in again.
                let arrived = arrived.or_else(|| tex.is_some().then(|| ctx.input(|i| i.time)));
                self.posters.insert(key, Poster { tex, failed, bytes, loading: false, asked: ppp, used: Cell::new(self.poster_frame), arrived });
                // Cheap check first: building the list clones every key, and a screenful of replies arrives at once.
                if self.posters.len() > POSTER_CACHE || self.posters.values().map(|p| p.bytes).sum::<usize>() > POSTER_BYTES {
                    self.evict_posters(self.poster_frame, POSTER_CACHE, POSTER_BYTES);
                }
                self.trim_soon();
            }
            Msg::PickFile(r, files) => {
                let wanted = self.wanted(&r);
                if wanted && r.nav.is_some() {
                    self.opening = None;
                }
                if wanted && r.nav.is_none() {
                    self.end_handover();
                    self.show_main_for_player(ctx);
                } else {
                    self.end_page_handover();
                }
                if wanted {
                    let pick = FilePick::new(download_of(&r.key, r.title.clone(), r.origin.as_ref().map(|o| &o.meta)), r.source.clone(), files, Some(r));
                    // A download's picker comes back once this one is done.
                    self.more_picks.extend(self.file_pick.replace(pick).filter(|p| !p.plays()));
                } else {
                    self.release_unused();
                }
            }
            Msg::PickDownloads(d, source, files, hint) => {
                self.listing.retain(|s| *s != source);
                if files.is_empty() {
                    self.download(ctx, d, source, vec![], hint);
                } else {
                    self.more_picks.push_back(FilePick::new(d, source, files, None));
                }
            }
            Msg::Play(r, url, torrent) => {
                if !self.wanted(&r) {
                    self.drop_page_handover();
                    // A torrent resolved after the user moved on, or left running by a failed stream: keep only what is playing.
                    if torrent.is_some() || !r.attempt.failed.is_empty() {
                        self.release_unused();
                    }
                    return;
                }
                // Usually loaded since the title was opened; else off the UI thread now.
                if !player::mpv_loaded() {
                    return self.spawn(ctx, async move {
                        // A failure is remembered, and reported by the launch.
                        let _ = tokio::task::spawn_blocking(player::load_mpv).await;
                        Ok(Msg::Play(r, url, torrent))
                    });
                }
                // A card about another stream would cover this one, and could replace it.
                self.failed = None;
                let asked = r.nav.is_some() && r.sleep.is_none();
                if r.nav.is_some() {
                    self.opening = None;
                }
                let Request { key, title, source, subs, sleep, origin, attempt, .. } = r;
                // Something other than the episode the player went on to.
                if self.handover.take().is_none_or(|h| h.key != key) {
                    self.end_handover();
                }
                self.end_playback();
                if self.attendance.asking {
                    self.attendance.reset();
                }
                self.sleep = sleep;
                self.release_torrents(torrent);
                let prev = self.db.progress(&key).ok().flatten();
                let start = start_at(attempt.reached, prev.as_ref(), self.switches.rewind_resume);
                // Poster of the opened title (the series, for an episode), else the one saved earlier for this key.
                let poster = origin.as_ref().and_then(|o| o.meta.poster.clone()).or(prev.and_then(|p| p.poster));
                let wake = self.waker.callback(ctx);
                let Some(gl_proc) = self.gl_proc.clone() else {
                    report(&mut self.error, "no OpenGL context for the player");
                    self.end_handover();
                    return;
                };
                let streams = origin.as_ref().map_or(&[][..], Origin::streams);
                let skips = streams.first().map(|s| s.hints.skip.clone()).unwrap_or_default();
                let lang = |s: &Setting<String>| s.get(&self.db).unwrap_or_default();
                let subs_off = settings::subs_off(&self.db).unwrap_or(true);
                let smart_subs = settings::SUB_SMART.get(&self.db).unwrap_or_default();
                let headers = request_headers(streams, &source, &url);
                let demuxer = own_stream(streams, &source, &url).and_then(|s| s.hints.demuxer);
                if let Some(o) = &origin {
                    self.remember_episode_stream(o);
                    self.auto.changed = true;
                }
                let (alang, slang) = (lang(&settings::ALANG), lang(&settings::SLANG));
                let delays = settings::DELAYS.get_at(&self.db, &key).unwrap_or_default();
                let choices = PlaybackChoices::load(&self.db, self.switches.remember_series, origin.as_ref());
                let launch = player::Launch { title: &title, start, subtitles: &subs, langs: [&alang, &slang], subs_off: choices.subs_off(subs_off), smart_subs, headers: &headers, demuxer, hwdec: self.hwdec, speed: choices.speed(self.default_speed), volume: self.volume, sub_style: self.sub_style, sub_font: &self.sub_font, delays, tuning: &self.tuning };
                let remote = player::RemoteSubs::new(self.client.clone(), self.rt.handle().clone(), self.waker.callback(ctx).into());
                match Player::launch(&url, &launch, remote, gl_proc, wake) {
                    Ok(player) => {
                        // It goes to the TV once it is open: no sound from here until then.
                        if self.cast.session.is_some()
                            && let Err(e) = player.command(&["set", "pause", "yes"])
                        {
                            report(&mut self.error, e);
                        }
                        let wake = self.waker.callback(ctx);
                        let _rt = self.rt.enter();
                        let thumbs = if torrent.is_some() {
                            self.torrent.get().and_then(|e| e.preview_source(&url)).map(|src| player::Thumbs::from_bytes(src, wake))
                        } else {
                            (!stremflix_rs::addon::is_youtube(&url)).then(|| player::Thumbs::new(&url, &headers, demuxer, wake))
                        };
                        let from_queue = self.play_queue.contains(&key);
                        let next = origin.as_ref().and_then(|o| self.next_progress(&o.meta, &o.episodes, &key, poster.clone()));
                        let flash = (!attempt.failed.is_empty()).then(|| (tr("Playing another stream").into(), ctx.input(|i| i.time) + 4.0));
                        let p = Playing { watch_clock: Default::default(), player, choices, delays, panel: PanelState::default(), auto_skipped: attempt.skipped.clone(), next, origin, key, title, source, url, headers, torrent, on_tv: false, tv_paused: false, tv_note: None, pos: start, dur: attempt.duration, attempt, poster, osd_until: ctx.input(|i| i.time) + CONTROLS_SECONDS, control_focus: None, menu: None, scrub: None, undo_seek: None, thumbs, thumb: None, thumb_missing: false, fast: false, hold: None, hold_key: HeldKey::default(), after_hold: false, flash, wheel: 0.0, volume: self.volume, next_dismissed: false, aspect: 0, fill: false, ab: [None; 2], repeat: false, zoom: 0, search: SubSearch::default(), skips, db_skips: None, skip_done: None, stats: false, net: Default::default(), net_next: 0.0, awake: None, from_queue, ended: false, hidden_vid: None, auto_pause: AutoPause::Off };
                        self.player = Some(p);
                        // The user asked for it, so its window, if already open, comes to the front.
                        if let Some(w) = self.window_out.as_ref().filter(|_| asked) {
                            // Hidden if the player was closed in this very frame.
                            ctx.send_viewport_cmd_to(w.view.id(), egui::ViewportCommand::Visible(true));
                            ctx.send_viewport_cmd_to(w.view.id(), egui::ViewportCommand::Focus);
                        }
                        self.shed_posters();
                        // Force a fresh render so the previous video's last frame never flashes.
                        if let Some(v) = &mut self.video {
                            v.invalidate();
                        }
                    }
                    Err(e) => {
                        report(&mut self.error, e);
                        self.show_main_for_player(ctx);
                        self.end_handover();
                        self.release_torrents(None);
                    }
                }
                ctx.request_repaint();
            }
        }
    }

    /// Whether nothing the user did since makes `r` obsolete.
    fn wanted(&self, r: &Request) -> bool {
        match r.nav {
            Some(nav) => nav == self.nav,
            None => self.awaits(&r.key),
        }
    }

    /// The player goes on to the episode `key` while the user browses.
    fn awaits(&self, key: &str) -> bool {
        self.handover.as_ref().is_some_and(|h| !h.on_page && h.key == key)
    }

    fn apply_imported_watched(&mut self, series: &MetaPreview, videos: &[Video]) {
        match stremio_import::apply_watched(&self.db, &series.kind, &series.id, videos) {
            Ok(marked) if marked.is_empty() => {}
            Ok(_) => self.reload_watched_keys(),
            Err(e) => report(&mut self.error, format!("saving watched episodes: {e:#}")),
        }
        self.merge_watched(series, videos);
    }

    /// Re-read Continue Watching, Watch It Again and the watched marks after any of them changed.
    fn reload_history(&mut self) {
        self.recent = self.db.recent_progress(RECENT_SHOWN).unwrap_or_default();
        self.watched = self.db.watched(WATCHED_SHOWN).unwrap_or_default();
        self.reload_watched_keys();
    }

    /// Re-read installed addons, hiding what a child-safe profile must not see.
    fn reload_addons(&mut self) {
        self.addons = self.db.addons().unwrap_or_default();
        self.child_filter();
    }

    fn save_progress(&mut self) {
        // Trailers never enter Continue Watching or the watched list.
        if let Some(p) = self.player.as_mut().filter(|p| !p.key.starts_with(TRAILER)) {
            if let Err(e) = p.watch_clock.save(&self.db, &mut self.watch_totals, &p.key) {
                report(&mut self.error, format!("saving watch statistics: {e:#}"));
            }
            let prog = Progress { key: p.key.clone(), title: p.title.clone(), source: p.source.clone(), position: p.pos, duration: p.dur, poster: p.poster.clone() };
            let next = p.next.clone();
            self.record_progress(prog, next);
        }
    }

    /// The next episode has no stream until the viewer starts it.
    fn next_progress(&self, m: &MetaPreview, episodes: &[Video], current: &str, poster: Option<String>) -> Option<(String, Progress)> {
        let next = next_episode_matching(episodes, key::id_of(current, "series")?, |v| {
            !self.watched_keys.contains(&key::item(&m.kind, &v.id))
        })?;
        let (key, title) = title_key(m, Some(next));
        Some((m.id.clone(), Progress { key, title, source: String::new(), position: 0.0, duration: 0.0, poster }))
    }

    /// Past 90% the title counts as watched and loses its resume point; before that its position is saved.
    fn record_progress(&mut self, p: Progress, next: Option<(String, Progress)>) {
        if watched_at(p.position, p.duration) {
            // Also for a rewatch of a watched title, so its resume point leaves Continue Watching.
            if !self.watched_keys.contains(&p.key) || self.db.progress(&p.key).is_ok_and(|r| r.is_some()) {
                if let Some((series, next)) = next.filter(|(_, n)| !self.watched_keys.contains(&n.key)) {
                    match self.db.finish_episode(&p.key, &next, &series) {
                        Ok(()) => {
                            self.reload_history();
                            self.merge_open_series();
                        }
                        Err(e) => report(&mut self.error, format!("saving next episode: {e:#}")),
                    }
                } else {
                    self.set_watched(&p.key, true);
                }
                // A queued episode or detached player can finish while a different page is open.
                if let Some(o) = self.playing_episode().filter(|o| o.key().0 == p.key) {
                    let (meta, videos) = (o.meta.clone(), o.episodes.clone());
                    self.remember_episodes(&meta, &videos);
                }
            }
            self.watched_here(&p.key);
        } else if p.position > 0.0 {
            if let Err(e) = self.db.save_progress(&p) {
                report(&mut self.error, format!("saving progress: {e:#}"));
            }
            self.reload_history();
        }
    }

    /// One title the user finished or marked. A season or an account's marks come through other ways: see [`App::watched_here`].
    fn set_watched(&mut self, key: &str, on: bool) {
        self.set_watched_many(&[key.to_string()], on);
        self.watched_here(key);
    }

    fn set_watched_many(&mut self, keys: &[String], on: bool) {
        if on {
            keys.iter().for_each(|k| self.remember_movie(k));
        }
        match self.db.set_watched_many(keys, on) {
            Ok(()) => {
                self.reload_history();
                self.merge_open_series();
            }
            Err(e) => report(&mut self.error, format!("saving watched state: {e:#}")),
        }
    }

    /// Shows and focuses the main window, or hides it to the tray.
    fn show_window(&mut self, ctx: &egui::Context, show: bool) {
        self.hidden = !show;
        if !show {
            self.shed_posters();
        }
        // shortcut: Wayland can't hide a window (winit ignores Visible), so it minimizes there instead.
        // To the main window by name: the mini player's own pass calls this too.
        let send = |cmd| ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, cmd);
        if !show && wayland() {
            return send(egui::ViewportCommand::Minimized(true));
        }
        send(egui::ViewportCommand::Visible(show));
        if show {
            send(egui::ViewportCommand::Minimized(false));
            send(egui::ViewportCommand::Focus);
        }
    }

    /// Answer a local API request (API.md). Search replies from a task once every catalog answered.
    fn api_call(&mut self, ctx: &egui::Context, call: api::Call, reply: Sender<api::Reply>) {
        let r = match call {
            api::Call::Continue => Ok(serde_json::Value::from_iter(self.recent.iter().map(|p| {
                let (kind, id) = key::split(&p.key).unwrap_or_default();
                serde_json::json!({ "type": kind, "id": id, "title": p.title, "poster": p.poster, "position": p.position, "duration": p.duration })
            }))),
            api::Call::Search(q) => {
                let srcs: Vec<_> = self.search_catalogs().into_iter().map(|(_, src)| src).collect();
                if srcs.is_empty() {
                    Err((400, tr("no installed addon supports search").into()))
                } else {
                    let client = self.client.clone();
                    self.rt.spawn(async move {
                        let tasks: Vec<_> = srcs
                            .into_iter()
                            .map(|(u, k, c)| {
                                let (client, q) = (client.clone(), q.clone());
                                tokio::spawn(async move { client.search(&u, &k, &c, &q).await })
                            })
                            .collect();
                        // Addon order, first of each title; failed catalogs are skipped like the search page's.
                        let (mut seen, mut out) = (std::collections::HashSet::new(), Vec::new());
                        for t in tasks {
                            if let Ok(Ok(items)) = t.await {
                                out.extend(items.into_iter().filter(|m| seen.insert((m.kind.clone(), m.id.clone()))));
                            }
                        }
                        let _ = reply.send(serde_json::to_value(out).map_err(|e| (503, e.to_string())));
                    });
                    return;
                }
            }
            api::Call::Play { kind, id, name } => {
                let key = key::item(&kind, &id);
                let title = self.recent.iter().find(|p| p.key == key).map(|p| p.title.clone());
                // Torrents and files only resume: a path or magnet from the API alone is never opened.
                // By the joined key: a type like `file:C` makes one of a file too.
                if title.is_none() && key::addon_item(&key).is_none() {
                    Err((404, "not in Continue Watching".into()))
                } else {
                    self.attendance.reset();
                    self.show_window(ctx, true);
                    self.leave_player(ctx);
                    // Saved progress keeps this name until the addon's meta renames it.
                    let name = title.or(name).unwrap_or_else(|| id.clone());
                    self.quick_play(ctx, MetaPreview { id, kind, name, ..Default::default() });
                    Ok(serde_json::json!({ "ok": true }))
                }
            }
        };
        let _ = reply.send(r);
    }

    /// Look up posters for Continue Watching entries saved without one (older history).
    /// Torrent/file keys never match an addon type, so they are skipped.
    fn fetch_recent_posters(&self, ctx: &egui::Context) {
        for p in self.recent.iter().filter(|p| p.poster.is_none()) {
            let Some((kind, id)) = key::addon_item(&p.key) else { continue };
            let addons = self.addons_for("meta", kind, id);
            if addons.is_empty() {
                continue;
            }
            let (client, tx, ctx) = (self.client.clone(), self.tx.clone(), ctx.clone());
            let (key, kind, id) = (p.key.clone(), kind.to_owned(), id.to_owned());
            // Not `spawn`: a missing poster is not worth an error.
            self.rt.spawn(async move {
                if let Ok(Meta { poster: Some(poster), .. }) = client.first_meta(&addons, &kind, &id, |m| m.poster.is_some()).await {
                    let _ = tx.send(Msg::RecentPoster(key, poster));
                    wake_main(&ctx);
                }
            });
        }
    }

}

impl App {
    /// Runs before each `ui`, and alone while the window is hidden, so messages, tray clicks and playback keep going.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if ctx.input(|i| i.viewport().close_requested()) && self.tray_on_close && !self.quit && self.tray.as_ref().is_some_and(Tray::is_up) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.show_window(ctx, false);
        }
        if self.advance_profile(ctx) {
            // The switch can still fail: until it commits, playback goes on and its window stays open.
            if let Some(profiles::Transition::Loading(_)) = self.transition {
                self.poll_player(ctx);
                self.show_player_window(ctx);
            }
            return;
        }
        let mut news = false;
        while let Ok(msg) = self.desktop.try_recv().or_else(|_| self.rx.try_recv()) {
            self.handle(ctx, msg);
            news = true;
        }
        // Also while hidden to the tray: `logic` runs on this wake-up.
        if self.notify_check.elapsed() >= NOTIFY_EVERY {
            self.notify_check = Instant::now();
            self.auto.recheck = true;
            self.fetch_new_episodes(ctx);
        }
        // Wake for the next check; with a player (or sleep timer) running, the 500 ms tick below is sooner.
        ctx.request_repaint_after(NOTIFY_EVERY.saturating_sub(self.notify_check.elapsed()));
        if let Some(at) = self.trim_at {
            match at.checked_duration_since(Instant::now()) {
                Some(left) => ctx.request_repaint_after(left),
                None => {
                    self.trim_at = None;
                    self.rt.spawn_blocking(memory::trim);
                }
            }
        }
        self.poll_player(ctx);
        self.presence.update(&self.rt, self.switches.discord, &self.discord_id, self.player.as_ref().map(|p| p.player.state.paused));
        if self.player.is_some() && self.video.is_none() && let Some(gl) = &self.gl {
            match VideoSurface::new(gl, frame) {
                Ok(v) => self.video = Some(v),
                Err(e) => {
                    report(&mut self.error, e);
                    self.gl = None; // no retry
                }
            }
        }
        self.show_player_window(ctx);
        // Subtitles found, TVs, errors: the player's window shows them too, and paused it draws nothing by itself.
        if let Some(w) = self.window_out.as_ref().filter(|_| news) {
            ctx.request_repaint_of(w.view.id());
        }
        self.auto_sync(ctx);
        self.auto_downloads(ctx);
        self.publish_media();
        let out = self.window_out.as_ref().map(|w| w.view.id());
        // Hidden, `ui` doesn't run and mpv's frames aren't rendered, which stalls its core: play audio only meanwhile.
        // A minimized Wayland window is no different from one minimized by hand, so it keeps its video.
        if let Some(p) = &mut self.player
            && (self.hidden && !wayland() && out.is_none()) != p.hidden_vid.is_some()
        {
            let v = p.hidden_vid.take().unwrap_or_else(|| {
                p.hidden_vid = Some(p.player.state.tracks.iter().find(|t| t.kind == "video" && t.selected).map_or("auto".into(), |t| t.id.to_string()));
                "no".into()
            });
            if let Err(e) = p.player.command(&["set", "vid", &v]) {
                report(&mut self.error, e);
            }
        }
        let away = match out {
            Some(id) => ctx.input(|i| i.raw.viewports.get(&id).and_then(|v| v.minimized)) == Some(true),
            None => self.hidden || ctx.input(|i| i.viewport().minimized) == Some(true),
        };
        if let Some(p) = &mut self.player {
            let (pause, auto) = pause_step(self.pause_on_minimize && self.cast.session.is_none(), away, p.player.state.paused, p.auto_pause);
            p.auto_pause = auto;
            if let Some(pause) = pause
                && let Err(e) = p.command(self.cast.session.as_ref(), &["set", "pause", if pause { "yes" } else { "no" }])
            {
                report(&mut self.error, e);
            }
        }
        if self.player.is_some() || self.sleep.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if self.transition.is_some() {
            let margin = egui::Margin { left: page_margin(ui.available_width()), top: HEADER_H as i8 + 24, ..Default::default() };
            egui::Frame::central_panel(ui.style()).inner_margin(margin).show(ui, |ui| loading(ui, tr("Loading…")));
            return;
        }
        self.poster_frame = ctx.cumulative_frame_nr();
        // Not in `logic`: alone, while the window is hidden, it sees the last frame's input again and again.
        if ctx.input(has_input) {
            self.attendance.seen();
        }
        self.scale_shortcuts(&ctx);
        let current_zoom = ctx.zoom_factor();
        let zoom = fitting_scale(self.ui_scale, ctx.content_rect().size() * current_zoom);
        ctx.set_zoom_factor(zoom);
        // Refetch posters for the new scale in half steps, not on every resize.
        let want_ppp = ((ctx.pixels_per_point() / current_zoom * zoom).max(1.0) * 2.0).ceil() / 2.0;
        if want_ppp > self.poster_ppp {
            self.poster_ppp = want_ppp;
        }
        ctx.input(|i| self.window.track(i.viewport(), current_zoom));
        // A dropped .torrent or media file, or a magnet pasted with no text field focused, plays at once.
        // Window systems deliver dropped files only, not dropped text, so magnets come in by paste.
        let (dropped, pasted) = ctx.input(|i| {
            let file = i.raw.dropped_files.iter().filter_map(|f| f.path().to_str().map(String::from)).find(|p| is_torrent_file(p) || is_media(p.as_ref()));
            (file, i.events.iter().find_map(|e| if let egui::Event::Paste(t) = e { Some(t.trim().to_string()) } else { None }))
        });
        let pasted = pasted.filter(|t| parse_magnet_hash(t).is_some() && ctx.memory(|m| m.focused().is_none()));
        match dropped.or(pasted) {
            Some(t) if is_torrent_source(&t) => self.play_torrent(&ctx, &t),
            // A media file opens like one given on the command line.
            Some(t) => self.handle(&ctx, Msg::Link(t)),
            None => {}
        }
        if self.player.is_some() && !self.detached(&ctx) {
            // The player has its own keys; don't carry a stale focus into the first page shown after it.
            self.had_focus = false;
            self.ui_player(ui);
            Self::skip_source_dialog(&ctx);
            // Errors from the player's own controls (an external player that won't start) show while it plays.
            self.ui_toasts(&ctx, true);
            return;
        }
        self.page_frame = self.poster_frame;
        // A player in its own window still draws into it.
        if self.player.is_none() && let (Some(v), Some(gl)) = (&mut self.video, &self.gl) {
            v.release(gl);
        }

        // Not a key repeat: holding Escape to leave the player must not also close the page under it. An open dropdown takes Escape for itself.
        let esc = |e: &egui::Event| matches!(e, egui::Event::Key { key: egui::Key::Escape, pressed: true, repeat: false, .. });
        let back = ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra1) || (!self.had_focus && i.events.iter().any(esc)));
        if back && !self.search_open && self.failed.is_none() && self.file_pick.is_none() && !self.source_dialog_open() && !egui::Popup::is_any_open(&ctx) {
            self.go_back();
        }
        // The search page lives on Home; any other tab (also set by links) closes it.
        if self.tab != Tab::Home {
            self.search_page = None;
        }
        self.leave_hidden_tab();
        let full = ui.max_rect();
        // A page with a banner runs it under the floating header; the others start below it.
        let banner = self.tab == Tab::Home && (self.search_page.is_none() || self.selected.is_some()) && self.featured().is_some();
        egui::Frame::central_panel(ui.style()).inner_margin(0).show(ui, |ui| {
            ui.set_min_size(ui.available_size());
            self.ui_file_pick(&ctx);
            // No shrinking: a page of narrow rows would pull the scroll bar in from the window edge.
            // Own offset per tab and for the detail and search pages, so one page's scroll never carries into another.
            let margin = page_margin(full.width());
            let kind = (self.tab == Tab::Discover).then_some(self.discover.kind.as_str());
            let folder = (self.library_section == app::library_page::LibrarySection::Saved).then_some(self.lib_list);
            let library = (self.tab == Tab::Library).then_some((self.library_section, folder));
            let page = egui::ScrollArea::vertical().id_salt((self.tab.name(), kind, library, self.tab == Tab::Home && self.selected.is_some(), self.search_page.is_some(), self.previous_pages.len())).auto_shrink(false).show(ui, |ui| {
                egui::Frame::NONE.inner_margin(egui::Margin { left: margin, right: margin, top: 0, bottom: 32 }).show(ui, |ui| {
                    if !banner {
                        ui.add_space(HEADER_H + 8.0);
                    }
                    match self.tab {
                        Tab::Home => self.ui_home(ui),
                        Tab::Discover => self.ui_discover(ui),
                        Tab::Addons => self.ui_addons(ui),
                        Tab::Library => self.ui_library(ui),
                        Tab::Settings => self.ui_settings(ui),
                    }
                });
            });
            // After the page, so the header paints over it and takes the clicks.
            self.ui_header(ui, full, page.state.clamped_offset().y, banner);
        });
        if self.switches.cinema && self.player.is_some() {
            ui.painter().rect_filled(full, 0, Color32::from_black_alpha(155));
        }
        self.ui_toasts(&ctx, false);
        self.ui_search_palette(&ctx);
        self.ui_source_dialog(&ctx);
        self.ui_failed(&ctx);
        self.had_focus = ctx.memory(|m| m.focused().is_some());
    }

    fn on_exit(&mut self) {
        if let Some(profiles::Transition::Closing(worker, crashed)) = self.transition.take() {
            let _ = worker.join();
            // Its notice was not shown yet: keep the marker for the next launch.
            if !crashed {
                let _ = self.db.end_session();
            }
            return;
        }
        self.finish_profile()(&self.rt, &self.db);
    }
}

/// Smallest size of the main window and the player's own.
const MIN_WINDOW: [f32; 2] = [560.0, 420.0];

/// The icon of every window.
fn app_icon() -> Arc<egui::IconData> {
    static ICON: std::sync::LazyLock<Arc<egui::IconData>> = std::sync::LazyLock::new(|| Arc::new(eframe::icon_data::from_png_bytes(WINDOW_ICON).expect("bundled icon is a valid PNG")));
    ICON.clone()
}

fn main() -> eframe::Result {
    memory::init();
    // A launch without an argument just focuses the open window.
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let arg = match parse_cli(&args) {
        Cli::Open(a) => a,
        Cli::Help => {
            println!("{USAGE}");
            return Ok(());
        }
        Cli::Bad(e) => {
            eprintln!("error: {e}\n{USAGE}");
            std::process::exit(2);
        }
    };
    let Some(dir) = data_dir() else {
        eprintln!("error: no folder for the app's data: set HOME or STREMFLIX_RS_DATA");
        std::process::exit(2);
    };
    if instance::forward(&dir, arg.as_deref().unwrap_or("")) {
        return Ok(());
    }
    stremflix_rs::diag::init(&dir);
    let mut app = App::open(dir.clone(), sys_locale::get_locales().collect(), bundled::ADDONS).expect("failed to initialise app data");
    std::thread::spawn({
        let dir = dir.clone();
        move || player::trust::prepare(&dir)
    });
    let (desktop, events) = channel();
    app.desktop = events;
    let services = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("desktop services");
    let ctx_cell: Arc<std::sync::OnceLock<egui::Context>> = Default::default();
    let sink = {
        let (tx, cell) = (desktop.clone(), ctx_cell.clone());
        move |link: String| {
            let _ = tx.send(Msg::Link(link));
            if let Some(c) = cell.get() {
                wake_main(c);
            }
        }
    };
    if let Some(a) = arg {
        sink(a);
    }
    if let Err(e) = instance::listen(&dir, sink.clone()) {
        stremflix_rs::elog!("error: links from later launches won't reach this window: {e}");
    }
    let api_addr = std::env::var("STREMFLIX_RS_API").unwrap_or_else(|_| api::DEFAULT_ADDR.into());
    if api_addr != "off" {
        let (tx, cell) = (desktop.clone(), ctx_cell.clone());
        let on_call = move |call| {
            let (reply, got) = channel();
            let _ = tx.send(Msg::Api(call, reply));
            if let Some(c) = cell.get() {
                wake_main(c);
            }
            got.recv_timeout(api::WAIT).unwrap_or_else(|_| Err((503, "the app did not answer".into())))
        };
        match api::serve(&api_addr, on_call) {
            Ok(a) => stremflix_rs::elog!("local API on http://{a}/api/"),
            Err(e) => stremflix_rs::elog!("error: local API on {api_addr} is off: {e}"),
        }
    }
    #[cfg(windows)]
    std::thread::spawn(instance::register_scheme);
    app.window = WINDOW.get(&app.db).unwrap_or_default();
    let mut vp = egui::ViewportBuilder::default().with_inner_size(app.window.size).with_min_inner_size(MIN_WINDOW).with_maximized(app.window.maximized);
    if let Some(p) = app.window.pos {
        vp = vp.with_position(p);
    }
    let opts = eframe::NativeOptions {
        viewport: vp
            .with_title("Stremflix-rs")
            .with_icon(app_icon()),
        ..Default::default()
    };
    let services = &services;
    let creator: eframe::AppCreator = Box::new(move |cc| {
        install_fonts(&cc.egui_ctx);
        // The fitted scale can differ from the preference changed by the zoom keys.
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        #[cfg(windows)]
        app::pointer_input::use_system_double_click_time(&cc.egui_ctx);
        app.gl_proc = cc.get_proc_address.clone();
        app.gl = cc.gl.clone();
        app.media = media_controls(cc, desktop.clone());
        app.start_profile(&cc.egui_ctx);
        let (client, tx, ctx) = (app.client.clone(), desktop.clone(), cc.egui_ctx.clone());
        // A failed check (offline, rate limit) only logs: it shouldn't show as an error.
        services.spawn(async move {
            stremflix_rs::update::cleanup();
            let found = stremflix_rs::update::check(&client).await.unwrap_or_else(|e| {
                stremflix_rs::elog!("update check: {e:#}");
                None
            });
            let _ = tx.send(Msg::Update(found));
            wake_main(&ctx);
        });
        let (tx, ctx) = (desktop.clone(), cc.egui_ctx.clone());
        let images = app.images.clone();
        app.rt.spawn_blocking(move || images.prune());
        app.tray = tray::spawn(services, include_bytes!("../assets/icon.png"), move |a| {
            let _ = tx.send(Msg::Tray(a));
            wake_main(&ctx);
        });
        // SIGTERM (logout, shutdown) and Ctrl+C quit like the tray's Quit, so the session ends cleanly and the window is saved.
        #[cfg(unix)]
        {
            let (tx, ctx) = (desktop.clone(), cc.egui_ctx.clone());
            services.spawn(async move {
                use tokio::signal::unix::{SignalKind, signal};
                let (Ok(mut term), Ok(mut int)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt())) else { return };
                let mut next = async || tokio::select! { _ = term.recv() => {}, _ = int.recv() => {} };
                next().await;
                let _ = tx.send(Msg::Tray(tray::Action::Quit));
                wake_main(&ctx);
                // A second signal means the UI did not get to it.
                next().await;
                std::process::exit(1);
            });
        }
        let _ = ctx_cell.set(cc.egui_ctx.clone());
        Ok(Box::new(Shell::new(app)))
    });
    #[cfg(not(target_os = "macos"))]
    return eframe::run_native("Stremflix-rs", opts, creator);
    // macOS sends links as Apple events, not arguments; the hook must exist before the loop runs.
    #[cfg(target_os = "macos")]
    {
        let event_loop = winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event().build()?;
        mac_links::install(Box::new(sink));
        let mut winit_app = eframe::create_native("Stremflix-rs", opts, creator, &event_loop);
        event_loop.run_app(&mut winit_app)?;
        // run_native exits the process here; don't wait on the runtime and torrent threads.
        std::process::exit(0)
    }
}

/// Adds `application:openURLs:` to winit's app delegate (winit 0.30 installs its own and exposes no URL events).
#[cfg(target_os = "macos")]
mod mac_links {
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{msg_send, sel};
    use std::ffi::{CStr, c_char};
    use std::sync::OnceLock;

    static SINK: OnceLock<Box<dyn Fn(String) + Send + Sync>> = OnceLock::new();

    type OpenUrls = extern "C-unwind" fn(&AnyObject, Sel, &AnyObject, &AnyObject);

    extern "C-unwind" fn open_urls(_this: &AnyObject, _cmd: Sel, _app: &AnyObject, urls: &AnyObject) {
        let Some(sink) = SINK.get() else { return };
        // SAFETY: AppKit passes an NSArray<NSURL>; nil replies read as 0 / null.
        unsafe {
            let n: usize = msg_send![urls, count];
            for i in 0..n {
                let url: *mut AnyObject = msg_send![urls, objectAtIndex: i];
                let s: *mut AnyObject = msg_send![url, absoluteString];
                let p: *const c_char = msg_send![s, UTF8String];
                if !p.is_null() {
                    sink(CStr::from_ptr(p).to_string_lossy().into_owned());
                }
            }
        }
    }

    /// Call after the event loop is built (winit registers its delegate class then) and before it runs.
    pub fn install(sink: Box<dyn Fn(String) + Send + Sync>) {
        let _ = SINK.set(sink);
        let Some(cls) = AnyClass::get(c"WinitApplicationDelegate") else {
            return stremflix_rs::elog!("error: stremio:// links unavailable: winit's app delegate not found");
        };
        // SAFETY: the signature matches the "v@:@@" encoding of -application:openURLs:.
        let added = unsafe {
            let imp = std::mem::transmute::<OpenUrls, Imp>(open_urls);
            objc2::ffi::class_addMethod(std::ptr::from_ref(cls).cast_mut(), sel!(application:openURLs:), imp, c"v@:@@".as_ptr())
        };
        if !added.as_bool() {
            return stremflix_rs::elog!("error: stremio:// links unavailable: delegate already has application:openURLs:");
        }
        // AppKit can cache which selectors a delegate answers when it is set: set it again so the new one counts.
        // SAFETY: plain messages to the shared NSApplication on the main thread.
        unsafe {
            let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
            let delegate: *mut AnyObject = msg_send![app, delegate];
            let () = msg_send![app, setDelegate: std::ptr::null_mut::<AnyObject>()];
            let () = msg_send![app, setDelegate: delegate];
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use stremflix_rs::play_queue::{Place, QueueItem, What};

    #[test]
    fn sizes_read_like_addon_labels() {
        assert_eq!((fmt_size(734_003_200), fmt_size(2_345_000_000)), ("734 MB".to_string(), "2.35 GB".to_string()));
    }

    #[test]
    fn tab_name_round_trip() {
        for t in [Tab::Home, Tab::Discover, Tab::Addons, Tab::Library, Tab::Settings] {
            assert!(Tab::from_name(t.name()) == Some(t));
        }
        let (_d, app) = test_app();
        assert!(TAB.get(&app.db).unwrap() == Tab::Home);
        app.db.set_setting(TAB.key, "bogus").unwrap();
        assert!(TAB.get(&app.db).unwrap() == Tab::Home);
    }

    #[test]
    fn startup_tab_overrides_last_tab_until_reset() {
        let (dir, app) = test_app();
        TAB.set(&app.db, &Tab::Settings).unwrap();
        drop(app);
        let reopen = || App::new(dir.path().into(), vec![]).unwrap();
        let mut app = reopen();
        assert!(app.tab == Tab::Settings);
        for choice in [Some(Tab::Library), Some(Tab::Discover), Some(Tab::Home), None] {
            STARTUP_TAB.set(&app.db, &choice).unwrap();
            drop(app);
            app = reopen();
            assert!(app.tab == choice.unwrap_or(Tab::Settings));
        }
    }

    #[test]
    fn hiding_the_startup_tab_resets_it_even_after_showing_it_again() {
        let (dir, app) = test_app();
        STARTUP_TAB.set(&app.db, &Some(Tab::Library)).unwrap();
        TAB.set(&app.db, &Tab::Discover).unwrap();
        drop(app);
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        assert!(app.tab == Tab::Library);
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        click_on(&mut app, &ctx, App::ui_settings, "Show Library");
        assert!(!app.show_library && app.startup_tab.is_none());
        click_on(&mut app, &ctx, App::ui_settings, "Show Library");
        drop(app);
        let reopened = App::new(dir.path().into(), vec![]).unwrap();
        assert!(reopened.show_library && reopened.tab == Tab::Discover);
    }

    #[test]
    fn startup_tab_ignores_hidden_and_non_navigation_pages() {
        let (dir, app) = test_app();
        TAB.set(&app.db, &Tab::Discover).unwrap();
        settings::SHOW_LIBRARY.set(&app.db, &false).unwrap();
        for tab in [Tab::Library, Tab::Settings, Tab::Addons] {
            STARTUP_TAB.set(&app.db, &Some(tab)).unwrap();
            let reopened = App::new(dir.path().into(), vec![]).unwrap();
            assert!(reopened.tab == Tab::Discover);
            assert!(reopened.startup_tab.is_none());
        }
    }

    #[test]
    fn health_error_classifies_by_type() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let (refused, t) = rt.block_on(async {
            let c = reqwest::Client::new();
            // A listener that never answers makes the deadline fire, not a refusal.
            let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/", silent.local_addr().unwrap());
            (c.get("http://127.0.0.1:1/").send().await.unwrap_err(), c.get(url).timeout(std::time::Duration::from_millis(50)).send().await.unwrap_err())
        });
        // Port 1 on localhost refuses at once: a transport error that is not a timeout.
        assert_eq!(health_error(&anyhow::Error::new(refused)).split(':').next(), Some("Unreachable"));
        assert!(health_error(&anyhow::anyhow!("HTTP 404 Not Found")).starts_with("Error: HTTP 404"));
        assert!(t.is_timeout());
        assert_eq!(health_error(&anyhow::Error::new(t).context("GET x")), "Timed out");
    }

    pub(crate) fn test_app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(dir.path().into(), vec![]).unwrap();
        (dir, app)
    }

    fn request(key: &str, source: &str, nav: u64) -> Request {
        Request { key: key.into(), title: key.into(), source: source.into(), subs: vec![], sleep: None, origin: None, nav: Some(nav), attempt: Attempt::default() }
    }

    /// One frame of the header and search palette with `events` as input.
    fn header_frame(app: &mut App, ctx: &egui::Context, events: Vec<egui::Event>) {
        let input = egui::RawInput { events, screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            let full = ui.max_rect();
            app.ui_header(ui, full, 0.0, true);
            app.ui_search_palette(ui.ctx());
        });
        out.textures_delta.clear();
    }

    pub(super) fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }
    }

    #[test]
    fn slash_opens_an_empty_search_palette_and_escape_closes_it() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        app.search = "old query".into();
        header_frame(&mut app, &ctx, vec![key(egui::Key::Slash)]);
        assert!(app.search_open);
        assert!(app.search.is_empty(), "opens empty so recent searches show");
        header_frame(&mut app, &ctx, vec![]);
        header_frame(&mut app, &ctx, vec![key(egui::Key::Escape)]);
        assert!(!app.search_open);
    }

    #[test]
    fn suggestions_refresh_when_a_home_row_replaces_the_same_number_of_titles() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let src = (String::new(), "movie".to_string(), "popular".to_string());
        app.rows.push(Row { title: "Popular".into(), src: src.clone(), page: Paged::default(), error: None });
        let row = |name: &str| Msg::Row(src.clone(), Ok(vec![MetaPreview {
            id: name.into(), kind: "movie".into(), name: name.into(), ..Default::default()
        }]));
        app.handle(&ctx, row("Night One"));
        header_frame(&mut app, &ctx, vec![key(egui::Key::Slash)]);
        header_frame(&mut app, &ctx, vec![]);
        header_frame(&mut app, &ctx, vec![egui::Event::Text("night".into())]);
        app.handle(&ctx, row("Night Two"));
        header_frame(&mut app, &ctx, vec![]);
        header_frame(&mut app, &ctx, vec![key(egui::Key::ArrowDown)]);
        header_frame(&mut app, &ctx, vec![key(egui::Key::Enter)]);
        assert_eq!(app.loading(), Some("Night Two"));
    }

    #[test]
    fn suggestions_follow_edits_and_open_only_on_selection() {
        let (_dir, mut app) = test_app();
        app.tab = Tab::Discover;
        let ctx = egui::Context::default();
        let mut page = Paged::default();
        page.first(vec![MetaPreview { id: "a".into(), kind: "movie".into(), name: "Night Train".into(), ..Default::default() }]);
        app.rows.push(Row { title: "Local".into(), src: Default::default(), page, error: None });
        header_frame(&mut app, &ctx, vec![key(egui::Key::Slash)]);
        header_frame(&mut app, &ctx, vec![]);
        header_frame(&mut app, &ctx, vec![egui::Event::Text("ni".into())]);
        header_frame(&mut app, &ctx, vec![key(egui::Key::ArrowDown)]);
        header_frame(&mut app, &ctx, vec![egui::Event::Text("gh".into())]);
        assert!(app.search_history.is_empty() && app.search_page.is_none());
        header_frame(&mut app, &ctx, vec![key(egui::Key::ArrowDown)]);
        header_frame(&mut app, &ctx, vec![key(egui::Key::Enter)]);
        assert!(!app.search_open && app.suggestions.is_none() && app.search_page.is_none());
        assert_eq!(app.search_history, ["Night Train"]);
        assert_eq!(app.loading(), Some("Night Train"));
        assert!(app.tab == Tab::Home);
        app.go_back();
        assert!(app.tab == Tab::Discover);
    }

    #[test]
    fn a_changed_search_key_replaces_the_old_one() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        app.shortcuts.change(&app.db, &[(Action::SearchAlt, Some(Chord::new(egui::Key::J, egui::Modifiers::NONE)))]).unwrap();
        header_frame(&mut app, &ctx, vec![key(egui::Key::Slash)]);
        assert!(!app.search_open);
        header_frame(&mut app, &ctx, vec![key(egui::Key::J)]);
        assert!(app.search_open);
    }

    #[test]
    fn enter_in_the_search_palette_runs_only_a_real_query() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        header_frame(&mut app, &ctx, vec![key(egui::Key::Slash)]);
        header_frame(&mut app, &ctx, vec![]); // the field takes focus
        header_frame(&mut app, &ctx, vec![key(egui::Key::Enter)]);
        assert!(app.search_open, "blank query: nothing to run, palette stays");
        header_frame(&mut app, &ctx, vec![egui::Event::Text("pattern".into())]);
        header_frame(&mut app, &ctx, vec![key(egui::Key::Enter)]);
        assert!(!app.search_open);
        assert_eq!(app.search_history.first().map(String::as_str), Some("pattern"));
    }

    #[test]
    fn locked_profile_leaves_the_addons_page() {
        let (_dir, mut app) = test_app();
        app.tab = Tab::Addons;
        app.leave_hidden_tab();
        assert!(app.tab == Tab::Addons, "unlocked: stays");
        app.child_pin = "1234".into();
        app.leave_hidden_tab();
        assert!(app.tab == Tab::Home);
    }

    /// Labels of every accessible node drawn by `page`.
    fn labels(app: &mut App, page: impl Fn(&mut App, &mut egui::Ui)) -> Vec<String> {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut out = ctx.run_ui(Default::default(), |ui| page(app, ui));
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        nodes.iter().filter_map(|(_, n)| n.label().or(n.value()).map(String::from)).collect()
    }

    #[test]
    fn hidden_sections_leave_the_header_and_library() {
        let (dir, mut app) = test_app();
        let header = |app: &mut App, ui: &mut egui::Ui| {
            let full = ui.max_rect();
            app.ui_header(ui, full, 0.0, true);
        };
        // Accessible nodes come in no fixed order, so check each name.
        let tabs = |app: &mut App| {
            let shown = labels(app, header);
            ["Home", "Discover", "Library"].map(|t| shown.iter().any(|l| l == t))
        };
        let calendar = |app: &mut App| labels(app, |app, ui| app.ui_library(ui)).iter().any(|l| l == "Calendar");
        assert_eq!(tabs(&mut app), [true, true, true]);
        assert!(calendar(&mut app));

        settings::SHOW_DISCOVER.set(&app.db, &false).unwrap();
        settings::SHOW_CALENDAR.set(&app.db, &false).unwrap();
        drop(app);
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        assert_eq!(tabs(&mut app), [true, false, true]);
        assert!(!calendar(&mut app));

        settings::SHOW_LIBRARY.set(&app.db, &false).unwrap();
        drop(app);
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        assert_eq!(tabs(&mut app), [true, false, false]);
        // A crash can leave a since hidden tab saved as the last one.
        for tab in [Tab::Discover, Tab::Library] {
            app.tab = tab;
            app.leave_hidden_tab();
            assert!(app.tab == Tab::Home);
        }
    }

    #[test]
    fn library_controls_have_accessible_names() {
        use egui::accesskit::Role;
        let (_dir, mut app) = test_app();
        app.toggle_saved(&MetaPreview { id: "a".into(), kind: "movie".into(), name: "A".into(), ..Default::default() });
        app.lib_query = "x".into(); // shows the clear-filter button
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut out = ctx.run_ui(Default::default(), |ui| app.ui_library(ui));
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let named = |n: &egui::accesskit::Node| !n.labelled_by().is_empty() || n.label().is_some_and(|l| l.chars().any(char::is_alphanumeric));
        let unnamed: Vec<_> = nodes.iter().filter(|(_, n)| matches!(n.role(), Role::Button | Role::TextInput | Role::ComboBox) && !named(n)).map(|(_, n)| (n.role(), n.label().map(str::to_owned))).collect();
        assert!(unnamed.is_empty(), "unnamed controls: {unnamed:?}");
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("Clear filter")));
    }

    /// One 800x4000 frame (all of Settings fits) of `page` with `events`; the center of each labelled control.
    pub(crate) fn page_frame(ctx: &egui::Context, events: Vec<egui::Event>, page: impl FnMut(&mut egui::Ui)) -> HashMap<String, egui::Pos2> {
        ctx.enable_accesskit();
        let input = egui::RawInput { events, screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 4000.0))), ..Default::default() };
        let mut out = ctx.run_ui(input, page);
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let at = |n: &egui::accesskit::Node| n.bounds().map(|b| pos2(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32));
        // Text runs are the insides of a control: typed text must not shadow a control with the same label.
        let controls = nodes.iter().filter(|(_, n)| n.role() != egui::accesskit::Role::TextRun);
        controls.filter_map(|(_, n)| Some((n.label().or(n.value())?.to_string(), at(n)?))).collect()
    }

    /// Click the control labelled `label` on `page`; the controls after it.
    pub(crate) fn click_on(app: &mut App, ctx: &egui::Context, page: fn(&mut App, &mut egui::Ui), label: &str) -> HashMap<String, egui::Pos2> {
        let seen = page_frame(ctx, vec![], |ui| page(app, ui));
        let at = *seen.get(label).unwrap_or_else(|| panic!("no {label:?} in {seen:?}"));
        let button = |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        for events in [vec![egui::Event::PointerMoved(at), button(true)], vec![button(false)]] {
            page_frame(ctx, events, |ui| page(app, ui));
        }
        page_frame(ctx, vec![], |ui| page(app, ui))
    }

    #[test]
    fn personal_rows_follow_title_actions_and_watched_marks() {
        let (_dir, mut app) = test_app();
        let m = MetaPreview { kind: "movie".into(), id: "a".into(), name: "Movie".into(), ..Default::default() };
        app.remember_view(&m);
        assert!(app.viewed_titles.is_empty());
        app.switches.viewed = true;
        let series = MetaPreview { kind: "series".into(), name: "Series".into(), ..m.clone() };
        for title in [&m, &series, &m] {
            app.remember_view(title);
        }
        assert_eq!(settings::VIEWED_TITLES.get(&app.db).unwrap(), [m.clone(), series.clone()]);
        app.selected = Some((m.clone(), vec![], vec![]));
        let ctx = egui::Context::default();
        click_on(&mut app, &ctx, App::ui_home, "Pin to Home");
        assert_eq!(settings::PINS.get(&app.db).unwrap(), [m.clone()]);
        click_on(&mut app, &ctx, App::ui_home, "Unpin from Home");
        assert!(settings::PINS.get(&app.db).unwrap().is_empty());
        app.selected = None;
        app.set_watched("movie:a", true);
        assert_eq!(app.featured(), Some(m.clone()));
        app.switches.hide_watched = true;
        assert_eq!(app.featured(), Some(series.clone()));
        let videos = serde_json::from_str::<Vec<Video>>(r#"[{"id":"one"},{"id":"two"}]"#).unwrap();
        app.selected = Some((series.clone(), vec![], vec![]));
        app.episodes = videos;
        app.set_watched("series:one", true);
        assert!(app.visible_title(&series));
        app.set_watched("series:two", true);
        app.selected = None;
        assert!(app.featured().is_none());
        app.set_watched("series:one", false);
        assert!(app.visible_title(&series));
    }

    #[test]
    fn marking_an_uncached_series_waits_for_its_episode_list() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        app.switches.poster_menu = true;
        let m = MetaPreview { kind: "series".into(), id: "s".into(), name: "Show".into(), ..Default::default() };
        app.poster_action(&ctx, m.clone(), app::poster_menu::Action::Watched(true));
        assert!(app.watched_keys.is_empty());
        let details = stremflix_rs::addon::parse_meta(br#"{"meta":{"id":"s","type":"series","name":"Show","videos":[{"id":"one"},{"id":"two"}]}}"#).unwrap();
        app.handle(&ctx, Msg::Episodes(m, details, app.nav));
        assert_eq!(app.remaining("series:s"), Some((0, 2)));
    }

    #[test]
    fn poster_actions_and_library_progress_use_the_same_episode_marks() {
        use app::poster_menu::Action;
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let m = MetaPreview { kind: "series".into(), id: "s".into(), name: "Show".into(), ..Default::default() };
        let folder = app.db.create_list("Weekend").unwrap();
        app.poster_action(&ctx, m.clone(), Action::Folder(folder, true));
        assert!(app.lists[0].keys.contains("series:s"));
        assert_eq!(app.saved.len(), 1);
        app.switches.library_progress = true;
        app.remember_episodes(&m, &serde_json::from_str::<Vec<Video>>(r#"[{"id":"one"},{"id":"two"}]"#).unwrap());
        assert_eq!(app.remaining("series:s"), Some((2, 2)));
        app.poster_action(&ctx, m.clone(), Action::Watched(true));
        assert!(!app.unwatched(&m));
        app.set_watched("series:two", false);
        assert_eq!(app.remaining("series:s"), Some((1, 2)));
        assert!(app.unwatched(&m));
        settings::QUALITY.set(&app.db, &"1080p".into()).unwrap();
        drop(app);
        let app = App::new(dir.path().into(), vec![]).unwrap();
        assert_eq!(app.quality, "1080p");
        assert_eq!(app.remaining("series:s"), Some((1, 2)));
    }

    #[test]
    fn filter_requires_complete_episode_marks_even_when_enabled_later() {
        let (dir, mut app) = test_app();
        let series = MetaPreview { kind: "series".into(), id: "s".into(), name: "Show".into(), ..Default::default() };
        let partial = Watched { key: "series:s".into(), title: series.name.clone(), poster: None, episodes: 1 };
        app.db.save_watched(&partial, "2026-01-01").unwrap();
        app.reload_history();
        app.switches.hide_watched = true;
        assert!(app.visible_title(&series), "an imported count alone cannot prove completion");
        app.switches.hide_watched = false;
        app.selected = Some((series.clone(), vec![], vec![]));
        app.episodes = serde_json::from_str(r#"[{"id":"one"},{"id":"two"}]"#).unwrap();
        app.set_watched_many(&["series:one".into(), "series:two".into()], true);
        drop(app);
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        assert!(app.visible_title(&series));
        app.switches.hide_watched = true;
        assert!(!app.visible_title(&series));
        app.set_watched("series:one", false);
        assert!(app.visible_title(&series));
    }

    #[test]
    fn end_timer_waits_for_eof_while_timed_sleep_uses_the_clock() {
        assert!(!Sleep::End.due(false));
        assert!(Sleep::End.due(true));
        assert!(!Sleep::Timed(Instant::now() + Duration::from_secs(60), 1).due(true));
        assert!(Sleep::Timed(Instant::now(), 1).due(false));
    }

    #[test]
    fn fresh_profile_opens_home_and_can_reach_addons() {
        let (_dir, mut app) = test_app();
        assert!(app.tab == Tab::Home);
        click_on(&mut app, &egui::Context::default(), App::ui_home, "Get addons");
        assert!(app.tab == Tab::Addons);
        app.child_pin = "1234".into();
        app.leave_hidden_tab();
        assert!(!labels(&mut app, App::ui_home).iter().any(|l| l == "Get addons"));
    }

    #[test]
    fn new_profiles_start_with_the_bundled_addons() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = App::open(dir.path().into(), vec![], bundled::ADDONS).unwrap();
        assert_eq!(app.addons.len(), 1);
        app.request_profile(&ctx, "Kids".into());
        let Some(app::profiles::Transition::Loading(worker)) = app.transition.take() else { panic!("not loading") };
        assert_eq!(worker.join().unwrap().unwrap()().addons.len(), 1);

        let url = app.addons[0].0.clone();
        app.db.remove_addon(&url).unwrap();
        drop(app);
        let reopened = App::open(dir.path().into(), vec![], bundled::ADDONS).unwrap();
        assert!(reopened.addons.is_empty(), "an existing profile is left as it is");
    }

    #[test]
    fn empty_pages_lead_on() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let library = labels(&mut app, App::ui_library);
        assert!(!library.iter().any(|l| l == "New folder" || l == "Filter library"), "nothing to organize: {library:?}");
        click_on(&mut app, &ctx, App::ui_library, "Discover");
        assert!(app.tab == Tab::Discover);
        add_dead_addon(&mut app, false);
        app.addons[0].1.catalogs = vec![serde_json::from_value(serde_json::json!({
            "type": "movie", "id": "top", "name": "Popular", "extra": [{"name":"genre", "options":["Drama","Comedy"]}]
        })).unwrap()];
        page_frame(&ctx, vec![], |ui| app.ui_discover(ui));
        click_on(&mut app, &ctx, App::ui_discover, "Drama");
        app.discover.page.first(vec![]);
        assert!(labels(&mut app, App::ui_discover).iter().any(|l| l == "Nothing in this catalog for Drama."));
        click_on(&mut app, &ctx, App::ui_discover, "Clear filters");
        assert!(app.discover.src.as_ref().unwrap().3.is_empty(), "the whole catalog is asked for");
    }

    #[test]
    fn a_home_row_keeps_its_place_while_it_loads() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let film = MetaPreview { id: "a".into(), kind: "movie".into(), name: "A".into(), ..Default::default() };
        for title in ["Slow", "Next"] {
            app.rows.push(Row { title: title.into(), src: (String::new(), "movie".into(), title.into()), page: Paged::default(), error: None });
        }
        app.rows[1].page.first(vec![film.clone()]);
        page_frame(&ctx, vec![], |ui| app.ui_home(ui));
        let mut next = || page_frame(&ctx, vec![], |ui| app.ui_home(ui))["Next"].y;
        let loading = next();
        app.rows[0].page.first(vec![film]);
        let mut next = || page_frame(&ctx, vec![], |ui| app.ui_home(ui))["Next"].y;
        next();
        assert!((next() - loading).abs() < 1.0);
    }

    #[test]
    fn right_clicking_a_card_opens_its_menu_without_the_button() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        app.saved = vec![SavedTitle { key: "movie:a".into(), title: "Film".into(), kind: "movie".into(), poster: None, year: None, rating: None, last_watched: None }];
        let frame = |app: &mut App, events| page_frame(&ctx, events, |ui| app.ui_library(ui));
        frame(&mut app, vec![]);
        let seen = frame(&mut app, vec![]);
        assert!(!seen.contains_key("Actions for Film") && !seen.contains_key("Mark watched"));
        // On its play button, in the middle.
        let pos = seen["Play Film"];
        for pressed in [true, false] {
            frame(&mut app, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE }]);
        }
        frame(&mut app, vec![]);
        assert!(frame(&mut app, vec![]).contains_key("Mark watched"));
    }

    #[test]
    fn discover_types_switch_catalogs_and_preserve_compatible_filters() {
        let (_dir, mut app) = test_app();
        add_dead_addon(&mut app, false);
        let catalog = |kind: &str| serde_json::from_value(serde_json::json!({
            "type": kind, "id": "top", "name": "Popular", "extra": [{"name":"genre", "options":["Drama","Comedy"]}]
        })).unwrap();
        app.addons[0].1.catalogs = vec![catalog("movie"), catalog("series")];
        let header = |app: &mut App, ui: &mut egui::Ui| app.ui_header(ui, ui.max_rect(), 0.0, true);
        let ctx = egui::Context::default();
        click_on(&mut app, &ctx, header, "Discover");
        page_frame(&ctx, vec![], |ui| app.ui_discover(ui));
        assert!(app.tab == Tab::Discover && app.discover.kind == "movie");
        click_on(&mut app, &ctx, App::ui_discover, "Drama");
        click_on(&mut app, &ctx, App::ui_discover, "Series");
        page_frame(&ctx, vec![], |ui| app.ui_discover(ui));
        let (_, kind, _, extras) = app.discover.src.as_ref().unwrap();
        assert_eq!(kind, "series");
        assert_eq!(extras, &[("genre".into(), "Drama".into())]);
        click_on(&mut app, &ctx, App::ui_discover, "All");
        assert!(app.discover.extras.is_empty());
        app.addons[0].1.catalogs.push(catalog("channel"));
        assert!(labels(&mut app, header).iter().any(|l| l == "Discover"));
    }

    #[test]
    fn nav_pill_slides_from_the_previous_tab_in_both_directions() {
        let (_dir, mut app) = test_app();
        let header = |app: &mut App, ui: &mut egui::Ui| app.ui_header(ui, ui.max_rect(), 0.0, true);
        let ctx = egui::Context::default();
        let mut at = page_frame(&ctx, vec![], |ui| header(&mut app, ui))["Home"];
        for tab in ["Discover", "Library", "Discover", "Home", "Library", "Home"] {
            let next = click_on(&mut app, &ctx, header, tab)[tab];
            let (_, from, to, _) = app.pill.unwrap();
            assert!(to.contains(next), "the pill heads to {tab}");
            assert!(from.contains(at), "the pill starts at the tab before {tab}");
            at = next;
            // Let the slide finish: the test clock moves 1/60 s a frame.
            for _ in 0..30 {
                page_frame(&ctx, vec![], |ui| header(&mut app, ui));
            }
        }
    }

    #[test]
    fn library_grid_builds_only_nearby_cards_but_selects_every_match() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        for i in 0..150 {
            app.saved.push(SavedTitle { key: key::item("movie", &format!("tt{i}")), title: format!("Movie {i}"), kind: "movie".into(), poster: None, year: None, rating: None, last_watched: None });
        }
        let seen = click_on(&mut app, &ctx, App::ui_library, "Select");
        assert!(seen.contains_key("Movie 0") && !seen.contains_key("Movie 149"));
        let picked = click_on(&mut app, &ctx, App::ui_library, "Select all");
        assert!(picked.contains_key("150 selected"));
    }

    #[test]
    fn deeply_nested_folders_can_navigate_to_root_and_delete_the_whole_tree() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let root = app.db.create_list("Top").unwrap();
        let mut parent = root;
        for i in 0..1001 {
            parent = app.db.create_folder(Some(parent), &format!("Level {i}"), &[], false).unwrap();
        }
        app.reload_saved();
        app.enter_folder(Some(parent));
        let path = page_frame(&ctx, vec![], |ui| {
            ui.set_clip_rect(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 100000.0)));
            app.ui_library(ui);
        });
        assert!(path.contains_key("Top") && path.contains_key("Level 1000"));
        click_on(&mut app, &ctx, App::ui_library, "All saved");
        assert_eq!(app.lib_list, None);
        app.db.delete_list(root).unwrap();
        assert!(app.db.lists().unwrap().is_empty());
    }

    fn start_library_drag(app: &mut App, ctx: &egui::Context, from: &str, to: &str) -> egui::Event {
        let seen = page_frame(ctx, vec![], |ui| app.ui_library(ui));
        let (start, end) = (seen[from], seen[to]);
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        page_frame(ctx, vec![egui::Event::PointerMoved(start), button(start, true)], |ui| app.ui_library(ui));
        page_frame(ctx, vec![egui::Event::PointerMoved(end)], |ui| app.ui_library(ui));
        button(end, false)
    }

    fn drag_library(app: &mut App, ctx: &egui::Context, from: &str, to: &str) {
        let release = start_library_drag(app, ctx, from, to);
        page_frame(ctx, vec![release, egui::Event::PointerMoved(pos2(0.0, 0.0))], |ui| app.ui_library(ui));
    }

    #[test]
    fn library_cards_do_not_widen_the_page() {
        let (_dir, mut app) = test_app();
        for name in ["A", "B", "C", "D", "E"] {
            app.toggle_saved(&MetaPreview { id: name.into(), kind: "movie".into(), name: name.into(), ..Default::default() });
        }
        app.reload_saved();
        let ctx = egui::Context::default();
        // A wider page would push its scroll bar off the window's edge.
        page_frame(&ctx, vec![], |ui| {
            let page = ui.max_rect().x_range();
            app.ui_library(ui);
            let used = ui.min_rect().x_range();
            assert!(used.min >= page.min - 0.1 && used.max <= page.max + 0.1, "{used:?} in {page:?}");
        });
    }

    #[test]
    fn dragged_card_follows_the_pointer_until_release_or_escape() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        app.reduce_motion = true; // Full drag size from the first frame.
        for name in ["Alpha", "Beta"] {
            app.toggle_saved(&MetaPreview { id: name.to_lowercase(), kind: "movie".into(), name: name.into(), ..Default::default() });
        }
        app.db.create_list("Outer").unwrap();
        app.reload_saved();
        // Bounds of what is painted in the drag layer after a frame.
        let held = |app: &mut App, events| {
            let mut bounds = egui::Rect::NOTHING;
            page_frame(&ctx, events, |ui| {
                app.ui_library(ui);
                let layer = app::library_page::LibraryDrag::layer();
                bounds = ui.ctx().graphics(|g| g.get(layer).map_or(egui::Rect::NOTHING, |l| l.all_entries().fold(egui::Rect::NOTHING, |b, s| b | s.shape.visual_bounding_rect())));
            });
            bounds
        };
        for card in ["Alpha", "Outer"] {
            let release = start_library_drag(&mut app, &ctx, card, "Library");
            let (a, b) = (pos2(200.0, 900.0), pos2(431.0, 1057.0));
            let first = held(&mut app, vec![egui::Event::PointerMoved(a)]);
            let second = held(&mut app, vec![egui::Event::PointerMoved(b)]);
            assert!(first.contains(a) && second.contains(b), "{card}: {first:?} {second:?}");
            assert!(((second.min - first.min) - (b - a)).length() < 0.1, "{card} moves exactly as far as the pointer");
            assert!((second.size() - first.size()).length() < 0.1);
            let end = if card == "Alpha" { key(egui::Key::Escape) } else { egui::Event::PointerButton { pos: b, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE } };
            held(&mut app, vec![end]);
            assert!(!held(&mut app, vec![release]).is_positive(), "{card} is put down");
        }
        // Grabbed by the caption, which the card in hand leaves out: still under the pointer.
        let caption = page_frame(&ctx, vec![], |ui| app.ui_library(ui))["Alpha"] + vec2(0.0, (grid_card_size(800.0).1.y * GROW + CAPTION_H) / 2.0 - 20.0);
        let press = egui::Event::PointerButton { pos: caption, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE };
        held(&mut app, vec![egui::Event::PointerMoved(caption), press]);
        let at = pos2(431.0, 1057.0);
        held(&mut app, vec![egui::Event::PointerMoved(at)]);
        assert!(held(&mut app, vec![]).contains(at));
    }

    #[test]
    fn drag_folders_into_siblings_and_back_to_ancestors() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let outer = app.db.create_list("Outer").unwrap();
        let inner = app.db.create_folder(Some(outer), "Inner", &[], false).unwrap();
        let weekend = app.db.create_folder(Some(outer), "Weekend", &[], false).unwrap();
        app.reload_saved();
        let click = |app: &mut App, label| click_on(app, &ctx, App::ui_library, label);
        let parent = |app: &App| app.lists.iter().find(|f| f.id == weekend).unwrap().parent;
        click(&mut app, "Outer");
        drag_library(&mut app, &ctx, "Weekend", "Inner");
        assert_eq!(parent(&app), Some(inner));
        click(&mut app, "Inner");
        drag_library(&mut app, &ctx, "Weekend", "Outer");
        assert_eq!(parent(&app), Some(outer));
        click(&mut app, "Outer");
        drag_library(&mut app, &ctx, "Weekend", "All saved");
        assert_eq!(parent(&app), None);
        assert_eq!(app.lib_list, Some(outer));
    }

    #[test]
    fn drag_saved_titles_to_create_and_fill_folders() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        for name in ["Alpha", "Beta", "Gamma", "Delta"] {
            app.toggle_saved(&MetaPreview { id: name.to_lowercase(), kind: "movie".into(), name: name.into(), ..Default::default() });
        }
        let release = start_library_drag(&mut app, &ctx, "Alpha", "Beta");
        page_frame(&ctx, vec![key(egui::Key::Escape)], |ui| app.ui_library(ui));
        page_frame(&ctx, vec![release], |ui| app.ui_library(ui));
        assert!(app.lists.is_empty());
        drag_library(&mut app, &ctx, "Alpha", "Beta");
        assert_eq!(app.lists.len(), 1);
        assert_eq!(app.lists[0].keys, ["movie:alpha".into(), "movie:beta".into()].into());
        let click = |app: &mut App, label| click_on(app, &ctx, App::ui_library, label);
        click(&mut app, "Select");
        click(&mut app, "Gamma");
        click(&mut app, "Delta");
        drag_library(&mut app, &ctx, "Delta", "Gamma");
        assert_eq!(app.lists.len(), 1);
        drag_library(&mut app, &ctx, "Gamma", "Alpha");
        assert_eq!(app.lists.iter().find(|f| f.name == "New folder 2").unwrap().keys.len(), 3);
        app.lib_query = "Delta".into(); // Gamma remains selected off screen.
        drag_library(&mut app, &ctx, "Delta", "New folder");
        assert_eq!(app.lists.iter().find(|f| f.name == "New folder").unwrap().keys.len(), 4);
        assert_eq!(app.saved.len(), 4);
    }

    #[test]
    fn folders_from_selection_and_groups_keep_separate_memberships() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let click = |app: &mut App, label| click_on(app, &ctx, App::ui_library, label);
        for name in ["Alpha", "Beta", "Alpine"] {
            app.toggle_saved(&MetaPreview { id: name.to_lowercase(), kind: "movie".into(), name: name.into(), ..Default::default() });
        }
        click(&mut app, "Select");
        click(&mut app, "Alpha");
        click(&mut app, "Beta");
        app.list_name = "Weekend".into();
        let root = click(&mut app, "New folder from selection");
        assert!(root["Weekend"].x < root["Alpha"].x);
        let inside = click(&mut app, "Weekend");
        assert!(inside.contains_key("Alpha") && inside.contains_key("Beta") && !inside.contains_key("Alpine"));
        click(&mut app, "Select");
        click(&mut app, "Select all");
        app.list_name = "Pair".into();
        let grouped = click(&mut app, "Merge into group");
        assert!(grouped.contains_key("Pair") && !grouped.contains_key("Alpha") && !grouped.contains_key("Beta"));
        let pair = click(&mut app, "Pair");
        assert!(pair.contains_key("Alpha") && pair.contains_key("Beta"));
        click(&mut app, "Weekend");
        click(&mut app, "Pair");
        click(&mut app, "Delete folder");
        let restored = click(&mut app, "Yes");
        assert!(restored.contains_key("Alpha") && !restored.contains_key("Alpine"));
        app.lib_query = "Al".into();
        click(&mut app, "Surprise me");
        assert_eq!(app.opening.unwrap().1, "Alpha");
    }

    #[test]
    fn surprise_and_grid_share_the_unwatched_folder_filter() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let folder = app.db.create_list("Weekend").unwrap();
        let title = |name: &str| app.saved_title(&MetaPreview { kind: "movie".into(), id: name.into(), name: name.into(), ..Default::default() });
        let mut invalid = title("Invalid");
        invalid.key.clear(); // A damaged row cannot produce a preview.
        app.db.set_many_in_list(folder, &[title("Seen"), title("Fresh"), invalid], true).unwrap();
        app.db.add_saved_title(&title("Outside")).unwrap();
        app.reload_saved();
        app.lib_list = Some(folder);
        app.switches.library_progress = true;
        app.unwatched_only = true;
        app.watched_keys.insert(key::item("movie", "Seen"));
        let grid = page_frame(&ctx, vec![], |ui| app.ui_library(ui));
        assert!(grid.contains_key("Fresh"));
        assert!(["Seen", "Outside", "Invalid"].iter().all(|name| !grid.contains_key(*name)));
        click_on(&mut app, &ctx, App::ui_library, "Surprise me");
        assert_eq!(app.opening.unwrap().1, "Fresh");
    }

    #[test]
    fn picker_creates_a_child_in_the_chosen_branch() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let click = |app: &mut App, label| click_on(app, &ctx, App::ui_library, label);
        let parent = app.db.create_list("Weekend").unwrap();
        app.reload_saved();
        app.toggle_saved(&MetaPreview { id: "one".into(), kind: "movie".into(), name: "One".into(), ..Default::default() });
        click(&mut app, "Select");
        click(&mut app, "One");
        click(&mut app, "Add to folder");
        let branch = click(&mut app, "Open Weekend");
        assert!(branch.contains_key("No folders here yet."));
        let root = click(&mut app, "Open All saved");
        assert!(root.contains_key("Weekend") && !root.contains_key("No folders here yet."));
        assert!(app.lists[0].keys.is_empty(), "navigation leaves membership unchanged");
        click(&mut app, "Open Weekend");
        click(&mut app, "New folder name");
        page_frame(&ctx, vec![egui::Event::Text("Sunday".into())], |ui| app.ui_library(ui));
        click(&mut app, "Create");
        let child = app.lists.iter().find(|f| f.name == "Sunday").unwrap();
        assert_eq!(child.parent, Some(parent));
        assert!(child.keys.contains("movie:one"));
    }

    #[test]
    fn selected_library_titles_are_filed_and_removed_together() {
        let (_dir, mut app) = test_app();
        app.go_tab(Tab::Library);
        for name in ["Alpha", "Beta", "Gamma"] {
            app.toggle_saved(&MetaPreview { id: name.to_lowercase(), kind: "movie".into(), name: name.into(), ..Default::default() });
        }
        app.db.create_list("Favs").unwrap();
        app.lists_changed(Ok(()));
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        ctx.enable_accesskit();
        let click = |app: &mut App, label: &str| click_on(app, &ctx, App::ui_library, label);
        let left = |app: &App| app.saved.iter().map(|t| t.title.clone()).collect::<Vec<_>>();
        click(&mut app, "Select");
        click(&mut app, "Alpha");
        assert!(app.tab != Tab::Home, "a click picks the title, it does not open it");
        // A filter hides Alpha but keeps it picked; Select all takes only what is shown.
        app.lib_query = "bet".into();
        let seen = click(&mut app, "Select all");
        assert!(seen.contains_key("2 selected (1 not shown)"), "{seen:?}");
        app.lib_query.clear();
        click(&mut app, "Add to folder");
        click(&mut app, "Folder · Favs");
        assert_eq!(app.lists[0].keys, ["movie:alpha", "movie:beta"].map(String::from).into());
        // Mixed membership fills the missing title. A second click removes both.
        app.db.set_in_list(app.lists[0].id, &app.saved[1], false).unwrap();
        app.reload_saved();
        for (label, expected) in [("Folder · Favs · 1/2", 2), ("Folder · Favs", 0), ("Folder · Favs", 2)] {
            click(&mut app, "Add to folder");
            click(&mut app, label);
            assert_eq!(app.lists[0].keys.len(), expected);
        }
        // Removing needs a confirmation, and changing the selection withdraws the question.
        click(&mut app, "Remove from library");
        let seen = click(&mut app, "Beta");
        assert!(!seen.contains_key("Yes") && left(&app).len() == 3);
        click(&mut app, "Beta");
        click(&mut app, "Remove from library");
        click(&mut app, "Yes");
        assert_eq!(left(&app), ["Gamma"]);
        assert_eq!(app.db.saved_titles().unwrap().len(), 1);
        assert!(app.lists[0].keys.is_empty());
        // A title that leaves the list is no longer picked.
        app.lib_list = Some(app.lists[0].id);
        app.db.set_in_list(app.lists[0].id, &app.saved[0], true).unwrap();
        app.toggle_saved(&MetaPreview { id: "delta".into(), kind: "movie".into(), name: "Delta".into(), ..Default::default() });
        app.lists_changed(Ok(()));
        app.lib_select.as_mut().unwrap().toggle("movie:delta"); // picked under All saved, not in the list
        click(&mut app, "Gamma");
        let seen = click(&mut app, "Remove from folder");
        assert!(seen.contains_key("1 selected (1 not shown)") && app.lists[0].keys.is_empty(), "{seen:?}");
        assert_eq!(left(&app), ["Delta", "Gamma"], "both stay saved");
        click(&mut app, "Done");
        assert!(app.lib_select.is_none());
    }

    #[test]
    fn home_and_player_options_are_accessible_and_persist() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        for name in ["Watch statistics", "Track watch statistics", "Customize Home", "Hide watched titles on Home and Discover", "Show recently viewed titles",
                     "Player", "Rewind 5 seconds when resuming", "Hide cursor after 1 second", "Cinema mode", "Pause when minimized"] {
            click_on(&mut app, &ctx, App::ui_settings, name);
        }
        let saved = settings::switches(&app.db).unwrap();
        assert!(saved.watch_stats && saved.hide_watched && saved.viewed && saved.rewind_resume && saved.early_cursor && saved.cinema);
        assert!(settings::PAUSE_ON_MINIMIZE.get(&app.db).unwrap());
    }

    #[test]
    fn settings_opens_subtitle_controls() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let controls = click_on(&mut app, &ctx, App::ui_settings, "Subtitles");
        assert!(controls.contains_key("Subtitle size"));
    }

    #[test]
    fn renamed_home_rows_keep_their_title_across_restarts_until_reset() {
        let (dir, mut app) = test_app();
        let manifest = |name: &str| stremflix_rs::addon::parse_manifest(format!(r#"{{"id":"a","version":"1.0.0","name":"{name}","resources":["catalog"],"types":["movie"],"catalogs":[{{"type":"movie","id":"x","name":"Picks"}}]}}"#).as_bytes()).unwrap();
        app.db.add_addon("http://127.0.0.1:1/manifest.json", &manifest("A")).unwrap();
        app.reload_addons();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        app.build_rows(&ctx);
        assert_eq!(app.rows[0].title, "A · Picks (Movies)");
        install_fonts(&ctx);
        click_on(&mut app, &ctx, App::ui_settings, "Customize Home");
        click_on(&mut app, &ctx, App::ui_settings, "Rename");
        // The field has the focus and the current title: replace it.
        let select_all = egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND };
        for events in [vec![select_all], vec![egui::Event::Text("Date night".into())], vec![key(egui::Key::Enter)]] {
            page_frame(&ctx, events, |ui| app.ui_settings(ui));
        }
        assert_eq!(app.rows[0].title, "Date night");
        assert!(app.home_rename.is_none() && app.error.is_none());
        drop(app);
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        app.build_rows(&ctx);
        assert_eq!(app.rows[0].title, "Date night");
        click_on(&mut app, &ctx, App::ui_settings, "Customize Home");
        click_on(&mut app, &ctx, App::ui_settings, "Reset");
        assert_eq!(app.rows[0].title, "Date night", "it asks first");
        click_on(&mut app, &ctx, App::ui_settings, "Yes");
        assert_eq!(app.rows[0].title, "A · Picks (Movies)");
        assert!(settings::HOME_TITLES.get(&app.db).unwrap().is_empty());
    }

    #[test]
    fn shortcuts_are_recorded_and_a_taken_key_moves_only_when_confirmed() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let click = |app: &mut App, label: &str| {
            click_on(app, &ctx, App::ui_settings, label);
            // The recorder keeps Tab and the arrows from its second frame on, which it asks for.
            page_frame(&ctx, vec![], |ui| app.ui_settings(ui));
        };
        let press = |app: &mut App, k, modifiers| {
            let event = |pressed| egui::Event::Key { key: k, physical_key: None, pressed, repeat: false, modifiers };
            page_frame(&ctx, vec![event(true)], |ui| app.ui_settings(ui));
            page_frame(&ctx, vec![event(false)], |ui| app.ui_settings(ui))
        };
        let shown = |app: &App, a| app.shortcuts.key(a).map(|c| c.to_string());
        let none = egui::Modifiers::NONE;
        install_fonts(&ctx);
        click(&mut app, "Keyboard shortcuts");
        click(&mut app, "Change the key for Mute");
        // Keys that egui itself uses to move or drop the focus reach the recorder too.
        let seen = press(&mut app, egui::Key::Tab, none);
        assert!(seen.keys().any(|l| l.starts_with("Tab can't be a shortcut")), "{seen:?}");
        press(&mut app, egui::Key::ArrowUp, egui::Modifiers::COMMAND);
        assert_eq!(shown(&app, Action::Mute).as_deref(), Some("Ctrl+Up"));
        click(&mut app, "Change the key for Mute");
        press(&mut app, egui::Key::Escape, none);
        assert!(app.shortcut_edit.is_none(), "Escape cancels");
        // K belongs to Pause: nothing changes until the user says so.
        for confirm in [false, true] {
            click(&mut app, "Change the key for Mute");
            let seen = press(&mut app, egui::Key::K, none);
            assert!(seen.keys().any(|l| l.starts_with("K is already the key for \"Pause\"")), "{seen:?}");
            assert_eq!((shown(&app, Action::Mute).as_deref(), shown(&app, Action::Pause).as_deref()), (Some("Ctrl+Up"), Some("K")));
            click(&mut app, if confirm { "Use it here" } else { "Cancel" });
        }
        assert_eq!((shown(&app, Action::Mute).as_deref(), shown(&app, Action::Pause)), (Some("K"), None));
        // So does a reset to a key that is in use.
        click(&mut app, "Reset the key for Pause");
        assert_eq!(shown(&app, Action::Pause), None);
        press(&mut app, egui::Key::Escape, none);
        assert!(app.shortcut_edit.is_none(), "Escape answers no");
        click(&mut app, "Clear the key for Playback stats");
        drop(app);
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        click(&mut app, "Keyboard shortcuts");
        assert_eq!((shown(&app, Action::Mute).as_deref(), shown(&app, Action::Pause), shown(&app, Action::Stats)), (Some("K"), None, None), "kept across a restart");
        click(&mut app, "Reset all");
        assert_eq!(shown(&app, Action::Mute).as_deref(), Some("K"), "it asks first");
        click(&mut app, "Yes");
        assert!(Action::ALL.iter().all(|a| !app.shortcuts.is_custom(*a)));
        assert!(app.error.is_none());
    }

    #[test]
    fn folder_picker_stays_open_to_name_and_create_a_folder() {
        let (_dir, mut app) = test_app();
        let meta = MetaPreview { id: "tt1".into(), kind: "movie".into(), name: "M".into(), ..Default::default() };
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        ctx.enable_accesskit();
        // One frame of the menu with `events`; returns the center of each labelled control.
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput { events, screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| app.list_menu(ui, &meta));
            out.textures_delta.clear();
            let nodes = out.platform_output.accesskit_update.unwrap().nodes;
            let at = |n: &egui::accesskit::Node| n.bounds().map(|b| pos2(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32));
            nodes.iter().filter_map(|(_, n)| Some((n.label()?.to_string(), at(n)?))).collect::<std::collections::HashMap<_, _>>()
        };
        let click = |p: egui::Pos2| {
            let button = |pressed| egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
            [vec![egui::Event::PointerMoved(p), button(true)], vec![button(false)]]
        };
        let mut seen = frame(&mut app, vec![]);
        // Press, release, then a frame for the result: the menu opens, the field takes focus, Create runs.
        for label in ["Add to folder", "New folder name"] {
            for events in click(seen[label]) {
                frame(&mut app, events);
            }
            seen = frame(&mut app, vec![]);
            assert!(seen.contains_key("New folder name"), "menu open after clicking {label}");
        }
        frame(&mut app, vec![egui::Event::Text("Favs".into())]);
        for events in click(seen["Create"]) {
            frame(&mut app, events);
        }
        assert_eq!(app.lists.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Favs"]);
        assert!(app.lists[0].keys.contains(&key::item("movie", "tt1")), "the new list gets the title");

        // Enter creates too. The new list's row moved the field down, so look it up again.
        seen = frame(&mut app, vec![]);
        for events in click(seen["New folder name"]) {
            frame(&mut app, events);
        }
        frame(&mut app, vec![egui::Event::Text("Later".into())]);
        frame(&mut app, vec![key(egui::Key::Enter)]);
        assert_eq!(app.lists.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Favs", "Later"]);
    }

    #[test]
    fn movie_resume_looks_up_streams_when_the_saved_file_is_replaced() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let path = dir.path().join("movie.mp4");
        let p = Progress { key: "movie:m".into(), title: "Movie".into(), source: path.to_string_lossy().into_owned(), position: 5.0, duration: 100.0, poster: None };
        app.db.save_progress(&p).unwrap();
        let checked = |app: &mut App| loop {
            if let m @ Msg::MovieFile(..) = app.rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                app.handle(&ctx, m);
                break;
            }
        };
        std::fs::write(&path, "video").unwrap();
        app.resume(&ctx, p.clone());
        checked(&mut app);
        assert_eq!(asked(&mut app).unwrap().source, p.source);
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        app.quick_play(&ctx, app.progress_meta(&p).unwrap());
        let nav = app.nav;
        checked(&mut app);
        assert!(app.nav > nav && app.loading() == Some("Movie"));
        assert!(asked(&mut app).is_none());
    }

    #[test]
    fn a_download_is_deleted_only_when_confirmed() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let path = dir.path().join("film.mp4");
        std::fs::write(&path, "x").unwrap();
        app.library_section = app::library_page::LibrarySection::Downloads;
        app.downloads = vec![Download { path: path.clone(), kind: "movie".into(), meta_id: "a".into(), video_id: "a".into(), title: "Film".into() }];
        let click = |app: &mut App, label| click_on(app, &ctx, App::ui_library, label);
        assert!(click(&mut app, "Delete").contains_key("Delete file?"));
        assert!(click(&mut app, "No").contains_key("Delete") && path.exists());
        click(&mut app, "Delete");
        click(&mut app, "Yes");
        assert!(!path.exists() && app.downloads.is_empty());
    }

    #[test]
    fn escape_clears_the_library_filter() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        app.toggle_saved(&MetaPreview { id: "a".into(), kind: "movie".into(), name: "A".into(), ..Default::default() });
        click_on(&mut app, &ctx, App::ui_library, "Filter library");
        page_frame(&ctx, vec![egui::Event::Text("mov".into())], |ui| app.ui_library(ui));
        assert_eq!(app.lib_query, "mov");
        page_frame(&ctx, vec![key(egui::Key::Escape)], |ui| app.ui_library(ui));
        assert_eq!(app.lib_query, "");
    }

    /// An addon with one movie catalog, at a URL nothing answers.
    fn add_dead_addon(app: &mut App, configurable: bool) -> String {
        let url = "http://127.0.0.1:1/manifest.json".to_string();
        let m = serde_json::json!({"id": "t", "name": "Dead", "version": "1.0.0", "resources": ["catalog"], "types": ["movie"],
            "catalogs": [{"type": "movie", "id": "top", "name": "Top"}], "behaviorHints": {"configurable": configurable}});
        app.addons.push((url.clone(), serde_json::from_value(m).unwrap()));
        url
    }

    #[test]
    fn failed_discover_catalog_says_why_and_retries() {
        let (_dir, mut app) = test_app();
        add_dead_addon(&mut app, false);
        let ctx = egui::Context::default();
        page_frame(&ctx, vec![], |ui| app.ui_discover(ui));
        let src = app.discover.src.clone().expect("the first catalog is picked and loading");
        app.handle(&ctx, Msg::Discover(src.clone(), Err("HTTP 500".into())));
        assert!(app.error.is_none(), "the page shows it, not a toast");
        let seen = page_frame(&ctx, vec![], |ui| app.ui_discover(ui));
        assert!(seen.contains_key("Couldn't load: HTTP 500") && !seen.contains_key("Nothing in this catalog."), "{seen:?}");
        click_on(&mut app, &ctx, App::ui_discover, "Retry");
        assert!(app.discover.src.as_ref() == Some(&src) && app.discover.page.items.is_none() && app.discover.error.is_none(), "loading again");
        app.handle(&ctx, Msg::Discover(src, Ok(vec![])));
        let seen = page_frame(&ctx, vec![], |ui| app.ui_discover(ui));
        assert!(seen.contains_key("Nothing in this catalog.") && !seen.contains_key("Retry"), "an empty catalog is not an error");
    }

    #[test]
    fn configure_button_also_closes_its_row() {
        let (_dir, mut app) = test_app();
        let url = add_dead_addon(&mut app, true);
        let ctx = egui::Context::default();
        app.configuring = Some((url, String::new()));
        let seen = click_on(&mut app, &ctx, App::ui_addons, "Cancel configure");
        assert!(app.configuring.is_none() && seen.contains_key("Configure"));
    }

    #[test]
    fn a_profile_opens_with_its_reduced_motion() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        for reduced in [true, false] {
            app.reduce_motion = reduced;
            app.start_profile(&ctx);
            assert_eq!(motion::reduced(&ctx), reduced);
        }
    }

    #[test]
    fn a_rows_arrows_turn_it_a_page_at_a_time() {
        let (_dir, mut app) = test_app();
        app.recent = (0..12).map(|i| Progress { key: format!("movie:{i}"), title: format!("T{i}"), source: "s".into(), position: 5.0, duration: 60.0, poster: None }).collect();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        motion::set_reduced(&ctx, true); // The arrows jump.
        // As on a page that scrolls, there is no height left for the row.
        let frame = |app: &mut App, events| page_frame(&ctx, events, |ui| {
            ui.set_max_height(1.0);
            app.ui_home(ui);
        });
        frame(&mut app, vec![]);
        let card = frame(&mut app, vec![])["T1"];
        let hover = frame(&mut app, vec![egui::Event::PointerMoved(card)]);
        assert!(!hover.contains_key("Scroll back"), "it starts at its first card");
        let turn = |app: &mut App, label: &str| {
            let pos = frame(app, vec![])[label];
            for pressed in [true, false] {
                frame(app, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }]);
            }
            // The arrow asks, the row takes it up, and the frame after shows it.
            frame(app, vec![]);
            frame(app, vec![]);
            frame(app, vec![])
        };
        let first = frame(&mut app, vec![])["T0"].x;
        // Four whole cards fit in 800 px.
        let seen = turn(&mut app, "Scroll forward");
        assert!((seen["T4"].x - first).abs() < 1.0, "first card at {first}, then {seen:?}");
        assert!((turn(&mut app, "Scroll back")["T0"].x - first).abs() < 1.0);
        turn(&mut app, "Scroll forward");
        let end = turn(&mut app, "Scroll forward");
        assert!(end.contains_key("T11") && !end.contains_key("Scroll forward"), "nothing after the last card");
    }

    #[test]
    fn addon_details_reveal_their_measured_height_only_with_motion_enabled() {
        let (_dir, mut app) = test_app();
        add_dead_addon(&mut app, false);
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let height = |app: &mut App| {
            let mut h = 0.0;
            page_frame(&ctx, vec![], |ui| {
                app.ui_addons(ui);
                h = ui.min_rect().height();
            });
            h
        };
        let closed = height(&mut app);
        click_on(&mut app, &ctx, App::ui_addons, "Details");
        let opening = height(&mut app);
        for _ in 0..13 {
            height(&mut app);
        }
        let open = height(&mut app);
        assert!(closed < opening && opening < open);
        click_on(&mut app, &ctx, App::ui_addons, "Hide details");
        let closing = height(&mut app);
        assert!(closed < closing && closing < open);
        app.reduce_motion = true;
        click_on(&mut app, &ctx, App::ui_addons, "Details");
        assert_eq!(height(&mut app), open);
        click_on(&mut app, &ctx, App::ui_addons, "Hide details");
        assert_eq!(height(&mut app), closed);
    }

    #[test]
    fn an_install_shows_until_its_addon_answers() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap(); // never answers
        let url = format!("http://{}/manifest.json", l.local_addr().unwrap());
        app.addon_url = url.clone();
        assert!(click_on(&mut app, &ctx, App::ui_addons, "Install").contains_key("Installing…"));
        app.handle(&ctx, Msg::InstallFailed(url.clone(), "offline".into()));
        assert!(labels(&mut app, App::ui_addons).iter().any(|l| l == "Install"), "it can be tried again");
        assert!(app.addon_url == url && app.error.is_some());
        app.importing = true;
        assert!(labels(&mut app, App::ui_addons).iter().any(|l| l == "Importing…"));
        app.handle(&ctx, Msg::ImportFailed("no Stremio".into()));
        assert!(!app.importing);
    }

    #[test]
    fn a_removed_resume_point_can_be_put_back() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let film = |position| Progress { key: "movie:a".into(), title: "Film".into(), source: "s".into(), position, duration: 60.0, poster: None };
        let toasts = |app: &mut App, ui: &mut egui::Ui| app.ui_toasts(ui.ctx(), false);
        let remove = |app: &mut App| {
            app.db.save_progress(&film(5.0)).unwrap();
            app.reload_history();
            click_on(app, &ctx, App::ui_home, "Remove Film from Continue Watching");
            assert!(app.recent.is_empty() && app.db.progress("movie:a").unwrap().is_none());
        };
        remove(&mut app);
        page_frame(&ctx, vec![], |ui| toasts(&mut app, ui));
        assert!(!click_on(&mut app, &ctx, toasts, "Undo").contains_key("Undo"));
        assert_eq!(app.recent.iter().map(|p| p.position).collect::<Vec<_>>(), [5.0]);
        // Played again meanwhile: the newer position stays.
        remove(&mut app);
        app.db.save_progress(&film(30.0)).unwrap();
        page_frame(&ctx, vec![], |ui| toasts(&mut app, ui));
        click_on(&mut app, &ctx, toasts, "Undo");
        assert_eq!(app.db.progress("movie:a").unwrap().unwrap().position, 30.0);
        // The offer ends by itself.
        remove(&mut app);
        let input = egui::RawInput { time: Some(ctx.input(|i| i.time) + 11.0), ..Default::default() };
        ctx.run_ui(input, |ui| toasts(&mut app, ui)).textures_delta.clear();
        assert!(app.removed.is_none() && app.recent.is_empty());
    }

    #[test]
    fn a_series_is_removed_and_put_back_with_all_its_episodes() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let toasts = |app: &mut App, ui: &mut egui::Ui| app.ui_toasts(ui.ctx(), false);
        let ep = |e: u32| Progress { key: format!("series:tt1:1:{e}"), title: format!("E{e}"), source: "s".into(), position: 5.0, duration: 60.0, poster: None };
        for e in 1..=3 {
            app.db.save_progress(&ep(e)).unwrap();
            std::thread::sleep(Duration::from_millis(2)); // Saved times are in milliseconds.
        }
        app.reload_history();
        assert_eq!(app.recent, [ep(3)], "one card, the episode watched last");
        click_on(&mut app, &ctx, App::ui_home, "Remove E3 from Continue Watching");
        assert!(app.recent.is_empty(), "no older episode takes its place");
        page_frame(&ctx, vec![], |ui| toasts(&mut app, ui));
        click_on(&mut app, &ctx, toasts, "Undo");
        assert_eq!(app.recent, [ep(3)]);
        assert!([1, 2].iter().all(|e| app.db.progress(&ep(*e).key).unwrap().is_some()), "older positions are back too");
    }

    #[test]
    fn pointer_dismissal_keeps_the_notice_until_its_exit_finishes() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let page = |app: &mut App, ui: &mut egui::Ui| app.ui_toasts(ui.ctx(), false);
        app.notice = Some("Saved".into());
        page_frame(&ctx, vec![], |ui| page(&mut app, ui));
        click_on(&mut app, &ctx, page, "Dismiss");
        assert!(app.notice.is_some());
        let input = egui::RawInput { time: Some(ctx.input(|i| i.time) + 0.21), ..Default::default() };
        ctx.run_ui(input, |ui| page(&mut app, ui)).textures_delta.clear();
        assert!(app.notice.is_none());
    }

    #[test]
    fn both_hero_buttons_show_only_persisted_saves() {
        for detail in [false, true] {
            let (dir, mut app) = test_app();
            let ctx = egui::Context::default();
            install_fonts(&ctx);
            let m = MetaPreview { id: "a".into(), kind: "movie".into(), name: "A".into(), ..Default::default() };
            let (add, remove) = if detail {
                app.selected = Some((m, vec![], vec![]));
                ("Add to library", "In library")
            } else {
                let mut page = Paged::default();
                page.first(vec![m]);
                app.rows.push(Row { title: "Movies".into(), src: Default::default(), page, error: None });
                ("Add to library", "Remove from library")
            };
            assert!(click_on(&mut app, &ctx, App::ui_home, add).contains_key(remove));
            assert_eq!(app.db.saved_titles().unwrap().len(), 1);
            assert!(click_on(&mut app, &ctx, App::ui_home, remove).contains_key(add));
            let db = rusqlite::Connection::open(dir.path().join("stremflix-rs.db")).unwrap();
            db.execute_batch("CREATE TRIGGER reject_save BEFORE INSERT ON saved_titles BEGIN SELECT RAISE(FAIL, 'full'); END;").unwrap();
            assert!(click_on(&mut app, &ctx, App::ui_home, add).contains_key(add));
            assert!(app.saved.is_empty() && app.error.is_some());
        }
    }

    #[test]
    fn toasts_over_the_player_clear_its_control_row() {
        let (_dir, mut app) = test_app();
        app.error = Some("start vlc: not found".into());
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        // Where the Dismiss button lands: its top edge, in a 1000x700 window. The second frame: an area's first one only measures.
        let mut dismiss_top = |over_player| {
            let mut frame = || {
                let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0))), ..Default::default() };
                let mut out = ctx.run_ui(input, |ui| app.ui_toasts(ui.ctx(), over_player));
                out.textures_delta.clear();
                out.platform_output.accesskit_update.unwrap().nodes
            };
            frame();
            frame().iter().find(|(_, n)| n.label() == Some("Dismiss")).and_then(|(_, n)| n.bounds()).unwrap().y0
        };
        assert!(dismiss_top(false) > 600.0, "pages: bottom right");
        // The player's seek bar and buttons fill the bottom 100 px, and its top bar the first 92.
        let top = dismiss_top(true);
        assert!((92.0..300.0).contains(&top), "player: under the top bar, got {top}");
    }

    #[test]
    fn completed_episode_leaves_the_next_ready_to_play_from_zero() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let series = || stremflix_rs::addon::parse_meta(br#"{"meta":{"id":"tt1","type":"series","name":"S","videos":[{"id":"a","season":1,"episode":8},{"id":"seen","season":1,"episode":9},{"id":"b","season":2,"episode":1,"title":"Return"}]}}"#).unwrap();
        let meta = MetaPreview { id: "tt1".into(), kind: "series".into(), name: "S".into(), ..Default::default() };
        app.handle(&ctx, Msg::Episodes(meta.clone(), series(), app.nav));
        let mut first = Progress { key: "series:a".into(), title: "E8".into(), source: "https://x.example/a".into(), position: 40.0, duration: 100.0, poster: None };
        app.set_watched("series:seen", true);
        let queued = app.next_progress(&meta, &app.episodes, &first.key, None);
        app.record_progress(first.clone(), queued.clone());
        app.handle(&ctx, Msg::Streams(MetaPreview::default(), None, vec![], vec![], Autoplay::Off, app.nav));
        first.position = 90.0;
        app.record_progress(first.clone(), queued.clone());
        app.reload_history();
        assert!(app.watched_keys.contains("series:a"));
        assert_eq!(app.recent.len(), 1);
        let next = app.recent[0].clone();
        assert_eq!(next.key, "series:b");
        assert_eq!(next.title, "S S2E1 - Return");
        assert_eq!(next.position, 0.0);
        app.resume(&ctx, next.clone());
        assert!(matches!(&app.pending, Some((id, _)) if id == "tt1"));
        app.handle(&ctx, Msg::Episodes(meta.clone(), series(), app.nav));
        let stream = Stream { url: Some("https://x.example/b".into()), ..Default::default() };
        loop {
            match app.rx.recv_timeout(Duration::from_secs(3)).unwrap() {
                Msg::NoEpisodes(..) => continue, // No addons installed for the metadata lookup above.
                Msg::Streams(m, Some(v), _, subs, autoplay, nav) => {
                    assert_eq!(v.id, "b");
                    app.handle(&ctx, Msg::Streams(m, Some(v), vec![stream], subs, autoplay, nav));
                    break;
                }
                _ => panic!("expected a fresh stream lookup"),
            }
        }
        assert!(app.rx.try_iter().any(|m| matches!(m, Msg::Play(r, ..) if r.key == "series:b" && r.source == "https://x.example/b")));

        let started = Progress { position: 20.0, duration: 100.0, source: "https://x.example/b".into(), ..next };
        app.record_progress(started.clone(), None);
        app.record_progress(Progress { position: 10.0, ..first.clone() }, queued.clone());
        app.record_progress(first, queued);
        assert_eq!(app.recent, [started.clone()], "rewatching must preserve the next episode's position");
        let finale = app.next_progress(&meta, &app.episodes, &started.key, None);
        app.record_progress(Progress { position: 100.0, ..started }, finale);
        assert!(app.recent.is_empty(), "the finale ends the series");
    }

    #[test]
    fn opening_a_series_selects_the_most_recent_matching_season() {
        let (_dir, mut app) = test_app();
        let series = stremflix_rs::addon::parse_meta(br#"{"meta":{"id":"tt1","type":"series","name":"S","videos":[
            {"id":"tt1:1:1","season":1,"episode":1},{"id":"tt1:2:1","season":2,"episode":1}
        ]}}"#).unwrap();
        let meta = MetaPreview { id: "tt1".into(), kind: "series".into(), name: "S".into(), ..Default::default() };
        app.recent = ["movie:tt1:1:1", "series:other", "series:tt1:2:1", "series:tt1:1:1"].into_iter().map(|key| Progress {
            key: key.into(), title: "S".into(), source: String::new(), position: 5.0, duration: 60.0, poster: None,
        }).collect();
        app.handle(&egui::Context::default(), Msg::Episodes(meta, series, app.nav));
        assert_eq!(app.season, Some(2));
        assert_eq!(app.next_up().unwrap().0.id, "tt1:2:1");
    }

    #[test]
    fn resuming_an_episode_selects_it_so_the_next_can_autoplay() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let prog = |e: u32| Progress { key: format!("series:tt1:1:{e}"), title: format!("E{e}"), source: format!("https://x.example/{e}"), position: 5.0, duration: 60.0, poster: None };
        // E3 was watched last; resuming the older E1 must still play E1.
        app.recent = vec![prog(3), prog(1)];
        app.resume(&ctx, prog(1));
        let series = stremflix_rs::addon::parse_meta(br#"{"meta":{"id":"tt1","type":"series","name":"S","videos":[{"id":"tt1:1:1","season":1,"episode":1},{"id":"tt1:1:2","season":1,"episode":2},{"id":"tt1:1:3","season":1,"episode":3}]}}"#).unwrap();
        let meta = MetaPreview { id: "tt1".into(), kind: "series".into(), name: "S".into(), ..Default::default() };
        app.handle(&ctx, Msg::Episodes(meta, series, app.nav));
        assert_eq!(app.episode.as_ref().map(|v| v.id.as_str()), Some("tt1:1:1"));
        assert_eq!(app.play_key().map(|(k, _)| k).as_deref(), Some("series:tt1:1:1"));
        assert_eq!(next_episode(&app.episodes, "tt1:1:1").map(|v| v.id.as_str()), Some("tt1:1:2"));
        // Its saved stream plays (the meta request's own reply may be queued too).
        assert!(app.rx.try_iter().any(|m| matches!(m, Msg::Play(r, ..) if r.key == "series:tt1:1:1" && r.source == "https://x.example/1")));
    }

    #[test]
    fn resume_plays_its_stream_when_no_addon_lists_the_series() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let p = Progress { key: "series:tt1:1:1".into(), title: "E1".into(), source: "https://x.example/1".into(), position: 5.0, duration: 60.0, poster: None };
        // Through the API's play, like the Continue Watching play button.
        // It resumes though a later episode has the series' card.
        app.db.save_progress(&p).unwrap();
        std::thread::sleep(Duration::from_millis(2)); // Saved times are in milliseconds.
        app.db.save_progress(&Progress { key: "series:tt1:1:2".into(), ..p.clone() }).unwrap();
        app.reload_history();
        assert_eq!(app.recent.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), ["series:tt1:1:2"]);
        let (tx, _rx) = channel();
        app.handle(&ctx, Msg::Api(api::Call::Play { kind: "series".into(), id: "tt1:1:1".into(), name: None }, tx));
        assert!(matches!(&app.pending, Some((id, OnEpisodes::Resume(r))) if id == "tt1" && *r == p));
        app.handle(&ctx, Msg::NoEpisodes("tt1".into(), "no episodes for E1".into(), app.nav));
        assert!(app.pending.is_none() && app.error.is_none(), "{:?}", app.error);
        assert!(app.rx.try_iter().any(|m| matches!(m, Msg::Play(r, ..) if r.key == "series:tt1:1:1")));
        // A stale failure leaves the current request alone; opening a series page that fails still reports the error.
        app.pending = Some(("tt3".into(), OnEpisodes::Next(Start::Top)));
        app.handle(&ctx, Msg::NoEpisodes("tt3".into(), "no episodes for old".into(), app.nav - 1));
        app.handle(&ctx, Msg::NoEpisodes("tt2".into(), "no episodes for S".into(), app.nav));
        assert!(matches!(&app.pending, Some((id, OnEpisodes::Next(Start::Top))) if id == "tt3"));
        assert!(app.error.is_some());
    }

    #[test]
    fn starting_over_moves_the_saved_position_to_the_beginning() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let p = Progress { key: "movie:a".into(), title: "A".into(), source: "https://x.example/a".into(), position: 50.0, duration: 100.0, poster: None };
        app.db.save_progress(&p).unwrap();
        app.start_over(&ctx, p);
        assert_eq!(app.db.progress("movie:a").unwrap().map(|p| p.position), Some(0.0));
        assert!(app.rx.try_iter().any(|m| matches!(m, Msg::Play(r, ..) if r.key == "movie:a" && r.source == "https://x.example/a")));
    }

    #[test]
    fn a_font_name_counts_only_once_saved() {
        let (_dir, mut app) = test_app();
        app.font_entry = "Noto Se".into();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let shown = click_on(&mut app, &ctx, App::ui_settings, "Subtitles");
        assert!(shown.contains_key("Subtitle font") && app.sub_font.is_empty(), "{shown:?}");
    }

    #[test]
    fn truncated_posters_stay_out_of_the_disk_cache() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let base = test_addon::spawn(test_addon::Config { media_dir: Some(dir.path().into()), torrent: None }).unwrap();
        let url = format!("{base}/media/{}", test_addon::POSTER_FILE);
        let icon = include_bytes!("../assets/icon-128.png");
        // The header still reports valid dimensions even though the pixel data is incomplete.
        let truncated = &icon[..icon.len() / 2];
        stremflix_rs::addon::check_poster(truncated).unwrap();
        let mut jpeg = Vec::new();
        let rgb = image::load_from_memory(icon).unwrap().into_rgb8();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg).encode_image(&rgb).unwrap();
        let partial = &jpeg[..jpeg.len() / 2];
        stremflix_rs::addon::check_poster(partial).unwrap();
        for (body, expected) in [(truncated, None), (partial, None), (jpeg.as_slice(), Some(jpeg.as_slice()))] {
            std::fs::write(dir.path().join(test_addon::POSTER_FILE), body).unwrap();
            app.fetch_poster(&ctx, url.clone());
            let msg = app.rx.recv_timeout(Duration::from_secs(10)).unwrap();
            app.handle(&ctx, msg);
            assert_eq!(app.images.get(&url).as_deref(), expected);
        }
    }

    #[test]
    fn a_stored_poster_is_shown_without_the_network() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        // Nothing listens there, so only the disk can answer.
        let url = "http://127.0.0.1:9/p.png";
        app.images.put(url, include_bytes!("../assets/icon-128.png"));
        app.fetch_poster(&ctx, url.into());
        let msg = app.rx.recv_timeout(Duration::from_secs(10)).unwrap();
        app.handle(&ctx, msg);
        assert_eq!(app.posters[url].tex.as_ref().map(|t| t.resolution()), Some([128, 128]));
        // One that is no image is fetched instead, and fails here.
        let bad = "http://127.0.0.1:9/bad.png";
        app.images.put(bad, b"not an image");
        app.fetch_poster(&ctx, bad.into());
        let msg = app.rx.recv_timeout(Duration::from_secs(10)).unwrap();
        app.handle(&ctx, msg);
        assert!(app.posters[bad].failed);
    }

    #[test]
    fn hiding_the_window_keeps_the_images_of_the_last_page() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        // Frame 7 drew the page; the player, up since, drew the next episode's image.
        (app.page_frame, app.poster_frame) = (7, 9);
        for (key, used) in [("old", 3), ("page 1", 7), ("page 2", 7), ("up next", 9)] {
            app.posters.insert(key.into(), Poster { tex: None, failed: false, bytes: 10, loading: false, asked: 1.0, used: Cell::new(used), arrived: None });
        }
        app.show_window(&ctx, false);
        let mut left: Vec<&str> = app.posters.keys().map(String::as_str).collect();
        left.sort_unstable();
        assert_eq!(left, ["page 1", "page 2", "up next"]);
        assert!(app.trim_at.is_some(), "their memory goes back to the system");
    }

    #[test]
    fn casting_ends_when_there_is_no_next_episode_to_play() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let m = MetaPreview { id: "a".into(), kind: "movie".into(), name: "a".into(), ..Default::default() };
        let ends = [
            Msg::OpenFailed(0, "boom".into()),
            Msg::Streams(m.clone(), None, vec![], vec![], Autoplay::Next(None, None), 0),
            Msg::PickFile(request("k", "magnet:x", 0), vec![(0, "a.mkv".into(), 1)]),
        ];
        for (i, msg) in ends.into_iter().enumerate() {
            let nobody = stremflix_rs::cast::Device { id: "x".into(), name: "x".into(), addr: ([127, 0, 0, 1], 9).into(), kind: stremflix_rs::cast::Kind::Chromecast };
            {
                let _rt = app.rt.enter();
                app.cast.session = Some(stremflix_rs::cast::Session::start(nobody, Box::new(|| {})));
            }
            app.nav = 0;
            app.handle(&ctx, msg);
            assert!(app.cast.session.is_none(), "{i}");
        }
    }

    #[test]
    fn the_next_episode_plays_while_another_title_is_browsed() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let series = stremflix_rs::addon::parse_meta(br#"{"meta":{"id":"s","type":"series","name":"S","videos":[{"id":"s:1:1","season":1,"episode":1},{"id":"s:1:2","season":1,"episode":2}]}}"#).unwrap().videos;
        let second = Origin { meta: MetaPreview { id: "s".into(), kind: "series".into(), name: "S".into(), ..Default::default() }, episode: Some(series[1].clone()), episodes: series, ..Default::default() };
        let one = Stream { url: Some("https://x.example/2".into()), ..Default::default() };
        let played = |app: &mut App| app.rx.try_iter().find_map(|m| if let Msg::Play(r, ..) = m { Some(r) } else { None });
        app.handover = Some(Handover { key: second.key().0, on_page: false, sleep: None, lookup: None });
        app.begin_nav();
        // Whatever goes wrong or needs a choice in the main window is about the browsed title.
        let movie = MetaPreview { id: "a".into(), kind: "movie".into(), name: "a".into(), ..Default::default() };
        app.handle(&ctx, Msg::Error("boom".into()));
        app.handle(&ctx, Msg::Streams(movie.clone(), None, vec![], vec![], Autoplay::Only, 0));
        app.handle(&ctx, Msg::Streams(movie, None, vec![], vec![], Autoplay::Only, app.nav));
        app.handle(&ctx, Msg::Play(request("movie:a", "https://x.example/a", 0), "https://x.example/a".into(), None));
        app.handle(&ctx, Msg::PickFile(request("movie:a", "magnet:x", app.nav), vec![(0, "a.mkv".into(), 1)]));
        app.handle(&ctx, Msg::NextFailed("series:other".into(), "boom".into()));
        let nav = app.nav;
        app.quality = "1080p".into();
        let variant = |name: &str| Stream {
            url: Some(format!("https://x.example/{name}")),
            name: Some(name.into()),
            hints: stremflix_rs::addon::BehaviorHints { binge_group: Some("group".into()), ..Default::default() },
            ..Default::default()
        };
        app.play_next_from(&ctx, second.clone(), vec![variant("720p"), variant("1080p")], vec![], Some("group".into()), None);
        let r = played(&mut app).expect("the next episode is asked for");
        assert_eq!(r.source, "https://x.example/1080p");
        assert_eq!((r.key.as_str(), app.nav), ("series:s:1:2", nav), "the browsed page stays");
        app.begin_nav();
        assert!(app.wanted(&r), "browsing on doesn't drop it");
        app.handle(&ctx, Msg::NextFailed(r.key.clone(), "boom".into()));
        assert!(app.handover.is_none(), "its own failure ends it");
        // The player's window closed: nothing plays any more.
        app.handover = None;
        assert!(!app.wanted(&r));
        app.play_next_from(&ctx, second, vec![one], vec![], None, None);
        assert!(played(&mut app).is_none());
    }

    /// Two episodes, a movie and a file in the queue, in that order.
    fn queue_of_all_kinds(app: &mut App, dir: &std::path::Path) -> Vec<QueueItem> {
        let file = dir.join("clip.mkv");
        std::fs::write(&file, b"x").unwrap();
        let series = MetaPreview { id: "s".into(), kind: "series".into(), name: "S".into(), ..Default::default() };
        let v = |n: u32| Video { id: format!("s:1:{n}"), title: None, season: Some(1), episode: Some(n), released: None, thumbnail: None };
        let movie = MetaPreview { id: "m".into(), kind: "movie".into(), name: "M".into(), ..Default::default() };
        let items = vec![queued_title(&series, Some(&v(1))), queued_title(&series, Some(&v(2))), queued_title(&movie, None), queued_file(key::file(&file.to_string_lossy()), "clip", &file)];
        for i in &items {
            app.apply_queue_change(QueueChange::Add(i.clone(), Place::Last));
        }
        items
    }

    fn asked(app: &mut App) -> Option<Request> {
        app.rx.try_iter().find_map(|m| if let Msg::Play(r, ..) = m { Some(r) } else { None })
    }

    /// The next message a queued title's lookup answers with.
    fn looked_up(app: &mut App) -> Msg {
        loop {
            let m = app.rx.recv_timeout(Duration::from_secs(10)).unwrap();
            if matches!(m, Msg::QueuedStreams(_) | Msg::OpenFailed(..) | Msg::NextFailed(..)) {
                return m;
            }
        }
    }

    fn finish_switch(app: &mut App, ctx: &egui::Context) {
        while app.transition.is_some() {
            app.complete_phase(ctx);
        }
    }

    #[test]
    fn watch_statistics_follow_the_active_profile() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        click_on(&mut app, &ctx, App::ui_settings, "Watch statistics");
        click_on(&mut app, &ctx, App::ui_settings, "Track watch statistics");
        let mut clock = app::watch_stats::Clock::default();
        let now = Instant::now();
        for i in 0..=1 {
            let state = player::State { pos: 89.0 + i as f64, dur: 100.0, ..Default::default() };
            clock.observe(now + Duration::from_secs(i), &state, app.switches.watch_stats, false);
        }
        clock.save(&app.db, &mut app.watch_totals, &key::item("movie", "a")).unwrap();
        let saved = app::watch_stats::Totals::load(&app.db).unwrap();
        assert_ne!(saved, Default::default());
        app.request_profile(&ctx, "Other".into());
        finish_switch(&mut app, &ctx);
        assert!(!app.switches.watch_stats);
        assert_eq!(app.watch_totals, Default::default());
        app.request_profile(&ctx, String::new());
        finish_switch(&mut app, &ctx);
        assert!(app.switches.watch_stats);
        assert_eq!(app.watch_totals, saved);
        click_on(&mut app, &ctx, App::ui_settings, "Watch statistics");
        click_on(&mut app, &ctx, App::ui_settings, "Track watch statistics");
        assert!(!settings::WATCH_STATS.get(&app.db).unwrap());
        assert_eq!(app::watch_stats::Totals::load(&app.db).unwrap(), saved);
    }

    #[test]
    fn live_profile_switch_reloads_data_and_retires_only_profile_work() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let (desktop, events) = channel();
        app.desktop = events;
        let late = app.tx.clone();
        let task = app.rt.spawn(std::future::pending::<()>());
        let items = queue_of_all_kinds(&mut app, dir.path());
        app.search = "private".into();
        app.tab = Tab::Library;
        app.play(&ctx, "movie:old".into(), "Old".into(), "old.mp4".into(), vec![]);
        app.profile_new = "  Kids ".into();
        let profile = |app: &mut App, ui: &mut egui::Ui| { app.ui_profile(ui); };
        click_on(&mut app, &ctx, profile, "Create");
        finish_switch(&mut app, &ctx);
        assert_eq!(app.profile, "Kids");
        assert_eq!(profile::active(dir.path()), "Kids");
        assert!(app.play_queue.items().is_empty() && app.search.is_empty() && app.tab == Tab::Home);
        assert_eq!(app.queue.dir(), app.data_dir.join("downloads"));
        assert!(!dir.path().join("running").exists() && app.data_dir.join("running").exists());
        assert!(task.is_finished());
        assert!(late.send(Msg::Error("old result".into())).is_err());
        assert!(asked(&mut app).is_none());
        assert!(desktop.send(Msg::Link(String::new())).is_ok());
        assert!(matches!(app.desktop.try_recv(), Ok(Msg::Link(_))));
        settings::THEME_LIGHT.set(&app.db, &true).unwrap();
        app.profile_next.clear();
        click_on(&mut app, &ctx, profile, "Switch");
        finish_switch(&mut app, &ctx);
        assert_eq!(profile::active(dir.path()), "");
        assert_eq!(app.play_queue.items(), items);
        assert!(app.tab == Tab::Library && !app.light && app.notice.is_none());
        app.request_profile(&ctx, "Kids".into());
        finish_switch(&mut app, &ctx);
        assert!(app.light && app.notice.is_none());
    }

    #[test]
    fn live_profile_switch_requires_unlock_and_rechecks_the_lock_before_commit() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let kids = profile::dir(dir.path(), "Kids");
        let db = Db::open(&kids.join("stremflix-rs.db")).unwrap();
        settings::CHILD_PIN.set(&db, &"321".into()).unwrap();
        app.request_profile(&ctx, "Kids".into());
        finish_switch(&mut app, &ctx);
        assert!(app.locked());
        let profile = |app: &mut App, ui: &mut egui::Ui| { app.ui_profile(ui); };
        app.pin_entry = "123".into();
        let controls = click_on(&mut app, &ctx, profile, "Unlock");
        assert!(!controls.contains_key("Switch") && !controls.contains_key("Create"));
        app.request_profile(&ctx, String::new());
        assert!(app.transition.is_none() && app.locked());
        app.pin_entry = "321".into();
        click_on(&mut app, &ctx, profile, "Unlock");
        app.request_profile(&ctx, String::new());
        assert!(app.transition.is_some());
        app.set_child_pin(&ctx, "456".into());
        finish_switch(&mut app, &ctx);
        assert_eq!(profile::active(dir.path()), "Kids");
        assert!(app.locked() && app.profile == "Kids");
    }

    #[test]
    fn failed_live_profile_switch_keeps_the_session_and_startup_choice() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        app.request_profile(&ctx, "Current".into());
        finish_switch(&mut app, &ctx);
        let old = app.tx.clone();
        profile::prepare(dir.path(), "Broken").unwrap();
        std::fs::write(profile::dir(dir.path(), "Broken").join("stremflix-rs.db"), b"invalid database").unwrap();
        for name in ["Broken", "../invalid"] {
            app.request_profile(&ctx, name.into());
            finish_switch(&mut app, &ctx);
            assert!(app.error.take().is_some());
            assert_eq!(profile::active(dir.path()), "Current");
        }
        let marker = dir.path().join("profile");
        std::fs::remove_file(&marker).unwrap();
        std::fs::create_dir(&marker).unwrap();
        app.request_profile(&ctx, String::new());
        finish_switch(&mut app, &ctx);
        assert!(app.error.is_some() && app.profile == "Current");
        assert!(app.data_dir.join("running").exists() && !dir.path().join("running").exists());
        assert!(old.send(Msg::Error("still connected".into())).is_ok());
    }

    #[test]
    fn results_that_arrive_while_a_profile_loads_are_saved_to_the_old_one() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let m: Manifest = serde_json::from_str(r#"{"id":"a","name":"A","version":"1.0.0","resources":["stream"],"types":["movie"],"catalogs":[]}"#).unwrap();
        app.request_profile(&ctx, "Kids".into());
        app.tx.send(Msg::Installed("https://x.example/manifest.json".into(), m, None)).unwrap();
        finish_switch(&mut app, &ctx);
        assert!(app.profile == "Kids" && app.addons.is_empty());
        app.request_profile(&ctx, String::new());
        finish_switch(&mut app, &ctx);
        assert_eq!(app.addons.len(), 1);
    }

    #[test]
    fn a_profile_switch_keeps_the_update_offer_and_waits_for_an_install() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        app.update = Some(("https://x.example/release".into(), None));
        app.installing = true;
        app.request_profile(&ctx, "Kids".into());
        finish_switch(&mut app, &ctx);
        assert!(app.error.take().is_some() && app.profile.is_empty() && app.update.is_some());
        app.installing = false;
        app.request_profile(&ctx, "Kids".into());
        finish_switch(&mut app, &ctx);
        assert!(app.profile == "Kids" && app.update.is_some());
    }

    #[test]
    fn a_profile_switch_does_not_wait_for_a_long_scan() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let (release, scan) = channel::<()>();
        let task = app.rt.spawn_blocking(move || scan.recv_timeout(Duration::from_secs(60)));
        app.request_profile(&ctx, "Kids".into());
        finish_switch(&mut app, &ctx);
        assert!(app.profile == "Kids" && !task.is_finished());
        drop(release);
    }

    #[test]
    fn unreadable_history_blocks_a_switch_but_not_a_launch() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let path = profile::dir(dir.path(), "Damaged").join("stremflix-rs.db");
        profile::prepare(dir.path(), "Damaged").unwrap();
        drop(Db::open(&path).unwrap());
        rusqlite::Connection::open(&path).unwrap().execute_batch("ALTER TABLE watched RENAME COLUMN episodes TO lost").unwrap();
        app.request_profile(&ctx, "Damaged".into());
        finish_switch(&mut app, &ctx);
        assert!(app.error.is_some() && app.profile.is_empty());
        drop(app);
        profile::switch(dir.path(), "Damaged").unwrap();
        let app = App::new(dir.path().into(), vec![]).unwrap();
        assert!(app.error.is_some() && app.profile == "Damaged" && app.watched.is_empty());
    }

    #[test]
    fn the_queue_survives_a_restart_and_belongs_to_its_profile() {
        let (dir, mut app) = test_app();
        let items = queue_of_all_kinds(&mut app, dir.path());
        app.queue_act(&Default::default(), QueueAct::Swap(items[1].key.clone(), items[2].key.clone()));
        let want = [&items[0], &items[2], &items[1], &items[3]].map(|i| i.clone());
        drop(app);
        let app = App::new(dir.path().into(), vec![]).unwrap();
        assert_eq!(app.play_queue.items(), want);
        drop(app);
        profile::switch(dir.path(), "Other").unwrap();
        assert!(App::new(dir.path().into(), vec![]).unwrap().play_queue.items().is_empty());
    }

    #[test]
    fn a_queued_item_stays_until_it_plays_and_a_missing_file_is_passed_over() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let items = queue_of_all_kinds(&mut app, dir.path());
        app.queue_act(&ctx, QueueAct::Remove(items[0].key.clone()));
        app.queue_act(&ctx, QueueAct::Remove(items[1].key.clone()));
        // The last source was a download, but a directory has taken its place.
        let replaced = dir.path().join("replaced.mkv");
        std::fs::create_dir(&replaced).unwrap();
        app.db.save_progress(&Progress {
            key: items[2].key.clone(), title: "M".into(), source: replaced.to_string_lossy().into_owned(),
            position: 5.0, duration: 100.0, poster: None,
        }).unwrap();
        // No addon has streams for the movie: its page opens, and it stays queued.
        assert!(app.play_next_queued(&ctx));
        let found = looked_up(&mut app);
        app.handle(&ctx, found);
        assert!(app.choosing && asked(&mut app).is_none());
        assert_eq!(app.selected.as_ref().map(|(m, ..)| m.id.as_str()), Some("m"));
        assert!(app.play_queue.contains("movie:m"));
        app.queue_act(&ctx, QueueAct::Remove("movie:m".into()));
        assert!(app.play_next_queued(&ctx));
        assert_eq!(asked(&mut app).map(|r| (r.key, r.source)), Some((items[3].key.clone(), dir.path().join("clip.mkv").to_string_lossy().into_owned())));
        // A file that is gone is passed over, but stays listed: its drive may come back.
        std::fs::remove_file(dir.path().join("clip.mkv")).unwrap();
        let key = key::file(&replaced.to_string_lossy());
        app.apply_queue_change(QueueChange::Add(queued_file(key.clone(), "replaced", &replaced), Place::Last));
        app.queue_files = Default::default();
        app.check_queue_files(&ctx);
        let missing = loop {
            if let m @ Msg::QueueFiles(_) = app.rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                break m;
            }
        };
        app.handle(&ctx, missing);
        assert!(!app.play_next_queued(&ctx));
        assert!(app.play_queue.contains(&items[3].key) && app.play_queue.contains(&key));
        app.queue_act(&ctx, QueueAct::Clear);
        assert!(app.play_queue.items().is_empty() && settings::PLAY_QUEUE.get(&app.db).unwrap().items().is_empty());
        assert!(!app.play_next_queued(&ctx), "nothing queued: the caller goes on as without a queue");
    }

    #[test]
    fn a_queued_title_plays_its_saved_stream_then_the_binge_group_then_the_only_one() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let base = test_addon::spawn(test_addon::Config::default()).unwrap();
        let url = format!("{base}/manifest.json");
        let m = app.rt.block_on(app.client.fetch_manifest(&url)).unwrap();
        app.addons = vec![(url, m)];
        let meta = MetaPreview { id: test_addon::META_ID.into(), kind: "movie".into(), name: "Test Pattern".into(), ..Default::default() };
        app.sleep = Some(Sleep::Timed(Instant::now() + Duration::from_secs(600), 30));
        let sleep = app.sleep;
        app.queue_act(&ctx, QueueAct::Play(queued_title(&meta, None)));
        let found = looked_up(&mut app);
        app.handle(&ctx, found);
        // hashed_subs asks the subtitle addon first.
        let r = loop {
            if let Msg::Play(r, ..) = app.rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                break r;
            }
        };
        assert_eq!((r.source, r.sleep), (format!("{base}/media/{}", test_addon::VIDEO_FILE), sleep), "the only stream, and the sleep timer runs on");
        // Browsing on drops the lookup.
        app.queue_act(&ctx, QueueAct::Play(queued_title(&meta, None)));
        let found = looked_up(&mut app);
        app.close_details();
        app.handle(&ctx, found);
        assert!(app.selected.is_none() && app.handover.is_none());

        let ep = queue_of_all_kinds(&mut app, dir.path()).remove(0);
        let stream = |u: &str, g: Option<&str>| Stream { url: Some(u.into()), hints: stremflix_rs::addon::BehaviorHints { binge_group: g.map(String::from), ..Default::default() }, ..Default::default() };
        let two = vec![stream("https://x.example/sd", Some("sd")), stream("https://x.example/hd", Some("hd"))];
        settings::BINGE_GROUP.set_at(&app.db, "series:s", &Some("hd".into())).unwrap();
        let mut play = |saved: Option<&str>, locked: &str| {
            app.child_pin = locked.into();
            let What::Title { meta, episode } = ep.what.clone() else { unreachable!() };
            let nav = Some(app.begin_nav());
            let origin = Origin { meta, episode, ..Default::default() };
            app.play_queued_from(&ctx, QueuedStreams { origin, meta: None, streams: two.clone(), subs: vec![], saved: saved.map(String::from), sleep: None, nav });
            asked(&mut app).map(|r| r.source)
        };
        assert_eq!(play(None, "").as_deref(), Some("https://x.example/hd"));
        assert_eq!(play(Some("https://x.example/sd"), "").as_deref(), Some("https://x.example/sd"), "the one it was last played from");
        assert_eq!(play(Some("https://x.example/old"), "").as_deref(), Some("https://x.example/hd"), "no longer offered, so perhaps expired");
        settings::BINGE_GROUP.set_at(&app.db, "series:s", &None).unwrap();
        let mut play = |locked: &str| {
            app.child_pin = locked.into();
            let What::Title { meta, episode } = ep.what.clone() else { unreachable!() };
            let nav = Some(app.begin_nav());
            let origin = Origin { meta, episode, ..Default::default() };
            app.play_queued_from(&ctx, QueuedStreams { origin, meta: None, streams: two.clone(), subs: vec![], saved: Some("https://x.example/old".into()), sleep: None, nav });
            asked(&mut app).map(|r| r.source)
        };
        assert_eq!(play("").as_deref(), Some("https://x.example/old"), "rather than ask");
        assert_eq!(play("1234"), None, "a child-safe profile takes only what its addons offer");
    }

    #[test]
    fn picking_another_queued_item_during_a_lookup_keeps_the_timer_and_outlives_the_first_reply() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let items = queue_of_all_kinds(&mut app, dir.path());
        let sleep = Some(Sleep::Timed(Instant::now() + Duration::from_secs(600), 30));
        // As after a video ended.
        app.handover = Some(Handover { key: "movie:before".into(), on_page: true, sleep, lookup: None });
        app.queue_act(&ctx, QueueAct::Play(items[2].clone()));
        let first = looked_up(&mut app);
        // The same one again, then another.
        for next in [&items[2], &items[3]] {
            app.queue_act(&ctx, QueueAct::Play(next.clone()));
            app.handle(&ctx, Msg::OpenFailed(app.nav - 1, "boom".into()));
            assert!(app.handover.as_ref().is_some_and(|h| h.key == next.key) && app.error.is_none());
        }
        // The first one's reply, and a stream of it that was already being opened.
        let late = request(&items[2].key, "https://x.example/m", app.nav - 1);
        for stale in [first, Msg::Play(late, "https://x.example/m".into(), None)] {
            app.handle(&ctx, stale);
            assert!(app.handover.as_ref().is_some_and(|h| h.key == items[3].key));
        }
        assert_eq!(asked(&mut app).map(|r| (r.key, r.sleep)), Some((items[3].key.clone(), sleep)));
    }

    #[test]
    fn a_locked_queue_checks_each_episode_against_visible_stream_addons() {
        let (dir, mut app) = test_app();
        let items = queue_of_all_kinds(&mut app, dir.path());
        app.child_pin = "1234".into();
        let manifest = stremflix_rs::addon::parse_manifest(br#"{"id":"a","version":"1","name":"A","resources":["stream"],"types":["series"],"idPrefixes":["s:1:2"]}"#).unwrap();
        app.addons.push(("a".into(), manifest));
        assert_eq!(app.shown_queue().collect::<Vec<_>>(), [&items[1], &items[3]]);
        assert_eq!(app.next_queued(), Some(&items[1]));
        app.queue_act(&Default::default(), QueueAct::Clear);
        app.child_pin.clear();
        assert_eq!(app.shown_queue().collect::<Vec<_>>(), [&items[0], &items[2]]);
    }

    #[test]
    fn a_child_safe_profile_neither_shows_nor_clears_items_of_hidden_addons() {
        let (dir, mut app) = test_app();
        let items = queue_of_all_kinds(&mut app, dir.path());
        assert_eq!(app.shown_queue().count(), 4);
        app.child_pin = "1234".into();
        assert_eq!(app.shown_queue().map(|i| &i.key).collect::<Vec<_>>(), [&items[3].key], "no addon it sees has the titles");
        assert_eq!(app.next_queued(), Some(&items[3]));
        app.queue_act(&Default::default(), QueueAct::Clear);
        app.child_pin.clear();
        assert_eq!(app.shown_queue().count(), 3, "they are back after unlocking");
    }

    #[test]
    fn the_queue_list_reorders_removes_and_clears() {
        let (dir, mut app) = test_app();
        let items = queue_of_all_kinds(&mut app, dir.path());
        let ctx = egui::Context::default();
        let page = |app: &mut App, ui: &mut egui::Ui| {
            let shown: Vec<_> = app.shown_queue().collect();
            if let Some(act) = queue_list(ui, &shown, &app.queue_files, 400.0) {
                app.queue_act(ui.ctx(), act);
            }
        };
        let order = |app: &App| app.play_queue.items().iter().map(|i| items.iter().position(|x| x == i).unwrap()).collect::<Vec<_>>();
        click_on(&mut app, &ctx, page, "Move clip up");
        click_on(&mut app, &ctx, page, "Move S S1E1 down");
        assert_eq!(order(&app), [1, 0, 3, 2]);
        click_on(&mut app, &ctx, page, "Remove M from the queue");
        assert_eq!(order(&app), [1, 0, 3]);
        click_on(&mut app, &ctx, page, "Clear queue");
        click_on(&mut app, &ctx, page, "No");
        assert_eq!(order(&app), [1, 0, 3]);
        click_on(&mut app, &ctx, page, "Clear queue");
        let seen = click_on(&mut app, &ctx, page, "Yes");
        assert!(order(&app).is_empty() && !seen.contains_key("Clear queue"), "{seen:?}");
    }

    #[test]
    fn a_download_asks_for_files_once_and_after_an_open_picker() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let magnet = |c: &str| format!("magnet:?xt=urn:btih:{}", c.repeat(40));
        let files = || vec![(0, "a.mkv".into(), 2), (1, "b.mkv".into(), 1)];
        let d = |id: &str| download_of(id, id.into(), None);
        app.download_stream(&ctx, d("movie:a"), magnet("a"), vec![], None);
        assert!(app.notice.is_some(), "the click shows");
        app.download_stream(&ctx, d("movie:a"), magnet("a"), vec![], None);
        assert_eq!(app.listing.len(), 1, "a second click asks nothing");
        app.handle(&ctx, Msg::PickFile(request("movie:b", "magnet:b", app.nav), files()));
        app.handle(&ctx, Msg::PickDownloads(d("movie:a"), magnet("a"), files(), None));
        assert!(app.file_pick.as_ref().is_some_and(FilePick::plays), "the open picker stays");
        assert!(app.listing.is_empty() && app.more_picks.len() == 1);
        // The other way round: neither browsing nor a file to play drops a download's open picker.
        app.file_pick = app.more_picks.pop_front();
        app.begin_nav();
        assert!(app.file_pick.is_some());
        app.handle(&ctx, Msg::PickFile(request("movie:b", "magnet:b", app.nav), files()));
        assert!(app.file_pick.as_ref().is_some_and(FilePick::plays) && app.more_picks.len() == 1);
        app.begin_nav();
        assert!(app.file_pick.is_none(), "browsing on drops the file to play");
    }

    #[test]
    fn cancelling_a_file_pick_leaves_the_next_episodes_torrent_running() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let src = dir.path().join("a.mkv");
        std::fs::write(&src, vec![7u8; 64 * 1024]).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let engine = rt.block_on(async {
            let t = librqbit::create_torrent(&src, Default::default(), &librqbit::spawn_utils::BlockingSpawner::new(1)).await.unwrap();
            let file = dir.path().join("a.torrent");
            std::fs::write(&file, t.as_bytes().unwrap()).unwrap();
            // Without a cache a stopped torrent is deleted.
            let o = torrent::Options { dht: false, cache: 0, profile: torrent::Profile::Default, limits: (0, 0), seed: Default::default(), listen: Default::default() };
            let engine = TorrentEngine::start(dir.path().join("dl"), o).await.unwrap();
            engine.stream_url(file.to_str().unwrap(), false).await.unwrap();
            engine
        });
        assert!(app.torrent.set(engine.clone()).is_ok());
        // Whether every release asked so far, and one more that keeps the torrent, leaves it there.
        let id = engine.list()[0].id;
        let there = || {
            rt.block_on(engine.release_except(Some(id)));
            !engine.list().is_empty()
        };
        app.handover = Some(Handover { key: "series:s:1:2".into(), on_page: false, sleep: None, lookup: None });
        app.handle(&ctx, Msg::PickFile(request("movie:b", "magnet:b", app.nav), vec![(0, "b.mkv".into(), 1)]));
        app.clear_file_pick();
        assert!(there(), "still wanted by the next episode");
        app.handle(&ctx, Msg::NextFailed("series:s:1:2".into(), "boom".into()));
        assert!(!there(), "nothing is left to play it");
        // The same through the main window's page.
        rt.block_on(engine.stream_url(dir.path().join("a.torrent").to_str().unwrap(), false)).unwrap();
        let id = engine.list()[0].id;
        app.handover = Some(Handover { key: "movie:c".into(), on_page: true, sleep: None, lookup: None });
        app.handle(&ctx, Msg::OpenFailed(app.nav, "boom".into()));
        rt.block_on(engine.release_except(Some(id)));
        assert!(engine.list().is_empty());
    }

    #[test]
    fn failed_lookups_only_affect_the_title_still_opening() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let manifest = stremflix_rs::addon::parse_manifest(br#"{"id":"t","name":"Dead","version":"1","resources":["stream"],"types":["movie"]}"#).unwrap();
        app.addons.push(("http://127.0.0.1:1/manifest.json".into(), manifest));
        let movie = |name: &str| MetaPreview { id: name.into(), kind: "movie".into(), name: name.into(), ..Default::default() };
        let receive = |app: &App| app.rx.recv_timeout(Duration::from_secs(5)).unwrap();
        app.open_meta(&ctx, movie("First"), false);
        let old = app.nav;
        let failure = receive(&app);
        app.open_meta(&ctx, movie("Second"), false);
        for msg in [
            failure,
            Msg::NoEpisodes("s".into(), "earlier series".into(), old),
            Msg::PlayFailed(request("movie:First", "https://x.example/a", old), "earlier stream".into()),
        ] {
            app.handle(&ctx, msg);
            assert_eq!(app.loading(), Some("Second"));
            assert!(app.error.is_none(), "{:?}", app.error);
        }
        app.handle(&ctx, Msg::Error("import failed".into()));
        assert_eq!(app.error.as_deref(), Some("import failed"));
        assert_eq!(app.loading(), Some("Second"));
        app.handle(&ctx, receive(&app));
        assert_eq!(app.loading(), None);
        assert!(app.error.as_deref().is_some_and(|e| e.contains("no streams")));
    }

    #[test]
    fn leaving_a_loading_title_prevents_late_autoplay() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        for destination in [Tab::Home, Tab::Library] {
            let movie = MetaPreview { id: "m".into(), kind: "movie".into(), name: "Movie".into(), ..Default::default() };
            app.quick_play(&ctx, movie.clone());
            let nav = app.nav;
            assert_eq!(app.loading(), Some("Movie"));
            if destination == Tab::Home {
                app.go_back();
            } else {
                app.go_tab(destination);
            }
            assert!(app.loading().is_none());
            let stream = Stream { url: Some("https://x.example/m".into()), ..Default::default() };
            app.handle(&ctx, Msg::Streams(movie, None, vec![stream], vec![], Autoplay::Top(None), nav));
            assert!(app.tab == destination && app.selected.is_none());
            assert!(!app.rx.try_iter().any(|msg| matches!(msg, Msg::Play(..))));
        }
    }

    #[test]
    fn stale_replies_are_dropped() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let m = |id: &str| MetaPreview { id: id.into(), kind: "movie".into(), name: id.into(), ..Default::default() };
        app.nav = 2;
        app.handle(&ctx, Msg::Streams(m("a"), None, vec![], vec![], Autoplay::Off, 1));
        assert!(app.selected.is_none(), "reply for an older navigation");
        let series = stremflix_rs::addon::parse_meta(br#"{"meta":{"id":"s","type":"series","name":"S","videos":[{"id":"s:1:1","season":1,"episode":1}]}}"#).unwrap();
        app.handle(&ctx, Msg::Episodes(MetaPreview { kind: "series".into(), ..m("s") }, series, 1));
        assert!(app.selected.is_none() && app.episodes.is_empty());
        app.handle(&ctx, Msg::Play(request("movie:a", "https://x.example/a", 1), "https://x.example/a".into(), None));
        assert!(app.player.is_none());
        app.handle(&ctx, Msg::Streams(m("b"), None, vec![], vec![], Autoplay::Off, 2));
        assert_eq!(app.selected.as_ref().map(|(m, ..)| m.id.as_str()), Some("b"), "current reply applies");
    }

    #[test]
    fn a_rescan_reply_for_a_removed_folder_is_dropped() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let item = LibraryItem { path: "/a/1.mp4".into(), title: "1".into() };
        app.handle(&ctx, Msg::Scanned("/a".into(), true, Ok(LibraryScan { items: vec![item.clone()], ..Default::default() })));
        assert!(app.library.is_empty() && app.library_folders.is_empty(), "folder was removed before the reply");
        app.handle(&ctx, Msg::Scanned("/a".into(), false, Ok(LibraryScan { items: vec![item], ..Default::default() })));
        assert_eq!(app.library_folders, ["/a"], "adding a folder still works");
    }

    #[test]
    fn unaired_episodes_say_when_they_air() {
        assert_eq!(episode_date(Some("2026-11-20T00:00:00.000Z"), "2026-11-13"), "Airs 2026-11-20");
        assert_eq!(episode_date(Some("2026-11-13T23:00:00.000Z"), "2026-11-13"), "2026-11-13", "today has aired");
        assert_eq!(episode_date(Some("2019-01-02"), "2026-11-13"), "2019-01-02");
        assert_eq!(episode_date(None, "2026-11-13"), "");
    }

    #[test]
    fn a_title_is_loading_until_its_reply_or_another_navigation() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let m = MetaPreview { id: "a".into(), kind: "movie".into(), name: "A".into(), ..Default::default() };
        app.open_streams(&ctx, m.clone(), None, Autoplay::Off);
        assert_eq!(app.loading(), Some("A"));
        app.handle(&ctx, Msg::Streams(m.clone(), None, vec![], vec![], Autoplay::Off, app.nav));
        assert_eq!(app.loading(), None);
        app.open_streams(&ctx, m.clone(), None, Autoplay::Off);
        app.close_details();
        assert_eq!(app.loading(), None, "Back left the request behind");
        app.open_streams(&ctx, m, None, Autoplay::Off);
        app.handle(&ctx, Msg::OpenFailed(app.nav, "boom".into()));
        assert_eq!(app.loading(), None);
    }

    #[test]
    fn back_returns_to_the_browsing_tab() {
        let (_dir, mut app) = test_app();
        for origin in [Tab::Discover, Tab::Library] {
            app.go_tab(origin);
            app.enter_title();
            app.selected = Some((MetaPreview::default(), vec![], vec![]));
            app.go_back();
            assert!(app.tab == origin && app.selected.is_none() && !app.scroll_top);
        }
    }

    #[test]
    fn resuming_a_series_remembers_the_browsing_tab() {
        let (_dir, mut app) = test_app();
        app.go_tab(Tab::Library);
        app.resume(&Default::default(), Progress { key: "series:tt1:1:1".into(), title: "E1".into(), source: String::new(), position: 5.0, duration: 60.0, poster: None });
        assert!(app.tab == Tab::Home);
        app.go_back();
        assert!(app.tab == Tab::Library);
    }

    #[test]
    fn muted_episode_notifications_still_record_new_releases() {
        let (_dir, mut app) = test_app();
        let m = MetaPreview { kind: "series".into(), id: "tt1".into(), name: "Show".into(), ..Default::default() };
        app.toggle_saved(&m);
        app.notify_eps = false;
        app.notified = vec!["tt1:".into()];
        app.calendar_pending = 1;
        let video = Video {
            id: "ep1".into(), season: Some(1), episode: Some(1), released: Some(date_string(unix_days() - 1)),
            title: None, thumbnail: None,
        };
        app.handle(&egui::Context::default(), Msg::NewEpisodes(app.new_eps_gen, m, Some(vec![video])));
        assert!(app.notice.is_none());
        assert_eq!(settings::NOTIFIED_EPS.get(&app.db).unwrap(), ["tt1:", "tt1:ep1"]);
        assert_eq!(app.new_episodes[0].1[0].id, "ep1");
    }

    #[test]
    fn a_failed_refresh_for_a_removed_series_ignores_a_saved_movie_with_the_same_id() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let series = MetaPreview { kind: "series".into(), id: "src:1".into(), name: "Show".into(), ..Default::default() };
        assert!(app.toggle_saved(&series));
        assert!(app.toggle_saved(&MetaPreview { kind: "movie".into(), ..series.clone() }));
        app.fetch_new_episodes(&ctx);
        assert!(app.toggle_saved(&series));
        app.handle(&ctx, Msg::NewEpisodes(app.new_eps_gen, series, None));
        assert_eq!(app.calendar_pending, 0);
        assert!(!app.calendar_failed);
    }

    #[test]
    fn calendar_distinguishes_loading_failure_and_empty_results() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let m = MetaPreview { kind: "series".into(), id: "tt1".into(), name: "Show".into(), ..Default::default() };
        app.toggle_saved(&m);
        app.library_section = app::library_page::LibrarySection::Calendar;
        let visible = |app: &mut App, text: &str| labels(app, App::ui_library).iter().any(|l| l == text);
        app.fetch_new_episodes(&ctx);
        assert!(visible(&mut app, "Checking upcoming episodes…"));
        app.handle(&ctx, Msg::NewEpisodes(app.new_eps_gen, m.clone(), None));
        assert!(visible(&mut app, "Retry"));
        app.fetch_new_episodes(&ctx);
        app.handle(&ctx, Msg::NewEpisodes(app.new_eps_gen, m, Some(vec![])));
        assert!(visible(&mut app, "No upcoming episodes for saved series in the next 30 days."));
    }

    #[test]
    fn deleting_a_folder_requires_confirmation() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        app.lib_list = Some(app.db.create_list("Weekend").unwrap());
        app.reload_saved();
        let click = |app: &mut App, label| click_on(app, &ctx, App::ui_library, label);
        click(&mut app, "Delete folder");
        click(&mut app, "No");
        assert_eq!(app.db.lists().unwrap().len(), 1);
        click(&mut app, "Delete folder");
        click(&mut app, "Yes");
        assert!(app.db.lists().unwrap().is_empty());
    }

    #[test]
    fn empty_home_and_failed_search_offer_retry() {
        let (_dir, mut app) = test_app();
        let row = || Row { title: "Catalog".into(), src: Default::default(), page: Paged::default(), error: None };
        app.rows = vec![row()];
        assert!(!labels(&mut app, App::ui_home).iter().any(|l| l == "Retry"));
        app.rows[0].page.first(vec![]);
        assert!(labels(&mut app, App::ui_home).iter().any(|l| l == "Retry"));
        let mut rows = vec![row(), row()];
        for r in &mut rows {
            r.page.first(vec![]);
        }
        app.search_page = Some(SearchPage { query: "q".into(), rows, failed: vec!["offline".into()] });
        let shown = labels(&mut app, App::ui_home);
        assert!(shown.iter().any(|l| l == "Retry") && !shown.iter().any(|l| l == "No results."));
    }

    #[test]
    fn home_on_home_leaves_the_title_page() {
        let (_dir, mut app) = test_app();
        let m = MetaPreview { id: "a".into(), kind: "movie".into(), name: "a".into(), ..Default::default() };
        app.selected = Some((m, vec![], vec![]));
        app.tab = Tab::Library;
        app.go_tab(Tab::Home);
        assert!(app.selected.is_some(), "coming back from another tab returns to the title");
        app.go_tab(Tab::Home);
        assert!(app.selected.is_none());
    }

    #[test]
    fn back_closes_the_title_then_the_search_page() {
        let (_dir, mut app) = test_app();
        let m = MetaPreview { id: "a".into(), kind: "movie".into(), name: "a".into(), ..Default::default() };
        app.go_tab(Tab::Discover);
        app.enter_search(SearchPage { query: "q".into(), rows: vec![], failed: vec![] });
        app.handle(&Default::default(), Msg::Streams(m, None, vec![], vec![], Autoplay::Off, app.nav));
        app.go_back();
        assert!(app.selected.is_none() && app.search_page.is_some());
        app.go_back();
        assert!(app.search_page.is_none() && app.tab == Tab::Discover);
    }

    #[test]
    fn back_keeps_movie_details_that_arrive_during_or_after_search() {
        let ctx = egui::Context::default();
        for before_back in [true, false] {
            let (_dir, mut app) = test_app();
            let movie = MetaPreview { kind: "movie".into(), id: "m".into(), name: "m".into(), ..Default::default() };
            app.open_meta(&ctx, movie.clone(), false);
            app.handle(&ctx, Msg::Streams(movie, None, vec![], vec![], Autoplay::Off, app.nav));
            app.enter_search(SearchPage { query: "q".into(), rows: vec![], failed: vec![] });
            let reply = Msg::Details(stremflix_rs::addon::parse_meta(br#"{"meta":{"id":"m","type":"movie","name":"Movie"}}"#).unwrap());
            if before_back {
                app.handle(&ctx, reply);
                app.go_back();
            } else {
                app.go_back();
                app.handle(&ctx, reply);
            }
            assert_eq!(app.selected_details().unwrap().name, "Movie");
            assert_eq!(app.selected.as_ref().unwrap().0.name, "Movie");
        }
    }

    #[test]
    fn the_picker_keeps_the_clicked_stream_when_urls_match() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let movie = MetaPreview { kind: "movie".into(), id: "a".into(), name: "A".into(), ..Default::default() };
        let first = Stream { name: Some("720p".into()), url: Some("https://x.example/video".into()), ..Default::default() };
        let mut picked = Stream { name: Some("1080p".into()), ..first.clone() };
        picked.hints.request_headers = vec![("Referer".into(), "https://hd.example/".into())];
        picked.hints.demuxer = Some("hls");
        let subs = vec![("https://x.example/title.srt".into(), "eng".into())];
        app.handle(&ctx, Msg::Streams(movie, None, vec![first, picked.clone()], subs.clone(), Autoplay::Off, app.nav));
        click_on(&mut app, &ctx, App::ui_home, "Quality");
        click_on(&mut app, &ctx, App::ui_home, "1080p");
        click_on(&mut app, &ctx, App::ui_home, "Play 1080p");
        let r = asked(&mut app).unwrap();
        assert_eq!(r.origin.unwrap().stream, Some(picked));
        assert_eq!(r.subs, subs);
    }

    #[test]
    fn picker_filters_stay_with_the_list_and_play_the_visible_source() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let open = |app: &mut App, id: &str, names: &[&str]| {
            let movie = MetaPreview { kind: "movie".into(), id: id.into(), name: id.into(), ..Default::default() };
            let streams = names.iter().map(|name| Stream {
                name: Some(name.to_string()), url: Some(format!("https://x.example/{id}/{name}")), ..Default::default()
            }).collect();
            app.handle(&ctx, Msg::Streams(movie, None, streams, vec![], Autoplay::Off, app.nav));
        };
        let filter = |app: &mut App| {
            click_on(app, &ctx, App::ui_home, "Quality");
            click_on(app, &ctx, App::ui_home, "1080p")
        };
        open(&mut app, "first", &["720p", "1080p"]);
        let shown = filter(&mut app);
        assert!(!shown.contains_key("Play 720p") && shown.contains_key("Play 1080p"));
        assert!(click_on(&mut app, &ctx, App::ui_home, "Reset").contains_key("Play 720p"));
        filter(&mut app);
        open(&mut app, "second", &["480p"]);
        assert!(page_frame(&ctx, vec![], |ui| app.ui_home(ui)).contains_key("Play 480p"));
        filter(&mut app);
        app.go_back();
        assert!(page_frame(&ctx, vec![], |ui| app.ui_home(ui)).contains_key("Play 720p"));
        filter(&mut app);
        click_on(&mut app, &ctx, App::ui_home, "Play 1080p");
        assert_eq!(asked(&mut app).unwrap().source, "https://x.example/first/1080p");
    }

    #[test]
    fn back_retraces_titles_episode_streams_and_series() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        app.go_tab(Tab::Library);
        app.enter_title();
        let show = MetaPreview { kind: "series".into(), id: "s".into(), name: "Show".into(), ..Default::default() };
        let full = stremflix_rs::addon::parse_meta(br#"{"meta":{"id":"s","type":"series","name":"Show","videos":[{"id":"s:2:1","season":2,"episode":1}]}}"#).unwrap();
        app.handle(&ctx, Msg::Episodes(show.clone(), full, app.nav));
        let episode = app.episodes[0].clone();
        app.handle(&ctx, Msg::Streams(show.clone(), Some(episode.clone()), vec![Stream::default()], vec![], Autoplay::Off, app.nav));
        let movie = MetaPreview { kind: "movie".into(), id: "m".into(), ..Default::default() };
        app.details_want = Some((movie.kind.clone(), movie.id.clone()));
        app.handle(&ctx, Msg::Details(stremflix_rs::addon::parse_meta(br#"{"meta":{"id":"m","type":"movie","name":"Movie"}}"#).unwrap()));
        app.handle(&ctx, Msg::Streams(movie, None, vec![], vec![], Autoplay::Off, app.nav));
        assert_eq!(app.selected_details().unwrap().id, "m");
        app.go_back();
        assert_eq!(app.selected_details().unwrap().id, "s");
        assert!(app.episode.as_ref() == Some(&episode));
        assert_eq!(app.selected.as_ref().unwrap().1.len(), 1);
        let nav = app.nav;
        app.go_back();
        app.handle(&ctx, Msg::Streams(show, Some(episode), vec![], vec![], Autoplay::Off, nav));
        assert!(app.episode.is_none() && app.selected.as_ref().unwrap().1.is_empty());
        assert_eq!(app.season, Some(2));
        assert_eq!(app.episodes.len(), 1);
        app.go_back();
        assert!(app.tab == Tab::Library && app.selected.is_none());
    }

    #[test]
    fn resuming_keeps_the_saved_binge_group() {
        let (_dir, mut app) = test_app();
        let m = MetaPreview { id: "s".into(), kind: "series".into(), name: "S".into(), ..Default::default() };
        let v: Video = serde_json::from_str(r#"{"id":"s:1:1","season":1,"episode":1}"#).unwrap();
        let hd = Stream { url: Some("https://x.example/a".into()), hints: stremflix_rs::addon::BehaviorHints { binge_group: Some("hd".into()), ..Default::default() }, ..Default::default() };
        let plain = Stream { url: Some("https://x.example/b".into()), ..Default::default() };
        app.episode = Some(v);
        app.selected = Some((m.clone(), vec![hd, plain], vec![]));
        app.remember_episode_stream(&app.origin("series:s:1:1", "https://x.example/a", None).unwrap());
        assert_eq!(app.saved_binge(&m).as_deref(), Some("hd"));
        app.selected = Some((m.clone(), vec![], vec![]));
        app.remember_episode_stream(&app.origin("series:s:1:1", "https://x.example/a", None).unwrap());
        assert_eq!(app.saved_binge(&m).as_deref(), Some("hd"), "resume has no stream list");
        app.selected.as_mut().unwrap().1 = vec![Stream { url: Some("https://x.example/b".into()), ..Default::default() }];
        app.remember_episode_stream(&app.origin("series:s:1:1", "https://x.example/b", None).unwrap());
        assert_eq!(app.saved_binge(&m), None, "a known stream without a group clears it");
    }

    #[test]
    fn autoplay_keeps_the_group_hints_when_streams_share_a_url() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let meta = MetaPreview { id: "a".into(), kind: "movie".into(), name: "a".into(), ..Default::default() };
        let first = Stream { url: Some("https://x.example/a".into()), ..Default::default() };
        let mut hd = first.clone();
        hd.hints.binge_group = Some("hd".into());
        hd.hints.request_headers = vec![("Referer".into(), "https://hd.example/".into())];
        hd.hints.demuxer = Some("hls");
        let streams = vec![first.clone(), hd.clone()];
        for mode in [Autoplay::Top(Some("hd".into())), Autoplay::Next(Some("hd".into()), None)] {
            let nav = app.nav;
            app.handle(&ctx, Msg::Streams(meta.clone(), None, streams.clone(), vec![], mode, nav));
            let request = asked(&mut app).unwrap();
            assert_eq!(request.origin.unwrap().stream.as_ref(), Some(&hd));
        }
        let origin = Origin { meta, ..Default::default() };
        let key = origin.key().0;
        app.handover = Some(Handover { key: key.clone(), on_page: false, sleep: None, lookup: None });
        app.play_next_from(&ctx, origin.clone(), streams.clone(), vec![], Some("hd".into()), None);
        assert_eq!(asked(&mut app).unwrap().origin.unwrap().stream.as_ref(), Some(&hd));
        for (group, expected) in [("hd", &hd), ("missing", &first)] {
            settings::BINGE_GROUP.set_at(&app.db, &key, &Some(group.into())).unwrap();
            app.play_queued_from(&ctx, QueuedStreams {
                origin: origin.clone(), meta: None, streams: streams.clone(), subs: vec![], saved: first.source(), sleep: None, nav: None,
            });
            assert_eq!(asked(&mut app).unwrap().origin.unwrap().stream.as_ref(), Some(expected));
        }
    }

    #[test]
    fn sleep_timer_rides_the_autoplay_chain_only() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let m = MetaPreview { id: "a".into(), kind: "movie".into(), name: "a".into(), ..Default::default() };
        let one = Stream { url: Some("https://x.example/a".into()), ..Default::default() };
        let sleep = Sleep::Timed(Instant::now() + Duration::from_secs(600), 30);
        let played = |app: &mut App| app.rx.try_iter().find_map(|m| if let Msg::Play(r, ..) = m { Some(r.sleep) } else { None });
        // The next episode's play request carries the timer; a stream picked any other way doesn't.
        app.nav = 3;
        app.handle(&ctx, Msg::Streams(m.clone(), None, vec![one.clone()], vec![], Autoplay::Next(None, Some(sleep)), 3));
        assert_eq!(played(&mut app), Some(Some(sleep)));
        let nav = app.nav;
        app.handle(&ctx, Msg::Streams(m.clone(), None, vec![one.clone()], vec![], Autoplay::Only, nav));
        assert_eq!(played(&mut app), Some(None));
        app.play(&ctx, "movie:a".into(), "a".into(), "https://x.example/a".into(), vec![]);
        assert_eq!(played(&mut app), Some(None));
        // No stream to autoplay: the pop-up shows and nothing carries the timer.
        let nav = app.nav;
        app.handle(&ctx, Msg::Streams(m, None, vec![], vec![], Autoplay::Next(None, Some(sleep)), nav));
        assert!(app.choosing && played(&mut app).is_none());
    }

    #[test]
    fn episode_links_scroll_to_the_streams_and_choose_source_opens_the_pop_up() {
        let ctx = egui::Context::default();
        let m = |kind: &str| MetaPreview { id: "a".into(), kind: kind.into(), name: "a".into(), ..Default::default() };
        let v: Video = serde_json::from_str(r#"{"id":"a:1:1","season":1,"episode":1}"#).unwrap();
        for (kind, episode, scrolls) in [("series", Some(v), true), ("movie", None, false)] {
            let (_dir, mut app) = test_app();
            let nav = app.nav;
            app.handle(&ctx, Msg::Streams(m(kind), episode, vec![], vec![], Autoplay::Off, nav));
            assert_eq!(app.show_streams, scrolls, "{kind}");
        }
        // The Home banner's "Choose source" opens the movie; the reply must not undo what it asked for.
        let (_dir, mut app) = test_app();
        add_dead_addon(&mut app, false);
        app.build_rows(&ctx);
        app.rows[0].page.first(vec![m("movie")]);
        click_on(&mut app, &ctx, App::ui_home, "Choose source");
        assert!(app.loading().is_some(), "the movie is opening");
        let nav = app.nav;
        app.handle(&ctx, Msg::Streams(m("movie"), None, vec![], vec![], Autoplay::Off, nav));
        assert!(app.choosing);
    }

    #[test]
    fn controls_fit_a_narrow_window() {
        let (_dir, mut app) = test_app();
        add_dead_addon(&mut app, true);
        app.proxy[0] = "http".into();
        app.home_all = vec![("row".into(), "Row".into())];
        app.home_rename = Some(RowRename { key: "row".into(), text: "Row".into(), focused: true });
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        install_fonts(&ctx);
        // The smallest window less the page margins.
        let width = 560.0 - 2.0 * f32::from(page_margin(560.0));
        let check = |app: &mut App, name: &str, page: fn(&mut App, &mut egui::Ui), width: f32| {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 4000.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| page(app, ui));
            out.textures_delta.clear();
            let nodes = out.platform_output.accesskit_update.unwrap().nodes;
            use egui::accesskit::Role;
            let cut: Vec<_> = nodes.iter().filter(|(_, n)| !matches!(n.role(), Role::Label | Role::Window | Role::GenericContainer | Role::TextRun)).filter_map(|(_, n)| Some((n.role(), n.label().map(str::to_owned), n.bounds()?.x1))).filter(|(.., x1)| *x1 > width as f64 + 0.5).collect();
            assert!(cut.is_empty(), "{name} at {width}: {cut:?}");
        };
        check(&mut app, "library", App::ui_library, width);
        check(&mut app, "addons", App::ui_addons, width);
        // Exercise both the compact navigation and the minimum sidebar width.
        for (section, control) in [
            ("Appearance", "UI scale"), ("Profile", "Email"), ("Watch statistics", "Track watch statistics"), ("Customize Home", "Cancel"),
            ("Player", "External player"), ("Keyboard shortcuts", "Reset all"), ("Subtitles", "Subtitle size"), ("Languages", "Audio"),
            ("Torrents", "Cache size"), ("Downloads", "Delete watched episodes"), ("Network", "Address"), ("Data", "Import file"),
        ] {
            let shown = click_on(&mut app, &ctx, App::ui_settings, section);
            assert!(shown.contains_key(control), "{section} should show {control}");
            for w in [width, 800.0] {
                check(&mut app, section, App::ui_settings, w);
            }
        }
    }

    #[test]
    fn resizing_fits_the_controls_without_overwriting_the_requested_zoom() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        let frame = |app: &mut App, size: egui::Vec2, shortcut: Option<egui::Key>| {
            let events = shortcut.into_iter().map(|key| egui::Event::Key {
                key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND,
            }).collect();
            let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size / ctx.zoom_factor()));
            let input = egui::RawInput { screen_rect, events, ..Default::default() };
            ctx.run_ui(input, |ui| app.ui(ui)).drop_without_applying_deltas();
        };
        let small = egui::Vec2::from(MIN_WINDOW);
        app.set_scale(&ctx, 2.0);
        for (size, expected) in [(small, 1.0), (small * 2.0, 2.0), (vec2(840.0, 900.0), 1.5), (small, 1.0)] {
            // egui applies a zoom change on the next pass.
            frame(&mut app, size, None);
            frame(&mut app, size, None);
            assert_eq!(ctx.zoom_factor(), expected);
            assert_eq!(settings::UI_SCALE.get(&app.db).unwrap(), 2.0);
        }
        frame(&mut app, small, Some(egui::Key::Num0));
        assert_eq!(settings::UI_SCALE.get(&app.db).unwrap(), 1.0);
        frame(&mut app, small, Some(egui::Key::Plus));
        assert_eq!(settings::UI_SCALE.get(&app.db).unwrap(), 1.1);
        frame(&mut app, small, Some(egui::Key::Minus));
        assert_eq!(settings::UI_SCALE.get(&app.db).unwrap(), 1.0);
    }

    #[test]
    fn narrow_header_controls_do_not_overlap() {
        let (_dir, mut app) = test_app();
        add_dead_addon(&mut app, false);
        let mut series = app.addons[0].1.catalogs[0].clone();
        series.kind = "series".into();
        app.addons[0].1.catalogs.push(series);
        (app.tab, app.selected) = (Tab::Home, Some((MetaPreview::default(), vec![], vec![]))); // shows Back
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        install_fonts(&ctx);
        for width in [560.0, 767.0, 768.0, 800.0, 1000.0] {
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 420.0))), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let full = ui.max_rect();
                app.ui_header(ui, full, 0.0, true);
            });
            out.textures_delta.clear();
            let nodes = out.platform_output.accesskit_update.unwrap().nodes;
            let mut spans: Vec<_> = nodes.iter().filter_map(|(_, n)| n.label().zip(n.bounds())).filter(|(l, _)| ["Back to browse", "Home", "Discover", "Movies", "TV Shows", "Library", "Search", "Queue", "Profile menu"].contains(l)).map(|(l, b)| (b.x0, b.x1, l)).collect();
            spans.sort_by(|a, b| a.0.total_cmp(&b.0));
            assert_eq!(spans.len(), 7, "{spans:?}");
            assert!(spans.windows(2).all(|w| w[0].1 <= w[1].0) && spans.last().unwrap().1 <= width as f64, "{width}: {spans:?}");
        }
    }

    #[test]
    fn preload_keeps_only_the_awaited_episode() {
        assert!(!preload_due(10.0, 50.0), "short or still-loading stream");
        assert!(!preload_due(1000.0, 1200.0));
        assert!(preload_due(1080.0, 1200.0));
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let one = Stream { url: Some("https://x.example/e2".into()), ..Default::default() };
        app.handle(&ctx, Msg::Preloaded("e2".into(), Some((vec![one.clone()], vec![]))));
        assert!(app.preload.is_none(), "nothing awaited: dropped");
        app.preload = Some(("e2".into(), None));
        app.handle(&ctx, Msg::Preloaded("e3".into(), Some((vec![one.clone()], vec![]))));
        assert!(app.preload.as_ref().is_some_and(|(id, f)| id == "e2" && f.is_none()), "another episode's reply is ignored");
        app.handle(&ctx, Msg::Preloaded("e2".into(), Some((vec![one], vec![]))));
        assert!(app.preload.as_ref().is_some_and(|(_, f)| f.as_ref().is_some_and(|(s, _)| s.len() == 1)));
        app.preload = Some(("e2".into(), None));
        app.handle(&ctx, Msg::Preloaded("e2".into(), None));
        assert!(app.preload.as_ref().is_some_and(|(_, f)| f.is_none()), "a failure stays marked, so it isn't retried");
    }

    #[test]
    fn timer_pause_blocks_autoplay_until_resumed() {
        use AutoPause::*;
        assert!(autoplay_due(true, None, Off, true));
        assert!(!autoplay_due(true, Some(false), Off, true), "pause not yet confirmed");
        assert!(!autoplay_due(true, Some(true), Off, true));
        assert!(!autoplay_due(false, None, Off, true));
        assert!(!autoplay_due(true, None, Held, true), "our minimize pause holds");
        assert!(autoplay_due(true, None, Yielded, true), "user took over while minimized");
        let s = timer_pause_step(Some(false), false);
        assert_eq!(s, Some(false), "mpv has not reported the pause yet");
        let s = timer_pause_step(s, true);
        assert_eq!(s, Some(true));
        assert_eq!(timer_pause_step(s, false), None, "user resumed");
    }

    #[test]
    fn search_replies_fill_their_rows() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let src = |id: &str| ("https://a.example/manifest.json".to_string(), "movie".to_string(), id.to_string());
        let row = |id: &str| Row { title: id.into(), src: src(id), page: Paged::default(), error: None };
        let hit = MetaPreview { id: "x".into(), kind: "movie".into(), name: "x".into(), ..Default::default() };
        app.search_page = Some(SearchPage { query: "new".into(), rows: vec![row("a"), row("b")], failed: vec![] });
        app.handle(&ctx, Msg::Search("old".into(), src("a"), Ok(vec![hit.clone()])));
        assert!(app.search_page.as_ref().unwrap().rows[0].page.items.is_none(), "reply for a replaced search");
        app.handle(&ctx, Msg::Search("new".into(), src("a"), Ok(vec![hit])));
        app.handle(&ctx, Msg::Search("new".into(), src("b"), Err("boom".into())));
        let page = app.search_page.as_ref().unwrap();
        assert_eq!(page.rows[0].page.items.as_ref().map(Vec::len), Some(1));
        assert!(page.rows[1].page.items.as_ref().is_some_and(Vec::is_empty) && app.error.is_none(), "one failed catalog is not an error");
        app.search_page = Some(SearchPage { query: "new".into(), rows: vec![row("a")], failed: vec![] });
        app.handle(&ctx, Msg::Search("new".into(), src("a"), Err("boom".into())));
        assert!(app.error.as_deref().is_some_and(|e| e.contains("boom")), "every catalog failed");
    }

    #[test]
    fn failed_home_row_keeps_its_error_until_a_reply_succeeds() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let src = ("https://a.example/manifest.json".to_string(), "movie".to_string(), "c".to_string());
        app.rows = vec![Row { title: "c".into(), src: src.clone(), page: Paged::default(), error: None }];
        app.handle(&ctx, Msg::Row(src.clone(), Err("boom".into())));
        assert_eq!(app.rows[0].error.as_deref(), Some("boom"));
        assert!(app.error.is_none(), "one failed row is not a page-wide error");
        let hit = MetaPreview { id: "x".into(), kind: "movie".into(), name: "x".into(), ..Default::default() };
        app.handle(&ctx, Msg::Row(src, Ok(vec![hit])));
        assert!(app.rows[0].error.is_none() && app.rows[0].page.fetched == 1);
    }

    #[test]
    fn discover_pages_append_until_one_adds_nothing() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let m = |id: &str| MetaPreview { id: id.into(), kind: "movie".into(), name: id.into(), ..Default::default() };
        let src: DiscoverSrc = ("https://a.example/manifest.json".into(), "movie".into(), "c".into(), vec![]);
        app.discover.src = Some(src.clone());
        app.handle(&ctx, Msg::Discover(src.clone(), Ok(vec![m("a"), m("b")])));
        app.handle(&ctx, Msg::DiscoverMore(src.clone(), 2, Ok(vec![m("c")])));
        assert_eq!(app.discover.page.items.as_ref().map(Vec::len), Some(2), "no page was asked for");
        app.discover.page.loading_more = true;
        app.handle(&ctx, Msg::DiscoverMore(src.clone(), 2, Ok(vec![m("b"), m("c")])));
        assert_eq!(app.discover.page.items.as_ref().map(Vec::len), Some(3), "the repeated title is skipped");
        assert_eq!((app.discover.page.fetched, app.discover.page.loading_more, app.discover.page.exhausted), (4, false, false));
        app.discover.page.loading_more = true;
        app.handle(&ctx, Msg::DiscoverMore(src, 4, Ok(vec![m("c")])));
        assert!(app.discover.page.exhausted);
    }

    #[test]
    fn discover_type_switch_keeps_addon_catalog_and_filters() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let addon = |url: &str, catalogs: serde_json::Value| {
            let m = serde_json::json!({ "id": url, "version": "1.0.0", "name": url, "resources": ["catalog"], "types": ["movie", "series"], "catalogs": catalogs });
            (url.to_string(), serde_json::from_value::<Manifest>(m).unwrap())
        };
        let cat = |kind: &str, id: &str, name: &str, genres: &[&str]| {
            serde_json::json!({ "type": kind, "id": id, "name": name, "extra": [{ "name": "genre", "options": genres }, { "name": "sort", "options": ["New"] }] })
        };
        let (first, second) = ("http://127.0.0.1:9/a/manifest.json", "http://127.0.0.1:9/b/manifest.json");
        app.addons = vec![
            addon(first, serde_json::json!([cat("movie", "top", "Top", &["Drama"]), cat("series", "top", "Top", &["Drama"]), cat("tv", "live", "Live", &["Drama"])])),
            addon(
                second,
                serde_json::json!([
                    // Shares its id with the "New" films but not their name.
                    cat("channel", "m.new", "Old", &["Drama"]),
                    cat("movie", "top", "Top", &["Drama", "War"]),
                    cat("movie", "m.new", "New", &["Drama"]),
                    cat("movie", "m.only", "Only films", &["Drama"]),
                    cat("series", "s.old", "Old", &["Drama"]),
                    cat("series", "s.new", "New", &["Drama"]),
                    cat("series", "top", "Top", &["Drama"]),
                ]),
            ),
        ];
        let show = |app: &mut App, kind: &str| {
            app.discover.kind = kind.into();
            let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 700.0))), ..Default::default() };
            ctx.run_ui(input, |ui| app.ui_discover(ui)).drop_without_applying_deltas();
            app.discover.src.clone().unwrap()
        };
        let mut switch = |from: &str, genre: &str| {
            let pick = |n: &str, v: &str| (n.to_string(), v.to_string());
            app.discover = Discover { kind: "movie".into(), cat: pick(second, from), extras: vec![pick("genre", genre), pick("sort", "New")], ..Default::default() };
            show(&mut app, "movie");
            let (url, kind, id, extras) = show(&mut app, "series");
            assert_eq!((url.as_str(), kind.as_str()), (second, "series"), "the addon is kept");
            (id, extras.into_iter().map(|(_, v)| v).collect::<Vec<_>>().join(","))
        };
        assert_eq!(switch("top", "Drama"), ("top".into(), "Drama,New".into()), "same id");
        assert_eq!(switch("top", "War"), ("top".into(), "New".into()), "only the filter the new catalog lacks is dropped");
        assert_eq!(switch("m.new", "Drama"), ("s.new".into(), "Drama,New".into()), "same name under another id");
        assert_eq!(switch("m.only", "Drama"), ("s.old".into(), "Drama,New".into()), "no counterpart: the addon's first catalog");
        let (url, _, id, _) = show(&mut app, "tv");
        assert_eq!((url.as_str(), id.as_str()), (first, "live"), "the addon has none of this type: the first that does");
    }

    #[test]
    fn rewatch_past_90_percent_leaves_continue_watching() {
        let (_dir, mut app) = test_app();
        app.set_watched("movie:tt1", true);
        let p = |position| Progress { key: "movie:tt1".into(), title: "T".into(), source: "https://x.example/v".into(), position, duration: 100.0, poster: None };
        app.record_progress(p(50.0), None);
        assert_eq!(app.recent.len(), 1, "a rewatch keeps a resume point");
        app.record_progress(p(95.0), None);
        assert!(app.recent.is_empty() && app.db.progress("movie:tt1").unwrap().is_none());
    }


    #[test]
    fn version_compare() {
        use stremflix_rs::addon::is_newer;
        assert!(is_newer("1.10.0", "1.9.9"));
        assert!(is_newer("2", "1.9"), "short addon versions are padded");
        assert!(!is_newer("1.0", "1.0.0"));
        assert!(is_newer("1.1", "1.0-beta"));
        assert!(!is_newer("1.2.3.4", "1.0.0"), "four parts isn't semver");
        use stremflix_rs::addon::is_newer_addon;
        assert!(is_newer_addon("1.0.0.1", "1.0.0") && is_newer_addon("2024.02.01", "2024.01.15"), "non-semver addon versions compare numerically");
        assert!(is_newer_addon("1.0.0", "1.0.0-beta") && !is_newer_addon("1.0.0.0", "1.0") && !is_newer_addon("x", "1.0"));
        assert!(!is_newer("1.0.0", "1.0.1"));
        assert!(is_newer("v1.1.0", "1.0.0"));
        assert!(!is_newer("1.0.0-beta", "1.0.0"), "a pre-release is older than its release");
        assert!(is_newer("1.1.0-beta", "1.0.0"));
        assert!(is_newer("v1.0.0", "v1.0.0-beta"), "the final release is newer than its beta");
        assert!(is_newer("1.0.0-beta.2", "1.0.0-beta.1"));
        assert!(is_newer("1.0.0-beta.10", "1.0.0-beta.2"), "numeric pre-release parts compare as numbers");
        assert!(is_newer("1.0.0-rc.1", "1.0.0-beta.9"));
        assert!(!is_newer("1.0.0-beta.1", "1.0.0-beta.2"));
        assert!(is_newer("1.0.1+build5", "1.0.0"));
        assert!(!is_newer("1.0.0-beta", "1.0.0-beta"));
        assert!(!is_newer("nightly", "1.0.0"), "non-numeric is never offered");
        assert!(!is_newer("1.0.0", "nightly"));
    }

    #[test]
    fn update_keeps_addon_id() {
        let m = |id: &str| stremflix_rs::addon::parse_manifest(format!(r#"{{"id":"{id}","version":"1","name":"A","resources":["stream"],"types":["movie"]}}"#).as_bytes()).unwrap();
        assert!(same_addon(&m("a"), &m("a")));
        assert!(!same_addon(&m("a"), &m("b")));
    }

    #[test]
    fn failed_addon_move_keeps_priority_until_retry() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        for name in ["First", "Second"] {
            let body = serde_json::json!({"id":name,"version":"1","name":name,"resources":["stream"],"types":["movie"]});
            let m = serde_json::from_value(body).unwrap();
            app.handle(&ctx, Msg::Installed(format!("https://{name}.example/manifest.json"), m, None));
        }
        let db = rusqlite::Connection::open(dir.path().join("stremflix-rs.db")).unwrap();
        db.execute_batch("CREATE TRIGGER reject_move BEFORE UPDATE OF position ON addons BEGIN SELECT RAISE(FAIL, 'full'); END;").unwrap();
        click_on(&mut app, &ctx, App::ui_addons, "Move First down");
        assert!(app.error.is_some());
        assert_eq!(app.addons[0].1.name, "First");
        assert_eq!(app.db.addons().unwrap()[0].1.name, "First");
        db.execute_batch("DROP TRIGGER reject_move").unwrap();
        click_on(&mut app, &ctx, App::ui_addons, "Move First down");
        assert_eq!(app.addons[0].1.name, "Second");
        assert_eq!(app.db.addons().unwrap()[0].1.name, "Second");
    }

    #[test]
    fn failed_installs_keep_the_typed_url_or_pending_update() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let url = "https://a.example/manifest.json".to_string();
        let mut m = stremflix_rs::addon::parse_manifest(br#"{"id":"a","version":"1","name":"A","resources":["stream"],"types":["movie"]}"#).unwrap();
        let db = rusqlite::Connection::open(dir.path().join("stremflix-rs.db")).unwrap();
        app.addon_url = url.clone();
        for version in ["1", "2"] {
            m.version = version.into();
            if !app.addons.is_empty() {
                app.addon_updates.push((url.clone(), Ok(m.clone())));
            }
            let install = || Msg::Installed(url.clone(), m.clone(), None);
            let before = app.addons.clone();
            let pending = app.addon_updates.clone();
            let typed = app.addon_url.clone();
            db.execute_batch("CREATE TRIGGER reject_install BEFORE INSERT ON addons BEGIN SELECT RAISE(FAIL, 'full'); END;").unwrap();
            app.handle(&ctx, install());
            assert!(app.error.take().is_some());
            assert_eq!(app.addons, before);
            assert_eq!(app.addon_updates, pending);
            assert_eq!(app.addon_url, typed);
            db.execute_batch("DROP TRIGGER reject_install").unwrap();
            app.handle(&ctx, install());
            assert_eq!(app.addons, [(url.clone(), m.clone())]);
            assert!(app.addon_updates.is_empty() && app.addon_url.is_empty());
        }
    }

    #[test]
    fn failed_reconfiguration_preserves_the_old_addon_and_retry() {
        let (dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let m = stremflix_rs::addon::parse_manifest(br#"{"id":"a","version":"1","name":"A","resources":["stream"],"types":["movie"]}"#).unwrap();
        let old = "https://old.example/manifest.json".to_string();
        let new = "https://new.example/manifest.json".to_string();
        app.handle(&ctx, Msg::Installed(old.clone(), m.clone(), None));
        app.configuring = Some((old.clone(), new.clone()));
        let replace = || Msg::Installed(new.clone(), m.clone(), Some(old.clone()));
        let db = rusqlite::Connection::open(dir.path().join("stremflix-rs.db")).unwrap();
        db.execute_batch("CREATE TRIGGER reject_order BEFORE UPDATE OF position ON addons BEGIN SELECT RAISE(FAIL, 'full'); END;").unwrap();
        app.handle(&ctx, replace());
        assert!(app.error.is_some());
        assert_eq!(app.configuring, Some((old.clone(), new.clone())));
        assert_eq!(app.addons, [(old.clone(), m.clone())]);
        assert_eq!(app.db.addons().unwrap(), app.addons);
        db.execute_batch("DROP TRIGGER reject_order").unwrap();
        app.handle(&ctx, replace());
        assert!(app.configuring.is_none());
        assert_eq!(app.addons, [(new, m)]);
        assert_eq!(app.db.addons().unwrap(), app.addons);
    }

    #[test]
    fn reinstall_keeps_addon_priority() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let m = stremflix_rs::addon::parse_manifest(br#"{"id":"a","version":"1","name":"A","resources":["stream"],"types":["movie"]}"#).unwrap();
        let u = |n: &str| format!("https://{n}.example/manifest.json");
        for n in ["a", "b", "c"] {
            app.handle(&ctx, Msg::Installed(u(n), m.clone(), None));
        }
        let order = |app: &App| app.addons.iter().map(|(x, _)| x.clone()).collect::<Vec<_>>();
        app.handle(&ctx, Msg::Installed(u("a"), m.clone(), None));
        assert_eq!(order(&app), [u("a"), u("b"), u("c")], "update stays in place");
        app.handle(&ctx, Msg::Installed(u("b2"), m.clone(), Some(u("b"))));
        assert_eq!(order(&app), [u("a"), u("b2"), u("c")], "reconfigured addon takes the old place");
        assert_eq!(app.db.addons().unwrap().into_iter().map(|(x, _)| x).collect::<Vec<_>>(), order(&app), "saved");
    }

    #[test]
    fn child_safe_profile_hides_adult_addons_and_refuses_new_ones() {
        let dir = tempfile::tempdir().unwrap();
        profile::switch(dir.path(), "Kids").unwrap();
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        assert_eq!(app.data_dir, dir.path().join("profiles").join("Kids"));
        let ctx = egui::Context::default();
        let m = |hints: &str| stremflix_rs::addon::parse_manifest(format!(r#"{{"id":"a","version":"1","name":"A","resources":["stream"],"types":["movie"]{hints}}}"#).as_bytes()).unwrap();
        let u = |n: &str| format!("https://{n}.example/manifest.json");
        app.handle(&ctx, Msg::Installed(u("ok"), m(""), None));
        app.handle(&ctx, Msg::Installed(u("adult"), m(r#","behaviorHints":{"adult":true}"#), None));
        let urls = |app: &App| app.addons.iter().map(|(x, _)| x.clone()).collect::<Vec<_>>();
        let nav = app.nav;
        app.selected = Some((serde_json::from_str(r#"{"id":"tt1","type":"movie","name":"Open"}"#).unwrap(), vec![], vec![]));
        app.set_child_pin(&ctx, "1234".into());
        assert_eq!(urls(&app), [u("ok")]);
        assert!(app.selected.is_none() && app.nav > nav, "an open title closes and in-flight replies are dropped");
        app.handle(&ctx, Msg::Installed(u("new"), m(""), None));
        app.handle(&ctx, Msg::Imported(Import { addons: vec![(u("imported"), m(""))], ..Default::default() }));
        assert_eq!((urls(&app), app.db.addons().unwrap().len()), (vec![u("ok")], 2), "nothing installed while locked");
        // The lock is the profile's own and survives a restart; the default profile has neither it nor the addons.
        drop(app);
        let mut app = App::new(dir.path().into(), vec![]).unwrap();
        assert!(app.locked() && urls(&app) == [u("ok")]);
        app.set_child_pin(&ctx, String::new());
        assert_eq!(urls(&app), [u("ok"), u("adult")]);
        drop(app);
        profile::switch(dir.path(), "").unwrap();
        let app = App::new(dir.path().into(), vec![]).unwrap();
        assert!(!app.locked() && app.addons.is_empty());
    }

    #[test]
    fn late_movie_details_do_not_replace_a_series() {
        let (_dir, mut app) = test_app();
        let ctx = egui::Context::default();
        let movie = MetaPreview { kind: "movie".into(), id: "film".into(), ..Default::default() };
        app.open_meta(&ctx, movie, false);
        let series = MetaPreview { kind: "series".into(), id: "show".into(), ..Default::default() };
        app.open_meta(&ctx, series.clone(), false);
        let full = stremflix_rs::addon::parse_meta(br#"{"meta":{"type":"series","id":"show","name":"Show","videos":[{"id":"show:1:1"}]}}"#).unwrap();
        app.handle(&ctx, Msg::Episodes(series, full, app.nav));
        let late = stremflix_rs::addon::parse_meta(br#"{"meta":{"type":"movie","id":"film","name":"Film"}}"#).unwrap();
        app.handle(&ctx, Msg::Details(late));
        assert_eq!(app.selected_details().map(|m| m.name.as_str()), Some("Show"));
    }

    #[test]
    fn deep_link_title_gets_its_name_in_either_order() {
        let ctx = egui::Context::default();
        let meta = |id: &str| stremflix_rs::addon::parse_meta(format!(r#"{{"meta":{{"id":"{id}","type":"movie","name":"Name {id}","description":"About {id}"}}}}"#).as_bytes()).unwrap();
        let name = |app: &App| app.selected.as_ref().map(|(m, ..)| m.name.clone());
        let preview = |id: &str| MetaPreview { id: id.into(), kind: "movie".into(), name: id.into(), ..Default::default() };
        // Details first, then streams.
        let (_d, mut app) = test_app();
        app.nav = 1;
        app.details_want = Some(("movie".into(), "tt1".into()));
        app.handle(&ctx, Msg::Details(meta("tt1")));
        app.handle(&ctx, Msg::Streams(preview("tt1"), None, vec![], vec![], Autoplay::Off, 1));
        assert_eq!(name(&app).as_deref(), Some("Name tt1"));
        // Streams first, then details; details of another title never rename the selection.
        let (_d, mut app) = test_app();
        app.switches.viewed = true;
        app.nav = 1;
        app.handle(&ctx, Msg::Streams(preview("tt1"), None, vec![], vec![], Autoplay::Off, 1));
        app.details_want = Some(("movie".into(), "tt2".into()));
        app.handle(&ctx, Msg::Details(meta("tt2")));
        assert_eq!(name(&app).as_deref(), Some("tt1"));
        app.details_want = Some(("movie".into(), "tt1".into()));
        app.handle(&ctx, Msg::Details(meta("tt1")));
        assert_eq!(name(&app).as_deref(), Some("Name tt1"));
        assert_eq!(app.selected.as_ref().unwrap().0.description.as_deref(), Some("About tt1"));
        assert_eq!(app.viewed_titles, [app.selected.unwrap().0]);
    }

    #[test]
    fn link_message_prefills_addon_url() {
        let (_d, mut app) = test_app();
        app.store.open = true;
        app.handle(&egui::Context::default(), Msg::Link("stremio://example.com/manifest.json".into()));
        assert!(!app.store.open, "the install form is on Installed");
        assert!(app.tab == Tab::Addons && app.addon_url == "https://example.com/manifest.json");
    }

    #[test]
    fn api_calls() {
        let (_d, mut app) = test_app();
        let ctx = egui::Context::default();
        let call = |app: &mut App, c| {
            let (tx, rx) = channel();
            app.handle(&ctx, Msg::Api(c, tx));
            rx.try_recv().unwrap()
        };
        app.recent = vec![Progress { key: "series:tt1:1:2".into(), title: "Ep".into(), source: "http://x/v".into(), position: 5.0, duration: 60.0, poster: Some("http://x/p.jpg".into()) }];
        let list = call(&mut app, api::Call::Continue).unwrap();
        assert_eq!(list, serde_json::json!([{"type": "series", "id": "tt1:1:2", "title": "Ep", "poster": "http://x/p.jpg", "position": 5.0, "duration": 60.0}]));
        assert_eq!(call(&mut app, api::Call::Search("x".into())).unwrap_err().0, 400);
        // A file or magnet the app never played is not opened.
        assert_eq!(call(&mut app, api::Call::Play { kind: "file".into(), id: "/etc/passwd".into(), name: None }).unwrap_err().0, 404);
        // A movie not in progress opens its streams to autoplay the top one.
        assert!(call(&mut app, api::Call::Play { kind: "movie".into(), id: "tt9".into(), name: Some("Nine".into()) }).is_ok());
        assert_eq!(app.loading(), Some("Nine"));
        // Files downloaded together from a torrent have separate hash/index IDs.
        let hash = "a".repeat(40);
        let play = || api::route("POST", &format!("/api/play?type=btih&id={hash}%2F2")).unwrap();
        assert_eq!(call(&mut app, play()).unwrap_err().0, 404);
        app.db.save_progress(&Progress { key: key::magnet(&format!("{hash}/2")), title: "Episode".into(), source: "/v/episode.mkv".into(), position: 5.0, duration: 60.0, poster: None }).unwrap();
        app.reload_history();
        let list = call(&mut app, api::Call::Continue).unwrap();
        assert_eq!(list[0]["id"], format!("{hash}/2"));
        assert!(call(&mut app, play()).is_ok());
        // A file in Continue Watching resumes.
        app.db.save_progress(&Progress { key: "file:/v/a.mkv".into(), title: "a".into(), source: "/v/a.mkv".into(), position: 0.0, duration: 0.0, poster: None }).unwrap();
        app.reload_history();
        assert!(call(&mut app, api::Call::Play { kind: "file".into(), id: "/v/a.mkv".into(), name: None }).is_ok());
        // Search merges every searchable catalog in addon order, one entry per title.
        let base = test_addon::spawn(test_addon::Config { media_dir: None, torrent: None }).unwrap();
        let m = app.rt.block_on(app.client.fetch_manifest(&format!("{base}/manifest.json"))).unwrap();
        app.addons = vec![(format!("{base}/manifest.json"), m.clone()), (format!("{base}/manifest.json?again"), m)];
        let (tx, rx) = channel();
        app.handle(&ctx, Msg::Api(api::Call::Search("test".into()), tx));
        let found = rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
        assert_eq!(found.as_array().map(|a| a.iter().map(|m| m["id"].as_str()).collect::<Vec<_>>()), Some(vec![Some(test_addon::META_ID)]));
    }

}
