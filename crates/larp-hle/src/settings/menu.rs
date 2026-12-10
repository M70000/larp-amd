//! The settings menu over the game: toggled with F10, driven by a pad's
//! d-pad or left stick, A and B and the shoulders, or by the keyboard's
//! arrows, Enter, Escape, Tab and the page keys (`crate::modules::gameinput`
//! gives the buttons held at each of its polls). While it is open, and
//! until everything is let go after it closes, the title is given no pad
//! or keyboard input. Drawn by `larp_gpu::overlay`.

use std::time::{Duration, Instant};

use larp_game::settings::{Page, Target, When};
use larp_gpu::overlay::{self, MenuIcon, MenuItem, MenuTab, MenuView, Tone};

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

#[derive(Default)]
pub(super) struct Menu {
    open: bool,
    page: usize,
    /// Per page: the option the cursor is on and the first one shown.
    cursor: [usize; PAGES.len()],
    top: [usize; PAGES.len()],
    /// While a value is being chosen: its index in the option's picks
    /// (0 the default).
    edit: Option<usize>,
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
}

const PAGES: [Page; 3] = [Page::Picture, Page::Untested, Page::Discord];

/// The options of page `page`, by index into the state's.
fn on_page(s: &State, page: usize) -> Vec<usize> {
    (0..s.opts.len())
        .filter(|&i| s.opts[i].def.page == PAGES[page])
        .collect()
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
    s.menu.swallow = true;
    overlay::hide();
}

fn act_on(s: &mut State, act: u32) {
    let page = s.menu.page;
    let list = on_page(s, page);
    let at = s.menu.cursor[page].min(list.len().saturating_sub(1));
    let Some(&o) = list.get(at) else { return };
    s.menu.note = None;
    if let Some(e) = s.menu.edit {
        let n = s.opts[o].def.choices.len() + 1;
        if act & (UP | LEFT | VALUE_PREV) != 0 {
            s.menu.edit = Some((e + n - 1) % n);
        } else if act & (DOWN | RIGHT | VALUE_NEXT) != 0 {
            s.menu.edit = Some((e + 1) % n);
        } else if act & RESET != 0 {
            s.menu.edit = Some(0);
        } else if act & CONFIRM != 0 {
            s.menu.edit = None;
            change(s, o, pick(e));
        } else if act & BACK != 0 {
            s.menu.edit = None;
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
        s.menu.page = (page + PAGES.len() - 1) % PAGES.len();
    } else if act & (RIGHT | NEXT_PAGE) != 0 {
        s.menu.page = (page + 1) % PAGES.len();
    } else if act & CONFIRM != 0 {
        match s.opts[o].def.env.filter(|_| s.opts[o].env.is_some()) {
            Some(var) => {
                s.menu.note = Some(larp_core::i18n::format("menu.note.fixed_by_env", &[&var]));
            }
            None => s.menu.edit = Some(index(s.opts[o].wanted)),
        }
    } else if act & BACK != 0 {
        close(s);
        return;
    }
    // The cursor's row stays in view.
    let page = s.menu.page;
    let at = s.menu.cursor[page];
    let top = &mut s.menu.top[page];
    if at < *top {
        *top = at;
    } else if at >= *top + VISIBLE {
        *top = at + 1 - VISIBLE;
    }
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
    let list = on_page(s, page);
    let at = s.menu.cursor[page].min(list.len().saturating_sub(1));
    let top = s.menu.top[page];

    let tab_specs = [
        (larp_core::i18n::text("menu.page.picture"), "Display, upscaler & FG", MenuIcon::Picture),
        (larp_core::i18n::text("menu.page.untested"), "Engine & experimental", MenuIcon::Untested),
        (larp_core::i18n::text("menu.page.discord"), "Rich Presence profile", MenuIcon::Discord),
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
                    format!("< {} >", opt.display_text(pick(e))),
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
    let hints = larp_core::i18n::text(hints_key(s.menu.pad, s.menu.playstation, s.menu.edit.is_some())).to_owned();

    overlay::show_menu(MenuView {
        brand: "AETOS".to_owned(),
        version: overlay::version().to_owned(),
        tabs,
        page_title,
        page_about,
        counter: format!("{} / {}", at + 1, list.len()),
        items,
        scroll_top: top,
        scroll_visible: VISIBLE,
        scroll_total: list.len(),
        about,
        effect,
        effect_tone,
        note,
        hints,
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