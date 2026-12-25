//! Reads what plugins give us to show: styled text and cards.

use mlua::{Function, Table, Value};

use crate::state::plugins::{CardAction, CardInput, CardRow, CardTab, Piece, PluginCard};
use crate::ui::text::one_line;

/// A card with what happens when something on it is used.
pub(super) struct OpenCard {
    pub card: PluginCard,
    tabs: Vec<Option<Function>>,
    actions: Vec<Option<Function>>,
    picks: Vec<Function>,
    on_close: Option<Function>,
    /// The tab that is selected, or was before one at the right end.
    tab: Option<usize>,
}

impl OpenCard {
    /// Takes over from the card as it was before.
    pub fn follow(&mut self, before: Option<&Self>) {
        let is_selected = |tab: &CardTab| tab.selected && !tab.right;
        let selected = self.card.tabs.iter().position(is_selected);
        self.tab = selected.or(before.and_then(|open| open.tab));
    }

    pub fn answer(&self, input: CardInput) -> Option<Function> {
        let one = |list: &[Option<Function>], at: usize| list.get(at).cloned().flatten();
        match input {
            CardInput::Tab(at) => one(&self.tabs, at),
            CardInput::StepTab(by) => {
                // Those at the right end stand apart, such as one for all of the others.
                let tabs = self.card.tabs.iter().enumerate();
                let tabs: Vec<usize> = tabs.filter(|(_, t)| !t.right).map(|(at, _)| at).collect();
                let now = tabs.iter().position(|at| Some(*at) == self.tab);
                let next = match (now, by < 0) {
                    (Some(at), true) => at.checked_sub(1).unwrap_or(tabs.len() - 1),
                    (Some(at), false) => (at + 1) % tabs.len(),
                    (None, _) => 0,
                };
                one(&self.tabs, *tabs.get(next)?)
            }
            CardInput::Action(at) => one(&self.actions, at),
            CardInput::Pick(at) => self.picks.get(at).cloned(),
            CardInput::Close => self.on_close.clone(),
        }
    }
}

fn wrong(what: &str, value: &Value) -> mlua::Error {
    mlua::Error::runtime(format!("{what}, not a {}", value.type_name()))
}

/// Text from a string or number.
fn read_text(value: &Value) -> mlua::Result<String> {
    match value {
        Value::Nil => Ok(String::new()),
        // `text:sub(1, 20)` may cut a character in two.
        Value::String(text) => Ok(one_line(&text.to_string_lossy())),
        Value::Integer(_) | Value::Number(_) => value.to_string(),
        other => Err(wrong("text must be a string", other)),
    }
}

/// `"text"` or `{"text", "style"}`.
fn read_piece(value: Value) -> mlua::Result<Piece> {
    let Value::Table(table) = &value else {
        let text = read_text(&value)?;
        return Ok(Piece {
            text,
            ..Default::default()
        });
    };
    Ok(Piece {
        text: read_text(&table.get(1)?)?,
        style: read_text(&table.get(2)?)?,
    })
}

/// A string, or a list of pieces.
pub(super) fn read_pieces(value: Value) -> mlua::Result<Vec<Piece>> {
    let pieces: Vec<Piece> = match value {
        Value::Table(table) => table
            .sequence_values::<Value>()
            .map(|piece| read_piece(piece?))
            .collect::<mlua::Result<_>>()?,
        other => vec![read_piece(other)?],
    };
    Ok(pieces.into_iter().filter(|p| !p.text.is_empty()).collect())
}

fn read_row(value: Value) -> mlua::Result<CardRow> {
    let Value::Table(row) = &value else {
        return Ok(CardRow::Text(read_pieces(value)?));
    };
    if row.get::<bool>("divider")? {
        return Ok(CardRow::Divider);
    }
    let heading = read_text(&row.get("heading")?)?;
    if !heading.is_empty() {
        return Ok(CardRow::Heading(heading));
    }
    let label = read_piece(row.get("label")?)?;
    if let Some(percent) = row.get::<Option<f64>>("gauge")? {
        return Ok(CardRow::Gauge {
            label,
            percent: percent.clamp(0.0, 100.0),
            note: read_text(&row.get("note")?)?,
            color: read_text(&row.get("color")?)?,
        });
    }
    if !label.text.is_empty() {
        return Ok(CardRow::Field {
            label,
            value: read_pieces(row.get("value")?)?,
        });
    }
    Ok(CardRow::Text(read_pieces(value)?))
}

fn read_list(table: &Table, field: &str) -> mlua::Result<Vec<Value>> {
    match table.get(field)? {
        Value::Nil => Ok(Vec::new()),
        Value::Table(list) => list.sequence_values().collect(),
        other => Err(wrong(&format!("`{field}` must be a list"), &other)),
    }
}

/// Reads the table that describes a card, or calls the function that makes it.
pub(super) fn read_card(view: Value) -> mlua::Result<OpenCard> {
    let view = match view {
        Value::Function(make) => make.call::<Value>(())?,
        table => table,
    };
    let Value::Table(view) = view else {
        return Err(wrong(
            "eixo.open needs a table, or a function that returns one",
            &view,
        ));
    };
    let mut open = OpenCard {
        card: PluginCard {
            title: read_text(&view.get("title")?)?,
            badge: read_piece(view.get("badge")?)?,
            ..Default::default()
        },
        tabs: Vec::new(),
        actions: Vec::new(),
        picks: Vec::new(),
        on_close: view.get("on_close")?,
        tab: None,
    };
    for tab in read_list(&view, "tabs")? {
        let Value::Table(tab) = &tab else {
            return Err(wrong("a tab must be a table", &tab));
        };
        open.card.tabs.push(CardTab {
            label: read_text(&tab.get("label")?)?,
            active: tab.get("active")?,
            selected: tab.get("selected")?,
            right: tab.get("right")?,
        });
        open.tabs.push(tab.get("run")?);
    }
    for (at, row) in read_list(&view, "rows")?.into_iter().enumerate() {
        if let Value::Table(row) = &row {
            if let Some(run) = row.get("run")? {
                open.card.picks.push(at);
                open.picks.push(run);
            }
        }
        open.card.rows.push(read_row(row)?);
    }
    for action in read_list(&view, "actions")? {
        let Value::Table(action) = &action else {
            return Err(wrong("an action must be a table", &action));
        };
        open.card.actions.push(CardAction {
            key: read_text(&action.get("key")?)?,
            label: read_text(&action.get("label")?)?,
        });
        open.actions.push(action.get("run")?);
    }
    Ok(open)
}
