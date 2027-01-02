//! Posters and backdrops drawn from the cache, fetched on first sight.

use crate::*;

impl App {
    pub(crate) fn fetch_poster(&mut self, ctx: &egui::Context, key: String) {
        // Several cards can ask for one image in the same frame.
        if self.posters.get(&key).is_some_and(|p| p.loading) {
            return;
        }
        let ppp = self.poster_ppp.max(1.0);
        // A resize keeps the old texture on screen until the sharper one arrives.
        let old = self.posters.remove(&key);
        let (tex, bytes, arrived) = old.map_or((None, 0, None), |p| (p.tex, p.bytes, p.arrived));
        self.posters.insert(key.clone(), Poster { tex, failed: false, bytes, loading: true, asked: ppp, used: Cell::new(self.poster_frame), arrived });
        let (client, slots, downloads, disk) = (self.client.clone(), self.poster_slots.clone(), self.poster_downloads.clone(), self.images.clone());
        let px = |side: f32| (side * GROW * ppp).ceil() as u32;
        let target = key.starts_with(CARD_KEY).then(|| [px(MAX_CARD_WIDTH), px(MAX_CARD_WIDTH * CARD.y / CARD.x)]);
        self.spawn(ctx, async move {
            let image = async {
                let url = key.strip_prefix(CARD_KEY).unwrap_or(&key).to_owned();
                // One of the few slots covers a disk read or write and its decode, but not the wait for the network.
                let stored = {
                    let (_slot, disk, url) = (slots.acquire().await?, disk.clone(), url.clone());
                    tokio::task::spawn_blocking(move || disk.get(&url).and_then(|b| decode_poster(&b, target).ok())).await?
                };
                if let Some(image) = stored {
                    return Ok(image);
                }
                // Held until the image is decoded: that bounds the files waiting in memory too.
                let _download = downloads.acquire().await?;
                let body = client.poster(&url).await?;
                let _slot = slots.acquire().await?;
                tokio::task::spawn_blocking(move || {
                    let image = decode_poster(&body, target)?;
                    // The JPEG decoder can display a partial scan. Without the end marker,
                    // let the next load try the network again instead of keeping it on disk.
                    if !body.starts_with(&[0xff, 0xd8]) || body.ends_with(&[0xff, 0xd9]) {
                        disk.put(&url, &body);
                    }
                    Ok(image)
                }).await?
            };
            let image: anyhow::Result<_> = image.await;
            Ok(Msg::Poster(key, ppp, image.ok()))
        });
    }

    /// Drop the least recently drawn posters down to these limits; what was drawn on `frame` stays.
    pub(crate) fn evict_posters(&mut self, frame: u64, max_len: usize, max_bytes: usize) {
        let entries = self.posters.iter().map(|(k, p)| (p.used.get(), p.bytes, k.clone())).collect();
        for k in posters_to_evict(entries, frame, max_len, max_bytes) {
            self.posters.remove(&k);
        }
    }

    /// Pages won't be drawn for a while (a video plays, or the window is hidden): keep only the images of the last one, to return to.
    pub(crate) fn shed_posters(&mut self) {
        self.evict_posters(self.page_frame, 0, 0);
        self.trim_soon();
    }

    /// Something big was freed: hand the memory back once things have been quiet for a moment.
    pub(crate) fn trim_soon(&mut self) {
        self.trim_at = Some(Instant::now() + Duration::from_secs(2));
    }

    /// Full-size poster/background if loaded; queues a fetch on first sight.
    pub(crate) fn image(&self, url: &Option<String>, want: &mut Vec<String>) -> Option<egui::load::SizedTexture> {
        self.texture(url.as_ref()?, want)
    }

    /// Like [`Self::image`], shrunk to card size.
    pub(crate) fn card_image(&self, url: &Option<String>, want: &mut Vec<String>) -> Option<egui::load::SizedTexture> {
        self.texture(&format!("{CARD_KEY}{}", url.as_ref()?), want)
    }

    /// How far the card-size picture of `url` has faded in since it loaded.
    pub(crate) fn card_opacity(&self, ctx: &egui::Context, url: &Option<String>) -> f32 {
        let arrived = url.as_ref().and_then(|url| self.posters.get(&format!("{CARD_KEY}{url}"))?.arrived);
        arrived.map_or(1.0, |start| motion::since(ctx, start, if self.reduce_motion { 0.1 } else { 0.2 }))
    }

    pub(crate) fn texture(&self, key: &str, want: &mut Vec<String>) -> Option<egui::load::SizedTexture> {
        let Some(p) = self.posters.get(key) else {
            want.push(key.to_owned());
            return None;
        };
        p.used.set(self.poster_frame);
        // Sized for a lower scale: ask for a sharper one, and draw this meanwhile.
        if !p.loading && key.starts_with(CARD_KEY) && p.asked < self.poster_ppp.max(1.0) {
            want.push(key.to_owned());
        }
        p.tex.as_ref().map(egui::load::SizedTexture::from_handle)
    }
}
