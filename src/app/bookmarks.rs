//! Local, profile-specific positions, independent of resume history.
use crate::*;

#[derive(Default)]
pub(crate) struct Bookmarks {
    name: String,
    entries: Option<Vec<(u64, String)>>,
}

impl Bookmarks {
    fn change(&mut self, db: &Db, key: &str, edit: impl FnOnce(&mut Vec<(u64, String)>)) -> anyhow::Result<()> {
        let mut entries = settings::MARKS.get_at(db, key)?;
        edit(&mut entries);
        entries.sort_by_key(|e| e.0);
        if entries.is_empty() {
            settings::MARKS.clear_at(db, key)?;
        } else {
            settings::MARKS.set_at(db, key, &entries)?;
        }
        self.entries = Some(entries);
        Ok(())
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, db: &Db, key: &str, pos: f64) -> anyhow::Result<Option<f64>> {
        menu_heading(ui, tr("Bookmarks"));
        if self.entries.is_none() {
            self.entries = Some(settings::MARKS.get_at(db, key)?);
        }
        text_field(ui, egui::TextEdit::singleline(&mut self.name).char_limit(80).desired_width(f32::INFINITY).hint_text(tr("Bookmark name")));
        let name = self.name.trim();
        if ui.add_enabled_ui(!name.is_empty(), |ui| small_button(ui, &trf!("Save at {time}", time = fmt_time(pos)))).inner.clicked() {
            let mark = ((pos * 1000.).round() as u64, name.to_owned());
            self.change(db, key, |v| v.push(mark))?;
            self.name.clear();
        }
        let (mut jump, mut remove) = (None, None);
        for (i, (ms, name)) in self.entries.iter().flatten().enumerate() {
            let at = *ms as f64 / 1000.;
            ui.horizontal(|ui| {
                if small_button(ui, icons::X).on_hover_text(tr("Delete bookmark")).clicked() {
                    remove = Some(i);
                }
                if ui.link(format!("{}  {name}", fmt_time(at))).clicked() {
                    jump = Some(at);
                }
            });
        }
        if let Some(i) = remove {
            self.change(db, key, |v| { v.remove(i); })?;
        }
        Ok(jump)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_positions_persist_in_time_order_per_video() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("marks.db")).unwrap();
        let mut marks = Bookmarks::default();
        let k = key::item("movie", "a");
        marks.change(&db, &k, |v| v.extend([(9000, "End".into()), (1500, "Opening".into())])).unwrap();
        assert_eq!(settings::MARKS.get_at(&db, &k).unwrap()[0], (1500, "Opening".into()));
        assert!(settings::MARKS.get_at(&db, &key::item("movie", "b")).unwrap().is_empty());
        marks.change(&db, &k, Vec::clear).unwrap();
        assert!(settings::MARKS.get_at(&db, &k).unwrap().is_empty());
    }
}
