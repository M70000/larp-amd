//! Panels of text the layer draws over the frame it presents: the settings
//! menu (`larp_hle::settings`) in the middle, the performance panel
//! ([`perf`]) in the top left corner, and the pipelines' progress
//! (`crate::pipeline`) in the middle of the top, each shown and hidden on
//! its own.
//! Drawn on the host side, at the output size, after the title's frame is
//! copied into the swap chain's buffer.
//!
//! A panel is opaque. It is drawn into pixels on the processor once per
//! change of its content, into an upload buffer of its own, and each
//! present while it shows copies that buffer into the back buffer
//! (`CopyTextureRegion`). AMD's swap chain composites the same prepared
//! panels over both the real and the interpolated frame. With none shown,
//! the present reads one flag and nothing else is done.

mod font;
pub mod perf;

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The colour of a span of text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Heading,
    Text,
    Dim,
    /// A value as it stands.
    Value,
    /// A value fixed elsewhere (by the environment).
    Fixed,
    /// "Takes effect at once".
    Now,
    /// "Takes effect at the next start".
    Later,
    /// A colour of its own (the performance panel's memory pools).
    Rgb([u8; 3]),
}

/// What a row is, which sets its height and its background.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Band {
    Plain,
    /// The panel's title row.
    Title,
    /// The row the cursor is on.
    Selected,
    /// A thin row with a line across.
    Rule,
    /// A bar graph across the row, oldest bar first, the newest against
    /// the right margin: each bar's height (255 the row's) and colour.
    /// Its spans are not drawn.
    Bars(Vec<(u8, Tone)>),
    /// A row of two lines' height whose first span is drawn at twice the
    /// size (each of its characters takes two columns); the other spans
    /// stand on its baseline.
    Head,
    /// A thin bar across the row, `thick` pixels high before scaling, a
    /// pixel below the row's top: a dim track, the parts laid on it from
    /// the left (each's length in 65,535ths of the track, and its colour),
    /// and a light mark across the row's height at `mark` (the same
    /// scale). The row is three pixels higher than the bar. Its spans are
    /// not drawn.
    Meter { parts: Vec<(u16, [u8; 3])>, mark: Option<u16>, thick: u8 },
}

/// Text at a column of the panel's grid.
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub column: u16,
    pub text: String,
    pub tone: Tone,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub band: Band,
    pub spans: Vec<Span>,
}

/// A panel: rows of spans on a grid `columns` characters wide (what is
/// past the edge is cut).
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub columns: u16,
    pub rows: Vec<Row>,
}

/// A place a panel is drawn at, each with a panel of its own: the middle
/// of the output (the menu's, [`show`]), its top left corner
/// ([`show_in_corner`]) and the middle of its top ([`show_at_top`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Middle = 0,
    Corner = 1,
    Top = 2,
}

const PLACES: [Place; 3] = [Place::Middle, Place::Corner, Place::Top];

/// A place's panel: whether it shows, and the panel with its number (one
/// more at each show, over all places).
struct Slot {
    shown: AtomicBool,
    panel: Mutex<Option<(u64, Panel)>>,
}

static SLOTS: [Slot; 3] = [const { Slot { shown: AtomicBool::new(false), panel: Mutex::new(None) } }; 3];
/// Whether any panel shows: the one thing the present reads while none does.
static SHOWN: AtomicBool = AtomicBool::new(false);
/// Held while a place's flag and [`SHOWN`] change together, so that one
/// place hiding does not clear [`SHOWN`] while the other is being shown.
static CHANGING: Mutex<()> = Mutex::new(());
static NUMBER: AtomicU64 = AtomicU64::new(0);

fn put(place: Place, panel: Panel) {
    let slot = &SLOTS[place as usize];
    let number = NUMBER.fetch_add(1, Ordering::Relaxed) + 1;
    *slot.panel.lock().unwrap_or_else(|e| e.into_inner()) = Some((number, panel));
    let _changing = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    slot.shown.store(true, Ordering::Release);
    SHOWN.store(true, Ordering::Release);
}

fn take_away(place: Place) {
    let _changing = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    SLOTS[place as usize].shown.store(false, Ordering::Release);
    SHOWN.store(SLOTS.iter().any(|s| s.shown.load(Ordering::Acquire)), Ordering::Release);
}

/// Shows `panel` in the middle from the next present on, in place of the
/// one shown there.
pub fn show(panel: Panel) {
    put(Place::Middle, panel);
}

/// Shows no panel in the middle from the next present on.
pub fn hide() {
    take_away(Place::Middle);
}

/// Shows `panel` in the top left corner from the next present on, in place
/// of the one shown there.
pub(crate) fn show_in_corner(panel: Panel) {
    put(Place::Corner, panel);
}

/// Shows no panel in the corner from the next present on.
pub(crate) fn hide_corner() {
    take_away(Place::Corner);
}

/// Shows `panel` in the middle of the top from the next present on, in
/// place of the one shown there.
pub(crate) fn show_at_top(panel: Panel) {
    put(Place::Top, panel);
}

/// Shows no panel at the top from the next present on.
pub(crate) fn hide_top() {
    take_away(Place::Top);
}

/// Whether a panel is to be drawn.
pub(crate) fn shown() -> bool {
    SHOWN.load(Ordering::Acquire)
}

/// A cell of the grid before scaling: the smoothed glyph (10 x 18) and a
/// pixel of space on either side and below it.
const CELL_W: u32 = 12;
const GLYPH_H: u32 = 18;
/// Rows' heights before scaling, and the panel's margin.
const ROW_H: u32 = 27;
const TITLE_H: u32 = 38;
const RULE_H: u32 = 13;
const MARGIN: u32 = 22;

/// How a panel is drawn: the scale of its pixels, and its spacing before
/// scaling.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    /// Pixels of the picture for one before scaling; need not be whole.
    scale: f32,
    /// Around the rows, and between the panel's sides and its text.
    margin: u32,
    /// A plain row's height.
    row: u32,
    /// A line around the panel (used only by the opaque fallback path).
    border: bool,
}

impl Look {
    /// The settings menu's, at a whole scale.
    fn menu(scale: u32) -> Look {
        Look { scale: scale as f32, margin: MARGIN, row: ROW_H, border: false }
    }

    /// The corner panel's: closer set, with generous margin for rounded glass corners.
    fn corner(scale: f32) -> Look {
        Look { scale, margin: 16, row: 22, border: false }
    }

    /// A length before scaling, in the picture's pixels.
    fn px(&self, v: u32) -> u32 {
        (v as f32 * self.scale).round() as u32
    }
}

const FALLBACK_BG: [u8; 3] = [14, 17, 26];
const BORDER: [u8; 3] = [88, 134, 198];
const MARK: [u8; 3] = [248, 251, 255];

fn tone(tone: Tone) -> [u8; 3] {
    match tone {
        Tone::Heading => [248, 251, 255],
        Tone::Text => [226, 232, 245],
        Tone::Dim => [156, 170, 194],
        Tone::Value => [114, 224, 255],
        Tone::Fixed => [255, 192, 114],
        Tone::Now => [110, 236, 168],
        Tone::Later => [255, 186, 112],
        Tone::Rgb(colour) => colour,
    }
}

fn row_height(band: &Band, look: &Look) -> u32 {
    match band {
        Band::Title => TITLE_H,
        Band::Rule => RULE_H,
        Band::Bars(_) | Band::Head => 2 * look.row,
        Band::Meter { thick, .. } => u32::from(*thick) + 4,
        Band::Plain | Band::Selected => look.row,
    }
}

/// Where the first row starts before scaling: a title row flush with the
/// frosted card top (rounded-clipped in the glass shader), any other a margin below it.
fn top(panel: &Panel, look: &Look) -> u32 {
    if panel.rows.first().is_some_and(|r| r.band == Band::Title) { 0 } else { look.margin }
}

/// The panel's size in pixels before scaling.
fn size(panel: &Panel, look: &Look) -> (u32, u32) {
    let width = 2 * look.margin + u32::from(panel.columns) * CELL_W;
    let height = top(panel, look) + look.margin + panel.rows.iter().map(|r| row_height(&r.band, look)).sum::<u32>();
    (width, height)
}

/// The largest whole scale at which the menu's panel fits the output, from
/// one for each 1080 rows of it; 0 if it does not fit at 1.
fn scale(panel: &Panel, width: u32, height: u32) -> u32 {
    let (w, h) = size(panel, &Look::menu(1));
    let mut s = (height / 1080).max(1);
    while s > 0 && (w * s > width || h * s > height) {
        s -= 1;
    }
    s
}

/// A panel drawn: `width` x `height` pixels, straight RGBA, rows top to bottom.
/// Transparent pixels (`a == 0`) reveal the frosted glass backdrop rendered in GPU.
pub(crate) struct Picture {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) pixels: Vec<[u8; 4]>,
}

/// Porter-Duff source-over composite of straight-alpha `src` over `dst`.
#[inline]
fn blend_over(dst: [u8; 4], src: [u8; 4]) -> [u8; 4] {
    let sa = f32::from(src[3]) / 255.0;
    if sa <= 0.0 {
        return dst;
    }
    if sa >= 1.0 {
        return src;
    }
    let da = f32::from(dst[3]) / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 1e-6 {
        return [0, 0, 0, 0];
    }
    let inv = 1.0 / out_a;
    let r = (f32::from(src[0]) * sa + f32::from(dst[0]) * da * (1.0 - sa)) * inv;
    let g = (f32::from(src[1]) * sa + f32::from(dst[1]) * da * (1.0 - sa)) * inv;
    let b = (f32::from(src[2]) * sa + f32::from(dst[2]) * da * (1.0 - sa)) * inv;
    [
        r.round().clamp(0.0, 255.0) as u8,
        g.round().clamp(0.0, 255.0) as u8,
        b.round().clamp(0.0, 255.0) as u8,
        (out_a * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

/// Draws `panel` as `look` has it onto a transparent RGBA surface so the GPU
/// glassmorphism shader composites frosted blur, rounded edges, inner glow,
/// and iridescent rim lighting cleanly behind it.
fn raster(panel: &Panel, look: Look) -> Picture {
    let (w, h) = size(panel, &look);
    let px = |v: u32| look.px(v);
    let (width, height) = (px(w).max(1), px(h).max(1));
    let one = px(1).max(1);
    let mut pixels = vec![[0u8, 0, 0, 0]; (width * height) as usize];
    let blend_rect = |pixels: &mut [[u8; 4]], x0: u32, y0: u32, x1: u32, y1: u32, colour: [u8; 4]| {
        let (x0, x1) = (x0.min(width), x1.min(width));
        for y in y0..y1.min(height) {
            let row = (y * width) as usize;
            for x in x0..x1 {
                let idx = row + x as usize;
                pixels[idx] = blend_over(pixels[idx], colour);
            }
        }
    };
    if look.border {
        let b = [BORDER[0], BORDER[1], BORDER[2], 210];
        blend_rect(&mut pixels, 0, 0, width, one, b);
        blend_rect(&mut pixels, 0, height - one, width, height, b);
        blend_rect(&mut pixels, 0, 0, one, height, b);
        blend_rect(&mut pixels, width - one, 0, width, height, b);
    }
    let mut y = top(panel, &look);
    // Text, drawn once the bands are down: column, top before scaling, the
    // glyphs' size (1, or 2 for a head row's first span), text, colour.
    let mut texts: Vec<(u32, u32, u32, &str, [u8; 3])> = Vec::new();
    for row in &panel.rows {
        let rh = row_height(&row.band, &look);
        let (y0, y1) = (px(y), px(y + rh));
        match &row.band {
            Band::Title => {
                // Sleek frosted translucent glass header with subtle vertical sheen
                // and an iridescent cyan-to-violet luminous bottom hairline.
                let span_y = y1.saturating_sub(y0).max(1);
                for py in y0..y1.min(height) {
                    let t = (py - y0) as f32 / span_y as f32;
                    let a = (30.0 - 16.0 * t).round().clamp(10.0, 34.0) as u8;
                    let row_off = (py * width) as usize;
                    for px_x in 0..width {
                        let u = px_x as f32 / width.max(1) as f32;
                        let r = (180.0 + 48.0 * u).round() as u8;
                        let g = (224.0 - 34.0 * u).round() as u8;
                        let b = 255u8;
                        pixels[row_off + px_x as usize] = blend_over(pixels[row_off + px_x as usize], [r, g, b, a]);
                    }
                }
                let line_y0 = y1.saturating_sub(one);
                for py in line_y0..y1.min(height) {
                    let row_off = (py * width) as usize;
                    for px_x in 0..width {
                        let u = px_x as f32 / width.max(1) as f32;
                        let edge_fade = (1.0 - (2.0 * u - 1.0).abs().powi(4)).clamp(0.25, 1.0);
                        let r = (88.0 + 130.0 * u).round().clamp(0.0, 255.0) as u8;
                        let g = (218.0 - 92.0 * u + 40.0 * (u * (1.0 - u))).round().clamp(0.0, 255.0) as u8;
                        let b = (255.0 - 36.0 * u).round().clamp(0.0, 255.0) as u8;
                        let a = (118.0 * edge_fade).round() as u8;
                        pixels[row_off + px_x as usize] = blend_over(pixels[row_off + px_x as usize], [r, g, b, a]);
                    }
                }
            }
            Band::Selected => {
                // Rounded frosted-cyan glass pill selection with bright left accent bar
                // and crisp top inner specular highlight.
                let pad_x = px(look.margin / 2);
                let x0 = pad_x.min(width);
                let x1 = width.saturating_sub(pad_x).max(x0);
                let pill_w = x1.saturating_sub(x0) as f32;
                let pill_h = y1.saturating_sub(y0) as f32;
                let r = (pill_h * 0.28).clamp(4.0, 10.0);
                let accent_w = (3.0 * look.scale).clamp(2.0, 5.0);
                let cx = x0 as f32 + pill_w * 0.5;
                let cy = y0 as f32 + pill_h * 0.5;
                let bx = (pill_w * 0.5 - r).max(0.0);
                let by = (pill_h * 0.5 - r).max(0.0);
                for py in y0..y1.min(height) {
                    let row_off = (py * width) as usize;
                    let dy = (py as f32 + 0.5 - cy).abs() - by;
                    let v = (py - y0) as f32 / pill_h.max(1.0);
                    for px_x in x0..x1.min(width) {
                        let dx = (px_x as f32 + 0.5 - cx).abs() - bx;
                        let sd = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
                        let cov = (0.5 - sd).clamp(0.0, 1.0);
                        if cov <= 0.0 {
                            continue;
                        }
                        let u = (px_x - x0) as f32 / pill_w.max(1.0);
                        let local_x = (px_x - x0) as f32;
                        let col = if local_x < accent_w {
                            [110, 224, 255, (230.0 * cov).round() as u8]
                        } else {
                            // Subtle cyan -> indigo translucent pill body + rim highlight.
                            let rim = (-sd.abs() * 1.4).exp();
                            let top_hi = (1.0 - v * 2.4).clamp(0.0, 1.0);
                            let base_a = (68.0 - 18.0 * u + 32.0 * rim + 20.0 * top_hi) * cov;
                            let cr = (86.0 + 54.0 * u + 50.0 * rim).min(255.0) as u8;
                            let cg = (176.0 - 28.0 * u + 55.0 * rim).min(255.0) as u8;
                            let cb = 255u8;
                            [cr, cg, cb, base_a.round().clamp(0.0, 255.0) as u8]
                        };
                        pixels[row_off + px_x as usize] = blend_over(pixels[row_off + px_x as usize], col);
                    }
                }
            }
            Band::Rule => {
                let line = px(y + rh / 2);
                let left = px(look.margin);
                let right = width.saturating_sub(left);
                let span_w = right.saturating_sub(left).max(1) as f32;
                for py in line..(line + one).min(height) {
                    let row_off = (py * width) as usize;
                    for px_x in left..right.min(width) {
                        let u = (px_x - left) as f32 / span_w;
                        let fade = (1.0 - (2.0 * u - 1.0).abs().powi(6)).clamp(0.2, 1.0);
                        let a = (48.0 * fade).round() as u8;
                        pixels[row_off + px_x as usize] = blend_over(pixels[row_off + px_x as usize], [216, 228, 255, a]);
                    }
                }
            }
            Band::Bars(bars) => {
                // Translucent baseline and vibrant frametime bars with crisp top sheen.
                let (left, right) = (look.margin, w - look.margin);
                let base = y + rh - 1;
                blend_rect(&mut pixels, px(left), px(base), px(right), y1, [216, 228, 255, 58]);
                let shown = bars.len().min(((right - left) / 3) as usize);
                let mut x = right - shown as u32 * 3;
                for &(tall, tone_of) in &bars[bars.len() - shown..] {
                    let bar = (u32::from(tall) * (rh - 2) / 255).max(u32::from(tall > 0));
                    let c = tone(tone_of);
                    let (bx0, by0, bx1, by1) = (px(x), px(base - bar), px(x + 2), px(base));
                    blend_rect(&mut pixels, bx0, by0, bx1, by1, [c[0], c[1], c[2], 228]);
                    // Subtle luminous cap on top of each bar.
                    let cap_y1 = (by0 + one).min(by1);
                    blend_rect(
                        &mut pixels,
                        bx0,
                        by0,
                        bx1,
                        cap_y1,
                        [c[0].saturating_add(36), c[1].saturating_add(36), c[2].saturating_add(36), 250],
                    );
                    x += 3;
                }
                y += rh;
                continue;
            }
            Band::Meter { parts, mark, thick } => {
                let (left, right) = (px(look.margin), px(w - look.margin));
                let (mtop, bottom) = (px(y + 1), px(y + 1 + u32::from(*thick)));
                let bottom = bottom.max(mtop + 1);
                blend_rect(&mut pixels, left, mtop, right, bottom, [225, 235, 255, 34]);
                let along = |at: u64| left + (at * u64::from(right - left) / u64::from(u16::MAX)) as u32;
                let mut at = 0u64;
                for &(len, colour) in parts {
                    let next = (at + u64::from(len)).min(u64::from(u16::MAX));
                    blend_rect(&mut pixels, along(at), mtop, along(next), bottom, [colour[0], colour[1], colour[2], 235]);
                    at = next;
                }
                if let Some(mark) = mark {
                    let x = along(u64::from(*mark)).min(right - one);
                    blend_rect(&mut pixels, x, y0, x + one, y1, [MARK[0], MARK[1], MARK[2], 245]);
                }
                y += rh;
                continue;
            }
            Band::Plain | Band::Head => {}
        }
        // Glyphs sit in the middle of their row. In a head row the first
        // span's are twice the size and the others stand on its baseline (a
        // glyph's is 14 of its 18 rows down).
        let head = row.band == Band::Head;
        let first = y + rh.saturating_sub(GLYPH_H * if head { 2 } else { 1 }) / 2;
        for (n, span) in row.spans.iter().enumerate() {
            let (big, at) = match (head, n) {
                (true, 0) => (2, first),
                (true, _) => (1, first + 14),
                (false, _) => (1, first),
            };
            texts.push((u32::from(span.column), at, big, span.text.as_str(), tone(span.tone)));
        }
        y += rh;
    }
    let is_zh_tw = larp_core::i18n::language() == "zh-TW";
    let shadow_dy = one;
    for (column, top, big, text, colour) in texts {
        let mut col = column;
        for c in text.chars() {
            let cw = larp_core::i18n::char_width(c) as u32 * big;
            if col + cw > u32::from(panel.columns) {
                break;
            }
            if c == ' ' {
                col += cw;
                continue;
            }
            if c.is_ascii() || font::own(c) {
                let glyph = font::glyph(c);
                let left = look.margin + col * CELL_W + big;
                // The picture's pixels for one of the glyph's.
                let k = look.scale * big as f32;
                let (x0, y0) = (px(left), px(top));
                let x1 = px(left + glyph[0].len() as u32 * big).min(width);
                let y1 = px(top + GLYPH_H * big).min(height);
                for py in y0..y1 {
                    let (v0, v1) = ((py - y0) as f32 / k, (py + 1 - y0) as f32 / k);
                    for px_x in x0..x1 {
                        let (u0, u1) = ((px_x - x0) as f32 / k, (px_x + 1 - x0) as f32 / k);
                        let mut cover = 0.0f32;
                        for gy in (v0 as usize)..glyph.len().min(v1.ceil() as usize) {
                            let tall = v1.min(gy as f32 + 1.0) - v0.max(gy as f32);
                            for gx in (u0 as usize)..glyph[gy].len().min(u1.ceil() as usize) {
                                if glyph[gy][gx] {
                                    cover += tall * (u1.min(gx as f32 + 1.0) - u0.max(gx as f32));
                                }
                            }
                        }
                        let cover = (cover / ((u1 - u0) * (v1 - v0))).clamp(0.0, 1.0);
                        if cover > 0.0 {
                            let sy = py + shadow_dy;
                            if sy < height {
                                let sat = (sy * width + px_x) as usize;
                                let sa = (cover * 150.0).round().clamp(0.0, 255.0) as u8;
                                pixels[sat] = blend_over(pixels[sat], [6, 8, 16, sa]);
                            }
                            let at = (py * width + px_x) as usize;
                            let fa = (cover * 255.0).round().clamp(0.0, 255.0) as u8;
                            pixels[at] = blend_over(pixels[at], [colour[0], colour[1], colour[2], fa]);
                        }
                    }
                }
            } else {
                let left = look.margin + col * CELL_W;
                let (x0, y0) = (px(left), px(top));
                let cell_w_px = px(cw * CELL_W).max(1);
                let cell_h_px = px(GLYPH_H * big).max(1);
                if let Some(mask) = font::rasterize_unicode(c, cell_w_px, cell_h_px, is_zh_tw) {
                    let x1 = (x0 + cell_w_px).min(width);
                    let y1 = (y0 + cell_h_px).min(height);
                    for py in y0..y1 {
                        let my = (py - y0) as usize;
                        for px_x in x0..x1 {
                            let mx = (px_x - x0) as usize;
                            let alpha = mask[my * cell_w_px as usize + mx];
                            if alpha > 0 {
                                let sy = py + shadow_dy;
                                if sy < height {
                                    let sat = (sy * width + px_x) as usize;
                                    let sa = ((u32::from(alpha) * 150) / 255) as u8;
                                    pixels[sat] = blend_over(pixels[sat], [6, 8, 16, sa]);
                                }
                                let at = (py * width + px_x) as usize;
                                pixels[at] = blend_over(pixels[at], [colour[0], colour[1], colour[2], alpha]);
                            }
                        }
                    }
                }
            }
            col += cw;
        }
    }
    Picture {
        width,
        height,
        pixels,
    }
}

/// How a back buffer's texel is laid out (used by the opaque fallback path).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Texel {
    Rgba8,
    Bgra8,
    Rgb10a2,
    /// Four half floats; the colours are made linear.
    Rgba16f,
}

impl Texel {
    pub(crate) fn bytes(self) -> usize {
        if self == Texel::Rgba16f { 8 } else { 4 }
    }
}

/// An f32 in [0, 1] as an IEEE half (normal values and zero only).
fn half(v: f32) -> u16 {
    if v <= 0.0 {
        return 0;
    }
    let bits = v.to_bits();
    let exp = ((bits >> 23) & 0xFF) as i32 - 127 + 15;
    if exp <= 0 {
        return 0;
    }
    ((exp as u16) << 10) | ((bits >> 13) & 0x3FF) as u16
}

/// Writes `picture` into `to` as straight `R8G8B8A8_UNORM` for the GPU
/// glassmorphism compositor.
///
/// # Safety
/// `to` must be writable for `pitch * picture.height` bytes, and `pitch`
/// at least `picture.width * 4`.
unsafe fn encode_rgba8(picture: &Picture, to: *mut u8, pitch: usize) {
    let w = picture.width as usize;
    for y in 0..picture.height as usize {
        let row = &picture.pixels[y * w..(y + 1) * w];
        // SAFETY: inside the caller's rows.
        let out = unsafe { to.add(y * pitch) };
        // SAFETY: `[u8; 4]` has alignment 1 and size 4; row fits within `pitch`.
        unsafe { std::ptr::copy_nonoverlapping(row.as_ptr().cast::<u8>(), out, w * 4) };
    }
}

/// Fallback opaque encoder: composites `picture` over [`FALLBACK_BG`] and
/// writes into `to`, rows `pitch` bytes apart, as `texel`s.
///
/// # Safety
/// `to` must be writable for `pitch * picture.height` bytes, and `pitch`
/// at least `picture.width * texel.bytes()`.
pub(crate) unsafe fn encode(picture: &Picture, texel: Texel, to: *mut u8, pitch: usize) {
    let linear = |v: u8| {
        let c = f32::from(v) / 255.0;
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let bg = [FALLBACK_BG[0], FALLBACK_BG[1], FALLBACK_BG[2], 255];
    for y in 0..picture.height as usize {
        let row = &picture.pixels[y * picture.width as usize..(y + 1) * picture.width as usize];
        // SAFETY: inside the caller's rows.
        let out = unsafe { to.add(y * pitch) };
        for (x, &rgba) in row.iter().enumerate() {
            let [r, g, b, _] = blend_over(bg, rgba);
            // SAFETY: as above; `x` is below the width.
            unsafe {
                match texel {
                    Texel::Rgba8 => out
                        .add(4 * x)
                        .cast::<[u8; 4]>()
                        .write_unaligned([r, g, b, 255]),
                    Texel::Bgra8 => out
                        .add(4 * x)
                        .cast::<[u8; 4]>()
                        .write_unaligned([b, g, r, 255]),
                    Texel::Rgb10a2 => {
                        let ten = |v: u8| u32::from(v) * 1023 / 255;
                        let v = ten(r) | ten(g) << 10 | ten(b) << 20 | 3 << 30;
                        out.add(4 * x).cast::<u32>().write_unaligned(v);
                    }
                    Texel::Rgba16f => {
                        let v = [half(linear(r)), half(linear(g)), half(linear(b)), half(1.0)];
                        out.add(8 * x).cast::<[u16; 4]>().write_unaligned(v);
                    }
                }
            }
        }
    }
}

/// The panel to draw at `place`: its number, its picture and the look it
/// was drawn with (`look_of` gives it, or none if the panel does not fit),
/// unless it is the one numbered `drawn`. Drawn outside the place's lock,
/// which [`show`] takes.
fn picture(place: Place, drawn: u64, look_of: impl FnOnce(&Panel) -> Option<Look>) -> Option<(u64, Picture, Look)> {
    let (number, panel) = {
        let panel = SLOTS[place as usize].panel.lock().unwrap_or_else(|e| e.into_inner());
        let (number, panel) = panel.as_ref()?;
        if *number == drawn {
            return None;
        }
        (*number, panel.clone())
    };
    let look = look_of(&panel)?;
    Some((number, raster(&panel, look), look))
}

pub(crate) use copy::{PreparedPanels, prepare, record};

/// GPU-accelerated 3D Glassmorphism compositor for overlay panels:
/// samples the live backbuffer behind each panel, applies a two-ring frosted
/// backdrop blur inside an anti-aliased rounded SDF box, layers a dark
/// translucent glass surface with iridescent cyan–violet–amber rim border,
/// inner glow, specular bevel, and soft outer drop shadow, and composites the
/// sharp 1:1 RGBA UI layer on top.
mod glass {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};

    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    /// Padding (in pixels) around each panel for soft drop shadow & outer halo.
    pub(super) const PAD: u32 = 24;

    pub(super) const SOURCE: &str = r#"
Texture2D<float4> backdrop : register(t0);
Texture2D<float4> panel_tex : register(t1);
SamplerState linear_clamp : register(s0);

cbuffer Params : register(b0) {
    float patch_w;
    float patch_h;
    float bg_w;
    float bg_h;
    float pad_l;
    float pad_t;
    float panel_w;
    float panel_h;
    float radius;
    float blur_radius;
    float paper_white;
    uint flags;
};

struct Corner {
    float4 at : SV_Position;
    float2 uv : TEXCOORD0;
};

Corner corner(uint i : SV_VertexID) {
    Corner c;
    c.uv = float2(float(i & 1), float(i >> 1)) * 2.0;
    c.at = float4(c.uv.x * 2.0 - 1.0, 1.0 - c.uv.y * 2.0, 0.0, 1.0);
    return c;
}

float3 pq_to_linear(float3 pq) {
    float3 p = pow(max(pq, 0.0), 1.0 / 78.84375);
    float3 num = max(p - 0.8359375, 0.0);
    float3 den = max(18.8515625 - 18.6875 * p, 1e-6);
    return pow(num / den, 1.0 / 0.1593017578125) * 10000.0;
}

float3 linear_to_pq(float3 nits) {
    float3 y = saturate(nits / 10000.0);
    float3 p = pow(y, 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * p) / (1.0 + 18.6875 * p), 78.84375);
}

float3 bt2020_to_709(float3 c) {
    return float3(
         1.6604910 * c.r - 0.5876411 * c.g - 0.0728499 * c.b,
        -0.1245505 * c.r + 1.1328999 * c.g - 0.0083494 * c.b,
        -0.0181508 * c.r - 0.1005789 * c.g + 1.1187297 * c.b
    );
}

float3 bt709_to_2020(float3 c) {
    return float3(
        0.6274039 * c.r + 0.3292830 * c.g + 0.0433131 * c.b,
        0.0690973 * c.r + 0.9195404 * c.g + 0.0113623 * c.b,
        0.0163914 * c.r + 0.0880133 * c.g + 0.8955953 * c.b
    );
}

float3 to_display(float3 c) {
    if ((flags & 1u) != 0u) {
        float3 lin2020 = pq_to_linear(c) / max(paper_white, 80.0);
        return pow(saturate(bt2020_to_709(lin2020)), 1.0 / 2.2);
    }
    if ((flags & 2u) != 0u) {
        return pow(saturate(c), 1.0 / 2.2);
    }
    return saturate(c);
}

float3 from_display(float3 c) {
    if ((flags & 1u) != 0u) {
        float3 lin709 = pow(saturate(c), 2.2);
        return linear_to_pq(bt709_to_2020(lin709) * max(paper_white, 80.0));
    }
    if ((flags & 2u) != 0u) {
        return pow(saturate(c), 2.2);
    }
    return saturate(c);
}

float sdRoundedBox(float2 p, float2 b, float r) {
    float2 q = abs(p) - b + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

float3 sample_bg(float2 px) {
    float2 clamped = clamp(px, float2(0.5, 0.5), float2(patch_w - 0.5, patch_h - 0.5));
    return to_display(backdrop.SampleLevel(linear_clamp, clamped / float2(bg_w, bg_h), 0.0).rgb);
}

float3 frosted_blur(float2 px, float r) {
    float3 acc = sample_bg(px) * 0.16;
    float wsum = 0.16;
    // Ring 1: 8 taps at 0.45 * r
    float r1 = r * 0.45;
    [unroll]
    for (int i = 0; i < 8; ++i) {
        float a = float(i) * 0.78539816 + 0.25;
        float2 off = float2(cos(a), sin(a)) * r1;
        acc += sample_bg(px + off) * 0.055;
        wsum += 0.055;
    }
    // Ring 2: 16 taps at 1.0 * r
    [unroll]
    for (int j = 0; j < 16; ++j) {
        float a = float(j) * 0.39269908 + 0.11;
        float2 off = float2(cos(a), sin(a)) * r;
        acc += sample_bg(px + off) * 0.025;
        wsum += 0.025;
    }
    float3 blurred = acc / wsum;
    // Gentle vibrancy boost so scene colors glow softly through dark frosted glass.
    float lum = dot(blurred, float3(0.2126, 0.7152, 0.0722));
    return saturate(lerp(float3(lum, lum, lum), blurred, 1.16));
}

float hash12(float2 p) {
    float3 p3 = frac(float3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return frac((p3.x + p3.y) * p3.z);
}

float4 texel(Corner c) : SV_Target {
    float2 p_local = c.uv * float2(patch_w, patch_h);
    float2 half_size = float2(panel_w, panel_h) * 0.5;
    float2 center = float2(pad_l, pad_t) + half_size;
    float2 rel = p_local - center;
    float d = sdRoundedBox(rel, half_size, radius);
    float inside = smoothstep(0.75, -0.75, d);

    float3 sharp_bg = sample_bg(p_local);
    bool compact = (flags & 4u) != 0u;

    // 4-corner iridescent prism gradient inspired by 3D glass cards:
    // top-left ice cyan -> top-right electric violet -> bottom-left periwinkle -> bottom-right warm amber.
    float2 u = saturate((rel + half_size) / max(float2(panel_w, panel_h), float2(1.0, 1.0)));
    float3 c_tl = float3(0.28, 0.85, 1.00);
    float3 c_tr = float3(0.74, 0.42, 1.00);
    float3 c_bl = float3(0.38, 0.58, 1.00);
    float3 c_br = float3(1.00, 0.60, 0.34);
    float3 irid = lerp(lerp(c_tl, c_tr, u.x), lerp(c_bl, c_br, u.x), u.y);

    // Soft floating drop shadow & subtle outer iridescent halo outside the glass card.
    float sh_off = compact ? 5.0 : 7.0;
    float d_sh = sdRoundedBox(rel - float2(0.0, sh_off), half_size, radius);
    float shadow = exp(-max(d_sh, 0.0) * (compact ? 0.15 : 0.115)) * (compact ? 0.36 : 0.44) * (1.0 - inside);
    float outer_halo = exp(-max(d, 0.0) / (compact ? 4.5 : 6.0)) * (compact ? 0.14 : 0.18) * (1.0 - inside);
    float3 out_col = sharp_bg * (1.0 - shadow) + irid * outer_halo;

    if (inside > 0.001) {
        float3 blurred = frosted_blur(p_local, blur_radius);

        // Dark frosted obsidian tint with subtle diagonal glass sheen.
        float3 glass_tint = lerp(float3(0.052, 0.066, 0.114), float3(0.036, 0.042, 0.074), u.y);
        float tint_amt = compact ? 0.68 : 0.72;
        float sheen = pow(saturate(1.0 - (u.x * 0.55 + u.y * 0.78)), 2.2) * 0.11;
        float3 surface = lerp(blurred, glass_tint, tint_amt) + sheen;

        // Inner glow & 3D glass bevel catch-light along the rounded perimeter.
        float inner_dist = max(-d, 0.0);
        float inner_glow = exp(-inner_dist / (compact ? 11.0 : 15.0)) * (compact ? 0.20 : 0.24);
        float top_bevel = exp(-inner_dist / 3.5) * saturate(1.0 - u.y * 1.45) * 0.16;
        surface += lerp(float3(1.0, 1.0, 1.0), irid, 0.62) * inner_glow
                 + float3(0.88, 0.96, 1.0) * top_bevel;

        // Composite sharp 1:1 foreground UI (text, bars, meters, header, selection pill).
        float2 q = p_local - float2(pad_l, pad_t);
        if (q.x >= 0.0 && q.y >= 0.0 && q.x < panel_w && q.y < panel_h) {
            float4 fg = panel_tex.Load(int3(int(q.x), int(q.y), 0));
            surface = lerp(surface, fg.rgb, fg.a);
        }

        out_col = lerp(out_col, surface, inside);
    }

    // Crisp luminous 3D glass rim border with corner catch-lights.
    float rim_mask = exp(-(d * d) / 1.55);
    float catch_tl = pow(saturate(1.0 - length(u - float2(0.10, 0.08))), 1.6);
    float catch_br = pow(saturate(1.0 - length(u - float2(0.90, 0.92))), 1.6);
    float rim_alpha = saturate(rim_mask * (0.58 + 0.30 * catch_tl + 0.24 * catch_br));
    float3 rim_col = lerp(irid, float3(1.0, 1.0, 1.0), 0.36);
    out_col = lerp(out_col, rim_col, rim_alpha);

    // Subtle 8-bit micro-dither to eliminate banding across smooth glass gradients.
    out_col += (hash12(p_local) - 0.5) / 255.0;

    return float4(from_display(out_col), 1.0);
}
"#;

    const SCRATCH_SLOTS: usize = 4;
    const SRV_PAIRS: u32 = 64;
    const RTV_SLOTS: u32 = 64;

    struct ScratchSlot {
        backdrop: Option<(DXGI_FORMAT, u32, u32, ID3D12Resource)>,
        panel_tex: Option<(u32, u32, ID3D12Resource)>,
        retired: Vec<ID3D12Resource>,
    }

    impl ScratchSlot {
        const fn new() -> Self {
            Self {
                backdrop: None,
                panel_tex: None,
                retired: Vec::new(),
            }
        }
    }

    pub(super) struct GlassPass {
        srvs: ID3D12DescriptorHeap,
        srv_cpu: usize,
        srv_gpu: u64,
        srv_step: u32,
        srv_next: AtomicU32,
        _rtvs: ID3D12DescriptorHeap,
        rtv_cpu: usize,
        rtv_step: u32,
        rtv_next: AtomicU32,
        root: ID3D12RootSignature,
        made: Mutex<Vec<(i32, Option<ID3D12PipelineState>)>>,
        scratch: [Mutex<ScratchSlot>; SCRATCH_SLOTS],
        scratch_next: AtomicU32,
    }

    // SAFETY: D3D12 objects are free-threaded; mutable scratch slots & PSO cache are mutex-guarded.
    unsafe impl Send for GlassPass {}
    // SAFETY: as above.
    unsafe impl Sync for GlassPass {}

    pub(super) fn enabled() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| {
            let off = |k: &str| std::env::var(k).is_ok_and(|v| matches!(v.trim(), "0" | "off" | "false"));
            !(off("AETOS_OVERLAY_GLASS") || off("LARP_OVERLAY_GLASS"))
        })
    }

    pub(super) fn pass(device: &ID3D12Device) -> Option<&'static GlassPass> {
        if !enabled() {
            return None;
        }
        static PASS: OnceLock<Option<GlassPass>> = OnceLock::new();
        PASS.get_or_init(|| match GlassPass::new(device) {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::warn!(error = %e, "overlay glassmorphism pass unavailable; falling back to opaque copy");
                None
            }
        })
        .as_ref()
    }

    fn create_tex2d(device: &ID3D12Device, format: DXGI_FORMAT, w: u32, h: u32) -> windows::core::Result<ID3D12Resource> {
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(w),
            Height: h,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
            ..Default::default()
        };
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: plain default-heap texture creation in COMMON initial state.
        unsafe {
            device.CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COMMON,
                None,
                &mut resource,
            )?;
        }
        resource.ok_or_else(windows::core::Error::empty)
    }

    impl GlassPass {
        fn new(device: &ID3D12Device) -> windows::core::Result<Self> {
            let range = D3D12_DESCRIPTOR_RANGE {
                RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
                NumDescriptors: 2,
                BaseShaderRegister: 0,
                RegisterSpace: 0,
                OffsetInDescriptorsFromTableStart: D3D12_DESCRIPTOR_RANGE_OFFSET_APPEND,
            };
            let params = [
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                    Anonymous: D3D12_ROOT_PARAMETER_0 {
                        DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                            NumDescriptorRanges: 1,
                            pDescriptorRanges: &range,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
                },
                D3D12_ROOT_PARAMETER {
                    ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                    Anonymous: D3D12_ROOT_PARAMETER_0 {
                        Constants: D3D12_ROOT_CONSTANTS {
                            ShaderRegister: 0,
                            RegisterSpace: 0,
                            Num32BitValues: 12,
                        },
                    },
                    ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
                },
            ];
            let sampler = D3D12_STATIC_SAMPLER_DESC {
                Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
                ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
                MaxLOD: f32::MAX,
                ShaderRegister: 0,
                RegisterSpace: 0,
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
                ..Default::default()
            };
            let desc = D3D12_ROOT_SIGNATURE_DESC {
                NumParameters: params.len() as u32,
                pParameters: params.as_ptr(),
                NumStaticSamplers: 1,
                pStaticSamplers: &sampler,
                Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
            };
            // SAFETY: descriptors, root signature, and heap queries on a live device.
            unsafe {
                let mut blob: Option<windows::Win32::Graphics::Direct3D::ID3DBlob> = None;
                D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None)?;
                let blob = blob.ok_or_else(windows::core::Error::empty)?;
                let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
                let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
                let srvs: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                    NumDescriptors: SRV_PAIRS * 2,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })?;
                let rtvs: ID3D12DescriptorHeap = device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                    NumDescriptors: RTV_SLOTS,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                    NodeMask: 0,
                })?;
                Ok(Self {
                    srv_cpu: srvs.GetCPUDescriptorHandleForHeapStart().ptr,
                    srv_gpu: srvs.GetGPUDescriptorHandleForHeapStart().ptr,
                    srv_step: device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV),
                    srvs,
                    srv_next: AtomicU32::new(0),
                    rtv_cpu: rtvs.GetCPUDescriptorHandleForHeapStart().ptr,
                    rtv_step: device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV),
                    _rtvs: rtvs,
                    rtv_next: AtomicU32::new(0),
                    root,
                    made: Mutex::default(),
                    scratch: [const { Mutex::new(ScratchSlot::new()) }; SCRATCH_SLOTS],
                    scratch_next: AtomicU32::new(0),
                })
            }
        }

        fn pipeline(&self, device: &ID3D12Device, format: DXGI_FORMAT) -> Option<ID3D12PipelineState> {
            let mut made = self.made.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, pso)) = made.iter().find(|m| m.0 == format.0) {
                return pso.clone();
            }
            let pso = match self.make(device, format) {
                Ok(p) => Some(p),
                Err(e) => {
                    tracing::warn!(error = %e, format = format.0, "overlay glassmorphism PSO failed");
                    None
                }
            };
            made.push((format.0, pso.clone()));
            pso
        }

        fn make(&self, device: &ID3D12Device, format: DXGI_FORMAT) -> windows::core::Result<ID3D12PipelineState> {
            use windows::core::s;
            let vs = crate::host::compile(SOURCE, s!("corner"), s!("vs_5_1"))?;
            let ps = crate::host::compile(SOURCE, s!("texel"), s!("ps_5_1"))?;
            let code = |bytes: &[u8]| D3D12_SHADER_BYTECODE {
                pShaderBytecode: bytes.as_ptr().cast(),
                BytecodeLength: bytes.len(),
            };
            let mut blending = D3D12_BLEND_DESC::default();
            blending.RenderTarget[0] = D3D12_RENDER_TARGET_BLEND_DESC {
                BlendEnable: false.into(),
                LogicOp: D3D12_LOGIC_OP_NOOP,
                RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
                ..Default::default()
            };
            let mut targets = [DXGI_FORMAT_UNKNOWN; 8];
            targets[0] = format;
            // SAFETY: descriptors point to live data through the call.
            unsafe {
                let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                    pRootSignature: std::mem::transmute_copy(&self.root),
                    VS: code(&vs),
                    PS: code(&ps),
                    BlendState: blending,
                    SampleMask: u32::MAX,
                    RasterizerState: D3D12_RASTERIZER_DESC {
                        FillMode: D3D12_FILL_MODE_SOLID,
                        CullMode: D3D12_CULL_MODE_NONE,
                        DepthClipEnable: true.into(),
                        ..Default::default()
                    },
                    PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                    NumRenderTargets: 1,
                    RTVFormats: targets,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    ..Default::default()
                };
                device.CreateGraphicsPipelineState(&desc)
            }
        }

        /// Draws one glassmorphism panel over `back` (which enters and exits in `COPY_DEST`).
        #[allow(clippy::too_many_arguments)]
        pub(super) fn draw(
            &self,
            device: &ID3D12Device,
            list: &ID3D12GraphicsCommandList,
            back: &ID3D12Resource,
            back_format: DXGI_FORMAT,
            back_size: [u32; 2],
            panel_upload: &ID3D12Resource,
            panel_footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
            offset: [u32; 2],
            scale: f32,
            compact: bool,
        ) -> bool {
            let Some(pso) = self.pipeline(device, back_format) else { return false };
            let pw = panel_footprint.Footprint.Width;
            let ph = panel_footprint.Footprint.Height;
            let [px, py] = offset;
            if pw == 0 || ph == 0 || px + pw > back_size[0] || py + ph > back_size[1] {
                return false;
            }
            let pad = ((PAD as f32 * scale.clamp(0.75, 2.0)).round() as u32).clamp(16, 40);
            let rx = px.saturating_sub(pad);
            let ry = py.saturating_sub(pad);
            let rx1 = (px + pw + pad).min(back_size[0]);
            let ry1 = (py + ph + pad).min(back_size[1]);
            let rw = rx1.saturating_sub(rx);
            let rh = ry1.saturating_sub(ry);
            if rw == 0 || rh == 0 {
                return false;
            }

            let slot_idx = self.scratch_next.fetch_add(1, Ordering::Relaxed) as usize % SCRATCH_SLOTS;
            let mut slot = self.scratch[slot_idx].lock().unwrap_or_else(|e| e.into_inner());

            let need_bg = !matches!(
                &slot.backdrop,
                Some((fmt, bw, bh, _)) if *fmt == back_format && *bw >= rw && *bh >= rh
            );
            if need_bg {
                let alloc_w = rw.max(512).next_multiple_of(64);
                let alloc_h = rh.max(512).next_multiple_of(64);
                let Ok(tex) = create_tex2d(device, back_format, alloc_w, alloc_h) else { return false };
                if let Some((_, _, _, old)) = slot.backdrop.replace((back_format, alloc_w, alloc_h, tex)) {
                    slot.retired.push(old);
                }
            }
            let need_panel = !matches!(
                &slot.panel_tex,
                Some((tw, th, _)) if *tw >= pw && *th >= ph
            );
            if need_panel {
                let alloc_w = pw.max(512).next_multiple_of(64);
                let alloc_h = ph.max(512).next_multiple_of(64);
                let Ok(tex) = create_tex2d(device, DXGI_FORMAT_R8G8B8A8_UNORM, alloc_w, alloc_h) else {
                    return false;
                };
                if let Some((_, _, old)) = slot.panel_tex.replace((alloc_w, alloc_h, tex)) {
                    slot.retired.push(old);
                }
            }

            let (_, bg_w, bg_h, ref backdrop) = *slot.backdrop.as_ref().unwrap();
            let (_, _, ref panel_tex) = *slot.panel_tex.as_ref().unwrap();

            let srv_pair = self.srv_next.fetch_add(1, Ordering::Relaxed) % SRV_PAIRS;
            let srv0_cpu = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.srv_cpu + (srv_pair * 2 * self.srv_step) as usize };
            let srv1_cpu = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: srv0_cpu.ptr + self.srv_step as usize };
            let srv_gpu = D3D12_GPU_DESCRIPTOR_HANDLE { ptr: self.srv_gpu + u64::from(srv_pair * 2 * self.srv_step) };

            let rtv_slot = self.rtv_next.fetch_add(1, Ordering::Relaxed) % RTV_SLOTS;
            let rtv_cpu = D3D12_CPU_DESCRIPTOR_HANDLE { ptr: self.rtv_cpu + (rtv_slot * self.rtv_step) as usize };

            let srv_desc = |format: DXGI_FORMAT| D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D12_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                        ..Default::default()
                    },
                },
            };

            let radius = if compact {
                (14.0 * scale).clamp(10.0, 22.0)
            } else {
                (18.0 * scale).clamp(12.0, 26.0)
            };
            let blur_radius = if compact {
                (12.0 * scale).clamp(8.0, 18.0)
            } else {
                (15.0 * scale).clamp(10.0, 22.0)
            };
            let hdr_pq = back_format == DXGI_FORMAT_R10G10B10A2_UNORM && crate::hdr::hdr_active();
            let fp16 = back_format == DXGI_FORMAT_R16G16B16A16_FLOAT;
            let flags: u32 = u32::from(hdr_pq) | (u32::from(fp16) << 1) | (u32::from(compact) << 2);
            let constants: [u32; 12] = [
                (rw as f32).to_bits(),
                (rh as f32).to_bits(),
                (bg_w as f32).to_bits(),
                (bg_h as f32).to_bits(),
                ((px - rx) as f32).to_bits(),
                ((py - ry) as f32).to_bits(),
                (pw as f32).to_bits(),
                (ph as f32).to_bits(),
                radius.to_bits(),
                blur_radius.to_bits(),
                crate::hdr::paper_white().to_bits(),
                flags,
            ];

            // SAFETY: open direct command list; live swapchain backbuffer (in COPY_DEST),
            // live scratch textures (starting & ending in COMMON), and our own descriptor rings.
            unsafe {
                list.ResourceBarrier(&[
                    crate::host::transition(back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE),
                    crate::host::transition(backdrop, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST),
                    crate::host::transition(panel_tex, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST),
                ]);

                let dst_bg = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(backdrop),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                };
                let src_back = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(back),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                };
                let src_box = D3D12_BOX {
                    left: rx,
                    top: ry,
                    front: 0,
                    right: rx + rw,
                    bottom: ry + rh,
                    back: 1,
                };
                list.CopyTextureRegion(&dst_bg, 0, 0, 0, &src_back, Some(&src_box));

                let dst_panel = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(panel_tex),
                    Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
                };
                let src_panel = D3D12_TEXTURE_COPY_LOCATION {
                    pResource: std::mem::transmute_copy(panel_upload),
                    Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                    Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: panel_footprint },
                };
                list.CopyTextureRegion(&dst_panel, 0, 0, 0, &src_panel, None);

                list.ResourceBarrier(&[
                    crate::host::transition(
                        backdrop,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    ),
                    crate::host::transition(
                        panel_tex,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                    ),
                    crate::host::transition(back, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_RENDER_TARGET),
                ]);

                device.CreateShaderResourceView(backdrop, Some(&srv_desc(back_format)), srv0_cpu);
                device.CreateShaderResourceView(panel_tex, Some(&srv_desc(DXGI_FORMAT_R8G8B8A8_UNORM)), srv1_cpu);
                device.CreateRenderTargetView(back, None, rtv_cpu);

                list.SetDescriptorHeaps(&[Some(self.srvs.clone())]);
                list.SetGraphicsRootSignature(&self.root);
                list.SetPipelineState(&pso);
                list.SetGraphicsRootDescriptorTable(0, srv_gpu);
                list.SetGraphicsRoot32BitConstants(1, constants.len() as u32, constants.as_ptr().cast(), 0);
                list.OMSetRenderTargets(1, Some(&rtv_cpu), false, None);
                list.RSSetViewports(&[D3D12_VIEWPORT {
                    TopLeftX: rx as f32,
                    TopLeftY: ry as f32,
                    Width: rw as f32,
                    Height: rh as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                }]);
                list.RSSetScissorRects(&[RECT {
                    left: rx as i32,
                    top: ry as i32,
                    right: (rx + rw) as i32,
                    bottom: (ry + rh) as i32,
                }]);
                list.IASetPrimitiveTopology(windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY(4));
                list.DrawInstanced(3, 1, 0, 0);

                list.ResourceBarrier(&[
                    crate::host::transition(
                        backdrop,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_COMMON,
                    ),
                    crate::host::transition(
                        panel_tex,
                        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
                        D3D12_RESOURCE_STATE_COMMON,
                    ),
                    crate::host::transition(back, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_DEST),
                ]);
            }
            true
        }
    }
}

/// The copy/composite of drawn panels into the back buffer (D3D12).
mod copy {
    use std::sync::Mutex;

    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    use super::{Look, PLACES, Panel, Place, SLOTS, Texel, encode, encode_rgba8, glass, picture, scale, size};

    /// A place's drawn panel: an upload buffer laid out as a texture (RGBA8 for
    /// glassmorphism, or back-buffer format for opaque fallback), for one output,
    /// and the number of the panel in it.
    struct Drawn {
        output: (u32, u32, i32, bool),
        buffer: Option<(ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)>,
        number: u64,
        /// How far the picture stands in from the output's edges (corner/top panels).
        inset: u32,
        /// Panel scale factor for proportional glass corner radius & blur.
        scale: f32,
    }

    /// Between the corner's panel and the output's edges, before scaling.
    const CORNER_INSET: u32 = 18;

    /// The scale the corner's panel is drawn at: the monitor's scale for
    /// text (its DPI over 96) times how much the picture is stretched into
    /// the window, so that the panel is as large on the screen as the
    /// system's setting asks of text.
    fn corner_scale(back_height: u32) -> f32 {
        const AT_96_DPI: f32 = 0.75;
        let (dpi, client_height) = crate::host::shown_dpi().unwrap_or((96, back_height));
        let stretch = if client_height > 0 { back_height as f32 / client_height as f32 } else { 1.0 };
        ((dpi as f32 / 96.0 * AT_96_DPI * stretch * 8.0).round() / 8.0).clamp(0.5, 4.0)
    }

    static DRAWN: [Mutex<Option<Drawn>>; 3] = [const { Mutex::new(None) }; 3];

    #[derive(Clone)]
    struct PanelCopy {
        buffer: ID3D12Resource,
        footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
        offset: [u32; 2],
        scale: f32,
        compact: bool,
        glass_mode: bool,
    }

    /// Panels for one output, with their immutable upload buffers kept alive.
    #[derive(Clone)]
    pub(crate) struct PreparedPanels {
        panels: Vec<PanelCopy>,
        format: DXGI_FORMAT,
        size: [u32; 2],
    }

    impl PartialEq for PreparedPanels {
        fn eq(&self, other: &Self) -> bool {
            self.format == other.format
                && self.size == other.size
                && self.panels.len() == other.panels.len()
                && self
                    .panels
                    .iter()
                    .zip(&other.panels)
                    .all(|(a, b)| a.buffer == b.buffer && a.offset == b.offset && a.glass_mode == b.glass_mode)
        }
    }

    impl PreparedPanels {
        /// Records the panels into `back` (which enters and exits in `COPY_DEST`).
        /// Keep this snapshot until the list has run.
        pub(crate) fn record(&self, host: &crate::host::Host, list: &ID3D12GraphicsCommandList, back: &ID3D12Resource) {
            let gp = glass::pass(&host.device);
            let to = D3D12_TEXTURE_COPY_LOCATION {
                // SAFETY: a borrowed pointer the location never releases.
                pResource: unsafe { std::mem::transmute_copy(back) },
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            for panel in &self.panels {
                if panel.glass_mode
                    && let Some(gp) = gp
                    && gp.draw(
                        &host.device,
                        list,
                        back,
                        self.format,
                        self.size,
                        &panel.buffer,
                        panel.footprint,
                        panel.offset,
                        panel.scale,
                        panel.compact,
                    )
                {
                    continue;
                }
                if !panel.glass_mode {
                    let from = D3D12_TEXTURE_COPY_LOCATION {
                        // SAFETY: as above.
                        pResource: unsafe { std::mem::transmute_copy(&panel.buffer) },
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: panel.footprint },
                    };
                    let [x, y] = panel.offset;
                    // SAFETY: an open list and a copy destination matching the prepared output.
                    unsafe { list.CopyTextureRegion(&to, x, y, 0, &from, None) };
                }
            }
        }
    }

    fn texel(format: DXGI_FORMAT) -> Option<Texel> {
        Some(match format {
            DXGI_FORMAT_R8G8B8A8_UNORM => Texel::Rgba8,
            DXGI_FORMAT_B8G8R8A8_UNORM => Texel::Bgra8,
            DXGI_FORMAT_R10G10B10A2_UNORM => Texel::Rgb10a2,
            DXGI_FORMAT_R16G16B16A16_FLOAT => Texel::Rgba16f,
            _ => return None,
        })
    }

    /// Prepares and records the panels into the output in copy-destination
    /// state. The caller keeps the snapshot until the list has run.
    pub(crate) fn record(
        host: &crate::host::Host,
        list: &ID3D12GraphicsCommandList,
        back: &ID3D12Resource,
        format: DXGI_FORMAT,
        width: u32,
        height: u32,
    ) -> Option<PreparedPanels> {
        let panels = prepare(host, format, width, height)?;
        panels.record(host, list, back);
        Some(panels)
    }

    /// Reuses the uploads for panels whose content and output are unchanged.
    pub(crate) fn prepare(
        host: &crate::host::Host,
        format: DXGI_FORMAT,
        width: u32,
        height: u32,
    ) -> Option<PreparedPanels> {
        let texel = texel(format)?;
        let use_glass = glass::pass(&host.device).is_some();
        let panels: Vec<_> = PLACES
            .iter()
            .filter(|&&place| SLOTS[place as usize].shown.load(std::sync::atomic::Ordering::Acquire))
            .filter_map(|&place| prepare_one(host, format, texel, width, height, place, use_glass))
            .collect();
        (!panels.is_empty()).then_some(PreparedPanels {
            panels,
            format,
            size: [width, height],
        })
    }

    /// [`prepare`] for the panel at `place`.
    fn prepare_one(
        host: &crate::host::Host,
        format: DXGI_FORMAT,
        texel: Texel,
        width: u32,
        height: u32,
        place: Place,
        use_glass: bool,
    ) -> Option<PanelCopy> {
        let mut drawn = DRAWN[place as usize].lock().unwrap_or_else(|e| e.into_inner());
        let output = (width, height, format.0, use_glass);
        if drawn.as_ref().is_some_and(|d| d.output != output) {
            *drawn = None;
        }
        let d = drawn.get_or_insert_with(|| Drawn {
            output,
            buffer: None,
            number: 0,
            inset: 0,
            scale: 1.0,
        });
        let look_of = |panel: &Panel| match place {
            Place::Middle => {
                let s = scale(panel, width, height);
                (s > 0).then(|| {
                    let mut look = Look::menu(s);
                    look.border = !use_glass;
                    look
                })
            }
            Place::Corner | Place::Top => {
                let look = Look::corner(corner_scale(height));
                let (w, h) = size(panel, &look);
                (look.px(w + 2 * CORNER_INSET) <= width && look.px(h + 2 * CORNER_INSET) <= height).then_some(look)
            }
        };
        if let Some((number, picture, look)) = picture(place, d.number, look_of) {
            let (upload_format, bpp) = if use_glass {
                (DXGI_FORMAT_R8G8B8A8_UNORM, 4u64)
            } else {
                (format, texel.bytes() as u64)
            };
            let pitch = (u64::from(picture.width) * bpp)
                .next_multiple_of(u64::from(D3D12_TEXTURE_DATA_PITCH_ALIGNMENT));
            let (resource, data) =
                host.upload_buffer(crate::hostmem::Pool::Upload, pitch * u64::from(picture.height))?;
            let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: 0,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: upload_format,
                    Width: picture.width,
                    Height: picture.height,
                    Depth: 1,
                    RowPitch: pitch as u32,
                },
            };
            // SAFETY: the new buffer, mapped, is `pitch` bytes a row for the
            // picture's rows, and nothing reads it yet.
            unsafe {
                if use_glass {
                    encode_rgba8(&picture, data, pitch as usize);
                } else {
                    encode(&picture, texel, data, pitch as usize);
                }
            }
            d.buffer = Some((resource, footprint));
            d.number = number;
            d.inset = if place == Place::Middle { 0 } else { look.px(CORNER_INSET) };
            d.scale = look.scale;
        }
        let (buffer, footprint) = d.buffer.as_ref()?;
        let f = footprint.Footprint;
        let inset = d.inset;
        if f.Width + inset > width || f.Height + inset > height {
            return None;
        }
        let offset = match place {
            Place::Middle => [(width - f.Width) / 2, (height - f.Height) / 2],
            Place::Corner => [inset, inset],
            Place::Top => [(width - f.Width) / 2, inset],
        };
        Some(PanelCopy {
            buffer: buffer.clone(),
            footprint: *footprint,
            offset,
            scale: d.scale,
            compact: place != Place::Middle,
            glass_mode: use_glass,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glassmorphism_hlsl_compiles_cleanly() {
        use windows::core::s;
        let vs = crate::host::compile(glass::SOURCE, s!("corner"), s!("vs_5_1")).expect("glass VS compile");
        let ps = crate::host::compile(glass::SOURCE, s!("texel"), s!("ps_5_1")).expect("glass PS compile");
        assert!(!vs.is_empty());
        assert!(!ps.is_empty());
    }

    #[test]
    fn raster_preserves_transparent_background_for_glass() {
        let panel = Panel {
            columns: 24,
            rows: vec![
                Row {
                    band: Band::Title,
                    spans: vec![Span { column: 1, text: "Aetos".into(), tone: Tone::Heading }],
                },
                Row {
                    band: Band::Plain,
                    spans: vec![Span { column: 1, text: "60 fps".into(), tone: Tone::Value }],
                },
            ],
        };
        let pic = raster(&panel, Look::corner(1.0));
        assert!(pic.width > 0 && pic.height > 0);
        // Bottom margin pixel must remain transparent so the GPU frosted glass shows through.
        let bottom_corner = pic.pixels[(pic.height as usize - 1) * pic.width as usize];
        assert_eq!(bottom_corner[3], 0);
    }
}
