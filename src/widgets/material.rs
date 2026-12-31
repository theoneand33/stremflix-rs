//! What controls, cards and panels are made of: a filled shape with a rim, given depth by light and shadow along its edges.

use super::*;
use std::collections::HashMap;

/// How a surface stands to the page. `light` is the alpha of the white along its lit edge.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Depth {
    /// Stands out: lit from above, darker at its foot, with a shadow on the page.
    Raised { light: u8, foot: u8 },
    /// Sunk in: shadow under its top edge, light on its lower one.
    Sunken { light: u8 },
    /// A groove only a few points high.
    Groove,
}

impl Depth {
    pub const fn raised(light: u8) -> Self {
        Self::Raised { light, foot: 77 }
    }
}

/// A shadow, or light where `white`, cast by the shape moved down by `dy` and blurred like CSS does.
struct Cast {
    dy: f32,
    blur: f32,
    white: bool,
    alpha: f32,
}

/// The shadow of a raised surface, on what is around it.
const DROP: Cast = Cast { dy: 2.0, blur: 4.0, white: false, alpha: 0.65 };

impl Depth {
    /// Light and shadow inside the shape, in painting order.
    fn inside(self) -> [Cast; 2] {
        let cast = |dy, blur, white, alpha: u8| Cast { dy, blur, white, alpha: f32::from(alpha) / 255.0 };
        match self {
            Self::Raised { light, foot } => [cast(-3.0, 5.0, false, foot), cast(1.5, 1.5, true, light)],
            Self::Sunken { light } => [cast(2.0, 4.0, false, 153), cast(-1.5, 2.0, true, light)],
            Self::Groove => [cast(1.0, 2.0, false, 153), cast(-0.5, 0.5, true, 51)],
        }
    }

    fn outside(self) -> Option<Cast> {
        matches!(self, Self::Raised { .. }).then_some(DROP)
    }
}

/// How much weaker black shadows are on the light theme, whose page would turn them into smudges.
const LIGHT_THEME_SHADE: f32 = 0.3;

/// A surface: fill at its top and foot, rim and depth.
#[derive(Clone, Copy)]
pub struct Surface {
    pub fill: [Color32; 2],
    pub rim: Color32,
    pub depth: Depth,
    /// On the dark theme.
    pub dark: bool,
}

impl Surface {
    pub fn shape(&self, ctx: &egui::Context, rect: egui::Rect, radius: f32) -> egui::Shape {
        egui::Shape::Vec(vec![
            sliced(ctx, rect, radius, Layer::Body, self.dark, self.fill),
            relief(ctx, rect, radius, self.depth, self.dark),
            rim(ctx, rect, radius, self.rim),
        ])
    }
}

/// The edge line of a surface.
pub fn rim(ctx: &egui::Context, rect: egui::Rect, radius: f32, color: Color32) -> egui::Shape {
    sliced(ctx, rect, radius, Layer::Rim, true, [color; 2])
}

/// The light and shadow of a surface, laid over its fill (or a picture), and the shadow around it.
pub fn relief(ctx: &egui::Context, rect: egui::Rect, radius: f32, depth: Depth, dark: bool) -> egui::Shape {
    sliced(ctx, rect, radius, Layer::Relief(depth), dark, [Color32::WHITE; 2])
}

/// What a texture of a rounded shape holds: white to be colored, or light and shadow.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Layer {
    Body,
    Rim,
    Relief(Depth),
}

/// What a texture depends on, in pixels. A side of `None` is long enough to stretch its middle.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    size: [Option<u32>; 2],
    radius: u32,
    /// Bits of the display scale.
    scale: u32,
    layer: Layer,
    dark: bool,
}

type Textures = HashMap<Key, egui::TextureHandle>;
/// Textures kept; more than the sizes a page shows at once.
const MAX_TEXTURES: usize = 256;

/// `layer` of the rounded `rect`, in `colors` from its top to its foot. Its texture is made once and stretches in the middle.
/// Not egui's own rounded rects: where width and height of a circle differ by a rounding error, those have a line across.
fn sliced(ctx: &egui::Context, rect: egui::Rect, radius: f32, layer: Layer, dark: bool, colors: [Color32; 2]) -> egui::Shape {
    let scale = ctx.pixels_per_point();
    let px = |v: f32| (v * scale).round().max(0.0) as u32;
    let rect = egui::Rect::from_min_max((rect.min.to_vec2() * scale).round().to_pos2(), (rect.max.to_vec2() * scale).round().to_pos2());
    if !rect.is_positive() {
        return egui::Shape::Noop;
    }
    let radius = px(radius).min((rect.width().min(rect.height()) / 2.0) as u32);
    let (corner, margin) = (radius + px(REACH), px(REACH));
    let side = |length: f32| (length as u32 <= 2 * corner + 1).then_some(length as u32);
    let key = Key { size: [side(rect.width()), side(rect.height())], radius, scale: scale.to_bits(), layer, dark };
    let store = egui::Id::unique("surface textures");
    let known = ctx.data_mut(|d| d.get_temp_mut_or_default::<Textures>(store).get(&key).cloned());
    let texture = known.unwrap_or_else(|| {
        let size = key.size.map(|s| s.unwrap_or(2 * corner + 1) as usize);
        let image = match layer {
            Layer::Body => mask_image(size, radius as f32, margin as usize, None),
            // At least a pixel, and whole ones, to be crisp.
            Layer::Rim => mask_image(size, radius as f32, margin as usize, Some(scale.round().max(1.0))),
            Layer::Relief(depth) => relief_image(size, radius as f32, margin as usize, scale, depth, dark),
        };
        let texture = ctx.load_texture("surface", image, egui::TextureOptions::LINEAR);
        ctx.data_mut(|d| {
            let textures = d.get_temp_mut_or_default::<Textures>(store);
            if textures.len() >= MAX_TEXTURES {
                textures.clear();
            }
            textures.insert(key, texture.clone());
        });
        texture
    });
    // Pairs of a place on screen and one in the texture, along each axis.
    let stops = |from: f32, to: f32, fixed: bool, texels: usize| {
        let (margin, corner, texels) = (margin as f32, corner as f32, texels as f32);
        let ends = [(from - margin, 0.0), (to + margin, 1.0)];
        if fixed {
            ends.to_vec()
        } else {
            let middle = (margin + corner + 0.5) / texels;
            vec![ends[0], (from + corner + 0.5, middle), (to - corner - 0.5, middle), ends[1]]
        }
    };
    let xs = stops(rect.left(), rect.right(), key.size[0].is_some(), texture.resolution()[0]);
    let ys = stops(rect.top(), rect.bottom(), key.size[1].is_some(), texture.resolution()[1]);
    let mut mesh = egui::Mesh::with_texture(texture.id());
    for (y, v) in &ys {
        let color = colors[0].lerp_to_gamma(colors[1], ((y - rect.top()) / rect.height()).clamp(0.0, 1.0));
        for (x, u) in &xs {
            mesh.vertices.push(egui::epaint::Vertex { pos: pos2(x / scale, y / scale), uv: pos2(*u, *v), color });
        }
    }
    let row = xs.len() as u32;
    for y in 0..ys.len() as u32 - 1 {
        for x in 0..row - 1 {
            let i = y * row + x;
            mesh.add_triangle(i, i + 1, i + row);
            mesh.add_triangle(i + 1, i + row, i + row + 1);
        }
    }
    egui::Shape::mesh(mesh)
}

/// How far, in points, light and shadow reach from an edge.
const REACH: f32 = 8.0;

/// How much of the pixel at `x`, `y` a shape of `size` pixels covers, with `margin` around it. It is moved down by `dy` and cut back by `inset`.
fn cover(size: [usize; 2], radius: f32, margin: usize, [x, y]: [f32; 2], dy: f32, inset: f32) -> f32 {
    let half = vec2(size[0] as f32, size[1] as f32) / 2.0;
    let at = vec2(x + 0.5 - margin as f32, y + 0.5 - margin as f32 - dy) - half;
    let out = at.abs() - half + egui::Vec2::splat(radius);
    let distance = out.max(egui::Vec2::ZERO).length() + out.x.max(out.y).min(0.0) - radius + inset;
    (0.5 - distance).clamp(0.0, 1.0)
}

/// The shape of `size` pixels in white with `margin` around it, or only its edge, `line` pixels wide.
fn mask_image(size: [usize; 2], radius: f32, margin: usize, line: Option<f32>) -> egui::ColorImage {
    let [w, h] = size.map(|s| s + 2 * margin);
    let pixels = (0..w * h).map(|i| {
        let at = [(i % w) as f32, (i / w) as f32];
        let inner = line.map_or(0.0, |line| cover(size, radius, margin, at, 0.0, line));
        Color32::from_white_alpha(((cover(size, radius, margin, at, 0.0, 0.0) - inner) * 255.0).round() as u8)
    }).collect();
    egui::ColorImage::new([w, h], pixels)
}

/// The relief of a shape of `size` pixels with `margin` around it.
fn relief_image(size: [usize; 2], radius: f32, margin: usize, scale: f32, depth: Depth, dark: bool) -> egui::ColorImage {
    let [w, h] = size.map(|s| s + 2 * margin);
    let cover = |x: f32, y: f32, dy: f32| cover(size, radius, margin, [x, y], dy, 0.0);
    let blurred = |cast: &Cast| {
        let (dy, sigma) = (cast.dy * scale, cast.blur * scale / 2.0);
        let reach = (sigma * 3.0).ceil() as i32;
        let mut kernel: Vec<f32> = (-reach..=reach).map(|i| (-0.5 * (i as f32 / sigma).powi(2)).exp()).collect();
        let sum: f32 = kernel.iter().sum();
        kernel.iter_mut().for_each(|k| *k /= sum);
        // Rows with room above and below for the second pass.
        let rows: Vec<Vec<f32>> = (-reach..h as i32 + reach).map(|y| {
            let line: Vec<f32> = (-reach..w as i32 + reach).map(|x| cover(x as f32, y as f32, dy)).collect();
            line.windows(kernel.len()).map(|part| part.iter().zip(&kernel).map(|(a, b)| a * b).sum()).collect()
        }).collect();
        (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| kernel.iter().enumerate().map(|(i, k)| rows[y + i][x] * k).sum()).collect::<Vec<f32>>()
    };
    let strength = |cast: &Cast| cast.alpha * if dark || cast.white { 1.0 } else { LIGHT_THEME_SHADE };
    let outside = depth.outside().map(|c| (strength(&c), blurred(&c)));
    let inside = depth.inside().map(|c| (c.white, strength(&c), blurred(&c)));
    let pixels = (0..w * h).map(|i| {
        let shape = cover((i % w) as f32, (i / w) as f32, 0.0);
        // Premultiplied gray and alpha.
        let (mut gray, mut alpha) = (0.0, outside.as_ref().map_or(0.0, |(a, cast)| a * cast[i] * (1.0 - shape)));
        for (white, a, cast) in &inside {
            let a = a * (1.0 - cast[i]) * shape;
            gray = gray * (1.0 - a) + if *white { a } else { 0.0 };
            alpha = alpha * (1.0 - a) + a;
        }
        let byte = |v: f32| (v * 255.0).round() as u8;
        Color32::from_rgba_premultiplied(byte(gray), byte(gray), byte(gray), byte(alpha))
    }).collect();
    egui::ColorImage::new([w, h], pixels)
}

/// A panel over the page: blurs what is behind it, and throws a wide shadow. `opacity`: of the whole panel, while it fades.
pub fn floating(ctx: &egui::Context, rect: egui::Rect, radius: f32, dark: bool, opacity: f32) -> egui::Shape {
    let (fill, rim) = if dark { (surface(230), Color32::from_white_alpha(30)) } else { (Color32::from_white_alpha(230), Color32::from_black_alpha(26)) };
    let shadow = egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(if dark { 150 } else { 45 }) };
    let [grab, show] = backdrop::blurred(ctx, rect, radius, opacity);
    let sheet = Surface { fill: [fill; 2], rim, depth: Depth::Sunken { light: 38 }, dark };
    egui::Shape::Vec(vec![grab, shadow.as_shape(rect, radius.round() as u8).into(), show, sheet.shape(ctx, rect, radius)])
}

/// Runs `add` on a [`floating`] panel, `margin` in from its edges.
pub fn panel<R>(ui: &mut egui::Ui, radius: f32, margin: impl Into<egui::Margin>, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    let slot = ui.painter().add(egui::Shape::Noop);
    let r = egui::Frame::NONE.inner_margin(margin).show(ui, add);
    ui.painter().set(slot, floating(ui.ctx(), r.response.rect, radius, ui.visuals().dark_mode, ui.opacity()));
    r
}

/// A [`panel`] that is dark on both themes, for what lies over a video.
pub fn dark_panel<R>(ui: &mut egui::Ui, radius: f32, margin: impl Into<egui::Margin>, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::InnerResponse<R> {
    ui.style_mut().visuals = ui.ctx().style_of(egui::Theme::Dark).visuals.clone();
    panel(ui, radius, margin, add)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(image: &egui::ColorImage, x: usize, y: usize) -> [u8; 4] {
        image.pixels()[y * image.width() + x].to_array()
    }

    #[test]
    fn a_raised_surface_is_lit_above_and_shaded_below() {
        let image = relief_image([60, 32], 16.0, 8, 1.0, Depth::raised(140), true);
        let (top, foot, under) = (pixel(&image, 38, 8), pixel(&image, 38, 38), pixel(&image, 38, 40));
        assert!(top[0] > 100, "{top:?}");
        assert!(foot[0] < 20 && foot[3] > 40, "{foot:?}");
        assert!(under[0] == 0 && under[3] > 100, "its shadow falls on the page: {under:?}");
    }

    #[test]
    fn a_sunken_surface_is_shaded_above_and_throws_no_shadow() {
        let image = relief_image([60, 32], 16.0, 8, 1.0, Depth::Sunken { light: 51 }, true);
        assert!(pixel(&image, 38, 8)[0] < 10 && pixel(&image, 38, 8)[3] > 90);
        assert!(pixel(&image, 38, 39)[0] > 20);
        assert_eq!((pixel(&image, 38, 3), pixel(&image, 38, 44)), ([0; 4], [0; 4]));
    }

    #[test]
    fn a_circle_is_solid_inside_and_clear_outside() {
        let image = mask_image([69, 69], 34.0, 12, None);
        for (x, y) in (0..93).flat_map(|y| (0..93).map(move |x| (x, y))) {
            let away = vec2(x as f32 - 46.0, y as f32 - 46.0).length();
            let alpha = pixel(&image, x, y)[3];
            assert!(if away < 33.0 { alpha == 255 } else { away < 36.0 || alpha == 0 }, "{alpha} at {x}, {y}");
        }
        let edge = mask_image([69, 69], 34.0, 12, Some(2.0));
        assert_eq!([12, 13, 14, 46].map(|x| pixel(&edge, x, 46)[3]), [255, 255, 0, 0]);
    }

    #[test]
    fn surfaces_of_one_kind_share_a_texture_whatever_their_width() {
        let ctx = egui::Context::default();
        let mut used = vec![];
        ctx.run_ui(Default::default(), |ui| {
            used = [100.0, 170.0, 333.3].map(|w| {
                let rect = egui::Rect::from_min_size(pos2(10.0, 10.0), vec2(w, 32.0));
                let egui::Shape::Mesh(mesh) = relief(ui.ctx(), rect, 16.0, Depth::raised(64), true) else { panic!("a mesh") };
                assert!((mesh.calc_bounds().width() - w - 2.0 * REACH).abs() <= 1.0);
                mesh.texture_id
            }).to_vec();
        }).drop_without_applying_deltas();
        assert!(used.iter().all(|t| *t == used[0]), "{used:?}");
    }
}
