//! What is already painted behind a panel, blurred: egui has no such shape, so OpenGL copies it out of the window and blurs it.

use eframe::egui_glow::{self, ShaderVersion};
use eframe::glow::{self, HasContext as _};
use super::*;
use std::sync::Mutex;

/// Of the blur, in points (a CSS blur of 20).
const SIGMA: f32 = 10.0;
/// The copy is blurred at a quarter of its size; the blur hides the difference.
const SHRINK: i32 = 4;

/// One triangle over the whole viewport; `at` runs from 0 to 1 over it.
const VERTEX: &str = "
out vec2 at;
void main() {
    at = vec2(float((gl_VertexID & 1) << 1), float(gl_VertexID & 2));
    gl_Position = vec4(at * 2.0 - 1.0, 0.0, 1.0);
}";

/// A Gaussian of `sigma` pixels of `source`, `stride` apart.
const BLUR: &str = "
uniform sampler2D source;
uniform vec2 stride;
uniform float sigma;
in vec2 at;
out vec4 color;
void main() {
    vec3 sum = vec3(0.0);
    float weights = 0.0;
    int reach = int(ceil(sigma * 2.5));
    for (int i = -reach; i <= reach; i++) {
        float weight = exp(-0.5 * float(i * i) / (sigma * sigma));
        sum += texture(source, at + stride * float(i)).rgb * weight;
        weights += weight;
    }
    color = vec4(sum / weights, 1.0);
}";

/// The part `area` (corner and size) of `source` in a viewport of `size` pixels, cut to the rounded `panel` (corner and size in that viewport).
/// The panel can be larger: OpenGL's viewport ends at the window.
const SHOW: &str = "
uniform sampler2D source;
uniform vec4 area;
uniform vec2 size;
uniform vec4 panel;
uniform float radius;
uniform float opacity;
in vec2 at;
out vec4 color;
void main() {
    vec2 d = abs(at * size - panel.xy - panel.zw * 0.5) - panel.zw * 0.5 + radius;
    float outside = length(max(d, 0.0)) + min(max(d.x, d.y), 0.0) - radius;
    float alpha = clamp(0.5 - outside, 0.0, 1.0) * opacity;
    color = vec4(texture(source, area.xy + at * area.zw).rgb * alpha, alpha);
}";

struct Target {
    texture: glow::Texture,
    buffer: glow::Framebuffer,
}

/// Made at the first panel, and used by all of them in turn. Lives as long as the OpenGL context.
struct Blur {
    blur: glow::Program,
    show: glow::Program,
    vertices: glow::VertexArray,
    /// The copy, then two to blur back and forth between.
    copy: glow::Texture,
    small: [Target; 2],
    /// Pixels copied: left, bottom, width, height.
    copied: [i32; 4],
}

/// `None` until the first use; an error if this OpenGL can't, and panels then have only their fill.
type Shared = Arc<Mutex<Option<Result<Blur, String>>>>;

/// Copies and blurs what was painted before the first shape, and shows it in `rect` with the second. What is painted between them is not in it.
pub(super) fn blurred(ctx: &egui::Context, rect: egui::Rect, radius: f32, opacity: f32) -> [egui::Shape; 2] {
    let shared = ctx.data_mut(|d| d.get_temp_mut_or_default::<Shared>(egui::Id::unique("backdrop blur")).clone());
    let callback = |f: Box<dyn Fn(&mut Blur, &egui::PaintCallbackInfo, &egui_glow::Painter) + Send + Sync>| {
        let shared = shared.clone();
        let run = move |info: egui::PaintCallbackInfo, painter: &egui_glow::Painter| {
            let mut shared = shared.lock().unwrap_or_else(|e| e.into_inner());
            // SAFETY: egui's painter calls this with its OpenGL context current.
            let blur = shared.get_or_insert_with(|| unsafe { Blur::new(painter.gl()) }.inspect_err(|e| eprintln!("no blur behind panels: {e}")));
            if let Ok(blur) = blur {
                f(blur, &info, painter);
            }
        };
        egui::Shape::Callback(egui::PaintCallback { rect, callback: Arc::new(egui_glow::CallbackFn::new(run)) })
    };
    [
        // SAFETY: as above, and `Blur` is only ever used with that context.
        callback(Box::new(|blur, info, painter| unsafe { blur.grab(info, painter) })),
        callback(Box::new(move |blur, info, painter| unsafe { blur.show(info, painter.gl(), radius, opacity) })),
    ]
}

impl Blur {
    unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        let version = ShaderVersion::get(gl);
        if !version.is_new_shader_interface() {
            return Err(format!("{version:?} is too old"));
        }
        // SAFETY: the caller has the context current; every object is made here.
        unsafe {
            let program = |fragment: &str| {
                let program = gl.create_program()?;
                for (kind, source) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, fragment)] {
                    let shader = gl.create_shader(kind)?;
                    let precision = if version.is_embedded() { "precision highp float;\n" } else { "" };
                    gl.shader_source(shader, &format!("{}{precision}{source}", version.version_declaration()));
                    gl.compile_shader(shader);
                    if !gl.get_shader_compile_status(shader) {
                        return Err(gl.get_shader_info_log(shader));
                    }
                    gl.attach_shader(program, shader);
                    gl.delete_shader(shader);
                }
                gl.link_program(program);
                if gl.get_program_link_status(program) { Ok(program) } else { Err(gl.get_program_info_log(program)) }
            };
            let texture = || {
                let texture = gl.create_texture()?;
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                for (name, value) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, name, value as i32);
                }
                Ok::<_, String>(texture)
            };
            let target = || Ok::<_, String>(Target { texture: texture()?, buffer: gl.create_framebuffer()? });
            Ok(Self { blur: program(BLUR)?, show: program(SHOW)?, vertices: gl.create_vertex_array()?, copy: texture()?, small: [target()?, target()?], copied: [0; 4] })
        }
    }

    unsafe fn grab(&mut self, info: &egui::PaintCallbackInfo, painter: &egui_glow::Painter) {
        let (gl, at) = (painter.gl(), info.viewport_in_pixels());
        let sigma = SIGMA * info.pixels_per_point;
        // Room for the blur to reach past the panel, as far as the window goes.
        let pad = (sigma * 2.5).ceil() as i32;
        let [w, h] = info.screen_size_px.map(|s| s as i32);
        let (left, bottom) = ((at.left_px - pad).clamp(0, w), (at.from_bottom_px - pad).clamp(0, h));
        let (right, top) = ((at.left_px + at.width_px + pad).clamp(0, w), (at.from_bottom_px + at.height_px + pad).clamp(0, h));
        self.copied = [left, bottom, right - left, top - bottom];
        let [_, _, width, height] = self.copied;
        if width == 0 || height == 0 {
            return;
        }
        let (sw, sh) = ((width / SHRINK).max(1), (height / SHRINK).max(1));
        // SAFETY: see `blurred`; egui's painter sets its own state again after a callback, apart from the framebuffer put back here.
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.copy));
            gl.copy_tex_image_2d(glow::TEXTURE_2D, 0, glow::RGB, left, bottom, width, height, 0);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.bind_vertex_array(Some(self.vertices));
            gl.use_program(Some(self.blur));
            gl.viewport(0, 0, sw, sh);
            // Shrunk with a little blur, then blurred each way.
            let passes = [
                (self.copy, 0, [1.0 / width as f32, 0.0], SHRINK as f32 / 2.0),
                (self.small[0].texture, 1, [1.0 / sw as f32, 0.0], sigma / SHRINK as f32),
                (self.small[1].texture, 0, [0.0, 1.0 / sh as f32], sigma / SHRINK as f32),
            ];
            for (source, target, stride, sigma) in passes {
                let target = &self.small[target];
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(target.buffer));
                gl.bind_texture(glow::TEXTURE_2D, Some(target.texture));
                gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, sw, sh, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(target.texture), 0);
                if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                    // Nothing to show: the panel has only its fill.
                    self.copied = [0; 4];
                    break;
                }
                gl.bind_texture(glow::TEXTURE_2D, Some(source));
                gl.uniform_2_f32_slice(gl.get_uniform_location(self.blur, "stride").as_ref(), &stride);
                gl.uniform_1_f32(gl.get_uniform_location(self.blur, "sigma").as_ref(), sigma);
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, painter.intermediate_fbo());
            gl.bind_vertex_array(None);
        }
    }

    unsafe fn show(&self, info: &egui::PaintCallbackInfo, gl: &glow::Context, radius: f32, opacity: f32) {
        let [left, bottom, width, height] = self.copied.map(|v| v as f32);
        if width == 0.0 || height == 0.0 {
            return;
        }
        let at = info.viewport_in_pixels();
        let size = [at.width_px as f32, at.height_px as f32];
        let (whole, scale) = (info.viewport, info.pixels_per_point);
        let panel = [
            (whole.left() * scale).round() - at.left_px as f32,
            info.screen_size_px[1] as f32 - (whole.bottom() * scale).round() - at.from_bottom_px as f32,
            (whole.width() * scale).round(),
            (whole.height() * scale).round(),
        ];
        let area = [(at.left_px as f32 - left) / width, (at.from_bottom_px as f32 - bottom) / height, size[0] / width, size[1] / height];
        // SAFETY: see `blurred`. The painter has set the viewport to the panel, and its own clipping and blending.
        unsafe {
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.small[0].texture));
            gl.bind_vertex_array(Some(self.vertices));
            gl.use_program(Some(self.show));
            gl.uniform_4_f32_slice(gl.get_uniform_location(self.show, "area").as_ref(), &area);
            gl.uniform_2_f32_slice(gl.get_uniform_location(self.show, "size").as_ref(), &size);
            gl.uniform_4_f32_slice(gl.get_uniform_location(self.show, "panel").as_ref(), &panel);
            gl.uniform_1_f32(gl.get_uniform_location(self.show, "radius").as_ref(), radius * info.pixels_per_point);
            gl.uniform_1_f32(gl.get_uniform_location(self.show, "opacity").as_ref(), opacity);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_vertex_array(None);
        }
    }
}
