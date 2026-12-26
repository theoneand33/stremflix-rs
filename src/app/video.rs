//! The framebuffer libmpv renders into, shown as an egui texture.

use eframe::egui::{self, Color32, pos2, vec2};
use eframe::glow::{self, HasContext};
use stremflix_rs::player::Player;

/// The framebuffer mpv renders into, its texture (owned by egui once registered) and pixel size. Kept across playbacks, empty in between.
pub(crate) struct VideoSurface {
    pub(crate) fbo: glow::Framebuffer,
    pub(crate) tex: glow::Texture,
    pub(crate) id: egui::TextureId,
    pub(crate) size: [usize; 2],
    /// Whether the texture holds pixels; `size` can't tell, as [`invalidate`](Self::invalidate) clears it.
    allocated: bool,
}

/// Size of a `video` turned by `rotate` degrees; mpv reports the unturned one.
fn turned([w, h]: [usize; 2], rotate: u32) -> [usize; 2] {
    if rotate % 180 == 90 { [h, w] } else { [w, h] }
}

impl VideoSurface {
    pub(crate) fn new(gl: &glow::Context, frame: &mut eframe::Frame) -> Result<Self, String> {
        // SAFETY: called from `logic` with eframe's GL context current.
        unsafe {
            match (gl.create_framebuffer(), gl.create_texture()) {
                (Ok(fbo), Ok(tex)) => Ok(Self { fbo, tex, id: frame.register_native_glow_texture(tex), size: [0, 0], allocated: false }),
                (a, b) => Err(format!("GL setup failed: {:?}", a.err().or(b.err()))),
            }
        }
    }

    /// The next render redraws even without a new frame, so the previous video's last frame never flashes.
    pub(crate) fn invalidate(&mut self) {
        self.size = [0, 0];
    }

    /// Draws the video in `rect`, turned by `rotate` degrees, letterboxed or (`fill`) cropped; false while there is no picture yet.
    /// mpv renders on the GPU into our framebuffer at on-screen pixel size.
    pub(crate) fn show(&mut self, gl: &glow::Context, ui: &egui::Ui, rect: egui::Rect, player: &mut Player, fill: bool, rotate: u32) -> bool {
        let [vw, vh] = turned(player.state.video, rotate);
        if vw == 0 || vh == 0 {
            return false;
        }
        let fit = (rect.width() / vw as f32).min(rect.height() / vh as f32);
        // Fill renders into the whole window so panscan has something to crop.
        let vrect = if fill { rect } else { egui::Rect::from_center_size(rect.center(), vec2(vw as f32, vh as f32) * fit) };
        let px = vrect.size() * ui.ctx().pixels_per_point();
        let id = self.render(gl, player, [(px.x as usize).max(1), (px.y as usize).max(1)]);
        ui.painter().image(id, vrect, egui::Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        true
    }

    /// Frees the texture's pixels (33 MB at 4K) once nothing plays; the next render allocates them again.
    pub(crate) fn release(&mut self, gl: &glow::Context) {
        if !self.allocated {
            return;
        }
        // SAFETY: called from `ui` with eframe's GL context current; the texture is ours.
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(self.tex));
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, 1, 1, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
        self.allocated = false;
        self.invalidate();
    }

    /// Renders `player`'s frame at `size` pixels and leaves the GL state as egui's painter expects; the texture to draw.
    fn render(&mut self, gl: &glow::Context, player: &mut Player, size: [usize; 2]) -> egui::TextureId {
        let resized = self.size != size;
        // SAFETY: called while drawing a window, with eframe's GL context (shared by all of them) current; the framebuffer and texture are ours.
        unsafe {
            if resized {
                gl.bind_texture(glow::TEXTURE_2D, Some(self.tex));
                // The default min filter wants mipmaps; without them the texture samples black.
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
                gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, size[0] as i32, size[1] as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.fbo));
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(self.tex), 0);
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
            // egui leaves scissor/blend enabled; mpv draws assuming they are off.
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            player.render(self.fbo.0.get(), size, resized);
            // Undo the GL state mpv leaves behind that egui's painter assumes is default.
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
            gl.use_program(None);
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        }
        self.size = size;
        self.allocated = true;
        self.id
    }
}

#[cfg(test)]
mod tests {
    use super::turned;

    #[test]
    fn a_quarter_turn_swaps_the_sides() {
        assert_eq!([0, 90, 180, 270].map(|r| turned([1920, 800], r)), [[1920, 800], [800, 1920], [1920, 800], [800, 1920]]);
    }
}
