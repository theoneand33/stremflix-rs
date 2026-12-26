//! The player's quick keys (next episode, tracks, speed, delay, jumps) and the overlay that lists every shortcut.

use crate::*;

/// Every key of the player and what it does, as the overlay lists them.
const SHORTCUTS: [(&str, &str); 19] = [
    (mark("Space, K, click"), mark("Pause")),
    (mark("Hold Space or click"), mark("Play at 2x speed")),
    ("← / →", mark("Skip back / forward")),
    (mark("Shift + ← / →"), mark("Skip further")),
    ("0 – 9", mark("Jump to 0% – 90%")),
    ("G", mark("Jump to a time")),
    (", / .", mark("Step one frame back / forward")),
    ("N", mark("Next in queue, or next episode")),
    ("[ / ]", mark("Slower / faster")),
    (mark("↑ / ↓, wheel"), mark("Volume")),
    ("M", mark("Mute")),
    ("V", mark("Next subtitle track")),
    ("B", mark("Next audio track")),
    ("Z / X", mark("Subtitles earlier / later")),
    ("S", mark("Save the current frame")),
    ("C", mark("Copy the current frame")),
    ("I", mark("Playback stats")),
    (mark("F, double-click"), mark("Full screen")),
    ("Esc", mark("Leave full screen / back")),
];

/// What a quick key asks for. Each has a control on screen too.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Quick {
    Help,
    NextEpisode,
    /// "sub" or "audio".
    NextTrack(&'static str),
    /// Up or down one of the offered speeds.
    Speed(i32),
    /// Tenths of a second.
    SubDelay(i32),
    /// Tenths of the duration.
    Jump(u8),
    JumpTo,
    CopyFrame,
}

impl Quick {
    /// Whether a TV can do it: it has only the file, not mpv's tracks, speed and picture.
    fn on_tv(self) -> bool {
        matches!(self, Self::Help | Self::NextEpisode | Self::Jump(_))
    }
}

/// The quick key pressed in this frame. Ctrl, Alt and Cmd combinations are left to egui (Ctrl+0 resets the zoom).
pub(crate) fn quick_key(events: &[egui::Event]) -> Option<Quick> {
    use egui::Key::*;
    const DIGITS: [egui::Key; 10] = [Num0, Num1, Num2, Num3, Num4, Num5, Num6, Num7, Num8, Num9];
    events.iter().find_map(|e| {
        let egui::Event::Key { key, pressed: true, repeat, modifiers, .. } = e else { return None };
        if modifiers.command || modifiers.ctrl || modifiers.alt {
            return None;
        }
        let quick = match key {
            // Layouts report Shift+/ as either.
            Questionmark => Quick::Help,
            Slash if modifiers.shift => Quick::Help,
            N => Quick::NextEpisode,
            V => Quick::NextTrack("sub"),
            B => Quick::NextTrack("audio"),
            OpenBracket => Quick::Speed(-1),
            CloseBracket => Quick::Speed(1),
            Z => Quick::SubDelay(-1),
            X => Quick::SubDelay(1),
            G => Quick::JumpTo,
            C => Quick::CopyFrame,
            k => Quick::Jump(DIGITS.iter().position(|d| d == k)? as u8),
        };
        // Held down, only the steps go on. Letting go of Shift before "/" leaves egui thinking "?" is held, so every later
        // press looks repeated: it counts too, which does no harm because it only opens the list.
        (!repeat || matches!(quick, Quick::Speed(_) | Quick::SubDelay(_) | Quick::Help)).then_some(quick)
    })
}

impl App {
    pub(crate) fn quick(&mut self, ctx: &egui::Context, q: Quick) {
        let has_next = self.next_queued().is_some() || self.playing_episode().is_some_and(|o| o.next_episode().is_some());
        let tv = self.cast.session.as_ref();
        let Some(p) = &mut self.player else { return };
        if tv.is_some() && !q.on_tv() {
            return;
        }
        let st = &p.player.state;
        let mut flash = None;
        let res = match q {
            Quick::Help => {
                p.panel.help = true;
                Ok(())
            }
            Quick::NextEpisode if has_next => return self.play_next(ctx),
            Quick::NextEpisode => Ok(()),
            Quick::Jump(tenths) if st.dur > 0.0 => {
                let to = st.dur * f64::from(tenths) / 10.0;
                p.seek(tv, to, false)
            }
            Quick::Jump(_) => Ok(()),
            Quick::JumpTo => {
                (p.menu, p.panel.focus_jump) = (Some(Menu::Playback), true);
                Ok(())
            }
            Quick::CopyFrame if p.panel.copying => Ok(()),
            Quick::CopyFrame => {
                let asked = p.player.copy_frame(&frame_file(&self.data_dir));
                p.panel.copying = asked.is_ok();
                asked
            }
            // Holding for 2x doubles the speed until the release halves it: nothing else may change it meanwhile.
            Quick::Speed(_) if p.fast => Ok(()),
            Quick::Speed(dir) => {
                let speed = next_speed(st.speed, dir);
                flash = Some(format!("{speed}x"));
                // Kept for the next video, like the panel's choice.
                self.default_speed = speed;
                p.player.command(&["set", "speed", &speed.to_string()]).and_then(|()| settings::DEFAULT_SPEED.set(&self.db, &speed))
            }
            Quick::SubDelay(tenths) => {
                p.delays = player::Delays { sub: p.delays.sub + f64::from(tenths) * 0.1, ..p.delays }.clamped();
                flash = Some(trf!("Subtitle delay {delay}", delay = format!("{:+.1}s", p.delays.sub)));
                p.player.apply_delays(&p.delays).and_then(|()| save_delays(&self.db, &p.key, &p.delays))
            }
            Quick::NextTrack(kind) => match next_track(&st.tracks, kind) {
                None => {
                    flash = Some(tr("No other track").into());
                    Ok(())
                }
                Some(t) => {
                    let (id, label, lang) = (t.map_or("no".into(), |t| t.id.to_string()), t.map_or(tr("Off"), |t| t.label.as_str()), t.and_then(|t| t.lang.as_deref()));
                    flash = Some(if kind == "sub" { trf!("Subtitles: {track}", track = label) } else { trf!("Audio: {track}", track = label) });
                    p.player.command(&["set", if kind == "sub" { "sid" } else { "aid" }, &id]).and_then(|()| remember_track(&self.db, &mut self.langs, kind, t.is_none(), lang))
                }
            },
        };
        if let Some(text) = flash {
            p.flash = Some((text, ctx.input(|i| i.time) + 1.5));
        }
        if let Err(e) = res {
            report(&mut self.error, e);
        }
        ctx.request_repaint();
    }
}

/// Where mpv writes a frame on its way to the clipboard.
pub(crate) fn frame_file(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("copied-frame.png")
}

/// The list of every shortcut over the video `rect`; true when closed by its button or a click beside it.
pub(crate) fn ui_shortcuts(ui: &mut egui::Ui, rect: egui::Rect) -> bool {
    // Under the list, over the player: takes the click that closes it.
    let shade = egui::Area::new(ui.scope_id().with("shortcuts_shade")).order(egui::Order::Foreground).fixed_pos(rect.min).show(ui.ctx(), |ui| {
        let r = ui.allocate_rect(rect, Sense::click());
        ui.painter().rect_filled(rect, 0, Color32::from_black_alpha(150));
        r.clicked()
    });
    // Not just "shortcuts": that is the id of the button that opens it.
    let card = egui::Area::new(ui.scope_id().with("shortcuts_list")).order(egui::Order::Tooltip).pivot(egui::Align2::CENTER_CENTER).fixed_pos(rect.center()).show(ui.ctx(), |ui| {
        egui::Frame::new().fill(surface(250)).stroke(egui::Stroke::new(1.0, Color32::from_white_alpha(18))).corner_radius(12).inner_margin(20).show(ui, |ui| {
            ui.style_mut().visuals = ui.ctx().style_of(egui::Theme::Dark).visuals.clone();
            ui.set_width((rect.width() - 80.0).min(480.0));
            let mut close = false;
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr("Keyboard shortcuts")).size(18.0).family(bold()).color(Color32::WHITE));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| close = small_button(ui, tr("Close")).clicked());
            });
            ui.add_space(10.0);
            // Both bounds: the Area's first-frame size guess would otherwise cap it lower.
            let body = (rect.height() - 140.0).max(80.0);
            egui::ScrollArea::vertical().max_height(body).min_scrolled_height(body).show(ui, |ui| {
                let keys_w = ui.available_width() * 0.42;
                for (keys, action) in SHORTCUTS {
                    ui.horizontal(|ui| {
                        ui.set_min_height(24.0);
                        let l = ui.label(RichText::new(tr(keys)).size(14.0).family(bold()).color(Color32::WHITE));
                        ui.add_space((keys_w - l.rect.width()).max(0.0));
                        ui.label(RichText::new(tr(action)).size(14.0).color(Color32::from_gray(200)));
                    });
                }
            });
            close
        })
        .inner
    });
    shade.inner || card.inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, Modifiers};

    fn press(key: Key, modifiers: Modifiers) -> Vec<Event> {
        vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]
    }

    #[test]
    fn quick_keys_leave_modified_and_taken_keys_alone() {
        let none = Modifiers::NONE;
        assert_eq!(quick_key(&press(Key::Num0, none)), Some(Quick::Jump(0)));
        assert_eq!(quick_key(&press(Key::Num9, none)), Some(Quick::Jump(9)));
        assert_eq!(quick_key(&press(Key::Num0, Modifiers::COMMAND)), None, "Ctrl+0 resets the zoom");
        assert_eq!(quick_key(&press(Key::Questionmark, Modifiers::SHIFT)), Some(Quick::Help));
        assert_eq!(quick_key(&press(Key::Slash, Modifiers::SHIFT)), Some(Quick::Help));
        assert_eq!(quick_key(&press(Key::Slash, none)), None);
        for taken in [Key::Space, Key::K, Key::M, Key::S, Key::I, Key::F, Key::Comma, Key::Period, Key::Escape, Key::Tab, Key::Enter, Key::ArrowLeft] {
            assert_eq!(quick_key(&press(taken, none)), None, "{taken:?}");
        }
        let release = vec![Event::Key { key: Key::N, physical_key: None, pressed: false, repeat: false, modifiers: none }];
        assert_eq!(quick_key(&release), None);
        let held = |key| vec![Event::Key { key, physical_key: None, pressed: true, repeat: true, modifiers: none }];
        assert_eq!((quick_key(&held(Key::N)), quick_key(&held(Key::X))), (None, Some(Quick::SubDelay(1))));
        assert_eq!(quick_key(&held(Key::Questionmark)), Some(Quick::Help), "still held, to egui, once Shift was let go first");
    }

    #[test]
    fn a_tv_takes_only_what_it_can_do() {
        assert!(Quick::Jump(5).on_tv() && Quick::NextEpisode.on_tv() && Quick::Help.on_tv());
        assert!(!Quick::Speed(1).on_tv() && !Quick::NextTrack("sub").on_tv() && !Quick::CopyFrame.on_tv());
    }

    #[test]
    fn the_overlay_lists_every_shortcut_and_closes() {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        ctx.enable_accesskit();
        let rect = egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 800.0));
        let frame = |events| {
            let mut closed = false;
            let mut out = ctx.run_ui(egui::RawInput { events, screen_rect: Some(rect), ..Default::default() }, |ui| closed |= ui_shortcuts(ui, rect));
            out.textures_delta.clear();
            let nodes = out.platform_output.accesskit_update.unwrap().nodes;
            (closed, nodes.iter().filter_map(|(_, n)| n.label().or(n.value()).map(String::from)).collect::<Vec<_>>())
        };
        frame(vec![]);
        let (closed, seen) = frame(vec![]);
        assert!(!closed);
        for (keys, action) in SHORTCUTS {
            assert!(seen.iter().any(|l| l == keys) && seen.iter().any(|l| l == action), "{keys}: {action}");
        }
        let beside = pos2(5.0, 5.0);
        let button = |pressed| Event::PointerButton { pos: beside, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        frame(vec![Event::PointerMoved(beside), button(true)]);
        assert!(frame(vec![button(false)]).0, "a click beside the list closes it");
    }
}
