//! The settings file: an ini of `key = value` lines under `[section]`
//! headers, with `;` or `#` comments. Kept as its lines, so that a value
//! changed from the menu replaces its one line and every comment stays.

use larp_game::settings::{Page, SETTINGS, Setting, When};

pub(super) struct File {
    lines: Vec<String>,
}

/// One `key = value` line: its number (from 1), the key and the value,
/// trimmed, without an inline comment.
pub(super) struct Entry<'a> {
    pub(super) line: usize,
    pub(super) key: &'a str,
    pub(super) value: &'a str,
}

/// A line's key and value, if it is a `key = value` line.
fn entry(line: &str) -> Option<(&str, &str)> {
    let t = line.trim();
    if t.is_empty() || t.starts_with([';', '#', '[']) {
        return None;
    }
    let (key, value) = t.split_once('=')?;
    let value = value.split([';', '#']).next().unwrap_or("");
    Some((key.trim(), value.trim()))
}

/// The section a page's options are in.
pub(super) fn section(page: Page) -> &'static str {
    match page {
        Page::Picture => "picture",
        Page::Untested => "untested",
        Page::Discord => "discord",
    }
}

impl File {
    pub(super) fn parse(text: &str) -> File {
        // A byte order mark (an editor's "UTF-8 with BOM") would otherwise
        // stay on the first line and hide its key, as `controls.ini` skips it.
        File {
            lines: text.trim_start_matches('\u{FEFF}').lines().map(str::to_owned).collect(),
        }
    }

    /// Lines that are not entries, comments, blank or a section header.
    pub(super) fn strays(&self) -> impl Iterator<Item = usize> + '_ {
        self.lines.iter().enumerate().filter_map(|(i, l)| {
            let t = l.trim();
            let plain = t.is_empty()
                || t.starts_with([';', '#'])
                || (t.starts_with('[') && t.ends_with(']'));
            (!plain && entry(l).is_none()).then_some(i + 1)
        })
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = Entry<'_>> {
        self.lines.iter().enumerate().filter_map(|(i, l)| {
            entry(l).map(|(key, value)| Entry {
                line: i + 1,
                key,
                value,
            })
        })
    }

    /// `key = value` in place of the key's last line; a key the file does
    /// not have goes at the end of its section, a section it does not have
    /// at the end of the file.
    pub(super) fn set(&mut self, key: &str, value: &str, page: Page) {
        let line = format!("{key} = {value}");
        if let Some(i) = self
            .lines
            .iter()
            .rposition(|l| entry(l).is_some_and(|(k, _)| k == key))
        {
            self.lines[i] = line;
            return;
        }
        let header = format!("[{}]", section(page));
        match self.lines.iter().position(|l| l.trim() == header) {
            Some(start) => {
                // After the section's last entry, or its header.
                let end = self.lines[start + 1..]
                    .iter()
                    .position(|l| l.trim().starts_with('['))
                    .map_or(self.lines.len(), |n| start + 1 + n);
                let after = (start + 1..end)
                    .rev()
                    .find(|&i| entry(&self.lines[i]).is_some())
                    .unwrap_or(start);
                self.lines.insert(after + 1, line);
            }
            None => {
                self.lines.push(String::new());
                self.lines.push(header);
                self.lines.push(line);
            }
        }
    }

    /// Whether the file has a page's section header.
    pub(super) fn has_section(&self, page: Page) -> bool {
        let header = format!("[{}]", section(page));
        self.lines.iter().any(|l| l.trim().eq_ignore_ascii_case(&header))
    }

    /// The value of the key's last line, if the file has it.
    pub(super) fn value(&self, key: &str) -> Option<&str> {
        self.lines
            .iter()
            .rev()
            .find_map(|l| entry(l).filter(|(k, _)| *k == key).map(|(_, v)| v))
    }

    pub(super) fn text(&self) -> String {
        let mut text = self.lines.join("\n");
        text.push('\n');
        text
    }
}

/// The values an option takes, for its comment and for a warning.
pub(super) fn values(setting: &Setting) -> String {
    let numbers: Vec<Option<i64>> = setting
        .choices
        .iter()
        .map(|c| c.text.parse::<i64>().ok().filter(|&n| n as f64 == c.value))
        .collect();
    let consecutive = numbers.len() > 4
        && numbers.iter().all(Option::is_some)
        && numbers
            .windows(2)
            .all(|w| w[1].unwrap() == w[0].unwrap() + 1);
    if consecutive {
        return format!(
            "default, {} to {}",
            setting.choices[0].text,
            setting.choices[setting.choices.len() - 1].text
        );
    }
    let mut out = String::from("default");
    for c in setting.choices {
        out.push_str(", ");
        out.push_str(c.text);
    }
    out
}

/// When a change takes effect, as the file's comments say it (always English).
pub(super) fn when(when: When) -> String {
    match when {
        When::Now => "Takes effect at once.".into(),
        When::Reset => "Takes effect at once: the title makes its renderer's resources again.".into(),
        When::Start(why) => format!("Takes effect at the next start ({why})."),
    }
}

/// Localised version of [`when`] for the F10 overlay menu.
pub(super) fn when_localized(when: When) -> String {
    match when {
        When::Now => larp_core::i18n::text("menu.effect.now").to_owned(),
        When::Reset => larp_core::i18n::text("menu.effect.reset").to_owned(),
        When::Start(why) => larp_core::i18n::format("menu.effect.start", &[&localize_start_reason(why)]),
    }
}

fn localize_start_reason(why: &str) -> &str {
    let key = match why {
        "the title makes its window and back buffers at this size once, at start" => "setting.start_reason.resolution",
        "no hook of the condition of the settings manager's update" => "setting.start_reason.no_update_hook",
        "neither DLSS nor FSR is there, or no hook of the title's frame reset" => "setting.start_reason.no_upscaler_or_reset",
        _ => return why,
    };
    larp_core::i18n::text(key)
}

/// The file as it is written when there is none: every option at its
/// default, which leaves the title's own values.
pub(super) fn default_text() -> String {
    let mut out = String::from(
        "; The compatibility layer's settings for this title: the title's graphics settings, which the
; console build has no menu for, and the layer's own options.
;
; `default` leaves the title's own value (the layer's, for one of the layer's options): with every key at
; default this file changes nothing. The menu over the game (F10) shows the same options and writes
; each change here at once, keeping these comments. An environment variable that sets the same thing
; (each option's comment names it) wins over this file. Unknown keys and values not listed are
; reported in the log and ignored.
",
    );
    for page in [Page::Picture, Page::Untested] {
        out.push('\n');
        match page {
            Page::Picture => out.push_str("; Settings whose effect was read in the title's code.\n"),
            Page::Untested => out.push_str(
                "; Untested: settings the title reads whose effect on this host is not known. Quality levels:\n\
                 ; low, medium, high, ultra.\n",
            ),
            Page::Discord => {}
        }
        out.push_str(&format!("[{}]\n", section(page)));
        options(&mut out, page);
    }
    out.push('\n');
    out.push_str(&discord_section());
    out
}

/// The options of a page, each with its comment, at default.
fn options(out: &mut String, page: Page) {
    for s in SETTINGS.iter().filter(|s| s.page == page) {
        out.push('\n');
        out.push_str(&format!("; {}. {}\n", s.label, s.about));
        let mut tail = format!("Values: {}. {}", values(s), when(s.when));
        if let Some(var) = s.env {
            tail.push_str(&format!(" {var} wins over it."));
        }
        out.push_str(&format!("; {tail}\n"));
        out.push_str(&format!("{} = default\n", s.key));
    }
}

/// The Discord section as a new file has it: the options and the free
/// texts (`larp_game::settings::DISCORD_TEXT_KEYS`).
pub(super) fn discord_section() -> String {
    let mut out = String::from(
        "; Discord Rich Presence, shown through the Discord app running on this PC (the menu's Discord page).\n\
         ; District, mission, chapter and character are what the game reports, by the names discord-names.ini\n\
         ; (beside this file) gives; a line with nothing known shows nothing.\n",
    );
    out.push_str(&format!("[{}]\n", section(Page::Discord)));
    options(&mut out, Page::Discord);
    out.push_str(
        "\n; Custom first line: the text the first line shows when it is custom. No ; or # in it. Read again while\n\
         ; the game runs.\n\
         discord_details_text = \n\
         \n\
         ; Custom second line: the text the second line shows when it is custom.\n\
         discord_state_text = \n\
         \n\
         ; Large picture: an image's key in the Discord application's art assets, or an https URL of a picture.\n\
         ; default is the key logo.\n\
         discord_image = default\n",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_byte_order_mark_does_not_hide_the_first_line() {
        // Notepad's "UTF-8 with BOM" and PowerShell 5's `-Encoding UTF8`
        // start the file with U+FEFF.
        let file = File::parse("\u{FEFF}upscaler = fsr ; comment\n[picture]\nreflex = on\n");
        let entries: Vec<(&str, &str)> = file.entries().map(|e| (e.key, e.value)).collect();
        assert_eq!(entries, [("upscaler", "fsr"), ("reflex", "on")]);
        assert_eq!(file.strays().count(), 0);

        let commented = File::parse("\u{FEFF}; The settings\n[picture]\n");
        assert_eq!(commented.strays().count(), 0);
    }

    #[test]
    fn the_discord_section_holds_its_options_and_texts() {
        let file = File::parse(&default_text());
        assert!(file.has_section(Page::Discord));
        assert_eq!(file.strays().count(), 0);
        for key in ["discord_rpc", "discord_details", "discord_state", "discord_timer", "discord_image"] {
            assert_eq!(file.value(key), Some("default"), "{key}");
        }
        assert_eq!(file.value("discord_details_text"), Some(""));
        assert_eq!(file.value("discord_state_text"), Some(""));
        // Every key of the file is an option's or one of the texts.
        for e in file.entries() {
            assert!(
                SETTINGS.iter().any(|s| s.key == e.key) || larp_game::settings::DISCORD_TEXT_KEYS.contains(&e.key),
                "{}",
                e.key
            );
        }
    }

    #[test]
    fn a_text_set_from_the_menu_lands_in_the_discord_section() {
        let mut file = File::parse("[picture]\nreflex = on\n\n[discord]\ndiscord_rpc = on\n");
        file.set("discord_state_text", "Cruising", Page::Discord);
        file.set("discord_details", "chapter", Page::Discord);
        assert_eq!(file.text(), "[picture]\nreflex = on\n\n[discord]\ndiscord_rpc = on\ndiscord_state_text = Cruising\ndiscord_details = chapter\n");
        assert_eq!(file.value("discord_state_text"), Some("Cruising"));
        assert!(!File::parse("[picture]\n").has_section(Page::Discord));
    }
}
