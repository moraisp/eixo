use std::collections::hash_map::DefaultHasher;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use ratatui::style::{Color, Modifier, Style};
use serde::Deserialize;

use crate::bridge::client::default_config_dir;
use crate::state::settings::Settings;

/// The colors that everything is drawn with, and what each is for.
pub const THEME_ROLES: &[(&str, &str)] = &[
    ("accent", "Titles, the selected row, links on light themes"),
    ("accent_fg", "Text on the accent color"),
    ("fg", "Normal text"),
    ("fg_bright", "Text that stands out"),
    ("fg_soft", "Text that stands back a little"),
    ("muted", "Labels, hints, separators"),
    ("border", "Lines and frames"),
    ("bg", "Behind everything. The terminal's own unless set"),
    ("surface", "Behind modals and code"),
    ("surface_alt", "Behind the selected row"),
    ("selection_bg", "Behind your prompts and selected text"),
    ("selection_fg", "Text on selection_bg"),
    ("empty_bar", "The empty part of a gauge"),
    ("red", "Errors, Bypass, a gauge that is nearly full"),
    (
        "yellow",
        "Warnings, Edits, the folder in the bar, types in code",
    ),
    (
        "orange",
        "The model in the bar, Claude, shortcuts in the menu, constants in code",
    ),
    (
        "green",
        "Success, Ask, a gauge with room, Codex, strings in code",
    ),
    ("cyan", "Plan, links on dark themes, Antigravity"),
    ("blue", "Cursor, functions in code"),
    (
        "magenta",
        "Auto, the effort in the bar, Pi, keywords in code",
    ),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub name: String,
    pub generation: String,
    pub is_light: bool,
    pub is_ansi: bool,
    /// `Color::Reset` unless the user sets it, so the terminal's background, transparency, and blur
    /// show through.
    pub bg: Color,
    pub surface: Color,
    pub surface_alt: Color,
    pub selection_bg: Color,
    pub selection_fg: Color,
    pub fg: Color,
    pub fg_bright: Color,
    pub fg_soft: Color,
    pub muted: Color,
    pub border: Color,
    pub accent: Color,
    pub accent_fg: Color,
    pub red: Color,
    pub yellow: Color,
    pub orange: Color,
    pub green: Color,
    pub cyan: Color,
    pub blue: Color,
    pub magenta: Color,
    pub empty_bar: Color,
}

fn color_hash_tag(c: Color) -> (u8, u8, u8, u8) {
    match c {
        Color::Rgb(r, g, b) => (1, r, g, b),
        Color::Reset => (0, 0, 0, 0),
        Color::Black => (2, 0, 0, 0),
        Color::Red => (2, 1, 0, 0),
        Color::Green => (2, 2, 0, 0),
        Color::Yellow => (2, 3, 0, 0),
        Color::Blue => (2, 4, 0, 0),
        Color::Magenta => (2, 5, 0, 0),
        Color::Cyan => (2, 6, 0, 0),
        Color::Gray => (2, 7, 0, 0),
        Color::DarkGray => (2, 8, 0, 0),
        Color::LightRed => (2, 9, 0, 0),
        Color::LightGreen => (2, 10, 0, 0),
        Color::LightYellow => (2, 11, 0, 0),
        Color::LightBlue => (2, 12, 0, 0),
        Color::LightMagenta => (2, 13, 0, 0),
        Color::LightCyan => (2, 14, 0, 0),
        Color::White => (2, 15, 0, 0),
        Color::Indexed(i) => (3, i, 0, 0),
    }
}

fn rgb_luminance(r: u8, g: u8, b: u8) -> f32 {
    0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32
}

fn parse_hex_color(raw: &str) -> Option<Color> {
    let hex = raw.trim().strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Color::Rgb(r, g, b))
}

/// Strips inline TOML comments outside quotes and trims surrounding single or double quotes.
fn parse_toml_value(raw: &str) -> &str {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return &rest[..end];
        }
    }
    if let Some(rest) = s.strip_prefix('\'') {
        if let Some(end) = rest.find('\'') {
            return &rest[..end];
        }
    }
    // Bare value: allow `#RRGGBB` at start, strip trailing ` # comment`.
    if let Some(hash_pos) = s.find(" #") {
        s[..hash_pos].trim()
    } else if let Some(tab_hash) = s.find("\t#") {
        s[..tab_hash].trim()
    } else {
        s
    }
}

pub(crate) fn omarchy_state_current_dir() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_STATE_HOME") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed).join("omarchy/current");
            if p.join("theme/colors.toml").is_file() {
                return Some(p);
            }
        }
    }
    if let Some(home) = dirs::home_dir() {
        let state_p = home.join(".local/state/omarchy/current");
        if state_p.join("theme/colors.toml").is_file() {
            return Some(state_p);
        }
        let cfg_p = home.join(".config/omarchy/current");
        if cfg_p.join("theme/colors.toml").is_file() {
            return Some(cfg_p);
        }
        return Some(state_p);
    }
    None
}

const ANSI_COLORS: [Color; 16] = [
    Color::Black,
    Color::Red,
    Color::Green,
    Color::Yellow,
    Color::Blue,
    Color::Magenta,
    Color::Cyan,
    Color::Gray,
    Color::DarkGray,
    Color::LightRed,
    Color::LightGreen,
    Color::LightYellow,
    Color::LightBlue,
    Color::LightMagenta,
    Color::LightCyan,
    Color::White,
];

macro_rules! role_access {
    ($($role:ident)*) => {
        impl Theme {
            pub fn role(&self, name: &str) -> Option<Color> {
                match name {
                    $(stringify!($role) => Some(self.$role),)*
                    _ => None,
                }
            }

            fn role_mut(&mut self, name: &str) -> Option<&mut Color> {
                match name {
                    $(stringify!($role) => Some(&mut self.$role),)*
                    _ => None,
                }
            }
        }
    };
}

role_access! {
    accent accent_fg fg fg_bright fg_soft muted border bg surface surface_alt selection_bg
    selection_fg empty_bar red yellow orange green cyan blue magenta
}

/// How many themes may build on each other.
const MAX_THEME_DEPTH: usize = 5;

/// A theme of the user, `themes/<name>.json`.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ThemeFile {
    /// The theme that has the colors which are not in `colors`.
    base: String,
    light: Option<bool>,
    colors: BTreeMap<String, String>,
}

pub fn themes_dir() -> PathBuf {
    default_config_dir().join("themes")
}

/// Names of the user's own themes.
pub fn own_themes() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(themes_dir())
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .filter_map(|path| Some(path.file_stem()?.to_str()?.to_string()))
        .collect();
    names.sort();
    names
}

impl Theme {
    /// The theme of the settings, and what is wrong with them. A color that is wrong is left out, and
    /// a theme that is missing is the default one.
    pub fn for_settings(settings: &Settings, prev: Option<&Self>) -> (Self, Vec<String>) {
        let mut problems = Vec::new();
        let own = match std::env::var_os("EIXO_THEME") {
            Some(_) => None,
            None => Self::by_name(&settings.theme, prev, 0, &mut problems),
        };
        let mut theme = own.unwrap_or_else(|| Self::load_inner(prev));
        theme.recolor(&settings.colors, None, "colors", &mut problems);
        (theme, problems)
    }

    /// `auto`, `terminal`, a theme of the user, or the path of a `colors.toml` or theme file.
    fn by_name(
        name: &str,
        prev: Option<&Self>,
        depth: usize,
        problems: &mut Vec<String>,
    ) -> Option<Self> {
        let name = name.trim();
        match name {
            "" | "auto" => return Some(Self::load_inner(prev)),
            "terminal" | "ansi" => return Some(Self::terminal_ansi()),
            _ => {}
        }
        let what = format!("theme {name}");
        if depth >= MAX_THEME_DEPTH {
            problems.push(format!("{what}: the themes build on each other"));
            return None;
        }
        let path = match name.strip_prefix("~/") {
            Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
            None if name.contains('/') => PathBuf::from(name),
            None => themes_dir().join(format!("{name}.json")),
        };
        let raw = std::fs::read_to_string(&path)
            .map_err(|e| problems.push(format!("{what}: {}: {e}", path.display())))
            .ok()?;
        if path.extension().is_some_and(|e| e == "toml") {
            let theme = Self::parse_omarchy_colors_toml(&raw, name.into(), String::new());
            if theme.is_none() {
                problems.push(format!("{what}: no background color in it"));
            }
            return theme;
        }
        let file: ThemeFile = serde_json::from_str(&raw)
            .map_err(|e| problems.push(format!("{what}: {e}")))
            .ok()?;
        let mut theme = Self::by_name(&file.base, prev, depth + 1, problems)?;
        theme.name = name.into();
        theme.recolor(&file.colors, file.light, &what, problems);
        Some(theme)
    }

    /// Replaces single colors. The text on a new background gets a color that can be read there.
    fn recolor(
        &mut self,
        colors: &BTreeMap<String, String>,
        light: Option<bool>,
        what: &str,
        problems: &mut Vec<String>,
    ) {
        let base = self.clone();
        for (role, wanted) in colors {
            let color = base.color(wanted);
            match (self.role_mut(role), color) {
                (None, _) => problems.push(format!("{what}: no color role {role}")),
                (_, None) => problems.push(format!("{what}: {role}: {wanted} is no color")),
                (Some(slot), Some(color)) => *slot = color,
            }
        }
        let changed = |role: &str| self.role(role) != base.role(role);
        let filled = ["bg", "surface", "surface_alt"].iter().any(|r| changed(r));
        self.is_ansi &= !filled;
        self.is_light = light.unwrap_or(match self.bg {
            Color::Rgb(r, g, b) => rgb_luminance(r, g, b) >= 145.0,
            _ => self.is_light,
        });
        if self.selection_bg != base.selection_bg && !colors.contains_key("selection_fg") {
            self.selection_fg = self.selection_contrast_fg(self.selection_bg);
        }
        if self.accent != base.accent && !colors.contains_key("accent_fg") {
            self.accent_fg = self.contrast_fg(self.accent);
        }
    }

    /// A role, `#rrggbb`, `#rgb`, a number of the terminal's palette, or `default`.
    pub fn color(&self, spec: &str) -> Option<Color> {
        let spec = spec.trim();
        if let Some(color) = self.role(spec) {
            return Some(color);
        }
        if let Ok(n) = spec.parse::<u8>() {
            let named = ANSI_COLORS.get(usize::from(n)).copied();
            return Some(named.unwrap_or(Color::Indexed(n)));
        }
        if matches!(spec, "default" | "none") {
            return Some(Color::Reset);
        }
        let short = spec.strip_prefix('#').filter(|hex| hex.len() == 3);
        let long = short.map(|hex| hex.chars().flat_map(|c| [c, c]).collect::<String>());
        parse_hex_color(&long.map_or(spec.to_string(), |hex| format!("#{hex}")))
    }

    /// A style in words, such as `orange bold` or `#ffffff on red`. An unknown word is the error.
    pub fn style(&self, words: &str) -> Result<Style, String> {
        let mut style = Style::default();
        let mut on_background = false;
        for word in words.split_whitespace() {
            style = match word {
                "bold" => style.add_modifier(Modifier::BOLD),
                "italic" => style.add_modifier(Modifier::ITALIC),
                "underline" => style.add_modifier(Modifier::UNDERLINED),
                "dim" => style.add_modifier(Modifier::DIM),
                "plain" => style.remove_modifier(Modifier::all()),
                "on" => {
                    on_background = true;
                    continue;
                }
                _ => match (self.color(word), on_background) {
                    (Some(color), true) => style.bg(color),
                    (Some(color), false) => style.fg(color),
                    (None, _) => return Err(format!("{word} is no color or style")),
                },
            };
            on_background = false;
        }
        Ok(style)
    }

    pub fn terminal_ansi() -> Self {
        Self {
            name: "terminal-ansi".into(),
            generation: String::new(),
            is_light: false,
            is_ansi: true,
            bg: Color::Reset,
            surface: Color::Reset,
            surface_alt: Color::Reset,
            selection_bg: Color::Blue,
            selection_fg: Color::Black,
            fg: Color::Reset,
            fg_bright: Color::Reset,
            fg_soft: Color::Gray,
            muted: Color::DarkGray,
            border: Color::DarkGray,
            accent: Color::Blue,
            accent_fg: Color::Black,
            red: Color::Red,
            yellow: Color::Yellow,
            orange: Color::Yellow,
            green: Color::Green,
            cyan: Color::Cyan,
            blue: Color::Blue,
            magenta: Color::Magenta,
            empty_bar: Color::DarkGray,
        }
    }

    pub fn cache_key(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.name.hash(&mut h);
        self.generation.hash(&mut h);
        self.is_light.hash(&mut h);
        self.is_ansi.hash(&mut h);
        for c in [
            self.bg,
            self.surface,
            self.surface_alt,
            self.selection_bg,
            self.selection_fg,
            self.fg,
            self.fg_bright,
            self.fg_soft,
            self.muted,
            self.border,
            self.accent,
            self.accent_fg,
            self.red,
            self.yellow,
            self.orange,
            self.green,
            self.cyan,
            self.blue,
            self.magenta,
            self.empty_bar,
        ] {
            color_hash_tag(c).hash(&mut h);
        }
        h.finish()
    }

    pub fn contrast_fg(&self, bg: Color) -> Color {
        match bg {
            Color::Rgb(r, g, b) => {
                if rgb_luminance(r, g, b) >= 150.0 {
                    if self.is_light {
                        self.fg_bright
                    } else {
                        Color::Rgb(16, 18, 28)
                    }
                } else {
                    Color::Rgb(245, 245, 250)
                }
            }
            Color::White
            | Color::Yellow
            | Color::LightYellow
            | Color::Green
            | Color::LightGreen
            | Color::Cyan
            | Color::LightCyan
            | Color::Gray => Color::Black,
            Color::Black | Color::DarkGray => Color::White,
            _ => {
                if self.is_ansi {
                    Color::Black
                } else {
                    Color::Reset
                }
            }
        }
    }

    /// Preserves the theme's own `fg_bright` (e.g. warm cream/peach on dark themes) on
    /// `selection_bg` bubbles whenever luminance separation is already strong.
    pub fn selection_contrast_fg(&self, bg: Color) -> Color {
        if let (Color::Rgb(br, bg_g, bb), Color::Rgb(fr, fg_g, fb)) = (bg, self.fg_bright) {
            if (rgb_luminance(fr, fg_g, fb) - rgb_luminance(br, bg_g, bb)).abs() >= 85.0 {
                return self.fg_bright;
            }
        }
        self.contrast_fg(bg)
    }

    /// High-contrast link color that avoids medium-blue-on-dark-blue while staying dark on light paper.
    pub fn link_color(&self) -> Color {
        if self.is_light {
            self.accent
        } else {
            self.cyan
        }
    }

    /// Highlight for the active search match in the timeline.
    pub fn find_active_style(&self) -> Style {
        Style::default()
            .bg(self.orange)
            .fg(self.contrast_fg(self.orange))
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
    }

    /// Color role for non-active search matches (distinct from the active orange highlight).
    pub fn find_match_bg(&self) -> Color {
        if self.yellow != self.orange {
            self.yellow
        } else {
            self.cyan
        }
    }

    /// Highlight for non-active search matches in the timeline.
    pub fn find_match_style(&self) -> Style {
        let bg = self.find_match_bg();
        Style::default().bg(bg).fg(self.contrast_fg(bg))
    }

    /// Highlight for matching query text inside filterable modal rows.
    pub fn modal_search_match_style(&self) -> Style {
        Style::default()
            .bg(self.orange)
            .fg(self.contrast_fg(self.orange))
            .add_modifier(Modifier::BOLD)
    }

    pub fn parse_omarchy_colors_toml(raw: &str, name: String, generation: String) -> Option<Self> {
        let mut map = std::collections::HashMap::<String, String>::new();
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('[') {
                continue;
            }
            let Some((k, v)) = trimmed.split_once('=') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let val = parse_toml_value(v);
            if !key.is_empty() && !val.is_empty() {
                map.insert(key, val.to_string());
            }
        }

        let get_c = |k: &str| map.get(k).and_then(|v| parse_hex_color(v));
        let background = get_c("background")?;
        let mode_is_light = match map.get("mode").map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("light") => true,
            Some("dark") => false,
            _ => match background {
                Color::Rgb(r, g, b) => rgb_luminance(r, g, b) >= 145.0,
                _ => false,
            },
        };

        let fg = get_c("foreground").unwrap_or(Color::Reset);
        let fg_bright = get_c("bright_foreground").unwrap_or(fg);
        let fg_soft = get_c("light_foreground").unwrap_or(fg);
        let muted = get_c("dark_foreground")
            .or_else(|| get_c("muted"))
            .unwrap_or(Color::DarkGray);
        let surface = get_c("dark_background")
            .or_else(|| get_c("darker_background"))
            .unwrap_or(background);
        let surface_alt = get_c("lighter_background")
            .or_else(|| get_c("selection"))
            .unwrap_or(surface);
        let selection_bg = get_c("selection")
            .or_else(|| get_c("lighter_background"))
            .or_else(|| get_c("accent"))
            .unwrap_or(Color::Blue);
        let accent = get_c("accent")
            .or_else(|| get_c("blue"))
            .unwrap_or(Color::Blue);
        let border = get_c("muted").unwrap_or(muted);
        let red = get_c("red")
            .or_else(|| get_c("bright_red"))
            .unwrap_or(Color::Red);
        let yellow = get_c("yellow")
            .or_else(|| get_c("bright_yellow"))
            .unwrap_or(Color::Yellow);
        let orange = get_c("orange").unwrap_or_else(|| match (background, yellow) {
            (Color::Rgb(br, bg_g, bb), Color::Rgb(yr, yg, yb))
                if (rgb_luminance(yr, yg, yb) - rgb_luminance(br, bg_g, bb)).abs() < 55.0 =>
            {
                accent
            }
            _ => yellow,
        });
        let green = get_c("green")
            .or_else(|| get_c("bright_green"))
            .unwrap_or(Color::Green);
        let cyan = get_c("cyan")
            .or_else(|| get_c("bright_cyan"))
            .unwrap_or(Color::Cyan);
        let blue = get_c("blue")
            .or_else(|| get_c("bright_blue"))
            .unwrap_or(accent);
        let magenta = get_c("magenta")
            .or_else(|| get_c("bright_magenta"))
            .unwrap_or(Color::Magenta);
        let empty_bar = if mode_is_light {
            border
        } else {
            get_c("selection").unwrap_or(muted)
        };

        let mut theme = Self {
            name,
            generation,
            is_light: mode_is_light,
            is_ansi: false,
            bg: Color::Reset,
            surface,
            surface_alt,
            selection_bg,
            selection_fg: Color::Reset,
            fg,
            fg_bright,
            fg_soft,
            muted,
            border,
            accent,
            accent_fg: Color::Reset,
            red,
            yellow,
            orange,
            green,
            cyan,
            blue,
            magenta,
            empty_bar,
        };
        theme.selection_fg = theme.selection_contrast_fg(theme.selection_bg);
        theme.accent_fg = theme.contrast_fg(theme.accent);
        Some(theme)
    }

    pub fn load() -> Self {
        Self::load_inner(None)
    }

    /// The default theme. `prev` avoids a transient ANSI flash if `omarchy-theme-set` is mid-swap
    /// between deleting and moving `current/theme/`.
    fn load_inner(prev: Option<&Self>) -> Self {
        if let Ok(explicit) = std::env::var("EIXO_THEME") {
            let trimmed = explicit.trim();
            if trimmed.eq_ignore_ascii_case("ansi") || trimmed.eq_ignore_ascii_case("terminal") {
                return Self::terminal_ansi();
            }
            let p = Path::new(trimmed);
            if p.is_file() {
                if let Ok(raw) = std::fs::read_to_string(p) {
                    let name = p
                        .parent()
                        .and_then(|d| d.file_name())
                        .and_then(|s| s.to_str())
                        .unwrap_or("custom")
                        .to_string();
                    if let Some(t) = Self::parse_omarchy_colors_toml(&raw, name, String::new()) {
                        return t;
                    }
                }
            }
        }
        if let Some(cur) = omarchy_state_current_dir() {
            let colors_path = cur.join("theme/colors.toml");
            if let Ok(raw) = std::fs::read_to_string(&colors_path) {
                let name = std::fs::read_to_string(cur.join("theme.name"))
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "omarchy".into());
                let generation = std::fs::read_to_string(cur.join("theme.generation"))
                    .ok()
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if let Some(t) = Self::parse_omarchy_colors_toml(&raw, name, generation) {
                    return t;
                }
            } else if let Some(prev) = prev {
                if !prev.is_ansi && cur.is_dir() {
                    return prev.clone();
                }
            }
        }
        Self::terminal_ansi()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dark_and_light_omarchy_themes_and_comments() {
        let dark = r##"
mode = "dark"
accent = "#7d82d9" # primary accent
selection = '#252e56'
muted = #6d7db6
background = "#060B1E"
dark_background = "#040816"
lighter_background = "#131a3a"
foreground = "#ffcead"
dark_foreground = "#6d7db6"
red = "#ED5B5A"
yellow = "#E9BB4F"
green = "#92a593"
cyan = "#a3bfd1"
blue = "#7d82d9"
magenta = "#c89dc1"
"##;
        let t = Theme::parse_omarchy_colors_toml(dark, "ethereal".into(), "gen1".into()).unwrap();
        assert!(!t.is_light);
        assert!(!t.is_ansi);
        assert_eq!(t.bg, Color::Reset);
        assert_eq!(t.surface, Color::Rgb(0x04, 0x08, 0x16));
        assert_eq!(t.accent, Color::Rgb(0x7d, 0x82, 0xd9));
        assert_eq!(t.selection_bg, Color::Rgb(0x25, 0x2e, 0x56));
        assert_eq!(t.selection_fg, Color::Rgb(0xff, 0xce, 0xad));
        assert_eq!(t.muted, Color::Rgb(0x6d, 0x7d, 0xb6));
        assert_eq!(t.accent_fg, Color::Rgb(245, 245, 250));
        assert_eq!(t.link_color(), t.cyan);

        let light = r##"
mode = "light"
accent = "#1e66f5"
selection = "#ccd0da"
muted = "#acb0be"
background = "#eff1f5"
dark_background = "#e3e4e8"
lighter_background = "#dce0e8"
foreground = "#4c4f69"
dark_foreground = "#9ca0b0"
"##;
        let lt = Theme::parse_omarchy_colors_toml(light, "catppuccin-latte".into(), "gen2".into())
            .unwrap();
        assert!(lt.is_light);
        assert_eq!(lt.bg, Color::Reset);
        assert_eq!(lt.selection_fg, lt.fg_bright);
        assert_eq!(lt.accent_fg, Color::Rgb(245, 245, 250));
        assert_eq!(lt.link_color(), lt.accent);
        assert_eq!(lt.contrast_fg(Color::Rgb(239, 203, 124)), lt.fg_bright);
        assert_ne!(t.cache_key(), lt.cache_key());

        // When `orange` is omitted and `yellow` is murky against `background`, fall back to `accent`.
        let murky_yellow = r##"
mode = "dark"
accent = "#b59790"
background = "#0c0b0c"
foreground = "#fafcfb"
yellow = "#221e24"
"##;
        let mt =
            Theme::parse_omarchy_colors_toml(murky_yellow, "murky".into(), "g".into()).unwrap();
        assert_eq!(mt.orange, Color::Rgb(0xb5, 0x97, 0x90));

        let ansi = Theme::terminal_ansi();
        assert!(ansi.is_ansi);
        assert_eq!(ansi.bg, Color::Reset);
        assert_eq!(ansi.fg, Color::Reset);

        // Cache key changes when secondary palette fields change even if name/generation/accent match.
        let mut t_alt = t.clone();
        t_alt.green = Color::Rgb(1, 2, 3);
        assert_ne!(t.cache_key(), t_alt.cache_key());
    }

    fn colors(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(role, color)| (role.to_string(), color.to_string()))
            .collect()
    }

    #[test]
    fn every_role_is_listed_and_can_be_set() {
        let mut theme = Theme::terminal_ansi();
        for (role, _) in THEME_ROLES {
            theme.recolor(&colors(&[(role, "#010203")]), None, "colors", &mut vec![]);
            assert_eq!(theme.role(role), Some(Color::Rgb(1, 2, 3)), "{role}");
        }
        assert_eq!(theme.role("nothing"), None);
    }

    #[test]
    fn single_colors_replace_those_of_the_theme_and_text_stays_readable() {
        let base = Theme::terminal_ansi();
        let mut theme = base.clone();
        let mut problems = Vec::new();
        let wanted = colors(&[
            ("accent", "#fff"),
            ("border", "accent"),
            ("muted", "208"),
            ("red", "9"),
            ("green", "grass"),
            ("frame", "red"),
        ]);
        theme.recolor(&wanted, None, "colors", &mut problems);
        assert_eq!(theme.accent, Color::Rgb(255, 255, 255));
        assert_eq!(theme.accent_fg, Color::Rgb(16, 18, 28));
        // Roles mean the colors of the theme below, in whatever order they are written.
        assert_eq!(theme.border, base.accent);
        assert_eq!(theme.muted, Color::Indexed(208));
        assert_eq!(theme.red, Color::LightRed);
        assert_eq!(theme.green, base.green);
        assert!(theme.is_ansi);
        assert_eq!(
            problems,
            [
                "colors: no color role frame",
                "colors: green: grass is no color"
            ]
        );

        theme.recolor(&colors(&[("bg", "#fafafa")]), None, "colors", &mut problems);
        assert!(theme.is_light && !theme.is_ansi);
    }

    #[test]
    fn own_themes_build_on_others_and_say_what_is_wrong() {
        let dir = themes_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, text: &str| {
            std::fs::write(dir.join(format!("{name}.json")), text).unwrap();
        };
        write(
            "t-base",
            r##"{"base": "terminal", "colors": {"accent": "#112233", "red": "1"}}"##,
        );
        write(
            "t-top",
            r##"{"base": "t-base", "light": true, "colors": {"red": "#aa0000"}}"##,
        );
        write("t-loop", r#"{"base": "t-loop"}"#);
        write("t-typo", r#"{"colours": {}}"#);
        assert!(own_themes().contains(&"t-top".to_string()));

        let load = |theme: &str| {
            let mut problems = Vec::new();
            let found = Theme::by_name(theme, None, 0, &mut problems);
            (found, problems.join("; "))
        };
        let (theme, problems) = load("t-top");
        let theme = theme.unwrap();
        assert_eq!(problems, "");
        assert_eq!(theme.accent, Color::Rgb(0x11, 0x22, 0x33));
        assert_eq!(theme.red, Color::Rgb(0xaa, 0, 0));
        assert!(theme.is_light);
        assert!(load("t-loop").1.contains("build on each other"));
        assert!(load("t-typo").1.contains("unknown field `colours`"));
        assert!(load("t-none").1.contains("t-none.json"));
    }

    #[test]
    fn styles_are_written_in_words() {
        let theme = Theme::terminal_ansi();
        let style = theme.style("orange bold on #000000").unwrap();
        assert_eq!(style.fg, Some(theme.orange));
        assert_eq!(style.bg, Some(Color::Rgb(0, 0, 0)));
        assert!(style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(theme.style(""), Ok(Style::default()));
        assert!(theme.style("oranje").unwrap_err().contains("oranje"));
    }
}
