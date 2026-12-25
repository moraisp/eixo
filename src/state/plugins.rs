//! What plugins show and offer, as plain data. So drawing needs no Lua, and plugins no terminal.

use std::collections::BTreeMap;

/// Text with its style in words, as in `Theme::style`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Piece {
    pub text: String,
    pub style: String,
}

/// What a click on an item of the bar does.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum ItemClick {
    #[default]
    Nothing,
    /// A shortcut target or a `/command`.
    Target(String),
    /// The plugin has a function for it.
    Callback,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PluginItem {
    pub pieces: Vec<Piece>,
    pub click: ItemClick,
}

/// A `/command` of a plugin.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PluginCommand {
    pub plugin: String,
    /// With its slash.
    pub name: String,
    pub description: String,
    /// The keys it has unless the user picks others. Empty if none.
    pub shortcut: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CardTab {
    pub label: String,
    /// Marked with a dot, for what is in use.
    pub active: bool,
    pub selected: bool,
    /// Stands at the right end.
    pub right: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CardRow {
    Text(Vec<Piece>),
    Heading(String),
    Divider,
    /// A label and what goes with it.
    Field {
        label: Piece,
        value: Vec<Piece>,
    },
    Gauge {
        label: Piece,
        percent: f64,
        note: String,
        /// Style in words. Empty goes by how full it is.
        color: String,
    },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CardAction {
    pub key: String,
    pub label: String,
}

/// The card that a plugin has opened.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PluginCard {
    pub plugin: String,
    pub title: String,
    pub badge: Piece,
    pub tabs: Vec<CardTab>,
    pub rows: Vec<CardRow>,
    /// The rows that can be picked, by their place in `rows`.
    pub picks: Vec<usize>,
    pub actions: Vec<CardAction>,
}

/// What the user does on a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardInput {
    Tab(usize),
    /// To the next tab, or to the one before.
    StepTab(i8),
    Action(usize),
    /// One of the rows that can be picked.
    Pick(usize),
    Close,
}

/// A plugin that there is, whether it runs or not.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PluginInfo {
    pub name: String,
    /// The file. None if it comes with eixo.
    pub path: Option<std::path::PathBuf>,
    pub enabled: bool,
    /// What went wrong last.
    pub error: Option<String>,
}

/// All that the interface knows of plugins.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PluginBoard {
    /// By `plugin` or `plugin.part`, as the bar names them.
    pub items: BTreeMap<String, PluginItem>,
    pub commands: Vec<PluginCommand>,
    pub card: Option<PluginCard>,
    pub list: Vec<PluginInfo>,
}

impl PluginBoard {
    pub fn command(&self, name: &str) -> Option<&PluginCommand> {
        self.commands.iter().find(|c| c.name == name)
    }

    /// Whether an item of the bar belongs to a plugin that there is, even if it shows nothing now.
    pub fn owns_item(&self, item: &str) -> bool {
        let plugin = item.split('.').next().unwrap_or(item);
        self.list.iter().any(|p| p.name == plugin)
    }
}
