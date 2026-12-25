//! What an agent may do without asking. The same five modes for every harness; how each harness
//! keeps to them is up to the bridge (`bridge/src/permissionPolicy.ts`).

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PermissionMode {
    Plan,
    Ask,
    Edits,
    Auto,
    Bypass,
}

impl PermissionMode {
    /// From the one that allows least to the one that allows most.
    pub const ALL: [Self; 5] = [Self::Plan, Self::Ask, Self::Edits, Self::Auto, Self::Bypass];
    /// The words of `default_permission_mode`: the default first, then as Shift+Tab goes on from it.
    pub const WORDS: &'static [&'static str] = &["ask", "edits", "auto", "bypass", "plan"];

    /// The mode behind the two values that the bridge speaks of. In plan mode the runtime mode is
    /// the one to go back to.
    pub fn from_wire(interaction: &str, runtime: &str) -> Self {
        match (interaction, runtime) {
            ("plan", _) => Self::Plan,
            (_, "auto-accept-edits") => Self::Edits,
            (_, "auto") => Self::Auto,
            (_, "full-access") => Self::Bypass,
            _ => Self::Ask,
        }
    }

    /// The runtime mode on the wire, which Plan leaves as it is.
    pub fn runtime(self) -> Option<&'static str> {
        match self {
            Self::Plan => None,
            Self::Ask => Some("approval-required"),
            Self::Edits => Some("auto-accept-edits"),
            Self::Auto => Some("auto"),
            Self::Bypass => Some("full-access"),
        }
    }

    pub fn interaction(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            _ => "default",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Plan => "Plan",
            Self::Ask => "Ask",
            Self::Edits => "Edits",
            Self::Auto => "Auto",
            Self::Bypass => "Bypass",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Plan => "Read-only. Edits are refused; commands that may change something ask",
            Self::Ask => "Asks before commands and edits",
            Self::Edits => {
                "Edits in the project run, except of .git, .claude and such; the rest asks"
            }
            Self::Auto => "The harness's own reviewer decides, and asks when unsure",
            Self::Bypass => "Nothing asks, except the harness's own safety checks",
        }
    }

    /// A mode by its name, or by what upstream and the older flags call it.
    pub fn parse(word: &str) -> Option<Self> {
        Some(match word.trim().to_ascii_lowercase().as_str() {
            "plan" => Self::Plan,
            "ask" | "supervised" | "approval-required" => Self::Ask,
            "edits" | "auto-accept-edits" => Self::Edits,
            "auto" => Self::Auto,
            "bypass" | "full" | "full-access" => Self::Bypass,
            _ => return None,
        })
    }
}
