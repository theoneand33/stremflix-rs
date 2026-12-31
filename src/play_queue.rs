//! The play queue: what the user lined up to watch, in order. The `play_queue` setting keeps it per profile.

use crate::addon::{MetaPreview, Video};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueueItem {
    /// Progress key; an item is in the queue at most once.
    pub key: String,
    pub title: String,
    pub what: What,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    /// A movie, or an episode of a series. Its stream is looked up when its turn comes: stream URLs expire.
    Title { meta: MetaPreview, episode: Option<Video> },
    /// A file on this computer.
    File { path: String },
}

/// Where a new item goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place {
    Next,
    Last,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayQueue(Vec<QueueItem>);

impl PlayQueue {
    pub fn items(&self) -> &[QueueItem] {
        &self.0
    }

    pub fn contains(&self, key: &str) -> bool {
        self.0.iter().any(|i| i.key == key)
    }

    /// Adding an item that is already queued moves it.
    pub fn add(&mut self, item: QueueItem, place: Place) {
        self.remove(&item.key);
        match place {
            Place::Next => self.0.insert(0, item),
            Place::Last => self.0.push(item),
        }
    }

    pub fn remove(&mut self, key: &str) {
        self.0.retain(|i| i.key != key);
    }

    /// Remove the selected keys in one pass, keeping the other items in play order.
    pub fn remove_all(&mut self, keys: &std::collections::HashSet<String>) {
        self.0.retain(|i| !keys.contains(&i.key));
    }

    /// Exchange the places of two items; nothing happens unless both are queued.
    pub fn swap(&mut self, a: &str, b: &str) {
        let at = |key: &str| self.0.iter().position(|i| i.key == key);
        if let (Some(a), Some(b)) = (at(a), at(b)) {
            self.0.swap(a, b);
        }
    }

    pub(crate) fn encode(&self) -> String {
        serde_json::to_string(&self.0).unwrap_or_default()
    }

    /// An item that can't be read is left out, not the whole queue.
    pub(crate) fn decode(s: &str) -> Option<Self> {
        let items: Vec<serde_json::Value> = serde_json::from_str(s).ok()?;
        Some(Self(items.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> QueueItem {
        QueueItem { key: crate::key::file(name), title: name.into(), what: What::File { path: name.into() } }
    }

    fn titles(q: &PlayQueue) -> String {
        q.items().iter().map(|i| i.title.as_str()).collect()
    }

    #[test]
    fn items_play_in_the_order_the_user_gives_them() {
        let mut q = PlayQueue::default();
        for n in ["a", "b", "c"] {
            q.add(file(n), Place::Last);
        }
        q.add(file("d"), Place::Next);
        assert_eq!(titles(&q), "dabc");
        q.add(file("d"), Place::Last);
        q.add(file("c"), Place::Next);
        assert_eq!(titles(&q), "cabd", "queued again: moved, not doubled");
        q.swap("file:a", "file:b");
        q.swap("file:a", "file:gone");
        assert_eq!(titles(&q), "cbad");
        q.remove("file:b");
        q.remove("file:gone");
        assert_eq!(titles(&q), "cad");
    }

    #[test]
    fn an_unreadable_item_does_not_take_the_queue_with_it() {
        let mut q = PlayQueue::default();
        q.add(file("a"), Place::Last);
        let text = q.encode().replacen('[', r#"[{"key":1},"#, 1);
        assert_eq!(PlayQueue::decode(&text), Some(q));
        assert_eq!(PlayQueue::decode("garbage"), None);
    }
}
