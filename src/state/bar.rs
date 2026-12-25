//! The bottom bar as the user writes it: a list of entries, each of them text with `{items}` in it.
//! The corner of the composer is one such entry.
//! What an item shows and where it ends up is in `ui/bar.rs`.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// Pushes what comes after it to the right.
pub const FILL: &str = "{fill}";
/// Starts a new row.
pub const NEWLINE: &str = "{newline}";

const MIN_RUN_EVERY_SECS: u64 = 1;
const DEFAULT_RUN_EVERY_SECS: u64 = 60;

/// One part of the bar. In the file it is a string if it has nothing but text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BarEntry {
    pub text: String,
    /// Command whose output is `{output}`.
    pub run: String,
    /// Seconds between two runs of `run`.
    pub every: Option<u64>,
    /// Style for all of the entry, in words.
    pub color: String,
    /// What a click does: a shortcut target such as `model`, or a `/command`.
    pub click: String,
    /// What goes before the entry in place of `bar_separator`.
    pub separator: Option<String>,
    /// Columns that the terminal needs for the entry to show.
    pub min_width: u16,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Written {
    #[serde(skip_serializing_if = "String::is_empty")]
    text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    run: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    every: Option<u64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    color: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    click: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    separator: Option<String>,
    #[serde(skip_serializing_if = "is_zero")]
    min_width: u16,
}

fn is_zero(n: &u16) -> bool {
    *n == 0
}

impl From<&str> for BarEntry {
    fn from(text: &str) -> Self {
        Self {
            text: text.into(),
            ..Default::default()
        }
    }
}

impl Serialize for BarEntry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if *self == Self::from(self.text.as_str()) {
            return self.text.serialize(serializer);
        }
        let entry = self.clone();
        Written {
            text: entry.text,
            run: entry.run,
            every: entry.every,
            color: entry.color,
            click: entry.click,
            separator: entry.separator,
            min_width: entry.min_width,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for BarEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let written = match Value::deserialize(deserializer)? {
            Value::String(text) => return Ok(Self::from(text.as_str())),
            object => serde_json::from_value::<Written>(object).map_err(D::Error::custom)?,
        };
        if written.text.is_empty() && written.run.is_empty() {
            return Err(D::Error::custom("an entry needs `text` or `run`"));
        }
        Ok(Self {
            text: written.text,
            run: written.run.trim().into(),
            every: written.every,
            color: written.color,
            click: written.click,
            separator: written.separator,
            min_width: written.min_width,
        })
    }
}

impl BarEntry {
    /// Its text, which is the output of the command if there is no other.
    pub fn shown_text(&self) -> &str {
        match self.text.is_empty() && !self.run.is_empty() {
            true => "{output}",
            false => &self.text,
        }
    }

    pub fn run_every(&self) -> std::time::Duration {
        let secs = self.every.unwrap_or(DEFAULT_RUN_EVERY_SECS);
        std::time::Duration::from_secs(secs.max(MIN_RUN_EVERY_SECS))
    }

    /// The entry as one line of JSON, or as plain text, for the settings to edit.
    pub fn to_line(&self) -> String {
        match serde_json::to_value(self) {
            Ok(Value::String(text)) => text,
            // Not from the value, which would sort the names and put the text last.
            _ => serde_json::to_string(self).unwrap_or_else(|_| self.text.clone()),
        }
    }

    pub fn from_line(line: &str) -> Result<Self, String> {
        let line = line.trim();
        // `{model}` is text, `{"text": …}` is not.
        match line.strip_prefix('{').map(str::trim_start) {
            Some(rest) if rest.starts_with('"') => {
                serde_json::from_str(line).map_err(|e| e.to_string())
            }
            _ => Ok(Self::from(line)),
        }
    }
}

/// The bar as it is until the user changes it.
pub fn default_bar() -> Vec<BarEntry> {
    vec![
        "{team} {harness} {:orange}[{model} {effort} {speed}]".into(),
        BarEntry {
            // The arrow leads from one role to the other.
            separator: Some(" ".into()),
            ..BarEntry::from("{executors}")
        },
        "{folder} {worktree} {branch}".into(),
        "{context}".into(),
        "{usage}".into(),
        FILL.into(),
        BarEntry {
            text: "[?]".into(),
            click: "help".into(),
            ..Default::default()
        },
    ]
}

/// What stands in the lower right corner of the composer until the user changes it.
pub fn default_composer_corner() -> BarEntry {
    "{mode}".into()
}

/// A piece of the text of an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    /// `{:style}`: the style of the text from here on.
    Style(String),
    /// `{name}` or `{name:style}`.
    Item {
        name: String,
        style: String,
    },
}

/// Splits the text of an entry. `{{` and `}}` are braces, and so is one that never closes.
pub fn parse_text(text: &str) -> Vec<Part> {
    split_text(text).0
}

/// Whether `text` has a `{` that never closes.
pub fn has_open_brace(text: &str) -> bool {
    split_text(text).1
}

fn split_text(text: &str) -> (Vec<Part>, bool) {
    let mut parts = Vec::new();
    let mut is_open = false;
    let mut plain = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if rest.starts_with("{{") || rest.starts_with("}}") {
            plain.push(c);
            rest = &rest[2..];
            continue;
        }
        let inside = rest.strip_prefix('{').and_then(|r| r.split_once('}'));
        let Some((inside, after)) = inside else {
            is_open |= c == '{';
            plain.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        };
        if !plain.is_empty() {
            parts.push(Part::Text(std::mem::take(&mut plain)));
        }
        let (name, style) = inside.split_once(':').unwrap_or((inside, ""));
        let (name, style) = (name.trim().to_string(), style.trim().to_string());
        parts.push(match name.is_empty() {
            true => Part::Style(style),
            false => Part::Item { name, style },
        });
        rest = after;
    }
    if !plain.is_empty() {
        parts.push(Part::Text(plain));
    }
    (parts, is_open)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, style: &str) -> Part {
        Part::Item {
            name: name.into(),
            style: style.into(),
        }
    }

    #[test]
    fn text_holds_items_styles_and_braces() {
        assert_eq!(
            parse_text("{:orange}[{model} {effort:red bold}] {{x}} {open"),
            [
                Part::Style("orange".into()),
                Part::Text("[".into()),
                item("model", ""),
                Part::Text(" ".into()),
                item("effort", "red bold"),
                Part::Text("] {x} {open".into()),
            ]
        );
        assert_eq!(parse_text(""), []);
        assert!(has_open_brace("{open") && has_open_brace("{model} {"));
        assert!(!has_open_brace("{model} {{x}} }"));
    }

    #[test]
    fn entries_are_written_as_short_as_they_can_be() {
        let bar = default_bar();
        let written = serde_json::to_value(&bar).unwrap();
        assert_eq!(written[2], "{folder} {worktree} {branch}");
        assert_eq!(
            written[1],
            serde_json::json!({"text": "{executors}", "separator": " "})
        );
        assert_eq!(
            serde_json::from_value::<Vec<BarEntry>>(written).unwrap(),
            bar
        );

        for entry in &bar {
            assert_eq!(&BarEntry::from_line(&entry.to_line()).unwrap(), entry);
        }
        assert!(bar[1].to_line().starts_with(r#"{"text":"#));
    }

    #[test]
    fn a_wrong_entry_says_what_is_wrong() {
        let error = |text: &str| BarEntry::from_line(text).unwrap_err();
        assert!(error(r#"{"text": "x", "colour": "red"}"#).contains("unknown field `colour`"));
        assert!(error(r#"{"color": "red"}"#).contains("needs `text` or `run`"));
        let clock = BarEntry::from_line(r#"{"run": " date +%H:%M ", "every": 0}"#).unwrap();
        assert_eq!(clock.run, "date +%H:%M");
        assert_eq!(clock.shown_text(), "{output}");
        assert_eq!(clock.run_every().as_secs(), 1);
    }
}
