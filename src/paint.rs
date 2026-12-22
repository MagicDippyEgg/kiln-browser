use crate::image::{DecodedImage, ImageMap};
use crate::layout::{ControlKind, LayoutBox, Rect};
use crate::model::{
    BackgroundLength, BackgroundSize, BorderStyle, ComputedStyle, CornerRadius, Display, FontFamily, FontStyle, Frame, GradientStop,
    LinearGradient, ObjectFit, ObjectPosition, ObjectPositionValue, Overflow, RadiusValue,
    TextDecoration,
};
use std::sync::{Arc, OnceLock};

const MAX_COORD: f32 = 16_777_216.0;

const EMBEDDED_DEFAULT_FONT: &[u8] = include_bytes!("../assets/fonts/DejaVuSans.ttf");
const EMBEDDED_BOLD_FONT: &[u8] = include_bytes!("../assets/fonts/DejaVuSans-Bold.ttf");
const EMBEDDED_SERIF_FONT: &[u8] = include_bytes!("../assets/fonts/NotoSerif-Regular.ttf");
const EMBEDDED_MONOSPACE_FONT: &[u8] = include_bytes!("../assets/fonts/NotoSansMono-Regular.ttf");
const EMBEDDED_CJK_FONT: &[u8] = include_bytes!("../assets/fonts/NotoSansCJK-Subset.ttf");

#[derive(Clone)]
pub struct FontBook {
    sans: Arc<fontdue::Font>,
    sans_bold: Arc<fontdue::Font>,
    serif: Arc<fontdue::Font>,
    monospace: Arc<fontdue::Font>,
    cjk: Arc<fontdue::Font>,
}

impl FontBook {
    fn load() -> Result<Self, String> {
        let sans = load_sans_font()?;
        let serif = load_bundled_font(EMBEDDED_SERIF_FONT, "Noto Serif")?;
        let monospace = load_bundled_font(EMBEDDED_MONOSPACE_FONT, "Noto Sans Mono")?;
        let cjk = load_bundled_font(EMBEDDED_CJK_FONT, "Noto Sans CJK fallback")?;
        let sans = Arc::new(sans);
        let sans_bold = load_bundled_font(EMBEDDED_BOLD_FONT, "DejaVu Sans Bold")
            .map(Arc::new)
            .unwrap_or_else(|_| Arc::clone(&sans));
        Ok(Self {
            sans_bold,
            sans,
            serif: Arc::new(serif),
            monospace: Arc::new(monospace),
            cjk: Arc::new(cjk),
        })
    }

    fn font_for(&self, family: FontFamily, character: char) -> &fontdue::Font {
        let preferred = match family {
            FontFamily::SansSerif => &self.sans,
            FontFamily::Serif => &self.serif,
            FontFamily::Monospace => &self.monospace,
        };
        if preferred.has_glyph(character) {
            preferred
        } else if self.cjk.has_glyph(character) {
            &self.cjk
        } else if self.sans.has_glyph(character) {
            &self.sans
        } else if self.serif.has_glyph(character) {
            &self.serif
        } else {
            preferred
        }
    }

    pub(crate) fn advance(&self, character: char, size: f32, family: FontFamily) -> f32 {
        self.font_for(family, character)
            .metrics(character, size)
            .advance_width
    }

    /// Whether `family` has a real bold face (so no synthetic emboldening is needed).
    pub(crate) fn has_bold_face(&self, family: FontFamily) -> bool {
        family == FontFamily::SansSerif && !Arc::ptr_eq(&self.sans, &self.sans_bold)
    }

    /// The face used for `character`, preferring the bold face when `bold` is set.
    pub(crate) fn font_for_weight(&self, family: FontFamily, character: char, bold: bool) -> &fontdue::Font {
        if bold && self.has_bold_face(family) && self.sans_bold.has_glyph(character) {
            &self.sans_bold
        } else {
            self.font_for(family, character)
        }
    }

    pub(crate) fn advance_weighted(&self, character: char, size: f32, family: FontFamily, bold: bool) -> f32 {
        self.font_for_weight(family, character, bold)
            .metrics(character, size)
            .advance_width
    }
}

fn load_bundled_font(bytes: &[u8], label: &str) -> Result<fontdue::Font, String> {
    fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default())
        .map_err(|error| format!("could not load bundled {label}: {error}"))
}

fn load_sans_font() -> Result<fontdue::Font, String> {
    let mut tried = Vec::new();
    match fontdue::Font::from_bytes(EMBEDDED_DEFAULT_FONT, fontdue::FontSettings::default()) {
        Ok(font) => return Ok(font),
        Err(err) => tried.push(format!("embedded DejaVu Sans: {err}")),
    }

    const PATHS: &[&str] = &[
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/liberation2/LiberationSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/opentype/noto/NotoSans-Regular.ttf",
    ];
    for path in PATHS {
        match std::fs::read(path) {
            Ok(bytes) => match fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()) {
                Ok(font) => return Ok(font),
                Err(err) => tried.push(format!("{path}: {err}")),
            },
            Err(err) => tried.push(format!("{path}: {err}")),
        }
    }
    Err(format!("could not load a sans font ({})", tried.join("; ")))
}

/// Load Kiln's bundled font book; the larger font assets are shared across callers.
pub fn load_default_font() -> Result<FontBook, String> {
    static FONT_BOOK: OnceLock<Result<FontBook, String>> = OnceLock::new();
    FONT_BOOK.get_or_init(FontBook::load).clone()
}

#[derive(Clone, Copy)]
struct Clip {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl Clip {
    fn frame(frame: &Frame) -> Self {
        Self {
            left: 0,
            top: 0,
            right: frame.width.min(i32::MAX as usize) as i32,
            bottom: frame.height.min(i32::MAX as usize) as i32,
        }
    }
    fn intersect(self, other: Clip) -> Self {
        Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        }
    }
    fn valid(self) -> bool {
        self.left < self.right && self.top < self.bottom
    }
}

fn finite(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(-MAX_COORD, MAX_COORD)
    } else {
        0.0
    }
}
fn px(v: f32) -> i32 {
    finite(v).round().clamp(i32::MIN as f32, i32::MAX as f32) as i32
}
fn positive(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 {
        v.min(MAX_COORD)
    } else {
        0.0
    }
}
fn color(c: u32) -> u32 {
    c & 0x00ff_ffff
}

fn css_color_alpha(c: u32) -> u8 {
    ((c >> 24) as u8).checked_sub(1).unwrap_or(255)
}

fn rect_clip(r: Rect) -> Clip {
    let x = px(r.x);
    let y = px(r.y);
    let w = px(positive(r.width));
    let h = px(positive(r.height));
    Clip {
        left: x,
        top: y,
        right: x.saturating_add(w),
        bottom: y.saturating_add(h),
    }
}

fn blend(dst: u32, src: u32, alpha: u8) -> u32 {
    let alpha = (alpha as u32 * css_color_alpha(src) as u32 + 127) / 255;
    if alpha == 255 {
        return color(src);
    }
    if alpha == 0 {
        return color(dst);
    }
    let a = alpha;
    let inv = 255 - a;
    let src = color(src);
    let r = (((src >> 16) & 255) * a + ((dst >> 16) & 255) * inv + 127) / 255;
    let g = (((src >> 8) & 255) * a + ((dst >> 8) & 255) * inv + 127) / 255;
    let b = ((src & 255) * a + (dst & 255) * inv + 127) / 255;
    (r << 16) | (g << 8) | b
}

fn fill(frame: &mut Frame, clip: Clip, c: u32) {
    let clip = clip.intersect(Clip::frame(frame));
    if !clip.valid() {
        return;
    }
    for y in clip.top..clip.bottom {
        let row = y as usize * frame.width;
        for x in clip.left..clip.right {
            let i = row + x as usize;
            if i < frame.pixels.len() {
                frame.pixels[i] = blend(frame.pixels[i], c, 255);
            }
        }
    }
}

fn draw_decoration_line(frame: &mut Frame, clip: Clip, x: f32, y: f32, width: f32, c: u32) {
    let width = positive(width);
    if width <= 0.0 {
        return;
    }
    let left = px(x);
    let right = px(finite(x + width));
    let top = px(y);
    let underline = Clip {
        left,
        top,
        right,
        bottom: top.saturating_add(1),
    };
    fill(frame, clip.intersect(underline), c);
}

fn draw_underline(frame: &mut Frame, clip: Clip, x: f32, y: f32, width: f32, size: f32, c: u32) {
    draw_decoration_line(frame, clip, x, finite(y + size + 1.0), width, c);
}

type CornerRadii = [[f32; 2]; 4];

fn normalize_corner_radii(rect: Rect, mut radii: CornerRadii) -> CornerRadii {
    let width = positive(rect.width);
    let height = positive(rect.height);
    for radius in &mut radii {
        for axis in radius {
            *axis = positive(*axis);
        }
    }
    let ratio = |available: f32, requested: f32| {
        if requested > 0.0 {
            (available / requested).clamp(0.0, 1.0)
        } else {
            1.0
        }
    };
    let scale = 1.0_f32
        .min(ratio(width, radii[0][0] + radii[1][0]))
        .min(ratio(width, radii[3][0] + radii[2][0]))
        .min(ratio(height, radii[0][1] + radii[3][1]))
        .min(ratio(height, radii[1][1] + radii[2][1]));
    for radius in &mut radii {
        radius[0] *= scale;
        radius[1] *= scale;
    }
    radii
}

fn resolve_corner_radii(rect: Rect, radii: [CornerRadius; 4]) -> CornerRadii {
    let width = positive(rect.width);
    let height = positive(rect.height);
    let resolve = |value, basis| match value {
        RadiusValue::Length(length) => positive(length),
        RadiusValue::Percent(fraction) => positive(finite(fraction * basis)),
    };
    normalize_corner_radii(
        rect,
        radii.map(|radius| {
            [
                resolve(radius.horizontal, width),
                resolve(radius.vertical, height),
            ]
        }),
    )
}

fn point_in_rounded_rect(x: f32, y: f32, rect: Rect, radii: CornerRadii) -> bool {
    let left = finite(rect.x);
    let top = finite(rect.y);
    let right = left + positive(rect.width);
    let bottom = top + positive(rect.height);
    if x < left || x >= right || y < top || y >= bottom {
        return false;
    }
    let in_ellipse = |cx: f32, cy: f32, rx: f32, ry: f32| {
        if rx <= 0.0 || ry <= 0.0 {
            return true;
        }
        let dx = (x - cx) / rx;
        let dy = (y - cy) / ry;
        dx * dx + dy * dy <= 1.0
    };
    let top_left = radii[0];
    if top_left[0] > 0.0
        && top_left[1] > 0.0
        && x < left + top_left[0]
        && y < top + top_left[1]
        && !in_ellipse(
            left + top_left[0],
            top + top_left[1],
            top_left[0],
            top_left[1],
        )
    {
        return false;
    }
    let top_right = radii[1];
    if top_right[0] > 0.0
        && top_right[1] > 0.0
        && x >= right - top_right[0]
        && y < top + top_right[1]
        && !in_ellipse(
            right - top_right[0],
            top + top_right[1],
            top_right[0],
            top_right[1],
        )
    {
        return false;
    }
    let bottom_right = radii[2];
    if bottom_right[0] > 0.0
        && bottom_right[1] > 0.0
        && x >= right - bottom_right[0]
        && y >= bottom - bottom_right[1]
        && !in_ellipse(
            right - bottom_right[0],
            bottom - bottom_right[1],
            bottom_right[0],
            bottom_right[1],
        )
    {
        return false;
    }
    let bottom_left = radii[3];
    if bottom_left[0] > 0.0
        && bottom_left[1] > 0.0
        && x < left + bottom_left[0]
        && y >= bottom - bottom_left[1]
        && !in_ellipse(
            left + bottom_left[0],
            bottom - bottom_left[1],
            bottom_left[0],
            bottom_left[1],
        )
    {
        return false;
    }
    true
}

pub(crate) fn rounded_border_box_contains(
    rect: Rect,
    radii: [CornerRadius; 4],
    x: f32,
    y: f32,
) -> bool {
    let rect = Rect {
        x: finite(rect.x),
        y: finite(rect.y),
        width: positive(rect.width),
        height: positive(rect.height),
    };
    if rect.width <= 0.0
        || rect.height <= 0.0
        || !x.is_finite()
        || !y.is_finite()
        || x < rect.x
        || y < rect.y
        || x > rect.x + rect.width
        || y > rect.y + rect.height
    {
        return false;
    }
    let radii = resolve_corner_radii(rect, radii);
    if radii.iter().flatten().all(|radius| *radius <= 0.0) {
        return true;
    }
    point_in_rounded_rect(x, y, rect, radii)
}

fn fill_rounded(frame: &mut Frame, clip: Clip, rect: Rect, radii: CornerRadii, c: u32) {
    let radii = normalize_corner_radii(rect, radii);
    if radii.iter().flatten().all(|radius| *radius <= 0.0) {
        fill(frame, clip.intersect(rect_clip(rect)), c);
        return;
    }
    let area = rect_clip(rect)
        .intersect(clip)
        .intersect(Clip::frame(frame));
    if !area.valid() {
        return;
    }
    for y in area.top..area.bottom {
        let row = y as usize * frame.width;
        for x in area.left..area.right {
            if point_in_rounded_rect(x as f32 + 0.5, y as f32 + 0.5, rect, radii) {
                let index = row + x as usize;
                if index < frame.pixels.len() {
                    frame.pixels[index] = blend(frame.pixels[index], c, 255);
                }
            }
        }
    }
}

fn fill_rounded_gradient(
    frame: &mut Frame,
    clip: Clip,
    rect: Rect,
    radii: CornerRadii,
    gradient: &LinearGradient,
) {
    if rect.width <= 0.0 || rect.height <= 0.0 || !gradient.angle.is_finite() {
        return;
    }
    let area = rect_clip(rect)
        .intersect(clip)
        .intersect(Clip::frame(frame));
    if !area.valid() {
        return;
    }
    let stops = resolve_gradient_stops(&gradient.stops);
    if stops.len() < 2 {
        return;
    }
    let direction_x = gradient.angle.sin();
    let direction_y = -gradient.angle.cos();
    let gradient_length = (rect.width * direction_x).abs() + (rect.height * direction_y).abs();
    if !gradient_length.is_finite() || gradient_length <= 0.0 {
        return;
    }
    let center_x = rect.x + rect.width * 0.5;
    let center_y = rect.y + rect.height * 0.5;
    let radii = normalize_corner_radii(rect, radii);
    for y in area.top..area.bottom {
        let row = y as usize * frame.width;
        for x in area.left..area.right {
            if !point_in_rounded_rect(x as f32 + 0.5, y as f32 + 0.5, rect, radii) {
                continue;
            }
            let offset_x = x as f32 + 0.5 - center_x;
            let offset_y = y as f32 + 0.5 - center_y;
            let position =
                (offset_x * direction_x + offset_y * direction_y) / gradient_length + 0.5;
            let color = gradient_color_at(&stops, position);
            let index = row + x as usize;
            if index < frame.pixels.len() {
                frame.pixels[index] = blend(frame.pixels[index], color, 255);
            }
        }
    }
}

fn resolve_gradient_stops(stops: &[GradientStop]) -> Vec<(f32, u32)> {
    if stops.len() < 2 {
        return Vec::new();
    }
    let mut positions = stops.iter().map(|stop| stop.position).collect::<Vec<_>>();
    if positions[0].is_none() {
        positions[0] = Some(0.0);
    }
    if positions[positions.len() - 1].is_none() {
        let last = positions.len() - 1;
        positions[last] = Some(1.0);
    }
    let mut start = 0;
    while start + 1 < positions.len() {
        let Some(start_position) = positions[start] else {
            return Vec::new();
        };
        let mut end = start + 1;
        while end < positions.len() && positions[end].is_none() {
            end += 1;
        }
        if end >= positions.len() {
            return Vec::new();
        }
        let Some(end_position) = positions[end] else {
            return Vec::new();
        };
        let distance = (end - start) as f32;
        for index in start + 1..end {
            positions[index] = Some(
                start_position
                    + (end_position - start_position) * ((index - start) as f32 / distance),
            );
        }
        start = end;
    }
    let mut previous = f32::NEG_INFINITY;
    positions
        .into_iter()
        .zip(stops)
        .map(|(position, stop)| {
            let position = position?.max(previous);
            previous = position;
            Some((position, stop.color))
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

fn gradient_color_at(stops: &[(f32, u32)], position: f32) -> u32 {
    if position < stops[0].0 {
        return stops[0].1;
    }
    for pair in stops.windows(2) {
        let (start, start_color) = pair[0];
        let (end, end_color) = pair[1];
        if position < end {
            let fraction = if end > start {
                (position - start) / (end - start)
            } else {
                1.0
            };
            return interpolate_gradient_color(start_color, end_color, fraction);
        }
    }
    stops.last().map_or(0, |stop| stop.1)
}

fn interpolate_gradient_color(start: u32, end: u32, fraction: f32) -> u32 {
    let fraction = fraction.clamp(0.0, 1.0);
    let start_alpha = css_color_alpha(start) as f32 / 255.0;
    let end_alpha = css_color_alpha(end) as f32 / 255.0;
    let alpha = start_alpha + (end_alpha - start_alpha) * fraction;
    let channel = |shift: u32| {
        let start_channel = ((color(start) >> shift) & 255u32) as f32;
        let end_channel = ((color(end) >> shift) & 255u32) as f32;
        let premultiplied = start_channel * start_alpha
            + (end_channel * end_alpha - start_channel * start_alpha) * fraction;
        if alpha > 0.0 {
            (premultiplied / alpha).round().clamp(0.0, 255.0) as u32
        } else {
            0
        }
    };
    let alpha = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
    let encoded_alpha = if alpha == 255 { 0 } else { alpha as u32 + 1 };
    (encoded_alpha << 24) | (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

fn paint_checkbox_mark(frame: &mut Frame, r: Rect, checked: bool, c: u32, clip: Clip) {
    if !checked {
        return;
    }
    let x = px(r.x);
    let y = px(r.y);
    let w = px(positive(r.width)).max(1);
    let h = px(positive(r.height)).max(1);
    let stroke = (w.min(h) / 8).max(1);
    // A fixed pixel staircase keeps the mark identical across platforms/fonts.
    for i in 0..4 {
        let xx = x + w / 3 - stroke + i;
        let yy = y + (h * 2) / 3 - i;
        fill(
            frame,
            clip.intersect(rect_clip(Rect {
                x: xx as f32,
                y: yy as f32,
                width: stroke as f32,
                height: stroke as f32,
            })),
            c,
        );
    }
    for i in 0..7 {
        let xx = x + w / 3 + i;
        let yy = y + (h * 2) / 3 - 3 + i;
        fill(
            frame,
            clip.intersect(rect_clip(Rect {
                x: xx as f32,
                y: yy as f32,
                width: stroke as f32,
                height: stroke as f32,
            })),
            c,
        );
    }
}

fn paint_radio_mark(frame: &mut Frame, r: Rect, checked: bool, c: u32, clip: Clip) {
    if !checked {
        return;
    }
    let clip = clip.intersect(Clip::frame(frame));
    if !clip.valid() {
        return;
    }
    let x = px(r.x) as i64;
    let y = px(r.y) as i64;
    let w = px(positive(r.width)).max(1) as i64;
    let h = px(positive(r.height)).max(1) as i64;
    let radius = (w.min(h) / 4).max(1);
    let cx = x + w / 2;
    let cy = y + h / 2;
    let left = (cx - radius).max(clip.left as i64);
    let right = (cx + radius).min(clip.right as i64 - 1);
    let top = (cy - radius).max(clip.top as i64);
    let bottom = (cy + radius).min(clip.bottom as i64 - 1);
    if left > right || top > bottom {
        return;
    }
    let radius_squared = radius * radius;
    for yy in top..=bottom {
        for xx in left..=right {
            let dx = xx - cx;
            let dy = yy - cy;
            if dx * dx + dy * dy <= radius_squared {
                fill(
                    frame,
                    clip.intersect(rect_clip(Rect {
                        x: xx as f32,
                        y: yy as f32,
                        width: 1.0,
                        height: 1.0,
                    })),
                    c,
                );
            }
        }
    }
}

fn paint_radio_outline(
    frame: &mut Frame,
    r: Rect,
    colors: [u32; 4],
    clip: Clip,
    widths: [f32; 4],
    styles: [BorderStyle; 4],
) {
    let clip = clip.intersect(Clip::frame(frame));
    if !clip.valid() {
        return;
    }
    let x = px(r.x) as i64;
    let y = px(r.y) as i64;
    let w = px(positive(r.width)).max(1) as i64;
    let h = px(positive(r.height)).max(1) as i64;
    let radius = (w.min(h) / 2 - 1).max(1);
    let inner = (radius - 1).max(0);
    let cx = x + w / 2;
    let cy = y + h / 2;
    let outer_squared = radius * radius;
    let inner_squared = inner * inner;
    let left = (cx - radius).max(clip.left as i64);
    let right = (cx + radius).min(clip.right as i64 - 1);
    let top = (cy - radius).max(clip.top as i64);
    let bottom = (cy + radius).min(clip.bottom as i64 - 1);
    if left > right || top > bottom {
        return;
    }
    for yy in top..=bottom {
        for xx in left..=right {
            let dx = xx - cx;
            let dy = yy - cy;
            let distance = dx * dx + dy * dy;
            if distance <= outer_squared && distance >= inner_squared {
                let side = if dx.abs() > dy.abs() {
                    if dx > 0 {
                        1
                    } else {
                        3
                    }
                } else if dy > 0 {
                    2
                } else {
                    0
                };
                let angle = (dy as f32)
                    .atan2(dx as f32)
                    .rem_euclid(std::f32::consts::TAU);
                let along = angle * radius as f32;
                let across = radius as f32 - (distance as f32).sqrt();
                if !border_pattern_contains(styles[side], along, across, widths[side]) {
                    continue;
                }
                fill(
                    frame,
                    clip.intersect(rect_clip(Rect {
                        x: xx as f32,
                        y: yy as f32,
                        width: 1.0,
                        height: 1.0,
                    })),
                    colors[side],
                );
            }
        }
    }
}

fn border_pattern_contains(style: BorderStyle, along: f32, across: f32, width: f32) -> bool {
    let width = positive(width);
    if width <= 0.0 {
        return false;
    }
    let thickness = width.max(1.0);
    match style {
        BorderStyle::None => false,
        BorderStyle::Solid => true,
        BorderStyle::Dashed => {
            let period = thickness * 4.0;
            along.rem_euclid(period) < thickness * 3.0
        }
        BorderStyle::Dotted => {
            let radius = thickness * 0.5;
            let period = thickness * 2.0;
            let offset = (along - radius).rem_euclid(period);
            let tangent_distance = offset.min(period - offset);
            let normal_distance = across - radius;
            tangent_distance * tangent_distance + normal_distance * normal_distance
                <= radius * radius
        }
    }
}

fn paint_border(
    frame: &mut Frame,
    rect: Rect,
    widths: [f32; 4],
    styles: [BorderStyle; 4],
    colors: [u32; 4],
    clip: Clip,
) {
    paint_border_with_radius(frame, rect, widths, styles, colors, clip, [[0.0; 2]; 4]);
}

fn paint_border_with_radius(
    frame: &mut Frame,
    rect: Rect,
    widths: [f32; 4],
    styles: [BorderStyle; 4],
    colors: [u32; 4],
    clip: Clip,
    radii: CornerRadii,
) {
    let x = finite(rect.x);
    let y = finite(rect.y);
    let width = positive(rect.width);
    let height = positive(rect.height);
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let top = positive(widths[0]).min(height);
    let right = positive(widths[1]).min(width);
    let bottom = positive(widths[2]).min(height);
    let left = positive(widths[3]).min(width);
    if top <= 0.0 && right <= 0.0 && bottom <= 0.0 && left <= 0.0 {
        return;
    }
    let outer = Rect {
        x,
        y,
        width,
        height,
    };
    let outer_radii = normalize_corner_radii(outer, radii);
    let inner = Rect {
        x: x + left,
        y: y + top,
        width: (width - left - right).max(0.0),
        height: (height - top - bottom).max(0.0),
    };
    let inner_radii = normalize_corner_radii(
        inner,
        [
            [
                (outer_radii[0][0] - left).max(0.0),
                (outer_radii[0][1] - top).max(0.0),
            ],
            [
                (outer_radii[1][0] - right).max(0.0),
                (outer_radii[1][1] - top).max(0.0),
            ],
            [
                (outer_radii[2][0] - right).max(0.0),
                (outer_radii[2][1] - bottom).max(0.0),
            ],
            [
                (outer_radii[3][0] - left).max(0.0),
                (outer_radii[3][1] - bottom).max(0.0),
            ],
        ],
    );
    let area = rect_clip(outer)
        .intersect(clip)
        .intersect(Clip::frame(frame));
    if !area.valid() {
        return;
    }
    for py in area.top..area.bottom {
        let row = py as usize * frame.width;
        for px in area.left..area.right {
            let center_x = px as f32 + 0.5;
            let center_y = py as f32 + 0.5;
            if point_in_rounded_rect(center_x, center_y, outer, outer_radii)
                && !point_in_rounded_rect(center_x, center_y, inner, inner_radii)
            {
                let side = if center_y < y + top {
                    0
                } else if center_x >= x + width - right {
                    1
                } else if center_y >= y + height - bottom {
                    2
                } else {
                    3
                };
                let (along, across) = match side {
                    0 => (center_x - x, center_y - y),
                    1 => (center_y - y, x + width - center_x),
                    2 => (center_x - x, y + height - center_y),
                    _ => (center_y - y, center_x - x),
                };
                if !border_pattern_contains(styles[side], along, across, widths[side]) {
                    continue;
                }
                let index = row + px as usize;
                if index < frame.pixels.len() {
                    frame.pixels[index] = blend(frame.pixels[index], colors[side], 255);
                }
            }
        }
    }
}

fn visible_border_widths(style: &ComputedStyle) -> [f32; 4] {
    let mut widths = style.border_width;
    for (width, line_style) in widths.iter_mut().zip(style.border_style) {
        if line_style == BorderStyle::None {
            *width = 0.0;
        }
    }
    widths
}

fn paint_box(
    node: &LayoutBox,
    frame: &mut Frame,
    scroll_y: f32,
    font: &FontBook,
    images: &ImageMap,
    clip: Clip,
    context: bool,
) {
    if node.style.display == Display::None || !clip.valid() {
        return;
    }
    let opacity = if node.style.opacity.is_finite() {
        node.style.opacity.clamp(0.0, 1.0)
    } else {
        1.0
    };
    if opacity >= 1.0 {
        paint_box_uncomposited(node, frame, scroll_y, font, images, clip, context);
        return;
    }
    if opacity <= 0.0 {
        return;
    }

    // Render against the existing backdrop, then interpolate once so overlapping
    // descendants receive group opacity rather than being faded independently.
    let mut offscreen = Frame {
        width: frame.width,
        height: frame.height,
        pixels: frame.pixels.clone(),
    };
    paint_box_uncomposited(node, &mut offscreen, scroll_y, font, images, clip, context);
    let alpha = (opacity * 255.0).round() as u8;
    for (destination, rendered) in frame.pixels.iter_mut().zip(offscreen.pixels.iter()) {
        if *destination != *rendered {
            *destination = blend(*destination, *rendered, alpha);
        }
    }
}

fn paint_box_uncomposited(
    node: &LayoutBox,
    frame: &mut Frame,
    scroll_y: f32,
    font: &FontBook,
    images: &ImageMap,
    clip: Clip,
    context: bool,
) {
    if node.style.display == Display::None || node.style.clipped_away {
        return;
    }
    if !clip.valid() {
        return;
    }
    let r = Rect {
        x: finite(node.rect.x),
        y: finite(node.rect.y) - finite(scroll_y),
        width: positive(node.rect.width),
        height: positive(node.rect.height),
    };
    let radii = resolve_corner_radii(r, node.style.border_radius);
    let own = rect_clip(r);
    let visible = clip.intersect(own);
    let child_clip = clip_for_children(node, visible, clip);
    if !child_clip.valid() {
        return;
    }
    if node.style.visibility != crate::model::Visibility::Visible || !visible.valid() {
        paint_children(node, frame, scroll_y, font, images, child_clip, context);
        return;
    }
    if node.style.mask_image.is_some() {
        // A masked element (typically an icon) shows its background color
        // through the mask's alpha. If the mask is unavailable, paint nothing
        // rather than a solid block.
        if let (Some(Some(mask)), Some(bg)) = (
            images.get(&crate::image::mask_key(node.node)),
            node.style.background,
        ) {
            paint_image_layer(
                frame,
                mask,
                r,
                &node.style,
                LayerGeometry {
                    size: node.style.mask_size,
                    position: node.style.mask_position,
                    repeat: node.style.mask_repeat,
                },
                visible,
                radii,
                Some(bg),
            );
        }
    } else {
        if let Some(bg) = node.style.background {
            fill_rounded(frame, visible, r, radii, bg);
        }
        if node.control.is_none() {
            if let Some(gradient) = &node.style.background_gradient {
                fill_rounded_gradient(frame, visible, r, radii, gradient);
            }
        }
        if node.style.background_image.is_some() {
            if let Some(Some(image)) = images.get(&crate::image::background_key(node.node)) {
                paint_image_layer(
                    frame,
                    image,
                    r,
                    &node.style,
                    LayerGeometry {
                        size: node.style.background_size,
                        position: node.style.background_position,
                        repeat: node.style.background_repeat,
                    },
                    visible,
                    radii,
                    None,
                );
            }
        }
    }
    if let Some(control) = &node.control {
        let disabled = match control {
            ControlKind::TextInput { disabled }
            | ControlKind::Textarea { disabled }
            | ControlKind::Select { disabled }
            | ControlKind::Button { disabled }
            | ControlKind::Checkbox { disabled, .. }
            | ControlKind::Radio { disabled, .. } => *disabled,
        };
        let default_background = match control {
            ControlKind::TextInput { .. }
            | ControlKind::Textarea { .. }
            | ControlKind::Select { .. }
            | ControlKind::Checkbox { .. }
            | ControlKind::Radio { .. } => 0x00ff_ffff,
            ControlKind::Button { .. } => 0x00f0_f0f0,
        };
        let default_border = if disabled { 0x0099_9999 } else { 0x0066_6666 };
        if node.style.background.is_none() {
            fill_rounded(
                frame,
                visible,
                r,
                radii,
                if disabled {
                    0x00e0_e0e0
                } else {
                    default_background
                },
            );
        }
        if let Some(gradient) = &node.style.background_gradient {
            fill_rounded_gradient(frame, visible, r, radii, gradient);
        }
        let styled_border_width = visible_border_widths(&node.style);
        let border_width = if node.style.border_explicit {
            styled_border_width
        } else {
            [1.0; 4]
        };
        let border_style = if node.style.border_explicit {
            node.style.border_style
        } else {
            [BorderStyle::Solid; 4]
        };
        let border_colors = if node.style.border_explicit {
            node.style.border_color
        } else {
            [default_border; 4]
        };
        let mark_color = if disabled { 0x0077_7777 } else { 0x0022_2222 };
        match control {
            ControlKind::Checkbox { checked, .. } => {
                paint_border_with_radius(
                    frame,
                    r,
                    border_width,
                    border_style,
                    border_colors,
                    clip,
                    radii,
                );
                paint_checkbox_mark(frame, r, *checked, mark_color, visible);
            }
            ControlKind::Radio { checked, .. } => {
                if border_width.iter().any(|width| *width > 0.0) {
                    paint_radio_outline(
                        frame,
                        r,
                        border_colors,
                        visible,
                        border_width,
                        border_style,
                    );
                }
                paint_radio_mark(frame, r, *checked, mark_color, visible);
            }
            ControlKind::TextInput { .. }
            | ControlKind::Textarea { .. }
            | ControlKind::Select { .. }
            | ControlKind::Button { .. } => {
                paint_border_with_radius(
                    frame,
                    r,
                    border_width,
                    border_style,
                    border_colors,
                    clip,
                    radii,
                );
            }
        }
        if let Some(text) = node.text.as_deref() {
            let transformed = node.style.text_transform.apply(text);
            let left = positive(border_width[3]) + positive(node.style.padding[3]) + 4.0;
            let top = positive(border_width[0]) + positive(node.style.padding[0]) + 1.0;
            let text_color = if disabled {
                0x0077_7777
            } else {
                node.style.color
            };
            if matches!(control, ControlKind::Textarea { .. }) {
                draw_multiline_clipped(
                    frame,
                    &transformed,
                    r.x + left,
                    r.y + top,
                    node.style.font_size,
                    text_color,
                    font,
                    node.style.font_family,
                    (r.width - left - 5.0).max(0.0),
                    (r.height - top - 3.0).max(0.0),
                    visible,
                    node.style.font_weight >= 600,
                    node.style.font_style != FontStyle::Normal,
                    node.style.letter_spacing,
                    node.style.word_spacing,
                );
            } else {
                let text_clip = if matches!(control, ControlKind::Select { .. }) {
                    Clip {
                        right: (visible.right - 16).max(visible.left),
                        ..visible
                    }
                } else {
                    visible
                };
                draw_text_styled_clipped(
                    frame,
                    &transformed,
                    r.x + left,
                    r.y + top,
                    node.style.font_size,
                    text_color,
                    font,
                    node.style.font_family,
                    text_clip,
                    node.style.font_weight >= 600,
                    node.style.font_style != FontStyle::Normal,
                    node.style.letter_spacing,
                    node.style.word_spacing,
                );
            }
            if matches!(control, ControlKind::Select { .. }) {
                draw_text_clipped(
                    frame,
                    "v",
                    r.x + r.width - 15.0,
                    r.y + top + 2.0,
                    (node.style.font_size * 0.8).max(9.0),
                    text_color,
                    font,
                    visible,
                );
            }
        }
        paint_children(node, frame, scroll_y, font, images, visible, context);
        return;
    }
    paint_border_with_radius(
        frame,
        r,
        visible_border_widths(&node.style),
        node.style.border_style,
        node.style.border_color,
        clip,
        radii,
    );

    if let Some(entry) = images.get(&node.node) {
        let border_widths = visible_border_widths(&node.style);
        let left = positive(border_widths[3]) + positive(node.style.padding[3]);
        let right = positive(border_widths[1]) + positive(node.style.padding[1]);
        let top = positive(border_widths[0]) + positive(node.style.padding[0]);
        let bottom = positive(border_widths[2]) + positive(node.style.padding[2]);
        let destination = Rect {
            x: r.x + left,
            y: r.y + top,
            width: (r.width - left - right).max(0.0),
            height: (r.height - top - bottom).max(0.0),
        };
        let image_radii = normalize_corner_radii(
            destination,
            [
                [(radii[0][0] - left).max(0.0), (radii[0][1] - top).max(0.0)],
                [(radii[1][0] - right).max(0.0), (radii[1][1] - top).max(0.0)],
                [
                    (radii[2][0] - right).max(0.0),
                    (radii[2][1] - bottom).max(0.0),
                ],
                [
                    (radii[3][0] - left).max(0.0),
                    (radii[3][1] - bottom).max(0.0),
                ],
            ],
        );
        if let Some(image) = entry {
            paint_image(
                frame,
                image,
                destination,
                visible,
                image_radii,
                node.style.object_fit,
                node.style.object_position,
            );
        } else if node.children.is_empty() && destination.width > 0.0 && destination.height > 0.0 {
            paint_broken_image(frame, destination, visible);
        }
    }

    if let Some(text) = node.text.as_deref() {
        let tx = r.x + positive(node.style.border_width[3]) + positive(node.style.padding[3]);
        let size = if node.style.font_size.is_finite() {
            node.style.font_size.clamp(1.0, 512.0)
        } else {
            16.0
        };
        let top = positive(node.style.border_width[0]) + positive(node.style.padding[0]);
        let bottom = positive(node.style.border_width[2]) + positive(node.style.padding[2]);
        // Half-leading: the glyphs' content area (about 1.2em) is centred in
        // the line box, so tight line-heights pull text up rather than
        // pushing it into the next line. Normal line-height is unchanged.
        let content_height = (r.height - top - bottom).max(0.0);
        let half_leading = if content_height > 0.0 {
            ((content_height - size * 1.2) / 2.0).clamp(-size, size * 4.0)
        } else {
            0.0
        };
        let ty = r.y + top + half_leading;
        // Glyphs may overflow their line box (CSS never clips them to it);
        // only ancestor clips apply.
        let text_clip = clip.intersect(Clip::frame(frame));
        draw_text_styled_clipped(
            frame,
            text,
            tx,
            ty,
            size,
            node.style.color,
            font,
            node.style.font_family,
            text_clip,
            node.style.font_weight >= 600,
            node.style.font_style != FontStyle::Normal,
            node.style.letter_spacing,
            node.style.word_spacing,
        );
        let decoration = node.style.propagated_text_decoration;
        if decoration.contains(TextDecoration::UNDERLINE) {
            draw_underline(
                frame,
                visible,
                tx,
                ty,
                node.rect.width,
                size,
                node.style.color,
            );
        }
        if decoration.contains(TextDecoration::OVERLINE) {
            draw_decoration_line(
                frame,
                visible,
                tx,
                finite(ty + 1.0),
                node.rect.width,
                node.style.color,
            );
        }
        if decoration.contains(TextDecoration::LINE_THROUGH) {
            draw_decoration_line(
                frame,
                visible,
                tx,
                finite(ty + size * 0.55),
                node.rect.width,
                node.style.color,
            );
        }
    }
    paint_children(node, frame, scroll_y, font, images, child_clip, context);
}

/// The clip for a box's children: its own padding box on axes where it
/// clips overflow, otherwise the inherited clip.
fn clip_for_children(node: &LayoutBox, visible: Clip, clip: Clip) -> Clip {
    let clip_x = node.style.overflow_x == Overflow::Clip;
    let clip_y = node.style.overflow_y == Overflow::Clip;
    Clip {
        left: if clip_x { visible.left } else { clip.left },
        top: if clip_y { visible.top } else { clip.top },
        right: if clip_x { visible.right } else { clip.right },
        bottom: if clip_y { visible.bottom } else { clip.bottom },
    }
}

fn is_positioned(node: &LayoutBox) -> bool {
    node.style.position != crate::model::Position::Static
}

fn is_item_container(node: &LayoutBox) -> bool {
    matches!(node.style.display, Display::Flex | Display::Grid | Display::InlineGrid)
}

/// The z-index of a box that creates a stacking context: positioned boxes
/// and flex/grid items with a z-index, and translucent boxes.
fn stacking_z(node: &LayoutBox, parent: &LayoutBox) -> Option<i32> {
    match node.style.z_index {
        Some(z) if is_positioned(node) || is_item_container(parent) => Some(z),
        _ if node.style.opacity.is_finite() && node.style.opacity < 1.0 => Some(0),
        _ if node.style.position == crate::model::Position::Fixed => Some(0),
        _ => None,
    }
}

/// Boxes painted in a stacking context's layer lists rather than in normal
/// flow: stacking contexts and positioned boxes.
fn is_layered(node: &LayoutBox, parent: &LayoutBox) -> bool {
    is_positioned(node) || stacking_z(node, parent).is_some()
}

/// The document node, `<html>` and `<body>` (the parser always creates them
/// first) act as stacking contexts, so their backgrounds stay beneath
/// negative z-index descendants, as the canvas background would.
fn is_document_level(node: &LayoutBox) -> bool {
    node.node <= 3
}

struct Layer<'a> {
    z: i32,
    context: bool,
    node: &'a LayoutBox,
    clip: Clip,
}

/// Gathers the layered descendants a stacking context paints itself,
/// looking through normal-flow boxes and positioned `z-index: auto` boxes
/// (whose positioned descendants belong to the enclosing context too).
fn collect_layers<'a>(node: &'a LayoutBox, clip: Clip, scroll_y: f32, out: &mut Vec<Layer<'a>>) {
    for child in &node.children {
        if child.style.display == Display::None {
            continue;
        }
        let z = stacking_z(child, node);
        if is_layered(child, node) {
            out.push(Layer {
                z: z.unwrap_or(0),
                context: z.is_some() || is_document_level(child),
                node: child,
                clip,
            });
        }
        if z.is_none() && !is_document_level(child) {
            let r = Rect {
                x: finite(child.rect.x),
                y: finite(child.rect.y) - finite(scroll_y),
                width: positive(child.rect.width),
                height: positive(child.rect.height),
            };
            let visible = clip.intersect(rect_clip(r));
            let child_clip = clip_for_children(child, visible, clip);
            if child_clip.valid() {
                collect_layers(child, child_clip, scroll_y, out);
            }
        }
    }
}

/// Paints a box's children. Normal-flow children paint in tree order;
/// positioned and z-indexed descendants are hoisted to the nearest stacking
/// context, which paints them after (or, for negative z-index, before) its
/// normal flow: negative z, normal flow, positioned/z 0 in tree order,
/// positive z.
fn paint_children(
    node: &LayoutBox,
    frame: &mut Frame,
    scroll_y: f32,
    font: &FontBook,
    images: &ImageMap,
    clip: Clip,
    context: bool,
) {
    // `context`: the root, or a box hoisted with its own z-index or
    // opacity. Positioned z-auto boxes are not; their layered descendants
    // were collected by the enclosing context.
    let mut layers = Vec::new();
    if context {
        collect_layers(node, clip, scroll_y, &mut layers);
        layers.sort_by_key(|layer| layer.z);
        for layer in layers.iter().filter(|layer| layer.z < 0) {
            paint_box(layer.node, frame, scroll_y, font, images, layer.clip, layer.context);
        }
    }
    for child in &node.children {
        if !is_layered(child, node) {
            paint_box(child, frame, scroll_y, font, images, clip, is_document_level(child));
        }
    }
    for layer in layers.iter().filter(|layer| layer.z >= 0) {
        paint_box(layer.node, frame, scroll_y, font, images, layer.clip, layer.context);
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn paint(root: &LayoutBox, frame: &mut Frame, scroll_y: f32, font: &FontBook) {
    paint_with_images(root, frame, scroll_y, font, &ImageMap::new());
}

pub fn paint_with_images(
    root: &LayoutBox,
    frame: &mut Frame,
    scroll_y: f32,
    font: &FontBook,
    images: &ImageMap,
) {
    if frame.width == 0 || frame.height == 0 {
        return;
    }
    paint_box(root, frame, scroll_y, font, images, Clip::frame(frame), true);
}

fn paint_image(
    frame: &mut Frame,
    image: &DecodedImage,
    destination: Rect,
    clip: Clip,
    radii: CornerRadii,
    fit: ObjectFit,
    position: ObjectPosition,
) {
    if image.width == 0 || image.height == 0 || image.rgba.len() < 4 {
        return;
    }
    let area = rect_clip(destination)
        .intersect(clip)
        .intersect(Clip::frame(frame));
    if !area.valid() || destination.width <= 0.0 || destination.height <= 0.0 {
        return;
    }
    let source_width = image.width as f32;
    let source_height = image.height as f32;
    let scale_x = destination.width / source_width;
    let scale_y = destination.height / source_height;
    let (object_width, object_height) = match fit {
        ObjectFit::Fill => (destination.width, destination.height),
        ObjectFit::Contain => {
            let scale = scale_x.min(scale_y);
            (source_width * scale, source_height * scale)
        }
        ObjectFit::Cover => {
            let scale = scale_x.max(scale_y);
            (source_width * scale, source_height * scale)
        }
        ObjectFit::None => (source_width, source_height),
        ObjectFit::ScaleDown => {
            let scale = 1.0_f32.min(scale_x.min(scale_y));
            (source_width * scale, source_height * scale)
        }
    };
    if !object_width.is_finite()
        || !object_height.is_finite()
        || object_width <= 0.0
        || object_height <= 0.0
    {
        return;
    }
    let object_x = destination.x
        + match position.x {
            ObjectPositionValue::Percent(value) => (destination.width - object_width) * value,
            ObjectPositionValue::LengthPx(value) => value,
        };
    let object_y = destination.y
        + match position.y {
            ObjectPositionValue::Percent(value) => (destination.height - object_height) * value,
            ObjectPositionValue::LengthPx(value) => value,
        };
    if !object_x.is_finite() || !object_y.is_finite() {
        return;
    }
    let radii = normalize_corner_radii(destination, radii);
    for y in area.top..area.bottom {
        let source_y_position = (y as f32 + 0.5 - object_y) / object_height * source_height;
        if !(0.0..source_height).contains(&source_y_position) {
            continue;
        }
        let source_y = source_y_position.floor() as usize;
        let row = y as usize * frame.width;
        for x in area.left..area.right {
            if !point_in_rounded_rect(x as f32 + 0.5, y as f32 + 0.5, destination, radii) {
                continue;
            }
            let source_x_position = (x as f32 + 0.5 - object_x) / object_width * source_width;
            if !(0.0..source_width).contains(&source_x_position) {
                continue;
            }
            let source_x = source_x_position.floor() as usize;
            let Some(source_index) = source_y
                .checked_mul(image.width as usize)
                .and_then(|i| i.checked_add(source_x))
                .and_then(|i| i.checked_mul(4))
            else {
                continue;
            };
            if source_index + 3 >= image.rgba.len() {
                continue;
            }
            let source = ((image.rgba[source_index] as u32) << 16)
                | ((image.rgba[source_index + 1] as u32) << 8)
                | image.rgba[source_index + 2] as u32;
            let destination_index = row + x as usize;
            if destination_index < frame.pixels.len() {
                frame.pixels[destination_index] = blend(
                    frame.pixels[destination_index],
                    source,
                    image.rgba[source_index + 3],
                );
            }
        }
    }
}

/// Resolve a background tile's size within the positioning area.
fn background_tile_size(image: &DecodedImage, area: Rect, size: BackgroundSize) -> (f32, f32) {
    let (iw, ih) = (image.css_width(), image.css_height());
    let ratio = if ih > 0.0 { iw / ih } else { 1.0 };
    let resolve = |len: BackgroundLength, extent: f32| match len {
        BackgroundLength::Auto => None,
        BackgroundLength::Px(v) => Some(v.max(0.0)),
        BackgroundLength::Percent(p) => Some((extent * p).max(0.0)),
    };
    match size {
        BackgroundSize::Auto => (iw, ih),
        BackgroundSize::Cover | BackgroundSize::Contain => {
            let sx = area.width / iw.max(1.0);
            let sy = area.height / ih.max(1.0);
            let s = if size == BackgroundSize::Cover { sx.max(sy) } else { sx.min(sy) };
            (iw * s, ih * s)
        }
        BackgroundSize::Explicit(w, h) => match (resolve(w, area.width), resolve(h, area.height)) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w / ratio.max(f32::EPSILON)),
            (None, Some(h)) => (h * ratio, h),
            (None, None) => (iw, ih),
        },
    }
}

struct LayerGeometry {
    size: BackgroundSize,
    position: ObjectPosition,
    repeat: (bool, bool),
}

/// Paint a CSS background (or mask) image layer: positioned in the padding
/// box, tiled per its repeat, clipped to the border box and rounded corners.
/// With `tint`, the image is used as an alpha mask for that color.
#[allow(clippy::too_many_arguments)]
fn paint_image_layer(
    frame: &mut Frame,
    image: &DecodedImage,
    border_box: Rect,
    style: &ComputedStyle,
    layer: LayerGeometry,
    clip: Clip,
    radii: CornerRadii,
    tint: Option<u32>,
) {
    if image.width == 0 || image.height == 0 || image.rgba.len() < (image.width * image.height * 4) as usize {
        return;
    }
    let bw = style.border_width;
    let area = Rect {
        x: border_box.x + bw[3].max(0.0),
        y: border_box.y + bw[0].max(0.0),
        width: (border_box.width - bw[1].max(0.0) - bw[3].max(0.0)).max(0.0),
        height: (border_box.height - bw[0].max(0.0) - bw[2].max(0.0)).max(0.0),
    };
    let (tw, th) = background_tile_size(image, area, layer.size);
    if !(tw.is_finite() && th.is_finite()) || tw < 0.5 || th < 0.5 {
        return;
    }
    let ox = area.x
        + match layer.position.x {
            ObjectPositionValue::Percent(p) => (area.width - tw) * p,
            ObjectPositionValue::LengthPx(v) => v,
        };
    let oy = area.y
        + match layer.position.y {
            ObjectPositionValue::Percent(p) => (area.height - th) * p,
            ObjectPositionValue::LengthPx(v) => v,
        };
    let paint = rect_clip(border_box).intersect(clip).intersect(Clip::frame(frame));
    if !paint.valid() {
        return;
    }
    let (repeat_x, repeat_y) = layer.repeat;
    let tint_alpha = tint.map(css_color_alpha);
    let radii = normalize_corner_radii(border_box, radii);
    let rounded = radii.iter().any(|corner| corner[0] > 0.0 && corner[1] > 0.0);
    let (iw, ih) = (image.width as usize, image.height as usize);
    for y in paint.top..paint.bottom {
        let mut v = y as f32 + 0.5 - oy;
        if repeat_y {
            v = v.rem_euclid(th);
        } else if !(0.0..th).contains(&v) {
            continue;
        }
        let sy = ((v / th * ih as f32) as usize).min(ih - 1);
        let row = y as usize * frame.width;
        for x in paint.left..paint.right {
            let mut u = x as f32 + 0.5 - ox;
            if repeat_x {
                u = u.rem_euclid(tw);
            } else if !(0.0..tw).contains(&u) {
                continue;
            }
            if rounded && !point_in_rounded_rect(x as f32 + 0.5, y as f32 + 0.5, border_box, radii) {
                continue;
            }
            let sx = ((u / tw * iw as f32) as usize).min(iw - 1);
            let i = (sy * iw + sx) * 4;
            let mut alpha = image.rgba[i + 3];
            if alpha == 0 {
                continue;
            }
            let source = match (tint, tint_alpha) {
                (Some(c), Some(a)) => {
                    alpha = ((alpha as u32 * a as u32) / 255) as u8;
                    color(c)
                }
                _ => {
                    ((image.rgba[i] as u32) << 16)
                        | ((image.rgba[i + 1] as u32) << 8)
                        | image.rgba[i + 2] as u32
                }
            };
            if let Some(px) = frame.pixels.get_mut(row + x as usize) {
                *px = blend(*px, source, alpha);
            }
        }
    }
}

fn paint_broken_image(frame: &mut Frame, destination: Rect, clip: Clip) {
    let visible = rect_clip(destination)
        .intersect(clip)
        .intersect(Clip::frame(frame));
    if !visible.valid() {
        return;
    }
    paint_border(
        frame,
        destination,
        [1.0; 4],
        [BorderStyle::Solid; 4],
        [0x0088_929d; 4],
        visible,
    );
    let size = px(destination.width.min(destination.height).min(14.0)).max(0) as usize;
    if size < 3 {
        return;
    }
    let left = px(destination.x) + 2;
    let top = px(destination.y) + 2;
    for offset in 0..size.saturating_sub(4) {
        let a = left.saturating_add(offset as i32 + 2);
        let b = top.saturating_add(offset as i32 + 2);
        for (x, y) in [
            (a, b),
            (a, top.saturating_add(size as i32 - offset as i32 - 3)),
        ] {
            if x >= visible.left && x < visible.right && y >= visible.top && y < visible.bottom {
                let index = y as usize * frame.width + x as usize;
                if index < frame.pixels.len() {
                    frame.pixels[index] = 0x0071_7880;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text_clipped(
    frame: &mut Frame,
    text: &str,
    x: f32,
    y: f32,
    size: f32,
    c: u32,
    font: &FontBook,
    clip: Clip,
) {
    draw_text_styled_clipped(
        frame,
        text,
        x,
        y,
        size,
        c,
        font,
        FontFamily::SansSerif,
        clip,
        false,
        false,
        0.0,
        0.0,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_text_styled_clipped(
    frame: &mut Frame,
    text: &str,
    x: f32,
    y: f32,
    size: f32,
    c: u32,
    font: &FontBook,
    family: FontFamily,
    clip: Clip,
    bold: bool,
    italic: bool,
    letter_spacing: f32,
    word_spacing: f32,
) {
    let size = if size.is_finite() {
        size.clamp(1.0, 512.0)
    } else {
        return;
    };
    let mut pen_x = finite(x);
    let baseline = finite(y) + size;
    let clip = clip.intersect(Clip::frame(frame));
    if !clip.valid() {
        return;
    }
    let real_bold = bold && font.has_bold_face(family);
    let bold = bold && !real_bold;
    for ch in text.chars() {
        let (metrics, bitmap) = font.font_for_weight(family, ch, real_bold).rasterize(ch, size);
        let gx = px(pen_x + metrics.xmin as f32);
        let gy = px(baseline - metrics.height as f32 - metrics.ymin as f32);
        for row in 0..metrics.height {
            let yy = gy.saturating_add(row as i32);
            if yy < clip.top || yy >= clip.bottom {
                continue;
            }
            let rendered_width = metrics.width.saturating_add(usize::from(bold));
            let shear = if italic {
                ((metrics.height.saturating_sub(row + 1) as f32) * 0.25).round() as i32
            } else {
                0
            };
            for col in 0..rendered_width {
                let mut alpha = if col < metrics.width {
                    bitmap[row * metrics.width + col]
                } else {
                    0
                };
                if bold && col > 0 {
                    alpha = alpha.max(bitmap[row * metrics.width + col - 1]);
                }
                if alpha == 0 {
                    continue;
                }
                let xx = gx.saturating_add(col as i32).saturating_add(shear);
                if xx < clip.left || xx >= clip.right {
                    continue;
                }
                let i = yy as usize * frame.width + xx as usize;
                if i < frame.pixels.len() {
                    frame.pixels[i] = blend(frame.pixels[i], c, alpha);
                }
            }
        }
        let extra = letter_spacing + if ch == ' ' { word_spacing } else { 0.0 };
        pen_x += (metrics.advance_width + extra).max(0.0);
        if !pen_x.is_finite() || pen_x.abs() > MAX_COORD {
            break;
        }
    }
}

#[allow(dead_code)]
pub fn draw_text(
    frame: &mut Frame,
    text: &str,
    x: f32,
    y: f32,
    size: f32,
    color: u32,
    font: &FontBook,
) {
    draw_text_clipped(frame, text, x, y, size, color, font, Clip::frame(frame));
}

#[allow(clippy::too_many_arguments)]
fn draw_multiline_clipped(
    frame: &mut Frame,
    text: &str,
    x: f32,
    y: f32,
    size: f32,
    c: u32,
    font: &FontBook,
    family: FontFamily,
    max_width: f32,
    max_height: f32,
    clip: Clip,
    bold: bool,
    italic: bool,
    letter_spacing: f32,
    word_spacing: f32,
) {
    if !size.is_finite() || size <= 0.0 || max_width <= 0.0 || max_height <= 0.0 {
        return;
    }
    let line_height = (size * 1.25).max(1.0);
    let max_lines = ((max_height / line_height).ceil() as usize).clamp(1, 64);
    let mut y = y;
    let mut lines = 0usize;
    for paragraph in text.split('\n') {
        let mut current = String::new();
        let mut current_width = 0.0f32;
        for ch in paragraph.chars() {
            let extra = letter_spacing + if ch == ' ' { word_spacing } else { 0.0 };
            let advance = (font.advance_weighted(ch, size, family, bold) + extra).max(0.0);
            if !current.is_empty() && current_width + advance > max_width {
                draw_text_styled_clipped(
                    frame,
                    &current,
                    x,
                    y,
                    size,
                    c,
                    font,
                    family,
                    clip,
                    bold,
                    italic,
                    letter_spacing,
                    word_spacing,
                );
                lines += 1;
                if lines >= max_lines {
                    return;
                }
                y += line_height;
                current.clear();
                current_width = 0.0;
            }
            current.push(ch);
            current_width += advance;
        }
        draw_text_styled_clipped(
            frame,
            &current,
            x,
            y,
            size,
            c,
            font,
            family,
            clip,
            bold,
            italic,
            letter_spacing,
            word_spacing,
        );
        lines += 1;
        if lines >= max_lines {
            return;
        }
        y += line_height;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::{DecodedImage, ImageMap};
    use crate::layout::Rect;
    use crate::model::{ComputedStyle, CornerRadius, RadiusValue};
    use std::sync::Arc;

    fn node(id: usize, rect: Rect, children: Vec<LayoutBox>) -> LayoutBox {
        LayoutBox {
            node: id,
            rect,
            style: ComputedStyle::initial(),
            text: None,
            control: None,
            link: None,
            children,
        }
    }

    fn render_html(html: &str, width: usize, height: usize) -> Frame {
        let doc = crate::html::parse(html);
        let styles = crate::css::compute_styles(&doc);
        let font = load_default_font().unwrap();
        let tree = crate::layout::layout_document(&doc, &styles, width as f32, &font);
        let mut frame = Frame::new(width, height, 0x00ff_ffff);
        paint(&tree, &mut frame, 0.0, &font);
        frame
    }

    #[test]
    fn nested_z_index_is_hoisted_to_the_stacking_context() {
        // The red box (z-index 2) is nested inside a static block, but still
        // paints above its uncle (z-index 1), which follows it in the tree.
        let frame = render_html(
            r#"<body style="margin:0;background:#fff;position:relative"><section style="position:relative;height:40px">
            <div><div style="position:relative;z-index:2;width:40px;height:40px;background:#f00"></div></div>
            <div style="position:absolute;top:0;left:0;width:40px;height:40px;z-index:1;background:#00f"></div>
            </section>
            <div style="position:relative;height:40px"><div style="position:absolute;z-index:-1;top:0;left:0;width:20px;height:20px;background:#0f0"></div><p style="margin:0 0 0 30px;height:40px;background:#000"></p></div>
            </body>"#,
            60,
            90,
        );
        assert_eq!(frame.pixels[10 * 60 + 10], 0x00ff_0000);
        // Negative z-index paints below normal-flow content but above the
        // body background.
        assert_eq!(frame.pixels[45 * 60 + 10], 0x0000_ff00);
        assert_eq!(frame.pixels[45 * 60 + 40], 0x0000_0000);
    }

    #[test]
    fn cjk_font_fallback_covers_japanese_chinese_and_korean_glyphs() {
        let fonts = load_default_font().unwrap();
        assert!(fonts.cjk.has_glyph('あ'));
        assert!(fonts.cjk.has_glyph('文'));
        assert!(fonts.cjk.has_glyph('한'));
        assert!(!fonts.sans.has_glyph('あ'));
        assert!(std::ptr::eq(
            fonts.font_for(FontFamily::SansSerif, 'あ'),
            fonts.cjk.as_ref()
        ));
    }

    #[test]
    fn linear_gradient_paints_cardinal_directions_and_respects_rounded_clip() {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 4.0,
            height: 1.0,
        };
        let gradient = LinearGradient {
            angle: std::f32::consts::FRAC_PI_2,
            stops: vec![
                GradientStop {
                    color: 0x00ff_0000,
                    position: None,
                },
                GradientStop {
                    color: 0x0000_00ff,
                    position: None,
                },
            ],
        };
        let mut frame = Frame::new(4, 1, 0x0000_0000);
        let clip = Clip::frame(&frame);
        fill_rounded_gradient(&mut frame, clip, rect, [[0.0; 2]; 4], &gradient);
        assert_eq!(frame.pixels[0], 0x00df_0020);
        assert_eq!(frame.pixels[3], 0x0020_00df);

        let vertical_rect = Rect {
            width: 1.0,
            height: 4.0,
            ..rect
        };
        let mut vertical = Frame::new(1, 4, 0x0000_0000);
        let clip = Clip::frame(&vertical);
        fill_rounded_gradient(
            &mut vertical,
            clip,
            vertical_rect,
            [[0.0; 2]; 4],
            &LinearGradient {
                angle: 0.0,
                stops: gradient.stops.clone(),
            },
        );
        assert_eq!(vertical.pixels[0], 0x0020_00df);
        assert_eq!(vertical.pixels[3], 0x00df_0020);

        let rounded_rect = Rect {
            width: 4.0,
            height: 4.0,
            ..rect
        };
        let mut rounded = Frame::new(4, 4, 0x00ff_ffff);
        let clip = Clip::frame(&rounded);
        fill_rounded_gradient(&mut rounded, clip, rounded_rect, [[2.0; 2]; 4], &gradient);
        assert_eq!(rounded.pixels[0], 0x00ff_ffff);
        assert_ne!(rounded.pixels[2 * rounded.width + 2], 0x00ff_ffff);
    }

    #[test]
    fn gradient_stop_positions_are_distributed_and_monotonic() {
        let stops = [
            GradientStop {
                color: 0x00ff_0000,
                position: None,
            },
            GradientStop {
                color: 0x0000_ff00,
                position: None,
            },
            GradientStop {
                color: 0x0000_00ff,
                position: Some(0.75),
            },
            GradientStop {
                color: 0x00ff_ffff,
                position: None,
            },
        ];
        let resolved = resolve_gradient_stops(&stops);
        assert_eq!(
            resolved.iter().map(|stop| stop.0).collect::<Vec<_>>(),
            vec![0.0, 0.375, 0.75, 1.0]
        );

        let decreasing = resolve_gradient_stops(&[
            GradientStop {
                color: 0x00ff_0000,
                position: Some(0.6),
            },
            GradientStop {
                color: 0x0000_ff00,
                position: Some(0.2),
            },
            GradientStop {
                color: 0x0000_00ff,
                position: None,
            },
        ]);
        assert_eq!(
            decreasing.iter().map(|stop| stop.0).collect::<Vec<_>>(),
            vec![0.6, 0.6, 1.0]
        );
    }

    #[test]
    fn gradient_interpolation_premultiplies_alpha() {
        let midpoint = interpolate_gradient_color(0x01ff_0000, 0x0000_00ff, 0.5);
        assert_eq!(midpoint, 0x8100_00ff);
        assert_eq!(blend(0x00ff_ffff, midpoint, 255), 0x007f_7fff);

        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        };
        let mut frame = Frame::new(1, 1, 0x00ff_ffff);
        let clip = Clip::frame(&frame);
        fill_rounded_gradient(
            &mut frame,
            clip,
            rect,
            [[0.0; 2]; 4],
            &LinearGradient {
                angle: std::f32::consts::FRAC_PI_2,
                stops: vec![
                    GradientStop {
                        color: 0x01ff_0000,
                        position: None,
                    },
                    GradientStop {
                        color: 0x0000_00ff,
                        position: None,
                    },
                ],
            },
        );
        assert_eq!(frame.pixels[0], 0x007f_7fff);
    }

    #[test]
    fn gradient_is_painted_over_native_control_face() {
        let mut control = node(
            1,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 8.0,
                height: 4.0,
            },
            Vec::new(),
        );
        control.control = Some(ControlKind::TextInput { disabled: false });
        control.style.background_gradient = Some(LinearGradient {
            angle: std::f32::consts::FRAC_PI_2,
            stops: vec![
                GradientStop {
                    color: 0x00ff_0000,
                    position: None,
                },
                GradientStop {
                    color: 0x0000_00ff,
                    position: None,
                },
            ],
        });
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(8, 4, 0x0000_0000);
        paint(&control, &mut frame, 0.0, &font);
        assert_ne!(frame.pixels[2 * frame.width + 3], 0x00ff_ffff);
    }

    #[test]
    fn hidden_boxes_do_not_paint_but_visible_descendants_do() {
        let mut child = node(
            2,
            Rect {
                x: 4.0,
                y: 4.0,
                width: 5.0,
                height: 5.0,
            },
            Vec::new(),
        );
        child.style.visibility = crate::model::Visibility::Visible;
        child.style.background = Some(0x0000_ff00);
        let mut parent = node(
            1,
            Rect {
                x: 1.0,
                y: 1.0,
                width: 14.0,
                height: 14.0,
            },
            vec![child],
        );
        parent.style.visibility = crate::model::Visibility::Hidden;
        parent.style.background = Some(0x00ff_0000);

        let font = load_default_font().unwrap();
        let mut frame = Frame::new(16, 16, 0x00ff_ffff);
        paint(&parent, &mut frame, 0.0, &font);

        assert_eq!(frame.pixels[2 * frame.width + 2], 0x00ff_ffff);
        assert_eq!(frame.pixels[5 * frame.width + 5], 0x0000_ff00);
    }

    #[test]
    fn underline_uses_the_current_clip() {
        let mut frame = Frame::new(12, 12, 0x00ff_ffff);
        let clip = Clip {
            left: 4,
            top: 7,
            right: 9,
            bottom: 8,
        };
        draw_underline(&mut frame, clip, 1.0, 1.0, 10.0, 5.0, 0x00ff_0000);
        for x in 0..12 {
            assert_eq!(
                frame.pixels[7 * frame.width + x],
                if (4..9).contains(&x) {
                    0x00ff_0000
                } else {
                    0x00ff_ffff
                }
            );
        }
        assert_eq!(frame.pixels[6 * frame.width + 4], 0x00ff_ffff);
    }

    #[test]
    fn text_decoration_lines_are_painted_at_distinct_positions() {
        let mut run = node(
            1,
            Rect {
                x: 2.0,
                y: 2.0,
                width: 12.0,
                height: 20.0,
            },
            Vec::new(),
        );
        run.text = Some("x".into());
        run.style.color = 0x00ff_0000;
        run.style.propagated_text_decoration = TextDecoration::UNDERLINE
            .union(TextDecoration::OVERLINE)
            .union(TextDecoration::LINE_THROUGH);
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 20.0,
                height: 25.0,
            },
            vec![run],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(20, 25, 0x00ff_ffff);
        paint(&root, &mut frame, 0.0, &font);
        for y in [3, 11, 19] {
            assert_eq!(
                &frame.pixels[y * frame.width + 2..y * frame.width + 14],
                &[0x00ff_0000; 12]
            );
        }
    }

    #[test]
    fn synthetic_bold_and_italic_change_glyph_pixels() {
        let font = load_default_font().unwrap();
        let render = |value: &str, weight, font_style, letter_spacing, word_spacing| {
            let mut text = node(
                1,
                Rect {
                    x: 2.0,
                    y: 2.0,
                    width: 90.0,
                    height: 36.0,
                },
                Vec::new(),
            );
            text.text = Some(value.into());
            text.style.font_size = 24.0;
            text.style.font_weight = weight;
            text.style.font_style = font_style;
            text.style.letter_spacing = letter_spacing;
            text.style.word_spacing = word_spacing;
            text.style.color = 0x0000_0000;
            let root = node(
                0,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 100.0,
                    height: 42.0,
                },
                vec![text],
            );
            let mut frame = Frame::new(100, 42, 0x00ff_ffff);
            paint(&root, &mut frame, 0.0, &font);
            frame
        };
        let regular = render("Kiln", 400, FontStyle::Normal, 0.0, 0.0);
        let bold = render("Kiln", 700, FontStyle::Normal, 0.0, 0.0);
        let italic = render("Kiln", 400, FontStyle::Italic, 0.0, 0.0);
        let letter_spaced = render("Kiln", 400, FontStyle::Normal, 2.0, 0.0);
        let normal_word_spacing = render("K iln", 400, FontStyle::Normal, 0.0, 0.0);
        let word_spaced = render("K iln", 400, FontStyle::Normal, 0.0, 4.0);
        let ink_pixels = |frame: &Frame| {
            frame
                .pixels
                .iter()
                .filter(|pixel| **pixel != 0x00ff_ffff)
                .count()
        };
        assert!(ink_pixels(&bold) > ink_pixels(&regular));
        assert_ne!(italic.pixels, regular.pixels);
        assert_ne!(letter_spaced.pixels, regular.pixels);
        assert_ne!(word_spaced.pixels, normal_word_spacing.pixels);
    }

    #[test]
    fn control_text_transform_changes_display_only() {
        let button = |id, x, value: &str| {
            let mut button = node(
                id,
                Rect {
                    x,
                    y: 0.0,
                    width: 60.0,
                    height: 24.0,
                },
                Vec::new(),
            );
            button.control = Some(ControlKind::Button { disabled: false });
            button.text = Some(value.into());
            button
        };
        let mut transformed = button(1, 0.0, "go");
        transformed.style.text_transform = crate::model::TextTransform::Uppercase;
        let literal = button(2, 65.0, "GO");
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 130.0,
                height: 30.0,
            },
            vec![transformed, literal],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(130, 30, 0x00ff_ffff);
        paint(&root, &mut frame, 0.0, &font);
        for y in 0..24 {
            assert_eq!(
                &frame.pixels[y * frame.width..y * frame.width + 60],
                &frame.pixels[y * frame.width + 65..y * frame.width + 125]
            );
        }
    }

    #[test]
    fn image_alpha_blends_into_rgb_frame() {
        let image = Arc::new(DecodedImage {
            density: 1.0,
            width: 1,
            height: 1,
            rgba: vec![255, 0, 0, 128],
        });
        let mut images = ImageMap::new();
        images.insert(1, Some(image));
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 3.0,
                height: 3.0,
            },
            vec![node(
                1,
                Rect {
                    x: 1.0,
                    y: 1.0,
                    width: 1.0,
                    height: 1.0,
                },
                Vec::new(),
            )],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(3, 3, 0x0000_00ff);
        paint_with_images(&root, &mut frame, 0.0, &font, &images);
        assert_eq!(frame.pixels[4], 0x0080_007f);
        assert_eq!(frame.pixels[0], 0x0000_00ff);
    }

    #[test]
    fn object_fit_contain_preserves_ratio_and_shows_element_background() {
        let rgba = [255, 0, 0, 255].repeat(8);
        let image = Arc::new(DecodedImage {
            density: 1.0,
            width: 4,
            height: 2,
            rgba,
        });
        let mut images = ImageMap::new();
        images.insert(1, Some(image));
        let mut image_node = node(
            1,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 4.0,
                height: 4.0,
            },
            Vec::new(),
        );
        image_node.style.background = Some(0x0000_00ff);
        image_node.style.object_fit = ObjectFit::Contain;
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 4.0,
                height: 4.0,
            },
            vec![image_node],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(4, 4, 0x00ff_ffff);
        paint_with_images(&root, &mut frame, 0.0, &font, &images);

        assert!(frame.pixels[..4].iter().all(|&pixel| pixel == 0x0000_00ff));
        assert!(frame.pixels[4..12]
            .iter()
            .all(|&pixel| pixel == 0x00ff_0000));
        assert!(frame.pixels[12..].iter().all(|&pixel| pixel == 0x0000_00ff));
    }

    #[test]
    fn object_fit_cover_crops_center_of_wide_source() {
        let mut rgba = Vec::new();
        let columns = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0]];
        for _ in 0..2 {
            for color in columns {
                rgba.extend_from_slice(&[color[0], color[1], color[2], 255]);
            }
        }
        let image = Arc::new(DecodedImage {
            density: 1.0,
            width: 4,
            height: 2,
            rgba,
        });
        let mut images = ImageMap::new();
        images.insert(1, Some(image));
        let mut image_node = node(
            1,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 2.0,
                height: 2.0,
            },
            Vec::new(),
        );
        image_node.style.object_fit = ObjectFit::Cover;
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 2.0,
                height: 2.0,
            },
            vec![image_node],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(2, 2, 0x00ff_ffff);
        paint_with_images(&root, &mut frame, 0.0, &font, &images);

        assert_eq!(
            frame.pixels,
            vec![0x0000_ff00, 0x0000_00ff, 0x0000_ff00, 0x0000_00ff]
        );
    }

    #[test]
    fn object_position_moves_the_cover_crop_to_each_horizontal_edge() {
        let mut rgba = Vec::new();
        let columns = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0]];
        for _ in 0..2 {
            for color in columns {
                rgba.extend_from_slice(&[color[0], color[1], color[2], 255]);
            }
        }
        let image = Arc::new(DecodedImage {
            density: 1.0,
            width: 4,
            height: 2,
            rgba,
        });
        let mut images = ImageMap::new();
        images.insert(1, Some(image));
        let font = load_default_font().unwrap();
        let render = |x| {
            let mut image_node = node(
                1,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 2.0,
                    height: 2.0,
                },
                Vec::new(),
            );
            image_node.style.object_fit = ObjectFit::Cover;
            image_node.style.object_position = ObjectPosition {
                x: ObjectPositionValue::Percent(x),
                y: ObjectPosition::CENTER.y,
            };
            let root = node(
                0,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 2.0,
                    height: 2.0,
                },
                vec![image_node],
            );
            let mut frame = Frame::new(2, 2, 0x00ff_ffff);
            paint_with_images(&root, &mut frame, 0.0, &font, &images);
            frame.pixels
        };

        assert_eq!(
            render(0.0),
            vec![0x00ff_0000, 0x0000_ff00, 0x00ff_0000, 0x0000_ff00]
        );
        assert_eq!(
            render(1.0),
            vec![0x0000_00ff, 0x00ff_ff00, 0x0000_00ff, 0x00ff_ff00]
        );
    }

    #[test]
    fn object_fit_none_and_scale_down_do_not_enlarge_small_images() {
        let image = Arc::new(DecodedImage {
            density: 1.0,
            width: 1,
            height: 1,
            rgba: vec![255, 0, 0, 255],
        });
        let mut images = ImageMap::new();
        images.insert(1, Some(image.clone()));
        images.insert(2, Some(image));
        let mut none = node(
            1,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 3.0,
                height: 3.0,
            },
            Vec::new(),
        );
        none.style.background = Some(0x0000_00ff);
        none.style.object_fit = ObjectFit::None;
        let mut scale_down = node(
            2,
            Rect {
                x: 3.0,
                y: 0.0,
                width: 3.0,
                height: 3.0,
            },
            Vec::new(),
        );
        scale_down.style.background = Some(0x0000_00ff);
        scale_down.style.object_fit = ObjectFit::ScaleDown;
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 6.0,
                height: 3.0,
            },
            vec![none, scale_down],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(6, 3, 0x00ff_ffff);
        paint_with_images(&root, &mut frame, 0.0, &font, &images);

        assert_eq!(frame.pixels[7], 0x00ff_0000);
        assert_eq!(frame.pixels[10], 0x00ff_0000);
        for (index, pixel) in frame.pixels.iter().enumerate() {
            if index != 7 && index != 10 {
                assert_eq!(*pixel, 0x0000_00ff);
            }
        }
    }

    #[test]
    fn opacity_composites_an_overlapping_subtree_once() {
        let mut child = node(
            1,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 3.0,
                height: 3.0,
            },
            Vec::new(),
        );
        child.style.background = Some(0x00ff_0000);
        let mut root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 3.0,
                height: 3.0,
            },
            vec![child],
        );
        root.style.background = Some(0x0000_00ff);
        root.style.opacity = 0.5;

        let font = load_default_font().unwrap();
        let mut frame = Frame::new(3, 3, 0x00ff_ffff);
        paint(&root, &mut frame, 0.0, &font);

        assert_eq!(frame.pixels[4], blend(0x00ff_ffff, 0x00ff_0000, 128));
    }

    #[test]
    fn nested_opacity_groups_multiply_and_zero_opacity_hides_subtree() {
        let mut child = node(
            1,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 3.0,
                height: 3.0,
            },
            Vec::new(),
        );
        child.style.background = Some(0x00ff_0000);
        child.style.opacity = 0.5;
        let mut root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 3.0,
                height: 3.0,
            },
            vec![child],
        );
        root.style.background = Some(0x0000_00ff);
        root.style.opacity = 0.5;
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(3, 3, 0x00ff_ffff);
        paint(&root, &mut frame, 0.0, &font);
        let child_composite = blend(0x0000_00ff, 0x00ff_0000, 128);
        assert_eq!(frame.pixels[4], blend(0x00ff_ffff, child_composite, 128));

        root.style.opacity = 0.0;
        let mut hidden = Frame::new(3, 3, 0x00ff_ffff);
        paint(&root, &mut hidden, 0.0, &font);
        assert!(hidden.pixels.iter().all(|&pixel| pixel == 0x00ff_ffff));
    }

    #[test]
    fn none_border_does_not_inset_image_content() {
        let image = Arc::new(DecodedImage {
            density: 1.0,
            width: 1,
            height: 1,
            rgba: vec![255, 0, 0, 255],
        });
        let mut images = ImageMap::new();
        images.insert(1, Some(image));
        let mut image_node = node(
            1,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 4.0,
                height: 4.0,
            },
            Vec::new(),
        );
        image_node.style.border_width = [2.0; 4];
        image_node.style.border_style = [BorderStyle::None; 4];
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 4.0,
                height: 4.0,
            },
            vec![image_node],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(4, 4, 0x0000_00ff);
        paint_with_images(&root, &mut frame, 0.0, &font, &images);
        assert!(frame.pixels.iter().all(|&pixel| pixel == 0x00ff_0000));
    }

    #[test]
    fn rounded_background_and_border_respect_corner_geometry() {
        let mut rounded = node(
            1,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
            Vec::new(),
        );
        rounded.style.background = Some(0x00ff_0000);
        rounded.style.border_radius = [CornerRadius::circular(RadiusValue::Length(5.0)); 4];
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
            vec![rounded],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(10, 10, 0x0000_00ff);
        paint(&root, &mut frame, 0.0, &font);
        assert_eq!(frame.pixels[0], 0x0000_00ff);
        assert_eq!(frame.pixels[1 + frame.width], 0x00ff_0000);
        assert_eq!(frame.pixels[5 + 5 * frame.width], 0x00ff_0000);

        let mut bordered = node(
            2,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
            Vec::new(),
        );
        bordered.style.border_radius = [CornerRadius::circular(RadiusValue::Length(5.0)); 4];
        bordered.style.border_width = [1.0; 4];
        bordered.style.border_style = [BorderStyle::Solid; 4];
        bordered.style.border_color = [0x0000_ff00; 4];
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
            vec![bordered],
        );
        let mut frame = Frame::new(10, 10, 0x0000_00ff);
        paint(&root, &mut frame, 0.0, &font);
        assert_eq!(frame.pixels[0], 0x0000_00ff);
        assert_eq!(frame.pixels[5], 0x0000_ff00);
        assert_eq!(frame.pixels[5 + 5 * frame.width], 0x0000_00ff);
    }

    #[test]
    fn percentage_elliptical_radii_use_the_border_box_axes() {
        let mut rounded = node(
            1,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 20.0,
                height: 12.0,
            },
            Vec::new(),
        );
        rounded.style.background = Some(0x00ff_0000);
        rounded.style.border_radius =
            [CornerRadius::new(RadiusValue::Percent(0.5), RadiusValue::Percent(0.25)); 4];
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 20.0,
                height: 12.0,
            },
            vec![rounded],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(20, 12, 0x0000_00ff);
        paint(&root, &mut frame, 0.0, &font);
        assert_eq!(frame.pixels[0], 0x0000_00ff);
        assert_eq!(frame.pixels[2 * frame.width], 0x00ff_0000);
        assert_eq!(frame.pixels[10 + 2 * frame.width], 0x00ff_0000);
    }

    #[test]
    fn none_border_style_suppresses_painting_even_with_a_width() {
        let mut hidden = node(
            1,
            Rect {
                x: 1.0,
                y: 1.0,
                width: 6.0,
                height: 6.0,
            },
            Vec::new(),
        );
        hidden.style.border_width = [2.0; 4];
        hidden.style.border_style = [BorderStyle::None; 4];
        hidden.style.border_color = [0x0000_ff00; 4];
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 8.0,
                height: 8.0,
            },
            vec![hidden],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(8, 8, 0x0000_00ff);
        paint(&root, &mut frame, 0.0, &font);
        assert!(frame.pixels.iter().all(|&pixel| pixel == 0x0000_00ff));
    }

    #[test]
    fn translucent_css_colors_composite_for_fills_rounding_and_borders() {
        let blue = 0x0000_00ff;
        let translucent_red = 0x81ff_0000;
        let mixed = 0x0080_007f;

        let mut background = Frame::new(4, 4, blue);
        let clip = Clip::frame(&background);
        fill(&mut background, clip, translucent_red);
        assert!(background.pixels.iter().all(|&pixel| pixel == mixed));

        let mut rounded = Frame::new(4, 4, blue);
        let clip = Clip::frame(&rounded);
        fill_rounded(
            &mut rounded,
            clip,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 4.0,
                height: 4.0,
            },
            [[2.0; 2]; 4],
            translucent_red,
        );
        assert_eq!(rounded.pixels[1 + rounded.width], mixed);
        assert_eq!(rounded.pixels[0], blue);

        let mut border = Frame::new(6, 6, blue);
        let clip = Clip::frame(&border);
        paint_border(
            &mut border,
            Rect {
                x: 1.0,
                y: 1.0,
                width: 4.0,
                height: 4.0,
            },
            [1.0; 4],
            [BorderStyle::Solid; 4],
            [translucent_red; 4],
            clip,
        );
        assert_eq!(border.pixels[border.width + 3], mixed);
        assert_eq!(border.pixels[3 * border.width + 3], blue);
        assert_eq!(blend(blue, 0x01ff_0000, 255), blue);
    }

    #[test]
    fn dotted_and_dashed_borders_render_gaps() {
        let render_top = |border_style| {
            let mut bordered = node(
                1,
                Rect {
                    x: 1.0,
                    y: 1.0,
                    width: 12.0,
                    height: 7.0,
                },
                Vec::new(),
            );
            bordered.style.border_width = [1.0; 4];
            bordered.style.border_style = [border_style; 4];
            bordered.style.border_color = [0x0000_ff00; 4];
            let root = node(
                0,
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 14.0,
                    height: 9.0,
                },
                vec![bordered],
            );
            let font = load_default_font().unwrap();
            let mut frame = Frame::new(14, 9, 0x0000_00ff);
            paint(&root, &mut frame, 0.0, &font);
            (1..9)
                .map(|x| frame.pixels[frame.width + x] == 0x0000_ff00)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            render_top(BorderStyle::Dotted),
            [true, false, true, false, true, false, true, false]
        );
        assert_eq!(
            render_top(BorderStyle::Dashed),
            [true, true, true, false, true, true, true, false]
        );
    }

    #[test]
    fn each_border_side_uses_its_own_color() {
        let mut bordered = node(
            1,
            Rect {
                x: 1.0,
                y: 1.0,
                width: 8.0,
                height: 6.0,
            },
            Vec::new(),
        );
        bordered.style.border_width = [1.0; 4];
        bordered.style.border_style = [BorderStyle::Solid; 4];
        bordered.style.border_color = [0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0x00ff_ff00];
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 8.0,
            },
            vec![bordered],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(10, 8, 0x0000_0000);
        paint(&root, &mut frame, 0.0, &font);
        assert_eq!(frame.pixels[10 + 4], 0x00ff_0000);
        assert_eq!(frame.pixels[3 * 10 + 8], 0x0000_ff00);
        assert_eq!(frame.pixels[6 * 10 + 4], 0x0000_00ff);
        assert_eq!(frame.pixels[3 * 10 + 1], 0x00ff_ff00);
    }

    #[test]
    fn adjacent_corner_radii_are_scaled_to_fit_the_border_box() {
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: 10.0,
            height: 10.0,
        };
        assert_eq!(
            normalize_corner_radii(rect, [[8.0, 8.0]; 4]),
            [[5.0, 5.0]; 4]
        );
    }

    #[test]
    fn border_radius_clips_replaced_image_pixels_to_the_content_curve() {
        let image = Arc::new(DecodedImage {
            density: 1.0,
            width: 1,
            height: 1,
            rgba: vec![255, 0, 0, 255],
        });
        let mut images = ImageMap::new();
        images.insert(1, Some(image));
        let mut image_node = node(
            1,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
            Vec::new(),
        );
        image_node.style.border_radius = [CornerRadius::circular(RadiusValue::Length(5.0)); 4];
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
            vec![image_node],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(10, 10, 0x0000_00ff);
        paint_with_images(&root, &mut frame, 0.0, &font, &images);
        assert_eq!(frame.pixels[0], 0x0000_00ff);
        assert_eq!(frame.pixels[5 + 5 * frame.width], 0x00ff_0000);
    }

    #[test]
    fn percentage_elliptical_radius_clips_replaced_image_pixels() {
        let image = Arc::new(DecodedImage {
            density: 1.0,
            width: 1,
            height: 1,
            rgba: vec![255, 0, 0, 255],
        });
        let mut images = ImageMap::new();
        images.insert(1, Some(image));
        let mut image_node = node(
            1,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 20.0,
                height: 12.0,
            },
            Vec::new(),
        );
        image_node.style.border_radius =
            [CornerRadius::new(RadiusValue::Percent(0.5), RadiusValue::Percent(0.25)); 4];
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 20.0,
                height: 12.0,
            },
            vec![image_node],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(20, 12, 0x0000_00ff);
        paint_with_images(&root, &mut frame, 0.0, &font, &images);
        assert_eq!(frame.pixels[0], 0x0000_00ff);
        assert_eq!(frame.pixels[2 * frame.width], 0x00ff_0000);
    }

    #[test]
    fn image_sampling_respects_clip_and_scroll_offset() {
        let image = Arc::new(DecodedImage {
            density: 1.0,
            width: 3,
            height: 1,
            rgba: vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255],
        });
        let mut images = ImageMap::new();
        images.insert(1, Some(image));
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 3.0,
                height: 3.0,
            },
            vec![node(
                1,
                Rect {
                    x: -1.0,
                    y: 2.0,
                    width: 3.0,
                    height: 1.0,
                },
                Vec::new(),
            )],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(3, 3, 0x00ff_ffff);
        paint_with_images(&root, &mut frame, 1.0, &font, &images);
        assert_eq!(frame.pixels[3], 0x0000_ff00);
        assert_eq!(frame.pixels[4], 0x0000_00ff);
        assert_eq!(frame.pixels[5], 0x00ff_ffff);
    }

    #[test]
    fn overflow_is_visible_by_default_and_clipped_only_on_requested_axes() {
        let mut child = node(
            2,
            Rect {
                x: 1.0,
                y: 0.0,
                width: 4.0,
                height: 1.0,
            },
            Vec::new(),
        );
        child.style.background = Some(0x00ff_0000);
        let parent = node(
            1,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 2.0,
                height: 1.0,
            },
            vec![child.clone()],
        );
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 5.0,
                height: 1.0,
            },
            vec![parent.clone()],
        );
        let font = load_default_font().unwrap();
        let mut visible = Frame::new(5, 1, 0x00ff_ffff);
        paint(&root, &mut visible, 0.0, &font);
        assert_eq!(visible.pixels[4], 0x00ff_0000);

        let mut clipped_parent = parent;
        clipped_parent.style.overflow_x = Overflow::Clip;
        let clipped_root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 5.0,
                height: 1.0,
            },
            vec![clipped_parent],
        );
        let mut clipped = Frame::new(5, 1, 0x00ff_ffff);
        paint(&clipped_root, &mut clipped, 0.0, &font);
        assert_eq!(clipped.pixels[1], 0x00ff_0000);
        assert_eq!(clipped.pixels[2], 0x00ff_ffff);
        assert_eq!(clipped.pixels[4], 0x00ff_ffff);

        let mut vertical_child = node(
            2,
            Rect {
                x: 0.0,
                y: 1.0,
                width: 1.0,
                height: 3.0,
            },
            Vec::new(),
        );
        vertical_child.style.background = Some(0x00ff_0000);
        let mut vertical_parent = node(
            1,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 2.0,
            },
            vec![vertical_child],
        );
        vertical_parent.style.overflow_y = Overflow::Clip;
        let vertical_root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 1.0,
                height: 4.0,
            },
            vec![vertical_parent],
        );
        let mut vertical = Frame::new(1, 4, 0x00ff_ffff);
        paint(&vertical_root, &mut vertical, 0.0, &font);
        assert_eq!(vertical.pixels[1], 0x00ff_0000);
        assert_eq!(vertical.pixels[2], 0x00ff_ffff);
        assert_eq!(vertical.pixels[3], 0x00ff_ffff);
    }

    #[test]
    fn native_controls_paint_distinct_backgrounds_and_text() {
        let mut input = node(
            1,
            Rect {
                x: 1.0,
                y: 1.0,
                width: 12.0,
                height: 8.0,
            },
            Vec::new(),
        );
        input.control = Some(ControlKind::TextInput { disabled: false });
        input.text = Some("x".to_string());
        let mut button = node(
            2,
            Rect {
                x: 15.0,
                y: 1.0,
                width: 12.0,
                height: 8.0,
            },
            Vec::new(),
        );
        button.control = Some(ControlKind::Button { disabled: true });
        button.text = Some("x".to_string());
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 30.0,
                height: 10.0,
            },
            vec![input, button],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(30, 10, 0x0000_00ff);
        paint(&root, &mut frame, 0.0, &font);
        assert_eq!(frame.pixels[2 + 2 * frame.width], 0x00ff_ffff);
        assert_eq!(frame.pixels[16 + 2 * frame.width], 0x00e0_e0e0);
        assert_ne!(frame.pixels[2 + 3 * frame.width], 0x0000_00ff);
    }

    #[test]
    fn checkbox_and_radio_marks_are_deterministic_and_disabled() {
        let mut checkbox = node(
            1,
            Rect {
                x: 1.0,
                y: 1.0,
                width: 16.0,
                height: 16.0,
            },
            Vec::new(),
        );
        checkbox.control = Some(ControlKind::Checkbox {
            disabled: false,
            checked: true,
        });
        let mut radio = node(
            2,
            Rect {
                x: 20.0,
                y: 1.0,
                width: 16.0,
                height: 16.0,
            },
            Vec::new(),
        );
        radio.control = Some(ControlKind::Radio {
            disabled: true,
            checked: true,
        });
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 40.0,
                height: 20.0,
            },
            vec![checkbox, radio],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(40, 20, 0x0000_00ff);
        paint(&root, &mut frame, 0.0, &font);
        assert_ne!(frame.pixels[8 + 8 * frame.width], 0x00ff_ffff);
        assert_ne!(frame.pixels[28 + 9 * frame.width], 0x00e0_e0e0);
        assert_eq!(frame.pixels[22 + 2 * frame.width], 0x00e0_e0e0);
    }

    #[test]
    fn oversized_radio_control_only_rasterizes_visible_pixels() {
        let mut radio = node(
            1,
            Rect {
                x: -4_000_000.0,
                y: -4_000_000.0,
                width: 8_000_000.0,
                height: 8_000_000.0,
            },
            Vec::new(),
        );
        radio.control = Some(ControlKind::Radio {
            disabled: false,
            checked: true,
        });
        let root = node(
            0,
            Rect {
                x: 0.0,
                y: 0.0,
                width: 8.0,
                height: 8.0,
            },
            vec![radio],
        );
        let font = load_default_font().unwrap();
        let mut frame = Frame::new(8, 8, 0x00ff_ffff);
        paint(&root, &mut frame, 0.0, &font);
        assert_ne!(frame.pixels[0], 0x00ff_ffff);
    }
}

/// Draw one line of browser-chrome text clipped to `[left, right) × [top, bottom)`.
/// `y` is the top of the em box (the baseline sits at `y + size`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_text_clip(
    frame: &mut Frame,
    text: &str,
    x: f32,
    y: f32,
    size: f32,
    color: u32,
    font: &FontBook,
    clip: (i32, i32, i32, i32),
    bold: bool,
) {
    let (left, top, right, bottom) = clip;
    draw_text_styled_clipped(
        frame,
        text,
        x,
        y,
        size,
        color,
        font,
        FontFamily::SansSerif,
        Clip {
            left,
            top,
            right,
            bottom,
        },
        bold,
        false,
        0.0,
        0.0,
    );
}

/// Width of `text` in browser-chrome sans-serif at `size`.
pub(crate) fn measure_text(text: &str, size: f32, font: &FontBook) -> f32 {
    text.chars()
        .map(|ch| font.advance(ch, size, FontFamily::SansSerif).max(0.0))
        .sum()
}
