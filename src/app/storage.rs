//! A snapshot of the files owned by the download queue.
use crate::*;

#[derive(Default)]
pub(crate) enum Storage {
    #[default]
    Idle,
    Scanning,
    Ready(Usage),
}

#[derive(Default)]
pub(crate) struct Usage {
    bytes: [u64; 4],
    missing: usize,
}

// Small transfers would round down to 0 MB in the queue's compact display.
fn size(bytes: u64) -> String {
    match bytes {
        0..1000 => format!("{bytes} B"),
        1000..1_000_000 => format!("{:.1} KB", bytes as f64 / 1000.),
        _ => fmt_size(bytes),
    }
}

fn measure(files: Vec<(usize, PathBuf)>) -> Usage {
    let mut usage = Usage::default();
    for (category, path) in files {
        match path.metadata() {
            Ok(m) if m.is_file() => usage.bytes[category] += m.len(),
            _ => usage.missing += 1,
        }
    }
    usage
}

impl App {
    pub(crate) fn storage_panel(&mut self, ui: &mut egui::Ui) {
        if matches!(self.storage, Storage::Scanning) {
            loading(ui, tr("Loading…"));
            return;
        }
        if secondary_button(ui, tr("Check storage usage")).clicked() {
            let mut files: Vec<_> = self.downloads.iter().map(|d| {
                let category = match d.kind.as_str() { "movie" => 0, "series" => 1, _ => 2 };
                (category, d.path.clone())
            }).collect();
            files.extend(self.queue.jobs().iter().map(|j| (3, download::part(&j.d.path))));
            self.storage = Storage::Scanning;
            self.spawn(ui.ctx(), async move { Ok(Msg::Storage(tokio::task::spawn_blocking(move || measure(files)).await?)) });
        }
        if let Storage::Ready(usage) = &self.storage {
            ui.horizontal_wrapped(|ui| {
                ui.strong(trf!("Total {size}", size = size(usage.bytes.iter().sum())));
                for (label, bytes) in [tr("Movies"), tr("Episodes"), tr("Other"), tr("Partial")].into_iter().zip(usage.bytes) {
                    ui.label(format!("{label}  {}", size(bytes)));
                }
                if usage.missing > 0 {
                    muted(ui, &trf!("{n} files unavailable", n = usage.missing));
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_actual_bytes_and_reports_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("film");
        std::fs::write(&path, [0; 5]).unwrap();
        std::fs::write(download::part(&path), [0; 2]).unwrap();
        let usage = measure(vec![(3, download::part(&path)), (0, path), (1, dir.path().join("missing"))]);
        assert_eq!(usage.bytes, [5, 0, 0, 2]);
        assert_eq!(usage.missing, 1);
        assert_eq!(size(usage.bytes.iter().sum()), "7 B");
    }
}
