//! Frosted-glass UI overlays drawn over the presented frame:
//! - Settings menu (`larp_hle::settings`) in the center (`show_menu`)
//! - Performance telemetry HUD ([`perf`]) in the top-left corner (`show_in_corner`)
//! - Top notifications & pipeline progress (`show_toast` / `show_at_top`)
//!
//! Each overlay is rasterised on CPU only when its content changes into a
//! cached straight-alpha RGBA upload buffer (using cached anti-aliased
//! TrueType typography via Windows GDI), then composited in D3D12 over a
//! live frosted-glass backdrop blur of the presented frame behind the panel.
//! When no overlay is visible, present reads a single atomic flag.

mod aetos_logo;
mod font;
pub mod perf;

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use font::TextStyle;

/// The colour tone of a span of text.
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

/// What a row is in a grid panel (`F9` telemetry / progress).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Band {
    Plain,
    /// The panel's title row.
    Title,
    /// The row the cursor is on.
    Selected,
    /// A thin row with a line across.
    Rule,
    /// A bar graph across the row, oldest bar first, newest against right margin.
    Bars(Vec<(u8, Tone)>),
    /// Double-height headline row (FPS readout in F9).
    Head,
    /// Thin segmented meter bar (VRAM breakdown in F9).
    Meter { parts: Vec<(u16, [u8; 3])>, mark: Option<u16>, thick: u8 },
}

/// Text at a column of a grid panel.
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

/// A grid panel (`F9` telemetry / pipeline progress).
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub columns: u16,
    pub rows: Vec<Row>,
}

/// Minimalist vector icon for sidebar tabs in the F10 settings window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuIcon {
    Picture,
    Untested,
    Discord,
    Mods,
}

/// One tab in the F10 settings left sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuTab {
    pub name: String,
    pub subtitle: String,
    pub icon: MenuIcon,
    pub active: bool,
}

/// One row inside the F10 settings card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    pub label: String,
    pub value: String,
    pub value_tone: Tone,
    pub when: String,
    pub when_tone: Tone,
    pub selected: bool,
    pub editing: bool,
    /// `Some(true/false)` renders a sleek frosted toggle switch alongside the value.
    pub is_toggle: Option<bool>,
    /// True for informational list rows (e.g. F10 -> Mods): renders a clean status badge instead of a dropdown.
    pub read_only: bool,
}

/// Expanded floating combobox/dropdown popover inside the F10 menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuDropdown {
    /// Visible row slot (0..11) that owns this dropdown.
    pub row_slot: usize,
    /// All option labels (`0 = default`, `1.. = choices`).
    pub options: Vec<String>,
    /// Currently applied option index.
    pub current: usize,
    /// Currently hovered or keyboard-highlighted option index.
    pub highlighted: usize,
    /// Top scroll index inside the popover when `options.len() > MENU_DD_MAX_VISIBLE`.
    pub scroll_top: usize,
}

/// Structured state for the redesigned two-column sidebar F10 settings menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuView {
    pub brand: String,
    pub version: String,
    pub tabs: Vec<MenuTab>,
    pub page_title: String,
    pub page_about: String,
    pub items: Vec<MenuItem>,
    pub scroll_top: usize,
    pub scroll_visible: usize,
    pub scroll_total: usize,
    pub about: String,
    pub effect: String,
    pub effect_tone: Tone,
    pub note: String,
    pub hints: String,
    pub hover_tab: Option<usize>,
    pub hover_row: Option<usize>,
    pub dropdown: Option<MenuDropdown>,
}

/// Result of hit-testing a Windows client coordinate against the F10 menu layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuHit {
    Outside,
    Inside,
    Tab(usize),
    Row { slot: usize, on_control: bool, control_left: bool },
    DropdownItem(usize),
    DropdownOutside,
}

#[derive(Debug, Clone, Copy)]
struct DropdownBounds {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    visible: usize,
}

#[derive(Debug, Clone, Copy)]
struct MenuBounds {
    offset: [u32; 2],
    back: [u32; 2],
    scale: f32,
    dropdown: Option<DropdownBounds>,
}

static MENU_BOUNDS: Mutex<Option<MenuBounds>> = Mutex::new(None);

/// Minimalist vector icon for top toast notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastIcon {
    Camera,
    Info,
}

/// Sleek frosted-glass toast notification shown at top-center (e.g. F12 screenshot).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastView {
    pub icon: ToastIcon,
    pub title: String,
    pub subtitle: String,
}

#[derive(Debug, Clone, PartialEq)]
enum Content {
    Grid(Panel),
    Menu(MenuView),
    Toast(ToastView),
}

/// Overlay placement slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Middle = 0,
    Corner = 1,
    Top = 2,
}

const PLACES: [Place; 3] = [Place::Middle, Place::Corner, Place::Top];

struct Slot {
    shown: AtomicBool,
    content: Mutex<Option<(u64, Content)>>,
}

static SLOTS: [Slot; 3] = [const { Slot { shown: AtomicBool::new(false), content: Mutex::new(None) } }; 3];
static SHOWN: AtomicBool = AtomicBool::new(false);
static CHANGING: Mutex<()> = Mutex::new(());
static NUMBER: AtomicU64 = AtomicU64::new(0);

fn put(place: Place, content: Content) {
    let slot = &SLOTS[place as usize];
    let number = NUMBER.fetch_add(1, Ordering::Relaxed) + 1;
    *slot.content.lock().unwrap_or_else(|e| e.into_inner()) = Some((number, content));
    let _changing = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    slot.shown.store(true, Ordering::Release);
    SHOWN.store(true, Ordering::Release);
}

fn take_away(place: Place) {
    let _changing = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    SLOTS[place as usize].shown.store(false, Ordering::Release);
    SHOWN.store(SLOTS.iter().any(|s| s.shown.load(Ordering::Acquire)), Ordering::Release);
}

/// Shows a grid `panel` in the middle from the next present on.
pub fn show(panel: Panel) {
    put(Place::Middle, Content::Grid(panel));
}

/// Shows the redesigned sidebar-tabbed `MenuView` in the center of the screen.
pub fn show_menu(view: MenuView) {
    put(Place::Middle, Content::Menu(view));
}

/// Hides the center overlay.
pub fn hide() {
    *MENU_BOUNDS.lock().unwrap_or_else(|e| e.into_inner()) = None;
    take_away(Place::Middle);
}

/// Shows `panel` in the top-left corner (`F9` telemetry).
pub(crate) fn show_in_corner(panel: Panel) {
    put(Place::Corner, Content::Grid(panel));
}

/// Hides the top-left corner overlay.
pub(crate) fn hide_corner() {
    take_away(Place::Corner);
}

/// Shows `panel` in the top-center slot (pipeline progress).
pub(crate) fn show_at_top(panel: Panel) {
    put(Place::Top, Content::Grid(panel));
}

/// Shows a frosted-glass toast notification in the top-center slot (`F12` screenshot, hints).
pub fn show_toast(view: ToastView) {
    put(Place::Top, Content::Toast(view));
}

/// Hides the top-center overlay.
pub(crate) fn hide_top() {
    take_away(Place::Top);
}

/// Whether any overlay is currently visible.
pub(crate) fn shown() -> bool {
    SHOWN.load(Ordering::Acquire)
}

/// The embedded Aetos build version string.
pub fn version() -> &'static str {
    option_env!("LARP_VERSION").unwrap_or("aetos-1.0")
}

// ---------------------------------------------------------------------------
// Palette & Drawing Primitives (Monochrome Smoked Frosted Glass)
// ---------------------------------------------------------------------------

const FALLBACK_BG: [u8; 3] = [18, 19, 23];
const BORDER_FALLBACK: [u8; 3] = [72, 74, 82];
const MARK: [u8; 3] = [245, 247, 250];

fn tone(tone: Tone) -> [u8; 3] {
    match tone {
        Tone::Heading => [246, 248, 252],
        Tone::Text => [222, 226, 234],
        Tone::Dim => [146, 152, 164],
        Tone::Value => [236, 240, 248],
        Tone::Fixed => [226, 194, 138],
        Tone::Now => [164, 214, 184],
        Tone::Later => [224, 194, 144],
        Tone::Rgb(colour) => colour,
    }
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

struct Canvas {
    w: u32,
    h: u32,
    px: Vec<[u8; 4]>,
}

impl Canvas {
    fn new(w: u32, h: u32) -> Self {
        let (w, h) = (w.max(1), h.max(1));
        Self {
            w,
            h,
            px: vec![[0, 0, 0, 0]; (w * h) as usize],
        }
    }

    #[inline]
    fn put(&mut self, x: i32, y: i32, col: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 || col[3] == 0 {
            return;
        }
        let idx = (y as u32 * self.w + x as u32) as usize;
        self.px[idx] = blend_over(self.px[idx], col);
    }

    fn fill_rect(&mut self, x0: u32, y0: u32, x1: u32, y1: u32, col: [u8; 4]) {
        let (x0, x1) = (x0.min(self.w), x1.min(self.w));
        let (y0, y1) = (y0.min(self.h), y1.min(self.h));
        for y in y0..y1 {
            let row = (y * self.w) as usize;
            for x in x0..x1 {
                self.px[row + x as usize] = blend_over(self.px[row + x as usize], col);
            }
        }
    }

    /// Anti-aliased rounded rectangle with optional fill and 1px hairline border.
    fn rounded_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, fill: Option<[u8; 4]>, border: Option<[u8; 4]>) {
        if w <= 0.5 || h <= 0.5 {
            return;
        }
        let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
        let x0 = (x.floor() as i32 - 1).max(0) as u32;
        let y0 = (y.floor() as i32 - 1).max(0) as u32;
        let x1 = ((x + w).ceil() as u32 + 1).min(self.w);
        let y1 = ((y + h).ceil() as u32 + 1).min(self.h);
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let bx = (w * 0.5 - r).max(0.0);
        let by = (h * 0.5 - r).max(0.0);
        for py in y0..y1 {
            let dy = (py as f32 + 0.5 - cy).abs() - by;
            let row = (py * self.w) as usize;
            for px_x in x0..x1 {
                let dx = (px_x as f32 + 0.5 - cx).abs() - bx;
                let sd = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
                if let Some(fc) = fill {
                    let cov = (0.5 - sd).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        let a = (f32::from(fc[3]) * cov).round() as u8;
                        self.px[row + px_x as usize] = blend_over(self.px[row + px_x as usize], [fc[0], fc[1], fc[2], a]);
                    }
                }
                if let Some(bc) = border {
                    // 1px crisp anti-aliased inside-edge stroke.
                    let stroke = (1.0 - (sd + 0.5).abs()).clamp(0.0, 1.0);
                    if stroke > 0.0 {
                        let a = (f32::from(bc[3]) * stroke).round() as u8;
                        self.px[row + px_x as usize] = blend_over(self.px[row + px_x as usize], [bc[0], bc[1], bc[2], a]);
                    }
                }
            }
        }
    }

    fn circle(&mut self, cx: f32, cy: f32, r: f32, fill: [u8; 4]) {
        self.rounded_rect(cx - r, cy - r, r * 2.0, r * 2.0, r, Some(fill), None);
    }

    /// Anti-aliased line segment of thickness `thick` px.
    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thick: f32, col: [u8; 4]) {
        let min_x = (x0.min(x1) - thick - 1.0).floor().max(0.0) as u32;
        let max_x = (x0.max(x1) + thick + 1.0).ceil().min(self.w as f32) as u32;
        let min_y = (y0.min(y1) - thick - 1.0).floor().max(0.0) as u32;
        let max_y = (y0.max(y1) + thick + 1.0).ceil().min(self.h as f32) as u32;
        let (vx, vy) = (x1 - x0, y1 - y0);
        let len2 = (vx * vx + vy * vy).max(1e-5);
        let half = thick * 0.5;
        for py in min_y..max_y {
            let row = (py * self.w) as usize;
            for px_x in min_x..max_x {
                let (pxf, pyf) = (px_x as f32 + 0.5 - x0, py as f32 + 0.5 - y0);
                let t = ((pxf * vx + pyf * vy) / len2).clamp(0.0, 1.0);
                let dist = (pxf - vx * t).hypot(pyf - vy * t) - half;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let a = (f32::from(col[3]) * cov).round() as u8;
                    self.px[row + px_x as usize] = blend_over(self.px[row + px_x as usize], [col[0], col[1], col[2], a]);
                }
            }
        }
    }

    /// Draws anti-aliased TrueType text at `(x, y)` clipped to `max_x` with subtle drop shadow.
    #[allow(clippy::too_many_arguments)]
    fn draw_text(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        max_x: u32,
        pixel_height: u32,
        style: TextStyle,
        colour: [u8; 3],
        alpha_mul: f32,
        traditional_cjk: bool,
    ) -> u32 {
        if text.is_empty() || pixel_height == 0 {
            return 0;
        }
        let Some(bmp) = font::rasterize_text(text, pixel_height, style, traditional_cjk) else {
            return 0;
        };
        let clip_x = max_x.min(self.w) as i32;
        for gy in 0..bmp.height {
            let dy = y + gy as i32;
            if dy < 0 || dy >= self.h as i32 {
                continue;
            }
            for gx in 0..bmp.width {
                let dx = x + gx as i32;
                if dx < 0 || dx >= clip_x {
                    continue;
                }
                let a = bmp.alpha[(gy * bmp.width + gx) as usize];
                if a == 0 {
                    continue;
                }
                let af = (f32::from(a) * alpha_mul).round().clamp(0.0, 255.0) as u8;
                // Subtle soft shadow 1px below for razor-sharp contrast over bright scenes.
                let sa = ((u32::from(af) * 105) / 255) as u8;
                if sa > 0 {
                    self.put(dx, dy + 1, [0, 0, 0, sa]);
                }
                self.put(dx, dy, [colour[0], colour[1], colour[2], af]);
            }
        }
        bmp.width
    }

    /// Draws `text` right-aligned ending at `right_x`.
    #[allow(clippy::too_many_arguments)]
    fn draw_text_right(
        &mut self,
        text: &str,
        right_x: i32,
        y: i32,
        min_x: i32,
        pixel_height: u32,
        style: TextStyle,
        colour: [u8; 3],
        alpha_mul: f32,
        traditional_cjk: bool,
    ) {
        let (tw, _) = font::measure_text(text, pixel_height, style, traditional_cjk);
        let x = (right_x - tw as i32).max(min_x);
        self.draw_text(text, x, y, right_x.max(0) as u32, pixel_height, style, colour, alpha_mul, traditional_cjk);
    }

    /// Bilinearly draws a straight-alpha RGBA bitmap onto the canvas at `(dx, dy, dw, dh)`.
    fn draw_rgba_scaled(&mut self, src: &[u8], sw: u32, sh: u32, dx: f32, dy: f32, dw: f32, dh: f32) {
        if sw == 0 || sh == 0 || dw <= 0.5 || dh <= 0.5 {
            return;
        }
        let x0 = dx.floor().max(0.0) as u32;
        let y0 = dy.floor().max(0.0) as u32;
        let x1 = (dx + dw).ceil().min(self.w as f32) as u32;
        let y1 = (dy + dh).ceil().min(self.h as f32) as u32;
        let sample = |ix: u32, iy: u32| -> [f32; 4] {
            let ix = ix.min(sw - 1);
            let iy = iy.min(sh - 1);
            let o = ((iy * sw + ix) * 4) as usize;
            [
                f32::from(src[o]),
                f32::from(src[o + 1]),
                f32::from(src[o + 2]),
                f32::from(src[o + 3]),
            ]
        };
        for py in y0..y1 {
            let v = ((py as f32 + 0.5 - dy) / dh) * sh as f32 - 0.5;
            let iy0 = v.floor().max(0.0) as u32;
            let iy1 = (iy0 + 1).min(sh - 1);
            let fy = (v - iy0 as f32).clamp(0.0, 1.0);
            let row = (py * self.w) as usize;
            for px_x in x0..x1 {
                let u = ((px_x as f32 + 0.5 - dx) / dw) * sw as f32 - 0.5;
                let ix0 = u.floor().max(0.0) as u32;
                let ix1 = (ix0 + 1).min(sw - 1);
                let fx = (u - ix0 as f32).clamp(0.0, 1.0);
                let c00 = sample(ix0, iy0);
                let c10 = sample(ix1, iy0);
                let c01 = sample(ix0, iy1);
                let c11 = sample(ix1, iy1);
                let mut out = [0u8; 4];
                for ch in 0..4 {
                    let top = c00[ch] + (c10[ch] - c00[ch]) * fx;
                    let bot = c01[ch] + (c11[ch] - c01[ch]) * fx;
                    out[ch] = (top + (bot - top) * fy).round().clamp(0.0, 255.0) as u8;
                }
                if out[3] > 0 {
                    self.px[row + px_x as usize] = blend_over(self.px[row + px_x as usize], out);
                }
            }
        }
    }

    /// Minimalist sidebar tab icon drawn with crisp anti-aliased vector strokes.
    fn draw_menu_icon(&mut self, icon: MenuIcon, cx: f32, cy: f32, s: f32, col: [u8; 4]) {
        let t = (1.45 * s).max(1.1);
        match icon {
            MenuIcon::Picture => {
                // Sleek display monitor frame + stand.
                self.rounded_rect(cx - 7.5 * s, cy - 5.5 * s, 15.0 * s, 10.0 * s, 2.2 * s, None, Some(col));
                self.line(cx - 3.5 * s, cy + 6.5 * s, cx + 3.5 * s, cy + 6.5 * s, t, col);
                self.line(cx, cy + 4.5 * s, cx, cy + 6.5 * s, t, col);
            }
            MenuIcon::Untested => {
                // Sleek 3-bar equalizer / tuning sliders.
                for (dy, kx) in [(-4.2 * s, -2.5 * s), (0.0, 2.8 * s), (4.2 * s, -1.0 * s)] {
                    self.line(cx - 6.8 * s, cy + dy, cx + 6.8 * s, cy + dy, (1.2 * s).max(1.0), [col[0], col[1], col[2], (f32::from(col[3]) * 0.55) as u8]);
                    self.circle(cx + kx, cy + dy, (2.1 * s).max(1.5), col);
                }
            }
            MenuIcon::Discord => {
                // Sleek rounded chat / signal pill with two eyes/nodes.
                self.rounded_rect(cx - 7.5 * s, cy - 5.5 * s, 15.0 * s, 11.0 * s, 4.2 * s, None, Some(col));
                self.circle(cx - 2.6 * s, cy, (1.5 * s).max(1.2), col);
                self.circle(cx + 2.6 * s, cy, (1.5 * s).max(1.2), col);
            }
            MenuIcon::Mods => {
                // Sleek stacked-layers / plugin cube icon.
                self.line(cx, cy - 6.2 * s, cx + 7.0 * s, cy - 2.2 * s, t, col);
                self.line(cx + 7.0 * s, cy - 2.2 * s, cx, cy + 1.8 * s, t, col);
                self.line(cx, cy + 1.8 * s, cx - 7.0 * s, cy - 2.2 * s, t, col);
                self.line(cx - 7.0 * s, cy - 2.2 * s, cx, cy - 6.2 * s, t, col);
                let dim = [col[0], col[1], col[2], (f32::from(col[3]) * 0.72) as u8];
                self.line(cx - 6.5 * s, cy + 1.5 * s, cx, cy + 5.2 * s, t, dim);
                self.line(cx, cy + 5.2 * s, cx + 6.5 * s, cy + 1.5 * s, t, dim);
            }
        }
    }

    /// Minimalist camera or info vector icon for toast notifications.
    fn draw_toast_icon(&mut self, icon: ToastIcon, cx: f32, cy: f32, s: f32, col: [u8; 4]) {
        match icon {
            ToastIcon::Camera => {
                self.rounded_rect(cx - 8.0 * s, cy - 4.5 * s, 16.0 * s, 11.0 * s, 2.5 * s, None, Some(col));
                self.rounded_rect(cx - 3.2 * s, cy - 6.8 * s, 6.4 * s, 2.8 * s, 1.0 * s, Some(col), None);
                self.rounded_rect(cx - 3.2 * s, cy - 2.0 * s, 6.4 * s, 6.4 * s, 3.2 * s, None, Some(col));
                self.circle(cx, cy + 1.2 * s, (1.3 * s).max(1.0), col);
            }
            ToastIcon::Info => {
                self.rounded_rect(cx - 7.0 * s, cy - 7.0 * s, 14.0 * s, 14.0 * s, 7.0 * s, None, Some(col));
                self.circle(cx, cy - 3.2 * s, (1.2 * s).max(1.0), col);
                self.line(cx, cy - 0.5 * s, cx, cy + 4.0 * s, (1.5 * s).max(1.2), col);
            }
        }
    }

    fn into_picture(self) -> Picture {
        Picture {
            width: self.w,
            height: self.h,
            pixels: self.px,
        }
    }
}

// ---------------------------------------------------------------------------
// 1. Luxury Two-Column Sidebar F10 Menu Renderer (MenuView)
// ---------------------------------------------------------------------------

const MENU_BASE_W: f32 = 940.0;
const MENU_BASE_H: f32 = 610.0;
const MENU_SIDEBAR_W: f32 = 236.0;
const MENU_TAB_TOP: f32 = 78.0;
const MENU_TAB_H: f32 = 58.0;
const MENU_TAB_GAP: f32 = 8.0;
const MENU_MAIN_X: f32 = 260.0;
const MENU_MAIN_W: f32 = MENU_BASE_W - MENU_MAIN_X - 22.0;
const MENU_CARD_Y: f32 = 58.0;
const MENU_CARD_H: f32 = 408.0;
const MENU_LIST_PAD_X: f32 = 12.0;
const MENU_LIST_PAD_Y: f32 = 10.0;
const MENU_ROW_H: f32 = 34.0;
const MENU_CTRL_OFF_X: f32 = 298.0;
const MENU_CTRL_W: f32 = 204.0;
pub const MENU_DD_MAX_VISIBLE: usize = 8;
const MENU_DD_ITEM_H: f32 = 28.0;
const MENU_DD_PAD_Y: f32 = 6.0;

fn dropdown_bounds(dd: &MenuDropdown) -> DropdownBounds {
    let vis = dd.options.len().clamp(1, MENU_DD_MAX_VISIBLE);
    let x = MENU_MAIN_X + MENU_LIST_PAD_X + MENU_CTRL_OFF_X - 4.0;
    let w = MENU_CTRL_W + 8.0;
    let h = vis as f32 * MENU_DD_ITEM_H + MENU_DD_PAD_Y * 2.0;
    let row_y = MENU_CARD_Y + MENU_LIST_PAD_Y + dd.row_slot as f32 * MENU_ROW_H;
    let below_y = row_y + MENU_ROW_H - 1.0;
    let y = if below_y + h <= MENU_BASE_H - 10.0 {
        below_y
    } else {
        (row_y - h + 1.0).max(14.0)
    };
    DropdownBounds { x, y, w, h, visible: vis }
}

/// Hit-tests a Windows client-area mouse coordinate against the active F10 menu.
pub fn menu_hit(
    client_x: i32,
    client_y: i32,
    client_w: u32,
    client_h: u32,
    tab_count: usize,
    visible_rows: usize,
) -> MenuHit {
    if client_w == 0 || client_h == 0 {
        return MenuHit::Outside;
    }
    let bounds = *MENU_BOUNDS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(b) = bounds else {
        return MenuHit::Outside;
    };
    if b.scale <= 0.0 || b.back[0] == 0 || b.back[1] == 0 {
        return MenuHit::Outside;
    }
    // Map client coordinates -> backbuffer coordinates -> logical menu coordinates (0..940, 0..610).
    let bx = client_x as f32 * (b.back[0] as f32 / client_w as f32);
    let by = client_y as f32 * (b.back[1] as f32 / client_h as f32);
    let lx = (bx - b.offset[0] as f32) / b.scale;
    let ly = (by - b.offset[1] as f32) / b.scale;
    if let Some(dd) = b.dropdown {
        if lx >= dd.x && lx <= dd.x + dd.w && ly >= dd.y && ly <= dd.y + dd.h {
            let rel_y = ly - (dd.y + MENU_DD_PAD_Y);
            if rel_y >= 0.0 {
                let slot = (rel_y / MENU_DD_ITEM_H) as usize;
                if slot < dd.visible {
                    return MenuHit::DropdownItem(slot);
                }
            }
            return MenuHit::Inside;
        }
        return MenuHit::DropdownOutside;
    }
    if !(0.0..=MENU_BASE_W).contains(&lx) || !(0.0..=MENU_BASE_H).contains(&ly) {
        return MenuHit::Outside;
    }
    // Sidebar tabs hit test
    if (12.0..=MENU_SIDEBAR_W - 12.0).contains(&lx) && ly >= MENU_TAB_TOP {
        let rel_y = ly - MENU_TAB_TOP;
        let stride = MENU_TAB_H + MENU_TAB_GAP;
        let idx = (rel_y / stride) as usize;
        let in_tab_y = rel_y - (idx as f32 * stride);
        if idx < tab_count && in_tab_y <= MENU_TAB_H {
            return MenuHit::Tab(idx);
        }
    }
    // Settings / Mods rows hit test
    let rx = MENU_MAIN_X + MENU_LIST_PAD_X;
    let rx_end = MENU_MAIN_X + MENU_MAIN_W - MENU_LIST_PAD_X;
    let ry_start = MENU_CARD_Y + MENU_LIST_PAD_Y;
    if (rx..=rx_end).contains(&lx) && ly >= ry_start && ly < MENU_CARD_Y + MENU_CARD_H - 4.0 {
        let slot = ((ly - ry_start) / MENU_ROW_H) as usize;
        if slot < visible_rows {
            let ctrl_x0 = rx + MENU_CTRL_OFF_X;
            let ctrl_x1 = ctrl_x0 + MENU_CTRL_W;
            let on_control = lx >= ctrl_x0 && lx <= ctrl_x1;
            let control_left = on_control && lx < (ctrl_x0 + MENU_CTRL_W * 0.35);
            return MenuHit::Row { slot, on_control, control_left };
        }
    }
    MenuHit::Inside
}

fn menu_scale(back_w: u32, back_h: u32) -> Option<f32> {
    // Target crisp ~54% height on 1080p/1440p/4K, snapped to clean 0.125 increments.
    let ideal = (back_h as f32 / 1120.0).clamp(0.75, 2.25);
    let max_fit = ((back_w as f32 * 0.88) / MENU_BASE_W)
        .min((back_h as f32 * 0.88) / MENU_BASE_H);
    let s = ((ideal.min(max_fit) * 8.0).floor() / 8.0).max(0.5);
    if (MENU_BASE_W * s) as u32 <= back_w && (MENU_BASE_H * s) as u32 <= back_h {
        Some(s)
    } else {
        None
    }
}

/// Word-wraps `text` by measured TrueType pixel width into at most `max_lines` lines.
fn wrap_px(text: &str, max_width: u32, pixel_height: u32, style: TextStyle, traditional_cjk: bool, max_lines: usize) -> Vec<String> {
    if text.is_empty() || max_lines == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_owned()
        } else {
            format!("{current} {word}")
        };
        let (w, _) = font::measure_text(&candidate, pixel_height, style, traditional_cjk);
        if w <= max_width || current.is_empty() {
            current = candidate;
        } else {
            lines.push(current);
            if lines.len() >= max_lines {
                return lines;
            }
            current = word.to_owned();
        }
    }
    if !current.is_empty() && lines.len() < max_lines {
        lines.push(current);
    }
    lines
}

fn raster_menu(view: &MenuView, s: f32) -> Picture {
    let px = |v: f32| (v * s).round() as u32;
    let pxi = |v: f32| (v * s).round() as i32;
    let w = px(MENU_BASE_W);
    let h = px(MENU_BASE_H);
    let mut c = Canvas::new(w, h);
    let trad = larp_core::i18n::language() == "zh-TW";
    let one = (1.0 * s).round().max(1.0) as u32;

    // --- Left Sidebar (subtle darker smoked plane + 1px hairline separator) ---
    let sidebar_w = px(MENU_SIDEBAR_W);
    c.fill_rect(0, 0, sidebar_w, h, [6, 7, 10, 62]);
    c.fill_rect(sidebar_w, 0, sidebar_w + one, h, [255, 255, 255, 24]);

    // Brand header block (top-left of sidebar) with transparent Aetos infinity logo
    let brand_h = px(64.0);
    let logo_h = 24.0 * s;
    let logo_w = logo_h * (aetos_logo::WIDTH as f32 / aetos_logo::HEIGHT as f32);
    c.draw_rgba_scaled(
        aetos_logo::RGBA,
        aetos_logo::WIDTH,
        aetos_logo::HEIGHT,
        16.0 * s,
        (32.0 - 12.0) * s,
        logo_w,
        logo_h,
    );
    c.draw_text(
        &view.brand,
        pxi(16.0 + (logo_w / s) + 10.0),
        pxi(22.0),
        sidebar_w.saturating_sub(px(50.0)),
        px(16.5).max(12),
        TextStyle::UiSemiBold,
        [246, 248, 252],
        0.97,
        trad,
    );
    // Compact version pill ("1.0")
    let short_ver = view.version.strip_prefix("aetos-").unwrap_or(&view.version);
    c.rounded_rect(182.0 * s, 22.0 * s, 36.0 * s, 20.0 * s, 6.0 * s, Some([255, 255, 255, 16]), Some([255, 255, 255, 28]));
    let (vw, _) = font::measure_text(short_ver, px(11.0).max(9), TextStyle::UiSemiBold, trad);
    let vx = pxi(200.0) - (vw as i32 / 2);
    c.draw_text(short_ver, vx, pxi(25.0), sidebar_w - px(14.0), px(11.0).max(9), TextStyle::UiSemiBold, [220, 226, 236], 0.84, trad);
    // Subtle brand bottom divider
    c.fill_rect(px(14.0), brand_h, sidebar_w - px(14.0), brand_h + one, [255, 255, 255, 16]);

    // Vertical Sidebar Tabs (with active + mouse hover states; bottom-left footer card removed)
    let mut tab_y = MENU_TAB_TOP;
    for (ti, tab) in view.tabs.iter().enumerate() {
        let th = MENU_TAB_H;
        let hovered = view.hover_tab == Some(ti) && !tab.active;
        if tab.active {
            c.rounded_rect(
                12.0 * s,
                tab_y * s,
                212.0 * s,
                th * s,
                10.0 * s,
                Some([255, 255, 255, 24]),
                Some([255, 255, 255, 44]),
            );
            c.rounded_rect(15.5 * s, (tab_y + 14.0) * s, 3.0 * s, 30.0 * s, 1.5 * s, Some([250, 251, 254, 235]), None);
        } else if hovered {
            c.rounded_rect(
                12.0 * s,
                tab_y * s,
                212.0 * s,
                th * s,
                10.0 * s,
                Some([255, 255, 255, 12]),
                Some([255, 255, 255, 22]),
            );
        }
        let icon_col = if tab.active {
            [248, 250, 254, 242]
        } else if hovered {
            [230, 234, 242, 195]
        } else {
            [210, 216, 226, 132]
        };
        c.draw_menu_icon(tab.icon, 36.0 * s, (tab_y + th * 0.5) * s, s, icon_col);
        c.draw_text(
            &tab.name,
            pxi(56.0),
            pxi(tab_y + 11.0),
            sidebar_w - px(18.0),
            px(13.8).max(11),
            if tab.active { TextStyle::UiSemiBold } else { TextStyle::UiRegular },
            if tab.active || hovered { [248, 250, 254] } else { [218, 222, 230] },
            if tab.active { 0.98 } else if hovered { 0.92 } else { 0.78 },
            trad,
        );
        c.draw_text(
            &tab.subtitle,
            pxi(56.0),
            pxi(tab_y + 31.0),
            sidebar_w - px(18.0),
            px(11.0).max(9),
            TextStyle::UiRegular,
            [188, 194, 206],
            if tab.active { 0.70 } else if hovered { 0.58 } else { 0.45 },
            trad,
        );
        tab_y += th + MENU_TAB_GAP;
    }

    // --- Right Main Content Pane ---
    let main_x = MENU_MAIN_X;
    let main_w = MENU_MAIN_W;
    let main_r = main_x + main_w;

    // Top Page Title + Page Subtitle
    c.draw_text(
        &view.page_title,
        pxi(main_x + 2.0),
        pxi(18.0),
        px(main_x + 280.0),
        px(21.0).max(14),
        TextStyle::UiSemiBold,
        [248, 250, 254],
        0.98,
        trad,
    );
    c.draw_text_right(
        &view.page_about,
        pxi(main_r - 2.0),
        pxi(25.0),
        pxi(main_x + 220.0),
        px(12.2).max(10),
        TextStyle::UiRegular,
        [188, 194, 206],
        0.62,
        trad,
    );

    // Main Inner Frosted Glass Settings Card
    let card_y = MENU_CARD_Y;
    let card_h = MENU_CARD_H;
    c.rounded_rect(
        main_x * s,
        card_y * s,
        main_w * s,
        card_h * s,
        12.0 * s,
        Some([255, 255, 255, 10]),
        Some([255, 255, 255, 24]),
    );

    let row_h = MENU_ROW_H;
    let list_pad_x = MENU_LIST_PAD_X;
    let list_pad_y = MENU_LIST_PAD_Y;
    let has_scroll = view.scroll_total > view.scroll_visible && view.scroll_visible > 0;
    let scroll_reserve = if has_scroll { 12.0f32 } else { 0.0 };
    let row_w = main_w - list_pad_x * 2.0 - scroll_reserve;

    for (idx, item) in view.items.iter().enumerate() {
        let ry = card_y + list_pad_y + idx as f32 * row_h;
        if ry + row_h > card_y + card_h - 4.0 {
            break;
        }
        let rx = main_x + list_pad_x;
        let hovered = view.hover_row == Some(idx) && !item.selected;
        if item.selected {
            c.rounded_rect(
                rx * s,
                (ry + 1.0) * s,
                row_w * s,
                (row_h - 2.0) * s,
                8.0 * s,
                Some([255, 255, 255, 26]),
                Some([255, 255, 255, 54]),
            );
            c.rounded_rect((rx + 3.0) * s, (ry + 8.0) * s, 2.5 * s, (row_h - 16.0) * s, 1.25 * s, Some([248, 250, 254, 235]), None);
        } else if hovered {
            c.rounded_rect(
                rx * s,
                (ry + 1.0) * s,
                row_w * s,
                (row_h - 2.0) * s,
                8.0 * s,
                Some([255, 255, 255, 12]),
                Some([255, 255, 255, 22]),
            );
        } else if idx + 1 < view.items.len() {
            c.fill_rect(
                px(rx + 8.0),
                px(ry + row_h),
                px(rx + row_w - 8.0),
                px(ry + row_h) + one,
                [255, 255, 255, 10],
            );
        }

        // Left: Setting or Mod label
        let label_col = if item.selected || hovered { [248, 250, 254] } else { [224, 228, 236] };
        let label_max = if item.read_only { rx + row_w - 190.0 } else { rx + 290.0 };
        c.draw_text(
            &item.label,
            pxi(rx + 14.0),
            pxi(ry + 8.0),
            px(label_max),
            px(13.2).max(10),
            if item.selected { TextStyle::UiSemiBold } else { TextStyle::UiRegular },
            label_col,
            if item.selected { 0.98 } else if hovered { 0.92 } else { 0.86 },
            trad,
        );

        // Middle-Right: Status badge (read_only Mods tab) OR Frosted Toggle Switch OR Frosted Dropdown Pill
        let ctrl_x = rx + MENU_CTRL_OFF_X;
        let ctrl_w = MENU_CTRL_W;
        if item.read_only {
            if !item.value.is_empty() {
                let badge_w = 104.0f32;
                let badge_h = 22.0f32;
                let badge_x = rx + row_w - badge_w - 12.0;
                let badge_y = ry + (row_h - badge_h) * 0.5;
                let vc = tone(item.value_tone);
                let fill_a = if item.value_tone == Tone::Now { 28u8 } else { 14u8 };
                c.rounded_rect(
                    badge_x * s,
                    badge_y * s,
                    badge_w * s,
                    badge_h * s,
                    11.0 * s,
                    Some([vc[0], vc[1], vc[2], fill_a]),
                    Some([vc[0], vc[1], vc[2], 64]),
                );
                let (tw, _) = font::measure_text(&item.value, px(11.4).max(9), TextStyle::UiSemiBold, trad);
                let tx = pxi(badge_x + badge_w * 0.5) - (tw as i32 / 2);
                c.draw_text(&item.value, tx, pxi(badge_y + 3.5), px(badge_x + badge_w - 6.0), px(11.4).max(9), TextStyle::UiSemiBold, vc, 0.95, trad);
            }
            if !item.when.is_empty() {
                c.draw_text_right(
                    &item.when,
                    pxi(rx + row_w - 126.0),
                    pxi(ry + 9.0),
                    pxi(rx + 260.0),
                    px(11.4).max(9),
                    TextStyle::UiRegular,
                    tone(item.when_tone),
                    0.78,
                    trad,
                );
            }
            continue;
        } else if let Some(is_on) = item.is_toggle
            && !item.editing
        {
            // Sleek monochrome frosted toggle capsule
            let sw_w = 36.0f32;
            let sw_h = 19.0f32;
            let sw_y = ry + (row_h - sw_h) * 0.5;
            if is_on {
                c.rounded_rect(
                    ctrl_x * s,
                    sw_y * s,
                    sw_w * s,
                    sw_h * s,
                    (sw_h * 0.5) * s,
                    Some([242, 245, 250, 200]),
                    Some([255, 255, 255, 220]),
                );
                c.circle((ctrl_x + sw_w - sw_h * 0.5) * s, (sw_y + sw_h * 0.5) * s, 6.8 * s, [24, 26, 32, 245]);
            } else {
                c.rounded_rect(
                    ctrl_x * s,
                    sw_y * s,
                    sw_w * s,
                    sw_h * s,
                    (sw_h * 0.5) * s,
                    Some([255, 255, 255, 20]),
                    Some([255, 255, 255, 44]),
                );
                c.circle((ctrl_x + sw_h * 0.5) * s, (sw_y + sw_h * 0.5) * s, 6.5 * s, [190, 196, 208, 175]);
            }
            c.draw_text(
                &item.value,
                pxi(ctrl_x + sw_w + 10.0),
                pxi(ry + 8.5),
                px(ctrl_x + ctrl_w),
                px(12.8).max(10),
                if is_on { TextStyle::UiSemiBold } else { TextStyle::UiRegular },
                if is_on { [244, 246, 250] } else { [164, 170, 182] },
                0.92,
                trad,
            );
        } else {
            // Sleek frosted glass dropdown control (inspired by "General config v" in reference 3)
            let pill_h = 24.0f32;
            let pill_y = ry + (row_h - pill_h) * 0.5;
            let (fill_a, rim_a) = if item.editing {
                (44u8, 108u8)
            } else if item.selected {
                (22u8, 48u8)
            } else {
                (14u8, 28u8)
            };
            c.rounded_rect(
                ctrl_x * s,
                pill_y * s,
                ctrl_w * s,
                pill_h * s,
                6.0 * s,
                Some([255, 255, 255, fill_a]),
                Some([255, 255, 255, rim_a]),
            );
            let vc = tone(item.value_tone);
            c.draw_text(
                &item.value,
                pxi(ctrl_x + 10.0),
                pxi(pill_y + 3.5),
                px(ctrl_x + ctrl_w - 22.0),
                px(12.5).max(10),
                if item.editing || item.selected { TextStyle::UiSemiBold } else { TextStyle::UiRegular },
                vc,
                0.95,
                trad,
            );
            // Tiny minimalist dropdown chevron on the right of the pill (flips up when expanded)
            let chx = (ctrl_x + ctrl_w - 13.0) * s;
            let chy = (pill_y + pill_h * 0.5) * s;
            let chc = [228, 234, 244, if item.editing || item.selected { 210 } else { 110 }];
            if item.editing {
                c.line(chx - 3.0 * s, chy + 1.5 * s, chx, chy - 1.8 * s, (1.25 * s).max(1.0), chc);
                c.line(chx, chy - 1.8 * s, chx + 3.0 * s, chy + 1.5 * s, (1.25 * s).max(1.0), chc);
            } else {
                c.line(chx - 3.0 * s, chy - 1.5 * s, chx, chy + 1.8 * s, (1.2 * s).max(1.0), chc);
                c.line(chx, chy + 1.8 * s, chx + 3.0 * s, chy - 1.5 * s, (1.2 * s).max(1.0), chc);
            }
        }

        // Far-Right: Refined muted effect tag ("now", "next start", etc.)
        let wc = tone(item.when_tone);
        c.draw_text_right(
            &item.when,
            pxi(rx + row_w - 10.0),
            pxi(ry + 9.0),
            pxi(ctrl_x + ctrl_w + 6.0),
            px(11.6).max(9),
            TextStyle::UiRegular,
            wc,
            0.84,
            trad,
        );
    }

    // Slim frosted glass scrollbar inside the settings card
    if has_scroll {
        let track_x = main_x + main_w - 10.0;
        let track_y = card_y + 14.0;
        let track_h = card_h - 28.0;
        c.rounded_rect(track_x * s, track_y * s, 3.0 * s, track_h * s, 1.5 * s, Some([255, 255, 255, 18]), None);
        let frac = (view.scroll_visible as f32 / view.scroll_total as f32).clamp(0.12, 1.0);
        let thumb_h = (track_h * frac).max(24.0);
        let max_top = view.scroll_total.saturating_sub(view.scroll_visible).max(1) as f32;
        let pos = (view.scroll_top as f32 / max_top).clamp(0.0, 1.0);
        let thumb_y = track_y + (track_h - thumb_h) * pos;
        c.rounded_rect(track_x * s, thumb_y * s, 3.0 * s, thumb_h * s, 1.5 * s, Some([244, 246, 250, 118]), None);
    }

    // --- Bottom Inspector Glass Card (Selected Setting Description & Effect) ---
    let desc_y = 478.0f32;
    let desc_h = 88.0f32;
    c.rounded_rect(
        main_x * s,
        desc_y * s,
        main_w * s,
        desc_h * s,
        10.0 * s,
        Some([255, 255, 255, 9]),
        Some([255, 255, 255, 20]),
    );
    let desc_px = px(12.6).max(10);
    let about_lines = wrap_px(&view.about, px(main_w - 28.0), desc_px, TextStyle::UiRegular, trad, 2);
    for (i, line) in about_lines.iter().enumerate() {
        c.draw_text(
            line,
            pxi(main_x + 14.0),
            pxi(desc_y + 11.0 + i as f32 * 19.0),
            px(main_r - 14.0),
            desc_px,
            TextStyle::UiRegular,
            [226, 230, 238],
            0.88,
            trad,
        );
    }
    c.draw_text(
        &view.effect,
        pxi(main_x + 14.0),
        pxi(desc_y + 56.0),
        px(main_r - 14.0),
        px(12.0).max(9),
        TextStyle::UiSemiBold,
        tone(view.effect_tone),
        0.90,
        trad,
    );
    if !view.note.is_empty() {
        c.draw_text_right(
            &view.note,
            pxi(main_r - 14.0),
            pxi(desc_y + 56.0),
            pxi(main_x + 260.0),
            px(11.8).max(9),
            TextStyle::UiRegular,
            tone(Tone::Later),
            0.88,
            trad,
        );
    }

    // --- Minimalist Footer Hints ---
    c.draw_text(
        &view.hints,
        pxi(main_x + 4.0),
        pxi(577.0),
        px(main_r - 4.0),
        px(11.8).max(9),
        TextStyle::UiRegular,
        [190, 196, 208],
        0.58,
        trad,
    );

    // --- Expanded Floating Combobox / Dropdown Popover (drawn on top of all panels) ---
    if let Some(dd) = &view.dropdown
        && !dd.options.is_empty()
    {
        let db = dropdown_bounds(dd);
        // Subtle elevated drop shadow behind the floating list
        c.rounded_rect(
            (db.x - 3.0) * s,
            (db.y + 4.0) * s,
            (db.w + 6.0) * s,
            (db.h + 4.0) * s,
            11.0 * s,
            Some([0, 0, 0, 145]),
            None,
        );
        // Rich dark obsidian frosted popup surface + crisp 1px monochrome glass border
        c.rounded_rect(
            db.x * s,
            db.y * s,
            db.w * s,
            db.h * s,
            9.0 * s,
            Some([18, 20, 27, 246]),
            Some([255, 255, 255, 62]),
        );
        let has_dd_scroll = dd.options.len() > db.visible;
        let item_w = db.w - 10.0 - if has_dd_scroll { 8.0 } else { 0.0 };
        for slot in 0..db.visible {
            let opt_idx = dd.scroll_top + slot;
            let Some(opt_text) = dd.options.get(opt_idx) else { break };
            let iy = db.y + MENU_DD_PAD_Y + slot as f32 * MENU_DD_ITEM_H;
            let is_hi = opt_idx == dd.highlighted;
            let is_cur = opt_idx == dd.current;
            if is_hi {
                c.rounded_rect(
                    (db.x + 5.0) * s,
                    (iy + 1.0) * s,
                    item_w * s,
                    (MENU_DD_ITEM_H - 2.0) * s,
                    6.0 * s,
                    Some([255, 255, 255, 34]),
                    Some([255, 255, 255, 58]),
                );
            }
            c.draw_text(
                opt_text,
                pxi(db.x + 13.0),
                pxi(iy + 5.5),
                px(db.x + 5.0 + item_w - 18.0),
                px(12.2).max(10),
                if is_hi || is_cur { TextStyle::UiSemiBold } else { TextStyle::UiRegular },
                if is_hi || is_cur { [248, 250, 254] } else { [204, 210, 222] },
                if is_hi { 0.99 } else if is_cur { 0.94 } else { 0.84 },
                trad,
            );
            if is_cur {
                c.circle((db.x + 5.0 + item_w - 10.0) * s, (iy + MENU_DD_ITEM_H * 0.5) * s, 2.6 * s, [246, 248, 252, 235]);
            }
        }
        if has_dd_scroll {
            let tx = db.x + db.w - 7.0;
            let ty = db.y + 8.0;
            let th = db.h - 16.0;
            c.rounded_rect(tx * s, ty * s, 3.0 * s, th * s, 1.5 * s, Some([255, 255, 255, 22]), None);
            let frac = (db.visible as f32 / dd.options.len() as f32).clamp(0.18, 1.0);
            let thumb_h = (th * frac).max(16.0);
            let max_top = dd.options.len().saturating_sub(db.visible).max(1) as f32;
            let pos = (dd.scroll_top as f32 / max_top).clamp(0.0, 1.0);
            let thumb_y = ty + (th - thumb_h) * pos;
            c.rounded_rect(tx * s, thumb_y * s, 3.0 * s, thumb_h * s, 1.5 * s, Some([244, 246, 250, 140]), None);
        }
    }

    c.into_picture()
}

// ---------------------------------------------------------------------------
// 2. Luxury Frosted Toast Notification Renderer (ToastView — F12 Screenshot)
// ---------------------------------------------------------------------------

fn raster_toast(view: &ToastView, s: f32) -> Picture {
    let trad = larp_core::i18n::language() == "zh-TW";
    let px = |v: f32| (v * s).round() as u32;
    let pxi = |v: f32| (v * s).round() as i32;
    let title_h = px(13.5).max(11);
    let sub_h = px(11.5).max(9);
    let (tw, _) = font::measure_text(&view.title, title_h, TextStyle::UiSemiBold, trad);
    let (sw, _) = font::measure_text(&view.subtitle, sub_h, TextStyle::UiRegular, trad);
    let text_w = tw.max(sw);
    let has_sub = !view.subtitle.is_empty();
    let w = (px(66.0) + text_w + px(22.0)).clamp(px(240.0), px(620.0));
    let h = if has_sub { px(56.0) } else { px(44.0) };

    let mut c = Canvas::new(w, h);
    // Frosted icon badge on the left
    let badge = 32.0 * s;
    let bx = 14.0 * s;
    let by = (h as f32 - badge) * 0.5;
    c.rounded_rect(bx, by, badge, badge, 8.0 * s, Some([255, 255, 255, 20]), Some([255, 255, 255, 36]));
    c.draw_toast_icon(view.icon, bx + badge * 0.5, by + badge * 0.5, s * 0.9, [246, 248, 252, 238]);

    let tx = pxi(58.0);
    if has_sub {
        c.draw_text(&view.title, tx, pxi(10.5), w - px(16.0), title_h, TextStyle::UiSemiBold, [246, 248, 252], 0.96, trad);
        c.draw_text(&view.subtitle, tx, pxi(30.5), w - px(16.0), sub_h, TextStyle::UiRegular, [190, 196, 208], 0.72, trad);
    } else {
        c.draw_text(&view.title, tx, pxi(13.5), w - px(16.0), title_h, TextStyle::UiSemiBold, [246, 248, 252], 0.96, trad);
    }
    c.into_picture()
}

// ---------------------------------------------------------------------------
// 3. Refined Grid Panel Renderer (F9 Telemetry HUD & Shader Progress Bar)
// ---------------------------------------------------------------------------

const CELL_W: u32 = 10;
const ROW_H: u32 = 22;
const TITLE_H: u32 = 34;
const RULE_H: u32 = 10;
const MARGIN: u32 = 16;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    scale: f32,
    margin: u32,
    row: u32,
    border: bool,
}

impl Look {
    fn menu(scale: u32) -> Look {
        Look { scale: scale as f32, margin: 20, row: 25, border: false }
    }

    fn corner(scale: f32) -> Look {
        Look { scale, margin: MARGIN, row: ROW_H, border: false }
    }

    fn px(&self, v: u32) -> u32 {
        (v as f32 * self.scale).round() as u32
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

fn top(panel: &Panel, look: &Look) -> u32 {
    if panel.rows.first().is_some_and(|r| r.band == Band::Title) { 0 } else { look.margin }
}

fn size(panel: &Panel, look: &Look) -> (u32, u32) {
    let width = 2 * look.margin + u32::from(panel.columns) * CELL_W;
    let height = top(panel, look) + look.margin + panel.rows.iter().map(|r| row_height(&r.band, look)).sum::<u32>();
    (width, height)
}

fn scale_grid(panel: &Panel, width: u32, height: u32) -> u32 {
    let (w, h) = size(panel, &Look::menu(1));
    let mut s = (height / 1080).max(1);
    while s > 0 && (w * s > width || h * s > height) {
        s -= 1;
    }
    s
}

fn raster_grid(panel: &Panel, look: Look) -> Picture {
    let (w, h) = size(panel, &look);
    let px = |v: u32| look.px(v);
    let (width, height) = (px(w).max(1), px(h).max(1));
    let one = px(1).max(1);
    let mut c = Canvas::new(width, height);
    let trad = larp_core::i18n::language() == "zh-TW";
    let s = look.scale;

    if look.border {
        let b = [BORDER_FALLBACK[0], BORDER_FALLBACK[1], BORDER_FALLBACK[2], 210];
        c.fill_rect(0, 0, width, one, b);
        c.fill_rect(0, height - one, width, height, b);
        c.fill_rect(0, 0, one, height, b);
        c.fill_rect(width - one, 0, width, height, b);
    }

    let mut y = top(panel, &look);
    let mut texts: Vec<(u32, u32, u32, bool, &str, [u8; 3])> = Vec::new();
    for row in &panel.rows {
        let rh = row_height(&row.band, &look);
        let (y0, y1) = (px(y), px(y + rh));
        match &row.band {
            Band::Title => {
                // Clean monochrome frosted header strip + crisp 1px neutral hairline.
                c.fill_rect(0, y0, width, y1, [255, 255, 255, 14]);
                c.fill_rect(0, y1.saturating_sub(one), width, y1, [255, 255, 255, 28]);
            }
            Band::Selected => {
                let pad_x = px(look.margin / 2);
                c.rounded_rect(
                    pad_x as f32,
                    y0 as f32,
                    width.saturating_sub(pad_x * 2) as f32,
                    y1.saturating_sub(y0) as f32,
                    6.0 * s,
                    Some([255, 255, 255, 26]),
                    Some([255, 255, 255, 48]),
                );
            }
            Band::Rule => {
                let line = px(y + rh / 2);
                let left = px(look.margin);
                c.fill_rect(left, line, width.saturating_sub(left), line + one, [255, 255, 255, 22]);
            }
            Band::Bars(bars) => {
                let (left, right) = (look.margin, w - look.margin);
                let base = y + rh - 1;
                c.fill_rect(px(left), px(base), px(right), y1, [255, 255, 255, 36]);
                let shown = bars.len().min(((right - left) / 3) as usize);
                let mut x = right - shown as u32 * 3;
                for &(tall, tone_of) in &bars[bars.len() - shown..] {
                    let bar = (u32::from(tall) * (rh - 2) / 255).max(u32::from(tall > 0));
                    let col = match tone_of {
                        Tone::Value => [216, 222, 234],
                        Tone::Fixed => [228, 186, 122],
                        other => tone(other),
                    };
                    let (bx0, by0, bx1, by1) = (px(x), px(base - bar), px(x + 2), px(base));
                    c.fill_rect(bx0, by0, bx1, by1, [col[0], col[1], col[2], 208]);
                    x += 3;
                }
                y += rh;
                continue;
            }
            Band::Meter { parts, mark, thick } => {
                let (left, right) = (px(look.margin), px(w - look.margin));
                let (mtop, bottom) = (px(y + 1), px(y + 1 + u32::from(*thick)));
                let bottom = bottom.max(mtop + 1);
                c.fill_rect(left, mtop, right, bottom, [255, 255, 255, 24]);
                let along = |at: u64| left + (at * u64::from(right - left) / u64::from(u16::MAX)) as u32;
                let mut at = 0u64;
                for &(len, colour) in parts {
                    let next = (at + u64::from(len)).min(u64::from(u16::MAX));
                    c.fill_rect(along(at), mtop, along(next), bottom, [colour[0], colour[1], colour[2], 224]);
                    at = next;
                }
                if let Some(mark) = mark {
                    let x = along(u64::from(*mark)).min(right - one);
                    c.fill_rect(x, y0, x + one, y1, [MARK[0], MARK[1], MARK[2], 240]);
                }
                y += rh;
                continue;
            }
            Band::Plain | Band::Head => {}
        }

        let is_title = row.band == Band::Title;
        let is_head = row.band == Band::Head;
        for (n, span) in row.spans.iter().enumerate() {
            let big = if is_head && n == 0 { 2 } else { 1 };
            let text_y = if is_head && n == 0 {
                y + 2
            } else if is_head {
                y + rh.saturating_sub(18)
            } else if is_title {
                y + rh.saturating_sub(18) / 2
            } else {
                y + rh.saturating_sub(16) / 2
            };
            texts.push((u32::from(span.column), text_y, big, is_title || (is_head && n == 0), span.text.as_str(), tone(span.tone)));
        }
        y += rh;
    }

    let right_edge = width.saturating_sub(px(look.margin));
    for (column, ty, big, semibold, text, colour) in texts {
        if text.is_empty() {
            continue;
        }
        let style = if big >= 2 || semibold {
            TextStyle::UiSemiBold
        } else {
            TextStyle::MonoRegular
        };
        let font_h = if big >= 2 {
            (32.0 * s).round().max(18.0) as u32
        } else if semibold {
            (15.5 * s).round().max(11.0) as u32
        } else {
            (14.5 * s).round().max(10.0) as u32
        };
        let x_px = px(look.margin + column * CELL_W) as i32;
        let y_px = px(ty) as i32;
        // Spans placed past column 10 are right-aligned telemetry figures in F9:
        // align cleanly to the panel's right margin so tabular figures line up perfectly.
        let end_col = column + larp_core::i18n::display_width(text) as u32;
        if column > 4 && end_col >= u32::from(panel.columns).saturating_sub(1) {
            c.draw_text_right(text, right_edge as i32, y_px, px(look.margin) as i32, font_h, style, colour, 0.96, trad);
        } else {
            c.draw_text(text, x_px, y_px, right_edge, font_h, style, colour, 0.96, trad);
        }
    }

    c.into_picture()
}

// ---------------------------------------------------------------------------
// Pixel Encoders
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Texel {
    Rgba8,
    Bgra8,
    Rgb10a2,
    Rgba16f,
}

impl Texel {
    pub(crate) fn bytes(self) -> usize {
        if self == Texel::Rgba16f { 8 } else { 4 }
    }
}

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

/// Writes `picture` into `to` as straight `R8G8B8A8_UNORM` for the GPU glass shader.
unsafe fn encode_rgba8(picture: &Picture, to: *mut u8, pitch: usize) {
    let w = picture.width as usize;
    for y in 0..picture.height as usize {
        let row = &picture.pixels[y * w..(y + 1) * w];
        let out = unsafe { to.add(y * pitch) };
        unsafe { std::ptr::copy_nonoverlapping(row.as_ptr().cast::<u8>(), out, w * 4) };
    }
}

/// Fallback opaque encoder over [`FALLBACK_BG`].
pub(crate) unsafe fn encode(picture: &Picture, texel: Texel, to: *mut u8, pitch: usize) {
    let linear = |v: u8| {
        let c = f32::from(v) / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    let bg = [FALLBACK_BG[0], FALLBACK_BG[1], FALLBACK_BG[2], 255];
    for y in 0..picture.height as usize {
        let row = &picture.pixels[y * picture.width as usize..(y + 1) * picture.width as usize];
        let out = unsafe { to.add(y * pitch) };
        for (x, &rgba) in row.iter().enumerate() {
            let [r, g, b, _] = blend_over(bg, rgba);
            unsafe {
                match texel {
                    Texel::Rgba8 => out.add(4 * x).cast::<[u8; 4]>().write_unaligned([r, g, b, 255]),
                    Texel::Bgra8 => out.add(4 * x).cast::<[u8; 4]>().write_unaligned([b, g, r, 255]),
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

fn fetch_content(place: Place, drawn: u64) -> Option<(u64, Content)> {
    let slot = SLOTS[place as usize].content.lock().unwrap_or_else(|e| e.into_inner());
    let (number, content) = slot.as_ref()?;
    if *number == drawn {
        return None;
    }
    Some((*number, content.clone()))
}

pub(crate) use copy::{PreparedPanels, prepare, record};

// ---------------------------------------------------------------------------
// 4. D3D12 Monochrome Frosted Glass Compositor (Zero RGB, Silky 3-Ring Blur)
// ---------------------------------------------------------------------------

mod glass {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};

    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    /// Padding (in pixels) around each panel for soft neutral drop shadow.
    pub(super) const PAD: u32 = 28;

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

// Silky 3-ring 33-tap frosted Gaussian blur.
float3 frosted_blur(float2 px, float r) {
    float3 acc = sample_bg(px) * 0.14;
    float wsum = 0.14;
    float r1 = r * 0.36;
    [unroll]
    for (int i = 0; i < 8; ++i) {
        float a = float(i) * 0.78539816 + 0.20;
        acc += sample_bg(px + float2(cos(a), sin(a)) * r1) * 0.055;
        wsum += 0.055;
    }
    float r2 = r * 0.72;
    [unroll]
    for (int j = 0; j < 12; ++j) {
        float a = float(j) * 0.52359878 + 0.11;
        acc += sample_bg(px + float2(cos(a), sin(a)) * r2) * 0.026;
        wsum += 0.026;
    }
    [unroll]
    for (int k = 0; k < 12; ++k) {
        float a = float(k) * 0.52359878 + 0.37;
        acc += sample_bg(px + float2(cos(a), sin(a)) * r) * 0.011;
        wsum += 0.011;
    }
    float3 blurred = acc / wsum;
    // Slight natural saturation polish so warm/cool world light softly tints the frosted glass.
    float lum = dot(blurred, float3(0.2126, 0.7152, 0.0722));
    return saturate(lerp(float3(lum, lum, lum), blurred, 1.06));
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
    float inside = smoothstep(0.65, -0.65, d);

    float3 sharp_bg = sample_bg(p_local);
    bool compact = (flags & 4u) != 0u;
    float2 u = saturate((rel + half_size) / max(float2(panel_w, panel_h), float2(1.0, 1.0)));

    // Clean, neutral black floating drop shadow outside the glass card (zero colored glow).
    float sh_off = compact ? 6.0 : 10.0;
    float d_sh = sdRoundedBox(rel - float2(0.0, sh_off), half_size, radius);
    float shadow = exp(-max(d_sh, 0.0) * (compact ? 0.13 : 0.092)) * (compact ? 0.36 : 0.46) * (1.0 - inside);
    float3 out_col = sharp_bg * (1.0 - shadow);

    if (inside > 0.001) {
        float3 blurred = frosted_blur(p_local, blur_radius);

        // Luxury smoked charcoal frosted glass tint (neutral monochrome, zero neon hue).
        float3 glass_tint = lerp(float3(0.095, 0.098, 0.108), float3(0.066, 0.068, 0.076), u.y);
        float tint_amt = compact ? 0.64 : 0.58;
        float top_sheen = pow(saturate(1.0 - u.y * 1.15), 2.6) * 0.045;
        float3 surface = lerp(blurred, glass_tint, tint_amt) + top_sheen;

        // Subtle monochrome inner frost edge reflection (pure white, understated).
        float inner_dist = max(-d, 0.0);
        float inner_rim = exp(-inner_dist / 3.5) * (0.035 + 0.055 * saturate(1.0 - u.y * 1.35));
        surface += float3(1.0, 1.0, 1.0) * inner_rim;

        // Composite crisp 1:1 RGBA UI layer (TrueType text, sidebar, cards, toggles).
        float2 q = p_local - float2(pad_l, pad_t);
        if (q.x >= 0.0 && q.y >= 0.0 && q.x < panel_w && q.y < panel_h) {
            float4 fg = panel_tex.Load(int3(int(q.x), int(q.y), 0));
            surface = lerp(surface, fg.rgb, fg.a);
        }

        out_col = lerp(out_col, surface, inside);
    }

    // Crisp 1px architectural monochrome glass hairline border (no RGB).
    float rim_mask = exp(-(d * d) / 0.85);
    float rim_alpha = saturate(rim_mask * (0.16 + 0.12 * saturate(1.0 - u.y * 1.25)));
    out_col = lerp(out_col, float3(0.96, 0.97, 1.0), rim_alpha);

    // Micro-dither to prevent 8-bit banding.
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

    unsafe impl Send for GlassPass {}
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
            let pad = ((PAD as f32 * scale.clamp(0.75, 2.0)).round() as u32).clamp(18, 44);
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
                (12.0 * scale).clamp(9.0, 18.0)
            } else {
                (14.0 * scale).clamp(11.0, 22.0)
            };
            let blur_radius = if compact {
                (16.0 * scale).clamp(12.0, 24.0)
            } else {
                (22.0 * scale).clamp(16.0, 32.0)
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

// ---------------------------------------------------------------------------
// 5. Panel Preparation & Recording
// ---------------------------------------------------------------------------

mod copy {
    use std::sync::Mutex;

    use windows::Win32::Graphics::Direct3D12::*;
    use windows::Win32::Graphics::Dxgi::Common::*;

    use super::{
        Content, Look, PLACES, Place, SLOTS, Texel, encode, encode_rgba8, fetch_content, glass, menu_scale,
        raster_grid, raster_menu, raster_toast, scale_grid, size,
    };

    struct Drawn {
        output: (u32, u32, i32, bool),
        buffer: Option<(ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)>,
        number: u64,
        inset: u32,
        scale: f32,
        dropdown: Option<super::DropdownBounds>,
    }

    const CORNER_INSET: u32 = 18;

    fn corner_scale(back_height: u32) -> f32 {
        const AT_96_DPI: f32 = 0.875;
        let (dpi, client_height) = crate::host::shown_dpi().unwrap_or((96, back_height));
        let stretch = if client_height > 0 { back_height as f32 / client_height as f32 } else { 1.0 };
        ((dpi as f32 / 96.0 * AT_96_DPI * stretch * 8.0).round() / 8.0).clamp(0.625, 4.0)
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
        pub(crate) fn record(&self, host: &crate::host::Host, list: &ID3D12GraphicsCommandList, back: &ID3D12Resource) {
            let gp = glass::pass(&host.device);
            let to = D3D12_TEXTURE_COPY_LOCATION {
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
                        pResource: unsafe { std::mem::transmute_copy(&panel.buffer) },
                        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: panel.footprint },
                    };
                    let [x, y] = panel.offset;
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
            dropdown: None,
        });
        if let Some((number, content)) = fetch_content(place, d.number) {
            let (picture, scale_used, inset_px, dd_bounds) = match content {
                Content::Menu(view) => {
                    let s = menu_scale(width, height)?;
                    let dd_b = view.dropdown.as_ref().map(super::dropdown_bounds);
                    (raster_menu(&view, s), s, 0, dd_b)
                }
                Content::Toast(view) => {
                    let s = (height as f32 / 1080.0).clamp(0.85, 2.0);
                    let pic = raster_toast(&view, s);
                    if pic.width + 32 > width || pic.height + 32 > height {
                        return None;
                    }
                    (pic, s, (20.0 * s).round() as u32, None)
                }
                Content::Grid(panel) => {
                    let look = match place {
                        Place::Middle => {
                            let s = scale_grid(&panel, width, height);
                            if s == 0 {
                                return None;
                            }
                            let mut l = Look::menu(s);
                            l.border = !use_glass;
                            l
                        }
                        Place::Corner | Place::Top => {
                            let l = Look::corner(corner_scale(height));
                            let (w, h) = size(&panel, &l);
                            if l.px(w + 2 * CORNER_INSET) > width || l.px(h + 2 * CORNER_INSET) > height {
                                return None;
                            }
                            l
                        }
                    };
                    let inset = if place == Place::Middle { 0 } else { look.px(CORNER_INSET) };
                    (raster_grid(&panel, look), look.scale, inset, None)
                }
            };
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
            unsafe {
                if use_glass {
                    encode_rgba8(&picture, data, pitch as usize);
                } else {
                    encode(&picture, texel, data, pitch as usize);
                }
            }
            d.buffer = Some((resource, footprint));
            d.number = number;
            d.inset = inset_px;
            d.scale = scale_used;
            d.dropdown = dd_bounds;
        }
        let (buffer, footprint) = d.buffer.as_ref()?;
        let f = footprint.Footprint;
        let inset = d.inset;
        if f.Width + inset > width || f.Height + inset > height {
            return None;
        }
        let offset = match place {
            Place::Middle => {
                let off = [(width - f.Width) / 2, (height - f.Height) / 2];
                *super::MENU_BOUNDS.lock().unwrap_or_else(|e| e.into_inner()) = Some(super::MenuBounds {
                    offset: off,
                    back: [width, height],
                    scale: d.scale,
                    dropdown: d.dropdown,
                });
                off
            }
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
    fn menu_toast_and_grid_rasterize_cleanly() {
        let menu = MenuView {
            brand: "AETOS".into(),
            version: "aetos-1.0".into(),
            tabs: vec![
                MenuTab { name: "Picture".into(), subtitle: "Display & upscaler".into(), icon: MenuIcon::Picture, active: true },
                MenuTab { name: "Untested".into(), subtitle: "Engine flags".into(), icon: MenuIcon::Untested, active: false },
                MenuTab { name: "Discord".into(), subtitle: "Rich Presence".into(), icon: MenuIcon::Discord, active: false },
                MenuTab { name: "Mods".into(), subtitle: "Load order & status".into(), icon: MenuIcon::Mods, active: false },
            ],
            page_title: "Picture".into(),
            page_about: "Read in the title's code.".into(),
            items: vec![
                MenuItem {
                    label: "Borderless fullscreen".into(),
                    value: "on".into(),
                    value_tone: Tone::Value,
                    when: "now".into(),
                    when_tone: Tone::Now,
                    selected: true,
                    editing: false,
                    is_toggle: Some(true),
                    read_only: false,
                },
                MenuItem {
                    label: "Upscaler mode".into(),
                    value: "balanced".into(),
                    value_tone: Tone::Value,
                    when: "now, resets".into(),
                    when_tone: Tone::Now,
                    selected: false,
                    editing: false,
                    is_toggle: None,
                    read_only: false,
                },
            ],
            scroll_top: 0,
            scroll_visible: 11,
            scroll_total: 22,
            about: "Display language for the menu, performance overlay and advisor.".into(),
            effect: "Takes effect at once.".into(),
            effect_tone: Tone::Now,
            note: String::new(),
            hints: "Up/Down move   Left/Right page   Enter change   Esc close   F10 hide".into(),
            hover_tab: None,
            hover_row: Some(1),
            dropdown: Some(MenuDropdown {
                row_slot: 1,
                options: vec!["default".into(), "native".into(), "quality".into(), "balanced".into(), "performance".into()],
                current: 3,
                highlighted: 2,
                scroll_top: 0,
            }),
        };
        let pic = raster_menu(&menu, 1.0);
        assert_eq!((pic.width, pic.height), (940, 610));

        // Verify mouse hit-testing on sidebar tabs, controls, and expanded dropdown
        *MENU_BOUNDS.lock().unwrap() = Some(MenuBounds {
            offset: [500, 200],
            back: [1920, 1080],
            scale: 1.0,
            dropdown: None,
        });
        assert_eq!(menu_hit(500 + 80, 200 + 95, 1920, 1080, 4, 2), MenuHit::Tab(0));
        assert_eq!(menu_hit(500 + 80, 200 + 290, 1920, 1080, 4, 2), MenuHit::Tab(3));
        assert!(matches!(
            menu_hit(500 + 620, 200 + 82, 1920, 1080, 4, 2),
            MenuHit::Row { slot: 0, on_control: true, .. }
        ));
        // Expanded dropdown hit-test
        let dd_b = dropdown_bounds(menu.dropdown.as_ref().unwrap());
        *MENU_BOUNDS.lock().unwrap() = Some(MenuBounds {
            offset: [500, 200],
            back: [1920, 1080],
            scale: 1.0,
            dropdown: Some(dd_b),
        });
        assert_eq!(
            menu_hit(500 + dd_b.x as i32 + 40, 200 + dd_b.y as i32 + 12, 1920, 1080, 4, 2),
            MenuHit::DropdownItem(0)
        );
        assert_eq!(menu_hit(500 + 80, 200 + 95, 1920, 1080, 4, 2), MenuHit::DropdownOutside);
        *MENU_BOUNDS.lock().unwrap() = None;

        let toast = ToastView {
            icon: ToastIcon::Camera,
            title: "Screenshot saved".into(),
            subtitle: "screenshots\\GTA VI 2026-12-09.png".into(),
        };
        let tpic = raster_toast(&toast, 1.0);
        assert!(tpic.width >= 240 && tpic.height >= 44);

        let panel = Panel {
            columns: 36,
            rows: vec![
                Row { band: Band::Title, spans: vec![Span { column: 0, text: "AETOS".into(), tone: Tone::Heading }] },
                Row { band: Band::Plain, spans: vec![Span { column: 0, text: "60 fps".into(), tone: Tone::Value }] },
            ],
        };
        let gpic = raster_grid(&panel, Look::corner(1.0));
        assert!(gpic.width > 0 && gpic.height > 0);
        let bottom_corner = gpic.pixels[(gpic.height as usize - 1) * gpic.width as usize];
        assert_eq!(bottom_corner[3], 0);
    }
}
