//! Something to play: what the player is asked for, and the title it was opened from.

use crate::*;

/// The title a played item was opened from, captured then: browsing on must not change what the player does next.
#[derive(Clone, Default)]
pub(crate) struct Origin {
    pub(crate) meta: MetaPreview,
    pub(crate) background: Option<String>,
    /// Every episode of a series, in order, and the one played; no episode for a movie.
    pub(crate) episodes: Vec<Video>,
    pub(crate) episode: Option<Video>,
    /// The stream played; `None` for one saved earlier or picked by hand.
    pub(crate) stream: Option<Stream>,
    /// Every stream and subtitle found for it, in list order; `None` when played without its list (Continue Watching).
    pub(crate) found: Option<Arc<(Vec<Stream>, Subs)>>,
}

impl Origin {
    /// Progress key and player title of what is played.
    /// Episodes are keyed `<type>:<video id>` (e.g. `series:tt1:1:2`), so each episode resumes on its own.
    pub(crate) fn key(&self) -> (String, String) {
        title_key(&self.meta, self.episode.as_ref())
    }

    pub(crate) fn next_episode(&self) -> Option<&Video> {
        next_episode(&self.episodes, &self.episode.as_ref()?.id)
    }

    pub(crate) fn streams(&self) -> &[Stream] {
        self.stream.as_slice()
    }
}

/// Progress key and player title of `m`, or of its episode `v`.
pub(crate) fn title_key(m: &MetaPreview, v: Option<&Video>) -> (String, String) {
    let Some(v) = v else { return (key::item(&m.kind, &m.id), m.name.clone()) };
    let se = format!("{} S{}E{}", m.name, v.season.unwrap_or(0), v.episode.unwrap_or(0));
    (key::item(&m.kind, &v.id), v.title.as_ref().map_or(se.clone(), |t| format!("{se} - {t}")))
}

/// An item on its way to the player, while its source is being resolved.
#[derive(Clone)]
pub(crate) struct Request {
    pub(crate) key: String,
    pub(crate) title: String,
    /// Resumable source: http URL, magnet or local path.
    pub(crate) source: String,
    pub(crate) subs: Subs,
    /// Sleep timer of the player it follows.
    pub(crate) sleep: Option<Sleep>,
    pub(crate) origin: Option<Origin>,
    /// The `nav` it was asked at: a later navigation drops it. `None` for the episode the player's window goes on to
    /// ([`Handover`]), which browsing in the main window leaves alone.
    pub(crate) nav: Option<u64>,
    /// The streams that failed before it, when it replaces them.
    pub(crate) attempt: Attempt,
}

/// The episode the player goes on to, while it is being opened. The TV and the player's window wait for it.
pub(crate) struct Handover {
    pub(crate) key: String,
    /// Opened through its page in the main window, so leaving that page or failing there ends it.
    /// Otherwise only its own replies do: the user is browsing something else.
    pub(crate) on_page: bool,
    /// Sleep timer of the player it follows, for another item picked meanwhile.
    pub(crate) sleep: Option<Sleep>,
    /// For a queued title opened through the main window: the `nav` of its lookup. Only that lookup's end ends it.
    pub(crate) lookup: Option<u64>,
}
