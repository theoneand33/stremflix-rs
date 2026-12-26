//! Keyboard shortcuts: one table of actions with their default keys, and the keys the user chose instead.
//! A new action is one entry in `actions!`; the page that runs it asks [`Shortcuts`] whether it was pressed, and
//! Settings and the player's overlay list it by themselves.
//!
//! Escape, Tab and Enter are not in the table and can't be chosen: with them there is always a way out of a page and to every button.

use crate::db::Db;
use crate::i18n::{mark, tr};
use crate::settings::SHORTCUT;
use anyhow::Result;
use egui::{Event, Key, Modifiers};
use std::cmp::Reverse;
use std::fmt;

/// Where an action runs. The same key can do one thing in each.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    /// While the player has the keyboard; the mini player runs those it has a control for.
    Player,
    /// Every other page.
    Pages,
}

/// Which modifiers may be held besides a shortcut's own. Shift always may: a layout can need it to type the key.
#[derive(Clone, Copy, PartialEq)]
enum Extra {
    Any,
    /// Ctrl is left to egui and text fields.
    NotCtrl,
    /// As well as Alt.
    NotCtrlOrAlt,
}

struct Entry {
    /// Suffix of its [`SHORTCUT`] setting: never change one.
    id: &'static str,
    scope: Scope,
    extra: Extra,
    label: &'static str,
    default: Option<Chord>,
}

macro_rules! actions {
    ($($(#[$doc:meta])* $name:ident: $id:literal, $scope:ident, $extra:ident, $label:expr, $default:expr;)*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        pub enum Action { $($(#[$doc])* $name),* }

        impl Action {
            /// Every action, in the order Settings lists them.
            pub const ALL: &'static [Action] = &[$(Action::$name),*];
        }

        const TABLE: &[Entry] = &[$(Entry { id: $id, scope: Scope::$scope, extra: Extra::$extra, label: $label, default: $default }),*];
    };
}

// Name: stored id, scope, other modifiers, label, default key (`None` for an action the user has to give one).
actions! {
    /// Pauses on release; held, it plays at 2x speed.
    PauseHold: "pause_hold", Player, Any, mark("Pause, hold for 2x speed"), key(Key::Space);
    Pause: "pause", Player, Any, mark("Pause"), key(Key::K);
    SeekBack: "seek_back", Player, Any, mark("Seek back"), key(Key::ArrowLeft);
    SeekForward: "seek_forward", Player, Any, mark("Seek forward"), key(Key::ArrowRight);
    SeekBackLong: "seek_back_long", Player, Any, mark("Long seek back"), with(Modifiers::SHIFT, Key::ArrowLeft);
    SeekForwardLong: "seek_forward_long", Player, Any, mark("Long seek forward"), with(Modifiers::SHIFT, Key::ArrowRight);
    VolumeDown: "volume_down", Player, Any, mark("Volume down"), key(Key::ArrowDown);
    VolumeUp: "volume_up", Player, Any, mark("Volume up"), key(Key::ArrowUp);
    Mute: "mute", Player, Any, mark("Mute"), key(Key::M);
    FullScreen: "full_screen", Player, Any, mark("Full screen"), key(Key::F);
    Screenshot: "screenshot", Player, Any, mark("Save the current frame"), key(Key::S);
    Stats: "stats", Player, Any, mark("Playback stats"), key(Key::I);
    FrameBack: "frame_back", Player, Any, mark("Previous frame"), key(Key::Comma);
    FrameForward: "frame_forward", Player, Any, mark("Next frame"), key(Key::Period);
    CopyFrame: "copy_frame", Player, NotCtrlOrAlt, mark("Copy the current frame"), key(Key::C);
    NextEpisode: "next_episode", Player, NotCtrlOrAlt, mark("Next in queue, or next episode"), key(Key::N);
    NextSub: "next_sub", Player, NotCtrlOrAlt, mark("Next subtitle track"), key(Key::V);
    NextAudio: "next_audio", Player, NotCtrlOrAlt, mark("Next audio track"), key(Key::B);
    SubEarlier: "sub_earlier", Player, NotCtrlOrAlt, mark("Subtitles earlier"), key(Key::Z);
    SubLater: "sub_later", Player, NotCtrlOrAlt, mark("Subtitles later"), key(Key::X);
    Slower: "slower", Player, NotCtrlOrAlt, mark("Slower"), key(Key::OpenBracket);
    Faster: "faster", Player, NotCtrlOrAlt, mark("Faster"), key(Key::CloseBracket);
    Help: "help", Player, NotCtrlOrAlt, mark("Keyboard shortcuts"), key(Key::Questionmark);
    JumpTo: "jump_to", Player, NotCtrlOrAlt, mark("Jump to a time"), key(Key::G);
    Jump0: "jump_0", Player, NotCtrlOrAlt, mark("Jump to 0%"), key(Key::Num0);
    Jump1: "jump_1", Player, NotCtrlOrAlt, mark("Jump to 10%"), key(Key::Num1);
    Jump2: "jump_2", Player, NotCtrlOrAlt, mark("Jump to 20%"), key(Key::Num2);
    Jump3: "jump_3", Player, NotCtrlOrAlt, mark("Jump to 30%"), key(Key::Num3);
    Jump4: "jump_4", Player, NotCtrlOrAlt, mark("Jump to 40%"), key(Key::Num4);
    Jump5: "jump_5", Player, NotCtrlOrAlt, mark("Jump to 50%"), key(Key::Num5);
    Jump6: "jump_6", Player, NotCtrlOrAlt, mark("Jump to 60%"), key(Key::Num6);
    Jump7: "jump_7", Player, NotCtrlOrAlt, mark("Jump to 70%"), key(Key::Num7);
    Jump8: "jump_8", Player, NotCtrlOrAlt, mark("Jump to 80%"), key(Key::Num8);
    Jump9: "jump_9", Player, NotCtrlOrAlt, mark("Jump to 90%"), key(Key::Num9);
    Search: "search", Pages, NotCtrl, mark("Search"), with(Modifiers::COMMAND, Key::F);
    SearchAlt: "search_alt", Pages, NotCtrl, mark("Search, second key"), key(Key::Slash);
}

const fn key(key: Key) -> Option<Chord> {
    with(Modifiers::NONE, key)
}

const fn with(modifiers: Modifiers, key: Key) -> Option<Chord> {
    Some(Chord { key, modifiers })
}

impl Action {
    fn entry(self) -> &'static Entry {
        &TABLE[self as usize]
    }

    /// Suffix of its [`SHORTCUT`] setting.
    pub fn id(self) -> &'static str {
        self.entry().id
    }

    pub fn scope(self) -> Scope {
        self.entry().scope
    }

    /// Its name in the shown language.
    pub fn label(self) -> &'static str {
        tr(self.entry().label)
    }

    pub fn default_key(self) -> Option<Chord> {
        self.entry().default
    }
}

/// A key and the modifiers held with it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Chord {
    key: Key,
    /// `command` is Ctrl, or Cmd on a Mac; `ctrl` is only a Mac's Control key, and `mac_cmd` is never set.
    modifiers: Modifiers,
}

impl Chord {
    /// From a key event.
    pub fn new(key: Key, held: Modifiers) -> Self {
        let mut modifiers = normal(held);
        // Typed with Shift on some keyboards and without it on others.
        if matches!(key, Key::Colon | Key::Pipe | Key::Questionmark | Key::Exclamationmark | Key::OpenCurlyBracket | Key::CloseCurlyBracket | Key::Plus) {
            modifiers.shift = false;
        }
        Self { key, modifiers }
    }

    pub fn key(self) -> Key {
        self.key
    }

    fn with_ctrl(self) -> bool {
        self.modifiers.command || self.modifiers.ctrl
    }

    /// Whether it does nothing in a text field, so it can also run there.
    fn runs_while_typing(self) -> bool {
        use Key::*;
        let edits = matches!(self.key, H | K | U | W | Backspace | Delete | ArrowLeft | ArrowRight | ArrowUp | ArrowDown | Home | End);
        self.with_ctrl() && !edits
    }

    /// Whether an action can have it. Not the keys that lead out of everything, ones the app never gets (the system's
    /// media keys, a modifier alone), or the clipboard, undo, zoom and quitting with Ctrl.
    pub fn allowed(self) -> bool {
        use Key::*;
        let taken = matches!(self.key, Escape | Tab | Enter | Copy | Cut | Paste | MediaPlayPause | MediaTrackNext | MediaTrackPrevious | MediaStop);
        let with_ctrl = self.modifiers.command && matches!(self.key, A | C | Q | V | X | Y | Z | Plus | Equals | Minus | Num0);
        !taken && !with_ctrl && !is_modifier(self.key)
    }

    /// Its stored form, as in `Ctrl+Shift+Left`; `None` for anything else, or for a key that is not [allowed](Self::allowed).
    pub fn parse(s: &str) -> Option<Self> {
        let (held, key) = s.rsplit_once('+').map_or(("", s), |(held, key)| (held, key));
        let mut modifiers = Modifiers::NONE;
        for m in held.split('+').filter(|_| !held.is_empty()) {
            match m {
                "Ctrl" => modifiers.command = true,
                "Control" => modifiers.ctrl = true,
                "Alt" => modifiers.alt = true,
                "Shift" => modifiers.shift = true,
                _ => return None,
            }
        }
        // One spelling per chord: `from_name` also knows other names, and modifiers could come twice.
        Some(Self { key: Key::from_name(key)?, modifiers }).filter(|c| c.allowed() && c.to_string() == s)
    }

    /// As shown to the user, in their language.
    pub fn label(self) -> String {
        let command = if cfg!(target_os = "macos") { "Cmd" } else { tr("Ctrl") };
        let key = match self.key {
            Key::ArrowLeft => "←",
            Key::ArrowRight => "→",
            Key::ArrowUp => "↑",
            Key::ArrowDown => "↓",
            Key::Space => tr("Space"),
            Key::Insert => tr("Ins"),
            Key::Delete => tr("Del"),
            Key::Home => tr("Home key"),
            Key::End => tr("End key"),
            Key::PageUp => tr("Page Up"),
            Key::PageDown => tr("Page Down"),
            Key::Quote => "'",
            k => k.symbol_or_name(),
        };
        self.join([command, "Control", "Alt", tr("Shift")], key)
    }

    fn join(self, [command, ctrl, alt, shift]: [&str; 4], key: &str) -> String {
        let m = self.modifiers;
        let held = [(m.command, command), (m.ctrl, ctrl), (m.alt, alt), (m.shift, shift)];
        held.into_iter().filter(|(on, _)| *on).map(|(_, name)| name).chain([key]).collect::<Vec<_>>().join("+")
    }

    /// Whether pressing `key` with `held` (normalized) runs it.
    fn matches(self, key: Key, held: Modifiers, extra: Extra) -> bool {
        let m = self.modifiers;
        self.key == key
            && (held.alt || !m.alt)
            && (held.shift || !m.shift)
            && (held.command || !m.command)
            && (held.ctrl || !m.ctrl)
            && (extra == Extra::Any || self.with_ctrl() || !held.command && !held.ctrl)
            && (extra != Extra::NotCtrlOrAlt || m.alt || !held.alt)
    }

    /// Layouts report Shift+/ as either "/" or "?". In the player, where it opens the list, they are one key.
    fn canonical(self, scope: Scope) -> Self {
        if scope == Scope::Player && self == (Self { key: Key::Slash, modifiers: Modifiers::SHIFT }) { Self { key: Key::Questionmark, modifiers: Modifiers::NONE } } else { self }
    }

    fn held_count(self) -> usize {
        let m = self.modifiers;
        [m.alt, m.shift, m.command, m.ctrl].into_iter().filter(|b| *b).count()
    }
}

/// The stored form.
impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.join(["Ctrl", "Control", "Alt", "Shift"], self.key.name()))
    }
}

/// `ctrl` only where it is not also `command`: everywhere but on a Mac the two are one key.
fn normal(m: Modifiers) -> Modifiers {
    Modifiers { ctrl: m.ctrl && (m.mac_cmd || !m.command), mac_cmd: false, ..m }
}

/// Whether `key` is held together with others, or toggles something, rather than being pressed for itself.
pub fn is_modifier(key: Key) -> bool {
    use Key::*;
    matches!(key, ShiftLeft | ShiftRight | ControlLeft | ControlRight | AltLeft | AltRight | SuperLeft | SuperRight | CapsLock | NumLock | ScrollLock | Fn)
}

/// A shortcut's key going down, or repeating while held.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Press {
    pub action: Action,
    pub key: Key,
    pub repeat: bool,
}

/// The key of every action: the user's choice, else the default.
pub struct Shortcuts {
    keys: Vec<Option<Chord>>,
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self { keys: TABLE.iter().map(|e| e.default).collect() }
    }
}

impl Shortcuts {
    /// Stored ids and keys this version doesn't know are left out, so those actions keep their default.
    pub fn load(db: &Db) -> Result<Self> {
        let mut all = Self::default();
        for (id, chord) in SHORTCUT.all(db)? {
            if let Some(i) = TABLE.iter().position(|e| e.id == id) {
                all.keys[i] = chord;
            }
        }
        Ok(all)
    }

    pub fn key(&self, action: Action) -> Option<Chord> {
        self.keys[action as usize]
    }

    /// Whether the user changed or cleared its key.
    pub fn is_custom(&self, action: Action) -> bool {
        self.key(action) != action.default_key()
    }

    /// Give actions these keys (`None`: no key), stored together or not at all. Take the key from [`Self::holders`] in the same call.
    pub fn change(&mut self, db: &Db, changes: &[(Action, Option<Chord>)]) -> Result<()> {
        db.transaction(|| {
            for (a, chord) in changes {
                // A default isn't stored, so a later version can change it.
                if *chord == a.default_key() { SHORTCUT.clear_at(db, a.id())? } else { SHORTCUT.set_at(db, a.id(), chord)? }
            }
            Ok(())
        })?;
        for (a, chord) in changes {
            self.keys[*a as usize] = *chord;
        }
        Ok(())
    }

    /// Every action back to its default.
    pub fn reset(&mut self, db: &Db) -> Result<()> {
        self.change(db, &Action::ALL.iter().map(|a| (*a, a.default_key())).collect::<Vec<_>>())
    }

    /// The other actions that have `chord` where `action` runs.
    pub fn holders(&self, action: Action, chord: Chord) -> Vec<Action> {
        Action::ALL.iter().copied().filter(|a| *a != action && a.scope() == action.scope() && self.key(*a).is_some_and(|c| c.canonical(a.scope()) == chord.canonical(a.scope()))).collect()
    }

    /// The action that runs instead of `action` because both have the same key. Settings never stores that, but a new
    /// version's default can be a key the user gave to something else.
    pub fn overruled_by(&self, action: Action) -> Option<Action> {
        let chord = self.key(action)?;
        self.action(action.scope(), chord.key, chord.modifiers).filter(|a| *a != action)
    }

    /// What pressing `key` with `held` runs: the shortcut with the most of those modifiers, so Shift+← is not also ←.
    /// Of two with the same key, the one the user chose.
    pub fn action(&self, scope: Scope, key: Key, held: Modifiers) -> Option<Action> {
        let held = normal(held);
        let find = |key| {
            let hits = Action::ALL.iter().copied().filter_map(|a| Some((a, self.key(a)?))).filter(|(a, c)| a.scope() == scope && c.matches(key, held, a.entry().extra));
            hits.min_by_key(|(a, c)| (Reverse(c.held_count()), !self.is_custom(*a))).map(|(a, _)| a)
        };
        let other = Chord { key, modifiers: held }.canonical(scope).key;
        find(key).or_else(|| find(other))
    }

    /// The actions whose keys were pressed (or repeat) in `events`. Uses the modifiers of each press, not
    /// those at the end of the frame: a quick Shift+arrow within one slow frame would lose its Shift.
    pub fn pressed(&self, scope: Scope, events: &[Event]) -> Vec<Press> {
        let run = |e: &Event| match e {
            Event::Key { key, pressed: true, repeat, modifiers, .. } => Some(Press { action: self.action(scope, *key, *modifiers)?, key: *key, repeat: *repeat }),
            _ => None,
        };
        events.iter().filter_map(run).collect()
    }

    /// As [`Self::pressed`], but takes the presses out of `events` so nothing else sees them. With `typing`, only those that do nothing in a text field.
    pub fn take(&self, scope: Scope, events: &mut Vec<Event>, typing: bool) -> Vec<Action> {
        let mut taken = vec![];
        events.retain(|e| {
            let hit = self.pressed(scope, std::slice::from_ref(e)).first().map(|p| p.action);
            let hit = hit.filter(|a| !typing || self.key(*a).is_some_and(Chord::runs_while_typing));
            taken.extend(hit);
            hit.is_none()
        });
        taken
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: Modifiers = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };

    fn db() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("t.db")).unwrap();
        (dir, db)
    }

    fn chord(s: &str) -> Option<Chord> {
        Some(Chord::parse(s).unwrap_or_else(|| panic!("{s} is a key")))
    }

    #[test]
    fn every_allowed_key_is_read_back_from_its_stored_form() {
        for key in Key::ALL {
            for held in [Modifiers::NONE, Modifiers::SHIFT, CTRL, CTRL | Modifiers::ALT | Modifiers::SHIFT] {
                let c = Chord::new(*key, held);
                assert_eq!(Chord::parse(&c.to_string()), c.allowed().then_some(c), "{c}");
            }
        }
        assert_eq!(Chord::new(Key::ArrowLeft, CTRL | Modifiers::SHIFT).to_string(), "Ctrl+Shift+Left");
        assert_eq!(Chord::new(Key::Questionmark, Modifiers::SHIFT), Chord::new(Key::Questionmark, Modifiers::NONE), "needs Shift on some keyboards only");
    }

    #[test]
    fn anything_else_is_not_a_key() {
        for bad in ["", "+", "K+", "+K", "k", "Hyper+K", "Shift+Shift+K", "Shift+Ctrl+K", "Ctrl", "Ctrl+", " K", "Esc", "Escape", "Shift+Tab", "Enter", "Ctrl+C", "Ctrl+Q", "Ctrl+Num0", "Ctrl+0", "ShiftLeft", "garbage"] {
            assert_eq!(Chord::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn on_a_mac_control_and_command_are_two_keys() {
        let control = Chord::new(Key::K, Modifiers::CTRL);
        let cmd = Chord::new(Key::K, Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE });
        assert_eq!((control.to_string(), cmd.to_string()), ("Control+K".into(), "Ctrl+K".into()));
    }

    /// The keys as they were before they could be changed.
    #[test]
    fn defaults_are_the_old_keys() {
        use Key::*;
        let s = Shortcuts::default();
        let ran = |scope, key, held| s.action(scope, key, held);
        let shift = Modifiers::SHIFT;
        for (key, a) in [(Space, Action::PauseHold), (K, Action::Pause), (ArrowLeft, Action::SeekBack), (ArrowRight, Action::SeekForward), (ArrowDown, Action::VolumeDown), (ArrowUp, Action::VolumeUp), (M, Action::Mute), (F, Action::FullScreen), (S, Action::Screenshot), (I, Action::Stats), (Comma, Action::FrameBack), (Period, Action::FrameForward)] {
            assert_eq!(ran(Scope::Player, key, Modifiers::NONE), Some(a));
            // The player never looked at modifiers, but for Shift with the seek keys.
            assert_eq!(ran(Scope::Player, key, CTRL), Some(a));
            let long = match a {
                Action::SeekBack => Action::SeekBackLong,
                Action::SeekForward => Action::SeekForwardLong,
                a => a,
            };
            assert_eq!(ran(Scope::Player, key, shift), Some(long));
            assert_eq!(ran(Scope::Player, key, CTRL | shift), Some(long));
        }
        assert_eq!(ran(Scope::Pages, F, CTRL), Some(Action::Search));
        assert_eq!(ran(Scope::Pages, F, CTRL | shift), Some(Action::Search));
        assert_eq!(ran(Scope::Pages, F, Modifiers::NONE), None);
        assert_eq!(ran(Scope::Pages, Slash, Modifiers::NONE), Some(Action::SearchAlt));
        assert_eq!(ran(Scope::Pages, Slash, shift), Some(Action::SearchAlt), "typed with Shift on a German keyboard");
        assert_eq!(ran(Scope::Pages, Slash, CTRL), None);
        assert_eq!(ran(Scope::Player, Slash, Modifiers::NONE), None);
    }

    #[test]
    fn quick_keys_leave_ctrl_and_alt_alone_and_help_opens_on_every_layout() {
        let s = Shortcuts::default();
        let ran = |key, held| s.action(Scope::Player, key, held);
        for (key, a) in [(Key::N, Action::NextEpisode), (Key::Num0, Action::Jump0), (Key::Num9, Action::Jump9), (Key::OpenBracket, Action::Slower)] {
            assert_eq!((ran(key, Modifiers::NONE), ran(key, Modifiers::SHIFT)), (Some(a), Some(a)));
            assert_eq!((ran(key, CTRL), ran(key, Modifiers::ALT)), (None, None), "Ctrl+0 resets the zoom");
        }
        assert_eq!((ran(Key::Questionmark, Modifiers::SHIFT), ran(Key::Slash, Modifiers::SHIFT)), (Some(Action::Help), Some(Action::Help)));
        assert_eq!(ran(Key::Slash, Modifiers::NONE), None);
        assert_eq!(s.holders(Action::Mute, chord("Shift+Slash").unwrap()), [Action::Help]);
    }

    #[test]
    fn the_table_has_no_conflicts_or_duplicate_ids() {
        let s = Shortcuts::default();
        for a in Action::ALL {
            assert_eq!(s.overruled_by(*a), None, "{a:?}");
            assert!(a.default_key().is_none_or(|c| c.allowed() && s.holders(*a, c).is_empty()), "{a:?}");
            assert_eq!(TABLE.iter().filter(|e| e.id == a.id()).count(), 1, "{a:?}");
        }
    }

    #[test]
    fn choices_are_stored_and_bad_ones_read_as_the_default() {
        let (_d, db) = db();
        let mut s = Shortcuts::load(&db).unwrap();
        s.change(&db, &[(Action::Mute, chord("Ctrl+J")), (Action::Stats, None)]).unwrap();
        // From a newer version, or damaged.
        for (id, v) in [("from_the_future", "J"), ("pause", "garbage"), ("full_screen", "Escape")] {
            db.set_setting(&SHORTCUT.key_at(id), v).unwrap();
        }
        let mut s = Shortcuts::load(&db).unwrap();
        assert_eq!((s.key(Action::Mute), s.key(Action::Stats)), (chord("Ctrl+J"), None));
        for a in [Action::Pause, Action::FullScreen, Action::Search] {
            assert!(!s.is_custom(a), "{a:?}");
        }
        assert_eq!(s.action(Scope::Player, Key::J, CTRL), Some(Action::Mute));
        assert_eq!(s.action(Scope::Player, Key::J, Modifiers::NONE), None);
        assert_eq!(s.action(Scope::Player, Key::M, Modifiers::NONE), None);
        s.change(&db, &[(Action::Mute, Action::Mute.default_key())]).unwrap();
        assert_eq!(db.setting(&SHORTCUT.key_at("mute")).unwrap(), None, "a default is not stored");
        s.reset(&db).unwrap();
        let s = Shortcuts::load(&db).unwrap();
        assert!(Action::ALL.iter().all(|a| !s.is_custom(*a)));
    }

    #[test]
    fn a_shared_key_runs_the_users_choice_and_is_reported() {
        let (_d, db) = db();
        // As after an update whose new default (here Pause's K) the user had given to something listed later.
        SHORTCUT.set_at(&db, "stats", &chord("K")).unwrap();
        let s = Shortcuts::load(&db).unwrap();
        assert_eq!(s.action(Scope::Player, Key::K, Modifiers::NONE), Some(Action::Stats));
        assert_eq!((s.overruled_by(Action::Pause), s.overruled_by(Action::Stats)), (Some(Action::Stats), None));
        assert_eq!(s.holders(Action::Mute, chord("K").unwrap()), [Action::Pause, Action::Stats]);
        assert!(s.holders(Action::Search, chord("K").unwrap()).is_empty(), "the player's keys are free on the other pages");
        assert!(s.holders(Action::Mute, chord("Ctrl+K").unwrap()).is_empty(), "another key");
    }

    #[test]
    fn typing_leaves_only_the_shortcuts_with_ctrl_that_edit_nothing() {
        let press = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        let s = Shortcuts::default();
        let mut events = vec![press(Key::Slash, Modifiers::NONE), press(Key::F, CTRL), press(Key::B, Modifiers::NONE)];
        assert_eq!(s.take(Scope::Pages, &mut events, true), [Action::Search]);
        assert_eq!(events.len(), 2);
        assert_eq!(s.take(Scope::Pages, &mut events, false), [Action::SearchAlt]);
        assert_eq!(events, [press(Key::B, Modifiers::NONE)]);
        let (_d, db) = db();
        let mut s = s;
        s.change(&db, &[(Action::Search, chord("Ctrl+Left"))]).unwrap();
        let mut events = vec![press(Key::ArrowLeft, CTRL)];
        assert!(s.take(Scope::Pages, &mut events, true).is_empty(), "moves the cursor by a word");
        assert_eq!(s.take(Scope::Pages, &mut events, false), [Action::Search]);
    }
}
