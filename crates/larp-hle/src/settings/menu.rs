//! The settings menu over the game: toggled with F10, driven by a pad's
//! d-pad or left stick, A and B and the shoulders, or by the keyboard's
//! arrows, Enter, Escape, Tab and the page keys (`crate::modules::gameinput`
//! gives the buttons held at each of its polls). While it is open, and
//! until everything is let go after it closes, the title is given no pad
//! or keyboard input. Drawn by `larp_gpu::overlay`.

use std::time::{Duration, Instant};

use larp_game::settings::{Page, Target, When};
use larp_gpu::overlay::{self, MENU_DD_MAX_VISIBLE, MenuDropdown, MenuHit, MenuIcon, MenuItem, MenuTab, MenuView, Tone};

use super::{Pick, QUEUED, State, file, save, state};

/// The menu's actions, as bits of what is held.
pub const UP: u32 = 1;
pub const DOWN: u32 = 2;
pub const LEFT: u32 = 4;
pub const RIGHT: u32 = 8;
pub const CONFIRM: u32 = 0x10;
pub const BACK: u32 = 0x20;
pub const PREV_PAGE: u32 = 0x40;
pub const NEXT_PAGE: u32 = 0x80;
pub const TOGGLE: u32 = 0x100;
/// Not the menu's: F7 switches the `first_person` option, menu open or not.
pub const FIRST_PERSON: u32 = 0x200;
/// Not the menu's: F12 or View + Y takes a screenshot, menu open or not.
pub const SCREENSHOT: u32 = 0x400;
/// The selected option's value one back / one on, at once (LT / RT, - / +).
pub const VALUE_PREV: u32 = 0x800;
pub const VALUE_NEXT: u32 = 0x1000;
/// The selected option back to its default (Y, Delete).
pub const RESET: u32 = 0x2000;
/// Set with what is held when a pad pressed something: the hints then name
/// its buttons.
pub const FROM_PAD: u32 = 0x8000_0000;
/// With [`FROM_PAD`]: that pad is a PlayStation one, its buttons named so.
pub const FROM_PLAYSTATION: u32 = 0x4000_0000;
const FROM: u32 = FROM_PAD | FROM_PLAYSTATION;

const DIRECTIONS: u32 = UP | DOWN | LEFT | RIGHT;
/// What repeats while held.
const REPEATS: u32 = DIRECTIONS | VALUE_PREV | VALUE_NEXT;
/// A direction held repeats after this, then this often.
const REPEAT_AFTER: Duration = Duration::from_millis(350);
const REPEAT_EVERY: Duration = Duration::from_millis(90);

/// Options shown at once; the list scrolls past them.
const VISIBLE: usize = 11;

const TAB_COUNT: usize = 4;
const MODS_TAB: usize = 3;

#[derive(Default)]
pub(super) struct Menu {
    open: bool,
    page: usize,
    /// Per tab: the option/mod the cursor is on and the first one shown.
    cursor: [usize; TAB_COUNT],
    top: [usize; TAB_COUNT],
    /// While a value is being chosen (expanded dropdown): its highlighted index
    /// in the option's picks (0 = default, 1.. = choices).
    edit: Option<usize>,
    /// Scroll offset inside the expanded dropdown popover.
    edit_scroll: usize,
    /// What was held at the last poll.
    held: u32,
    /// The direction repeating and when it repeats next.
    repeat: Option<(u32, Instant)>,
    /// Closed, and the title gets nothing until all is let go.
    swallow: bool,
    /// A line for the next panel (a refused change).
    note: Option<String>,
    /// The last press came from a pad, and a PlayStation one.
    pad: bool,
    playstation: bool,
    /// Cached installed mod list (refreshed whenever the menu opens or Mods tab is selected).
    mods: Vec<larp_core::mods::ModEntry>,
    /// Mouse hover state (tab index and visible row slot).
    hover_tab: Option<usize>,
    hover_row: Option<usize>,
}

const PAGES: [Page; 3] = [Page::Picture, Page::Untested, Page::Discord];

/// The options of page `page`, by index into the state's.
fn on_page(s: &State, page: usize) -> Vec<usize> {
    if page >= PAGES.len() {
        return Vec::new();
    }
    (0..s.opts.len())
        .filter(|&i| s.opts[i].def.page == PAGES[page])
        .collect()
}

fn page_len(s: &State, page: usize) -> usize {
    if page == MODS_TAB {
        s.menu.mods.len()
    } else {
        on_page(s, page).len()
    }
}

fn clamp_scroll(s: &mut State, page: usize) {
    let len = page_len(s, page);
    if len == 0 {
        s.menu.cursor[page] = 0;
        s.menu.top[page] = 0;
        return;
    }
    let at = s.menu.cursor[page].min(len - 1);
    s.menu.cursor[page] = at;
    let top = &mut s.menu.top[page];
    if at < *top {
        *top = at;
    } else if at >= *top + VISIBLE {
        *top = at + 1 - VISIBLE;
    }
    let max_top = len.saturating_sub(VISIBLE);
    if *top > max_top {
        *top = max_top;
    }
}

fn clamp_dropdown_scroll(s: &mut State, total: usize) {
    let Some(e) = s.menu.edit else {
        s.menu.edit_scroll = 0;
        return;
    };
    let vis = total.min(MENU_DD_MAX_VISIBLE);
    let max_top = total.saturating_sub(vis);
    if e < s.menu.edit_scroll {
        s.menu.edit_scroll = e;
    } else if vis > 0 && e >= s.menu.edit_scroll + vis {
        s.menu.edit_scroll = e + 1 - vis;
    }
    s.menu.edit_scroll = s.menu.edit_scroll.min(max_top);
}

/// Handles mouse hover inside the F10 menu window. Returns true if consumed.
pub fn mouse_move(client_x: i32, client_y: i32, client_w: u32, client_h: u32) -> bool {
    let mut guard = state();
    let Some(s) = guard.as_mut() else { return false };
    if !s.menu.open {
        return false;
    }
    let page = s.menu.page;
    let visible = page_len(s, page).saturating_sub(s.menu.top[page]).min(VISIBLE);
    match overlay::menu_hit(client_x, client_y, client_w, client_h, TAB_COUNT, visible) {
        MenuHit::DropdownItem(slot) => {
            if let Some(cur_e) = s.menu.edit {
                let target = s.menu.edit_scroll + slot;
                if target != cur_e {
                    s.menu.edit = Some(target);
                    show(s);
                }
            }
        }
        MenuHit::DropdownOutside => {}
        MenuHit::Tab(i) => {
            if s.menu.hover_tab != Some(i) || s.menu.hover_row.is_some() {
                s.menu.hover_tab = Some(i);
                s.menu.hover_row = None;
                show(s);
            }
        }
        MenuHit::Row { slot, .. } => {
            if s.menu.hover_tab.is_some() || s.menu.hover_row != Some(slot) {
                s.menu.hover_tab = None;
                s.menu.hover_row = Some(slot);
                show(s);
            }
        }
        MenuHit::Inside | MenuHit::Outside => {
            if s.menu.hover_tab.is_some() || s.menu.hover_row.is_some() {
                s.menu.hover_tab = None;
                s.menu.hover_row = None;
                show(s);
            }
        }
    }
    true
}

/// Handles mouse click inside the F10 menu window (`right` = right mouse button).
pub fn mouse_button(client_x: i32, client_y: i32, client_w: u32, client_h: u32, right: bool) -> bool {
    let mut guard = state();
    let Some(s) = guard.as_mut() else { return false };
    if !s.menu.open {
        return false;
    }
    let page = s.menu.page;
    let visible = page_len(s, page).saturating_sub(s.menu.top[page]).min(VISIBLE);
    match overlay::menu_hit(client_x, client_y, client_w, client_h, TAB_COUNT, visible) {
        MenuHit::DropdownItem(slot) => {
            if right {
                s.menu.edit = None;
                s.menu.edit_scroll = 0;
                show(s);
                return true;
            }
            if s.menu.edit.is_some() && page != MODS_TAB {
                let list = on_page(s, page);
                let at = s.menu.cursor[page].min(list.len().saturating_sub(1));
                if let Some(&o) = list.get(at) {
                    let chosen = s.menu.edit_scroll + slot;
                    let total = s.opts[o].def.choices.len() + 1;
                    if chosen < total {
                        s.menu.edit = None;
                        s.menu.edit_scroll = 0;
                        change(s, o, pick(chosen));
                        show(s);
                    }
                }
            }
        }
        MenuHit::DropdownOutside => {
            // Clicking anywhere outside an open dropdown closes it cleanly.
            s.menu.edit = None;
            s.menu.edit_scroll = 0;
            show(s);
        }
        MenuHit::Tab(tab_idx) => {
            if !right && tab_idx < TAB_COUNT {
                s.menu.page = tab_idx;
                s.menu.edit = None;
                s.menu.edit_scroll = 0;
                s.menu.note = None;
                s.menu.hover_row = None;
                if tab_idx == MODS_TAB {
                    s.menu.mods = larp_core::mods::discover();
                }
                clamp_scroll(s, tab_idx);
                show(s);
            }
        }
        MenuHit::Row { slot, on_control, .. } => {
            let target_idx = s.menu.top[page] + slot;
            let len = page_len(s, page);
            if target_idx >= len {
                return true;
            }
            let was_selected = s.menu.cursor[page] == target_idx;
            s.menu.cursor[page] = target_idx;
            s.menu.note = None;
            if page != MODS_TAB && !right && (on_control || was_selected) {
                let list = on_page(s, page);
                if let Some(&o) = list.get(target_idx) {
                    if let Some(var) = s.opts[o].def.env.filter(|_| s.opts[o].env.is_some()) {
                        s.menu.edit = None;
                        s.menu.edit_scroll = 0;
                        s.menu.note = Some(larp_core::i18n::format("menu.note.fixed_by_env", &[&var]));
                    } else if let Some(cur_on) = toggle_state(&s.opts[o], s.opts[o].wanted) {
                        // Flip boolean switch immediately on 1 click.
                        s.menu.edit = None;
                        s.menu.edit_scroll = 0;
                        let target_text = if cur_on { "off" } else { "on" };
                        if let Some(ci) = s.opts[o].def.choices.iter().position(|c| c.text == target_text) {
                            change(s, o, Some(ci));
                        }
                    } else {
                        // Expand the floating combobox dropdown showing all choices!
                        let cur = index(s.opts[o].wanted);
                        let total = s.opts[o].def.choices.len() + 1;
                        s.menu.edit = Some(cur);
                        s.menu.edit_scroll = cur.saturating_sub(MENU_DD_MAX_VISIBLE / 2);
                        clamp_dropdown_scroll(s, total);
                    }
                }
            } else {
                s.menu.edit = None;
                s.menu.edit_scroll = 0;
            }
            clamp_scroll(s, page);
            show(s);
        }
        MenuHit::Inside | MenuHit::Outside => {
            if s.menu.edit.is_some() {
                s.menu.edit = None;
                s.menu.edit_scroll = 0;
                show(s);
            }
        }
    }
    true
}

/// Handles mouse wheel scrolling inside the F10 menu (scrolls open dropdown if active, else main list).
pub fn mouse_wheel(delta: i16) -> bool {
    let mut guard = state();
    let Some(s) = guard.as_mut() else { return false };
    if !s.menu.open || delta == 0 {
        return s.menu.open;
    }
    let page = s.menu.page;
    let steps = ((i32::from(delta).abs() + 60) / 120).clamp(1, 3) as usize;
    if s.menu.edit.is_some() && page != MODS_TAB {
        let list = on_page(s, page);
        let at = s.menu.cursor[page].min(list.len().saturating_sub(1));
        if let Some(&o) = list.get(at) {
            let total = s.opts[o].def.choices.len() + 1;
            let vis = total.min(MENU_DD_MAX_VISIBLE);
            let max_top = total.saturating_sub(vis);
            if delta > 0 {
                s.menu.edit_scroll = s.menu.edit_scroll.saturating_sub(steps);
            } else {
                s.menu.edit_scroll = (s.menu.edit_scroll + steps).min(max_top);
            }
            show(s);
        }
        return true;
    }
    let len = page_len(s, page);
    if len == 0 {
        return true;
    }
    let max_top = len.saturating_sub(VISIBLE);
    if delta > 0 {
        s.menu.top[page] = s.menu.top[page].saturating_sub(steps);
        if s.menu.cursor[page] >= s.menu.top[page] + VISIBLE {
            s.menu.cursor[page] = (s.menu.top[page] + VISIBLE - 1).min(len - 1);
        }
    } else {
        s.menu.top[page] = (s.menu.top[page] + steps).min(max_top);
        if s.menu.cursor[page] < s.menu.top[page] {
            s.menu.cursor[page] = s.menu.top[page];
        }
    }
    show(s);
    true
}

/// Where `pick` stands in an option's picks: the default first.
fn index(pick: Pick) -> usize {
    pick.map_or(0, |i| i + 1)
}

fn pick(index: usize) -> Pick {
    index.checked_sub(1)
}

/// Whether the menu is shown (mouse and keyboard lets the mouse go while it is).
pub fn is_open() -> bool {
    state().as_ref().is_some_and(|s| s.menu.open)
}

/// The menu's share of a poll of the input: `held`, the actions held now,
/// and whether anything at all is pressed. True if the title is to get no
/// input from this poll.
pub fn input(held: u32, anything: bool) -> bool {
    let mut guard = state();
    let Some(s) = guard.as_mut() else {
        return false;
    };
    let from_pad = held & FROM_PAD != 0;
    let playstation = held & FROM_PLAYSTATION != 0;
    let held = held & !FROM;
    let pressed = held & !s.menu.held;
    s.menu.held = held;
    if pressed & SCREENSHOT != 0 {
        larp_gpu::screenshot::take();
    }
    if pressed != 0 && (from_pad, playstation) != (s.menu.pad, s.menu.playstation) {
        s.menu.pad = from_pad;
        s.menu.playstation = playstation;
        if s.menu.open {
            show(s);
        }
    }
    if pressed & FIRST_PERSON != 0
        && let Some(o) = s.opts.iter().position(|o| o.def.target == Target::FirstPerson)
    {
        // Its choices are off, on.
        change(s, o, Some(usize::from(!crate::firstperson::on())));
        if s.menu.open {
            show(s);
        }
    }
    if pressed & TOGGLE != 0 {
        if s.menu.open {
            close(s);
        } else {
            s.menu.open = true;
            s.menu.swallow = false;
            s.menu.hover_tab = None;
            s.menu.hover_row = None;
            s.menu.mods = larp_core::mods::discover();
            show(s);
        }
        return true;
    }
    if !s.menu.open {
        if s.menu.swallow && anything {
            return true;
        }
        s.menu.swallow = false;
        return false;
    }
    let now = Instant::now();
    let mut act = pressed;
    match s.menu.repeat {
        _ if pressed & REPEATS != 0 => {
            let d = pressed & REPEATS;
            s.menu.repeat = Some((d & d.wrapping_neg(), now + REPEAT_AFTER));
        }
        Some((d, _)) if held & d == 0 => s.menu.repeat = None,
        Some((d, at)) if now >= at => {
            act |= d;
            s.menu.repeat = Some((d, now + REPEAT_EVERY));
        }
        _ => {}
    }
    if act != 0 {
        act_on(s, act);
        if s.menu.open {
            show(s);
        }
    }
    true
}

fn close(s: &mut State) {
    s.menu.open = false;
    s.menu.edit = None;
    s.menu.repeat = None;
    s.menu.note = None;
    s.menu.hover_tab = None;
    s.menu.hover_row = None;
    s.menu.swallow = true;
    overlay::hide();
}

fn act_on(s: &mut State, act: u32) {
    let page = s.menu.page;
    s.menu.note = None;
    if page == MODS_TAB {
        let len = s.menu.mods.len();
        if act & (LEFT | PREV_PAGE) != 0 {
            s.menu.page = (page + TAB_COUNT - 1) % TAB_COUNT;
        } else if act & (RIGHT | NEXT_PAGE) != 0 {
            s.menu.page = (page + 1) % TAB_COUNT;
        } else if act & BACK != 0 {
            close(s);
            return;
        } else if len > 0 {
            let at = s.menu.cursor[page].min(len - 1);
            if act & UP != 0 {
                s.menu.cursor[page] = (at + len - 1) % len;
            } else if act & DOWN != 0 {
                s.menu.cursor[page] = (at + 1) % len;
            }
        }
        let next_page = s.menu.page;
        clamp_scroll(s, next_page);
        return;
    }
    let list = on_page(s, page);
    let at = s.menu.cursor[page].min(list.len().saturating_sub(1));
    let Some(&o) = list.get(at) else { return };
    if let Some(e) = s.menu.edit {
        let n = s.opts[o].def.choices.len() + 1;
        if act & (UP | LEFT | VALUE_PREV) != 0 {
            s.menu.edit = Some((e + n - 1) % n);
            clamp_dropdown_scroll(s, n);
        } else if act & (DOWN | RIGHT | VALUE_NEXT) != 0 {
            s.menu.edit = Some((e + 1) % n);
            clamp_dropdown_scroll(s, n);
        } else if act & RESET != 0 {
            s.menu.edit = Some(0);
            clamp_dropdown_scroll(s, n);
        } else if act & CONFIRM != 0 {
            s.menu.edit = None;
            s.menu.edit_scroll = 0;
            change(s, o, pick(e));
        } else if act & BACK != 0 {
            s.menu.edit = None;
            s.menu.edit_scroll = 0;
        }
        return;
    }
    if act & (VALUE_PREV | VALUE_NEXT | RESET) != 0 {
        match s.opts[o].def.env.filter(|_| s.opts[o].env.is_some()) {
            Some(var) => {
                s.menu.note = Some(larp_core::i18n::format("menu.note.fixed_by_env", &[&var]));
            }
            None => {
                let n = s.opts[o].def.choices.len() + 1;
                let to = stepped(index(s.opts[o].wanted), n, act);
                change(s, o, pick(to));
            }
        }
        return;
    }
    if act & UP != 0 {
        s.menu.cursor[page] = (at + list.len() - 1) % list.len();
    } else if act & DOWN != 0 {
        s.menu.cursor[page] = (at + 1) % list.len();
    } else if act & (LEFT | PREV_PAGE) != 0 {
        s.menu.page = (page + TAB_COUNT - 1) % TAB_COUNT;
        if s.menu.page == MODS_TAB {
            s.menu.mods = larp_core::mods::discover();
        }
    } else if act & (RIGHT | NEXT_PAGE) != 0 {
        s.menu.page = (page + 1) % TAB_COUNT;
        if s.menu.page == MODS_TAB {
            s.menu.mods = larp_core::mods::discover();
        }
    } else if act & CONFIRM != 0 {
        match s.opts[o].def.env.filter(|_| s.opts[o].env.is_some()) {
            Some(var) => {
                s.menu.note = Some(larp_core::i18n::format("menu.note.fixed_by_env", &[&var]));
            }
            None => {
                let cur = index(s.opts[o].wanted);
                let total = s.opts[o].def.choices.len() + 1;
                s.menu.edit = Some(cur);
                s.menu.edit_scroll = cur.saturating_sub(MENU_DD_MAX_VISIBLE / 2);
                clamp_dropdown_scroll(s, total);
            }
        }
    } else if act & BACK != 0 {
        close(s);
        return;
    }
    let next_page = s.menu.page;
    clamp_scroll(s, next_page);
}

/// The hint row's text: the keyboard's, an Xbox pad's or a PlayStation
/// pad's buttons, browsing or choosing a value.
fn hints_key(pad: bool, playstation: bool, edit: bool) -> &'static str {
    match (pad, playstation, edit) {
        (true, true, true) => "menu.hints.ps_edit",
        (true, true, false) => "menu.hints.ps_browse",
        (true, false, true) => "menu.hints.pad_edit",
        (true, false, false) => "menu.hints.pad_browse",
        (false, _, true) => "menu.hints.edit",
        (false, _, false) => "menu.hints.browse",
    }
}

/// Where index `e` of `n` picks goes for a quick change `act`: the default
/// (index 0) for [`RESET`], else one back or one on, round.
fn stepped(e: usize, n: usize, act: u32) -> usize {
    if act & RESET != 0 {
        0
    } else if act & VALUE_PREV != 0 {
        (e + n - 1) % n
    } else {
        (e + 1) % n
    }
}

/// The file's value of option `o` becomes `to`: written to the file at
/// once, and given to the title at once or at the next start.
fn change(s: &mut State, o: usize, to: Pick) {
    let opt = &mut s.opts[o];
    if opt.wanted == to {
        return;
    }
    let (was, def) = (opt.text(opt.wanted), opt.def);
    opt.wanted = to;
    let text = to.map_or("default", |i| def.choices[i].text);
    s.file.set(def.key, text, def.page);
    let saved = match save(&s.path, &s.file.text()) {
        Ok(()) => format!("written to {}", s.path.display()),
        Err(e) => format!("not written to {} ({e})", s.path.display()),
    };
    let opt = &mut s.opts[o];
    let when = match opt.when(s.live) {
        w @ (When::Now | When::Reset) if !def.target.in_block() => {
            opt.running = to;
            super::ours(def.target, to.map(|i| def.choices[i].value));
            if w == When::Now { "at once, by the layer" } else { "at the title's frame reset, which the layer asks for" }
                .to_owned()
        }
        w @ (When::Now | When::Reset) => {
            opt.queued = Some(to);
            QUEUED.store(true, std::sync::atomic::Ordering::Release);
            if w == When::Now { "at once" } else { "at once, by the title's frame reset" }.to_owned()
        }
        When::Start(why) => format!("at the next start ({why})"),
    };
    println!(
        "settings       menu: {} {} -> {}, {when}; {saved}",
        def.key,
        was,
        opt.text(to)
    );
    if def.target == Target::Upscaler
        && s.live
        && let Some(taa) = s.opts.iter_mut().find(|opt| opt.def.key == "taa")
        && taa.wanted.is_none()
        && taa.running.is_none()
        && taa.env.is_none()
    {
        taa.queued = Some(None);
        QUEUED.store(true, std::sync::atomic::Ordering::Release);
    }
}

fn when_text(when: When) -> (&'static str, Tone) {
    match when {
        When::Now => (larp_core::i18n::text("menu.when.now"), Tone::Now),
        When::Reset => (larp_core::i18n::text("menu.when.reset"), Tone::Now),
        When::Start(_) => (larp_core::i18n::text("menu.when.start"), Tone::Later),
    }
}

fn setting_label(def: &larp_game::settings::Setting) -> &str {
    let key = format!("setting.{}.label", def.key);
    larp_core::i18n::lookup(&key).unwrap_or(def.label)
}

fn setting_about(def: &larp_game::settings::Setting) -> &str {
    let key = format!("setting.{}.about", def.key);
    larp_core::i18n::lookup(&key).unwrap_or(def.about)
}

/// Detects whether an option is a plain on/off toggle and returns its current bool state.
fn toggle_state(opt: &super::Opt, pick_val: Pick) -> Option<bool> {
    if opt.env.is_some() || opt.def.choices.len() != 2 {
        return None;
    }
    let c0 = opt.def.choices[0].text;
    let c1 = opt.def.choices[1].text;
    let is_switch = (c0 == "off" && c1 == "on") || (c0 == "on" && c1 == "off");
    if !is_switch {
        return None;
    }
    let idx = pick_val?;
    Some(opt.def.choices.get(idx)?.text == "on")
}

/// The redesigned two-column frosted-glass F10 menu, shown from the next present.
fn show(s: &State) {
    let page = s.menu.page;
    let tab_specs = [
        (larp_core::i18n::text("menu.page.picture"), "Display, upscaler & FG", MenuIcon::Picture),
        (larp_core::i18n::text("menu.page.untested"), "Engine & experimental", MenuIcon::Untested),
        (larp_core::i18n::text("menu.page.discord"), "Rich Presence profile", MenuIcon::Discord),
        ("Mods", "Load order & status", MenuIcon::Mods),
    ];
    let tabs: Vec<MenuTab> = tab_specs
        .iter()
        .enumerate()
        .map(|(i, &(name, subtitle, icon))| MenuTab {
            name: name.to_owned(),
            subtitle: subtitle.to_owned(),
            icon,
            active: i == page,
        })
        .collect();

    let page_title = tab_specs[page].0.to_owned();
    let hints = if s.menu.pad {
        larp_core::i18n::text(hints_key(true, s.menu.playstation, s.menu.edit.is_some())).to_owned()
    } else {
        "Click / Scroll / Arrows   Left-Right tab   Enter change   Esc / F10 close".to_owned()
    };

    if page == MODS_TAB {
        let total = s.menu.mods.len();
        let top = s.menu.top[page].min(total.saturating_sub(VISIBLE));
        let at = s.menu.cursor[page].min(total.saturating_sub(1));
        let mut items = Vec::with_capacity(VISIBLE);
        if total == 0 {
            items.push(MenuItem {
                label: "No mods installed in mods\\".to_owned(),
                value: String::new(),
                value_tone: Tone::Dim,
                when: String::new(),
                when_tone: Tone::Dim,
                selected: true,
                editing: false,
                is_toggle: None,
                read_only: true,
            });
        } else {
            for slot in 0..VISIBLE {
                let Some(m) = s.menu.mods.get(top + slot) else { break };
                let (status_text, status_tone) = match &m.status {
                    larp_core::mods::LoadStatus::Loaded => ("Enabled", Tone::Now),
                    larp_core::mods::LoadStatus::Pending if m.enabled => ("Enabled", Tone::Now),
                    larp_core::mods::LoadStatus::Disabled | larp_core::mods::LoadStatus::Pending => ("Disabled", Tone::Dim),
                    larp_core::mods::LoadStatus::ManagedByHost(_) => ("Managed", Tone::Value),
                    larp_core::mods::LoadStatus::Failed(_) => ("Failed", Tone::Later),
                };
                let sub = if !m.conflicts.is_empty() {
                    format!("{} conflict(s)", m.conflicts.len())
                } else {
                    m.folder_label.clone()
                };
                let sub_tone = if !m.conflicts.is_empty() { Tone::Later } else { Tone::Dim };
                items.push(MenuItem {
                    label: format!("#{}   {}", m.priority, m.file_name),
                    value: status_text.to_owned(),
                    value_tone: status_tone,
                    when: sub,
                    when_tone: sub_tone,
                    selected: top + slot == at,
                    editing: false,
                    is_toggle: None,
                    read_only: true,
                });
            }
        }
        let (about, effect, effect_tone, note) = if let Some(m) = s.menu.mods.get(at) {
            let about = format!("{}  —  {}", m.display_name, m.path.display());
            let (eff, tone) = match &m.status {
                larp_core::mods::LoadStatus::Loaded => ("Loaded at startup in priority order.".to_owned(), Tone::Now),
                larp_core::mods::LoadStatus::Disabled => ("Disabled in mods.ini (toggle in Aetos Launcher).".to_owned(), Tone::Dim),
                larp_core::mods::LoadStatus::ManagedByHost(h) => (format!("Managed by {h} (loads .asi files beside it)."), Tone::Value),
                larp_core::mods::LoadStatus::Failed(code) => (format!("LoadLibraryW failed with Windows error {code}."), Tone::Later),
                larp_core::mods::LoadStatus::Pending => ("Configured in mods.ini (applies at startup).".to_owned(), Tone::Value),
            };
            let note = m.conflicts.first().cloned().unwrap_or_default();
            (about, eff, tone, note)
        } else {
            (
                "Drop .dll or .asi mods (such as Meritline Achievements.dll) into the mods\\ folder.".to_owned(),
                "Configure load order, enable/disable, and conflicts in the Aetos Launcher.".to_owned(),
                Tone::Dim,
                String::new(),
            )
        };
        overlay::show_menu(MenuView {
            brand: "AETOS".to_owned(),
            version: overlay::version().to_owned(),
            tabs,
            page_title,
            page_about: format!("{total} installed (priority order)"),
            items,
            scroll_top: top,
            scroll_visible: VISIBLE,
            scroll_total: total,
            about,
            effect,
            effect_tone,
            note,
            hints,
            hover_tab: s.menu.hover_tab,
            hover_row: s.menu.hover_row,
            dropdown: None,
        });
        return;
    }

    let list = on_page(s, page);
    let at = s.menu.cursor[page].min(list.len().saturating_sub(1));
    let top = s.menu.top[page];
    let page_about = match PAGES[page] {
        Page::Picture => larp_core::i18n::text("menu.page_about.picture"),
        Page::Untested => larp_core::i18n::text("menu.page_about.untested"),
        Page::Discord => larp_core::i18n::text("menu.page_about.discord"),
    }
    .to_owned();

    let mut items = Vec::with_capacity(VISIBLE);
    for slot in 0..VISIBLE {
        let Some(&o) = list.get(top + slot) else {
            break;
        };
        let opt = &s.opts[o];
        let selected = top + slot == at;
        let editing = s.menu.edit.is_some() && selected;
        let (value, value_tone, when, when_tone, is_toggle) = match (&opt.env, s.menu.edit.filter(|_| selected)) {
            (Some((text, _)), _) => (
                text.clone(),
                Tone::Fixed,
                larp_core::i18n::text("menu.when.env").to_owned(),
                Tone::Fixed,
                None,
            ),
            (None, Some(e)) => {
                let (w, t) = when_text(opt.when(s.live));
                (
                    opt.display_text(pick(e)),
                    Tone::Heading,
                    w.to_owned(),
                    t,
                    None,
                )
            }
            (None, None) => {
                let (w, t) = when_text(opt.when(s.live));
                (
                    opt.display_text(opt.wanted),
                    Tone::Value,
                    w.to_owned(),
                    t,
                    toggle_state(opt, opt.wanted),
                )
            }
        };
        items.push(MenuItem {
            label: setting_label(opt.def).to_owned(),
            value,
            value_tone,
            when,
            when_tone,
            selected,
            editing,
            is_toggle,
            read_only: false,
        });
    }

    let selected = list.get(at).map(|&o| &s.opts[o]);
    let about = selected.map_or_else(String::new, |o| setting_about(o.def).to_owned());
    let (effect, effect_tone, state_line) = match selected {
        Some(o) => match (&o.env, o.def.env) {
            (Some((text, _)), Some(var)) => (
                larp_core::i18n::format("menu.effect.env", &[&var, text]),
                Tone::Fixed,
                String::new(),
            ),
            _ => {
                let when = o.when(s.live);
                let tone = if matches!(when, When::Now | When::Reset) {
                    Tone::Now
                } else {
                    Tone::Later
                };
                let running = if o.wanted != o.running && !matches!(when, When::Now | When::Reset) {
                    larp_core::i18n::format("menu.status.this_run", &[&o.display_text(o.running)])
                } else {
                    super::ours_status(o.def.target)
                };
                (file::when_localized(when), tone, running)
            }
        },
        None => (String::new(), Tone::Dim, String::new()),
    };
    let mut note = s.menu.note.clone().unwrap_or(state_line);
    if s.manager.is_none() && selected.is_some_and(|o| o.def.target.in_block()) {
        note = larp_core::i18n::text("menu.status.no_hooks").to_owned();
    }

    let dropdown = s.menu.edit.and_then(|highlighted| {
        let opt = selected?;
        let row_slot = at.checked_sub(top)?;
        if row_slot >= VISIBLE {
            return None;
        }
        let mut options = Vec::with_capacity(opt.def.choices.len() + 1);
        options.push(opt.display_text(None));
        for ci in 0..opt.def.choices.len() {
            options.push(opt.display_text(Some(ci)));
        }
        let total_opts = options.len();
        let vis = total_opts.min(MENU_DD_MAX_VISIBLE);
        let scroll_top = s.menu.edit_scroll.min(total_opts.saturating_sub(vis));
        Some(MenuDropdown {
            row_slot,
            options,
            current: index(opt.wanted),
            highlighted: highlighted.min(total_opts.saturating_sub(1)),
            scroll_top,
        })
    });

    overlay::show_menu(MenuView {
        brand: "AETOS".to_owned(),
        version: overlay::version().to_owned(),
        tabs,
        page_title,
        page_about,
        items,
        scroll_top: top,
        scroll_visible: VISIBLE,
        scroll_total: list.len(),
        about,
        effect,
        effect_tone,
        note,
        hints,
        hover_tab: s.menu.hover_tab,
        hover_row: s.menu.hover_row,
        dropdown,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_changes_go_round_and_reset() {
        // Three choices and the default: indexes 0..4.
        assert_eq!(stepped(0, 4, VALUE_NEXT), 1);
        assert_eq!(stepped(3, 4, VALUE_NEXT), 0);
        assert_eq!(stepped(0, 4, VALUE_PREV), 3);
        assert_eq!(stepped(2, 4, RESET), 0);
        assert_eq!(stepped(2, 4, RESET | VALUE_NEXT), 0);
    }

    #[test]
    fn pad_hints_fit_the_menu() {
        assert_eq!(hints_key(true, true, false), "menu.hints.ps_browse");
        assert_eq!(hints_key(false, true, true), "menu.hints.edit");
        for key in ["menu.hints.pad_browse", "menu.hints.pad_edit", "menu.hints.ps_browse", "menu.hints.ps_edit"] {
            assert!(larp_core::i18n::display_width(larp_core::i18n::text(key)) <= 74, "{key}");
        }
    }
}