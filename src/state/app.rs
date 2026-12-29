use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

use crate::bridge::protocol::{
    ModelInfo, OptionDescriptor, OrchestratorConfig, SessionExtras, SlashCommandInfo,
};
use crate::state::permission::PermissionMode;
use crate::state::plugins::PluginBoard;
use crate::state::settings::{HarnessDefaultModel, Settings, TeamExecutor};

#[derive(Debug, Clone, Default, Hash, Serialize, Deserialize)]
pub struct ToolItemState {
    pub id: String,
    pub item_type: String,
    pub status: String,
    pub label: String,
    pub action_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewed_image_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewed_image_size: Option<(u32, u32)>,
    pub has_detail: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expanded_input: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expanded_output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expanded_diff: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub live_output: String,
    pub live_running: bool,
    pub truncated: bool,
}

#[derive(Debug, Clone, Hash, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkTimelineEntry {
    Thought {
        id: String,
        text: String,
        #[serde(default)]
        summary: String,
        #[serde(default)]
        completed: bool,
        #[serde(default)]
        seq: Option<u64>,
    },
    Tool {
        tool_id: String,
        #[serde(default)]
        seq: Option<u64>,
    },
    Steer {
        id: String,
        text: String,
        #[serde(default)]
        attachments: Vec<Attachment>,
        #[serde(default)]
        status: String,
        #[serde(default)]
        seq: Option<u64>,
    },
    Assistant {
        item_id: String,
        #[serde(default)]
        seq: Option<u64>,
    },
}

impl WorkTimelineEntry {
    fn seq_mut(&mut self) -> &mut Option<u64> {
        match self {
            Self::Thought { seq, .. }
            | Self::Tool { seq, .. }
            | Self::Steer { seq, .. }
            | Self::Assistant { seq, .. } => seq,
        }
    }

    pub fn seq(&self) -> Option<u64> {
        match self {
            Self::Thought { seq, .. }
            | Self::Tool { seq, .. }
            | Self::Steer { seq, .. }
            | Self::Assistant { seq, .. } => *seq,
        }
    }
}

fn insert_work_entry(timeline: &mut Vec<WorkTimelineEntry>, entry: WorkTimelineEntry) {
    if let Some(new_seq) = entry.seq() {
        if let Some(pos) = timeline
            .iter()
            .position(|existing| existing.seq().is_some_and(|s| s > new_seq))
        {
            timeline.insert(pos, entry);
            return;
        }
    }
    timeline.push(entry);
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoItem {
    pub text: String,
    pub status: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentEntry {
    pub id: String,
    pub kind: String,
    #[serde(default)]
    pub action_kind: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentState {
    pub id: String,
    #[serde(default)]
    pub child_thread_id: Option<String>,
    #[serde(default)]
    pub native_task_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub model: Option<String>,
    pub status: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub activity: Option<String>,
    #[serde(default)]
    pub step_count: usize,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub started_at_ms: u64,
    #[serde(default)]
    pub log_path: Option<String>,
    #[serde(default)]
    pub external: bool,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub entries: Vec<SubagentEntry>,
    #[serde(skip)]
    pub transcript: String,
    /// The harness it runs on, if that is not the one of the session.
    #[serde(default)]
    pub osc_app: Option<String>,
    /// An executor of the team. Its row stays while it is open, also when it has nothing to do.
    #[serde(default)]
    pub worker: bool,
}

impl SubagentState {
    pub fn is_active(&self) -> bool {
        matches!(
            self.status.as_str(),
            "running" | "pending" | "waiting" | "blocked"
        )
    }

    /// Whether the bar above the composer lists it.
    pub fn in_bar(&self) -> bool {
        self.worker || self.is_active()
    }
}

/// What an `AppState` stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PaneRole {
    /// The session you type in.
    #[default]
    Main,
    /// An executor of the team that the main session leads, in the same process.
    Worker,
    /// A read-only view of a session that another process owns (`--view`).
    Viewer,
}

/// `Hash` covers every field: the timeline draws a turn again when its hash changes.
#[derive(Debug, Clone, Hash, Serialize, Deserialize)]
pub struct TurnState {
    pub id: String,
    pub user_prompt: String,
    #[serde(default)]
    pub user_prompt_expanded: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reasoning_summary: String,
    pub tools: Vec<ToolItemState>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub work_timeline: Vec<WorkTimelineEntry>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group_summary: String,
    pub assistant_items: Vec<(String, String)>, // (item_id, text)
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub retained_assistant_ids: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub media_sizes: BTreeMap<String, (u32, u32)>,
    /// The file behind each `⟦media:<id>⟧` marker: the slots are in `/tmp` and do not last.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub media_sources: BTreeMap<u32, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_plan: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub completed: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expanded_override: Option<bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub expanded_batches: BTreeMap<usize, bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    /// What executors reported at the start of this turn. The prompt is empty if they woke it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub team_reports: String,
    #[serde(skip)]
    pub team_reports_expanded: bool,
}

#[derive(Debug, Clone)]
pub enum WorkSegment<'a> {
    Thought {
        text: String,
        live: bool,
    },
    ToolBatch {
        batch_idx: usize,
        tools: Vec<&'a ToolItemState>,
    },
    Steer {
        text: &'a str,
        attachments: &'a [Attachment],
        status: &'a str,
    },
    Assistant {
        item_id: &'a str,
        text: &'a str,
    },
}

impl TurnState {
    /// Whether the harness has answered with anything yet.
    pub fn is_empty_reply(&self) -> bool {
        self.tools.is_empty()
            && self.work_timeline.is_empty()
            && self.assistant_items.is_empty()
            && self.reasoning.is_empty()
    }

    pub fn new(id: String, user_prompt: String) -> Self {
        Self {
            id,
            user_prompt,
            user_prompt_expanded: false,
            attachments: Vec::new(),
            reasoning: String::new(),
            reasoning_summary: String::new(),
            tools: Vec::new(),
            work_timeline: Vec::new(),
            group_summary: String::new(),
            assistant_items: Vec::new(),
            retained_assistant_ids: BTreeSet::new(),
            media_sizes: BTreeMap::new(),
            media_sources: BTreeMap::new(),
            proposed_plan: None,
            error: None,
            completed: false,
            status: "running".into(),
            expanded_override: None,
            expanded_batches: BTreeMap::new(),
            harness: None,
            team_reports: String::new(),
            team_reports_expanded: false,
        }
    }

    pub fn is_folded(&self, global_collapsed: bool) -> bool {
        if let Some(ov) = self.expanded_override {
            return !ov;
        }
        self.completed && global_collapsed
    }

    /// Whether reasoning and tool calls render in live-collapsed Agy style (applies both while
    /// running and after completion, while `is_folded` preserves assistant-reply folding semantics).
    pub fn is_work_folded(&self, global_collapsed: bool) -> bool {
        if let Some(ov) = self.expanded_override {
            return !ov;
        }
        global_collapsed
    }

    pub fn is_batch_folded(&self, batch_idx: usize, global_collapsed: bool) -> bool {
        if let Some(&ov) = self.expanded_batches.get(&batch_idx) {
            return !ov;
        }
        self.is_work_folded(global_collapsed)
    }

    /// Splits the turn's chronological work timeline into inline thought blocks, contiguous
    /// tool batches, steering messages, and assistant messages in exact chronological order.
    pub fn work_segments(&self) -> Vec<WorkSegment<'_>> {
        let mut segments: Vec<WorkSegment<'_>> = Vec::new();
        let mut next_batch_idx = 0usize;

        if !self.work_timeline.is_empty() {
            let mut seen_tools: HashSet<&str> = HashSet::with_capacity(self.tools.len());
            let mut seen_assistants: HashSet<&str> =
                HashSet::with_capacity(self.assistant_items.len());
            let has_timeline_thought = self
                .work_timeline
                .iter()
                .any(|e| matches!(e, WorkTimelineEntry::Thought { .. }));
            if !has_timeline_thought {
                if let Some(thought) = self.all_thoughts_text() {
                    let is_live = !self.completed
                        && self.tools.iter().all(|tl| tl.status != "running")
                        && self.assistant_items.is_empty();
                    segments.push(WorkSegment::Thought {
                        text: thought,
                        live: is_live,
                    });
                }
            }
            let tool_map: Option<HashMap<&str, &ToolItemState>> = (self.tools.len() > 8)
                .then(|| self.tools.iter().map(|tl| (tl.id.as_str(), tl)).collect());
            for entry in &self.work_timeline {
                match entry {
                    WorkTimelineEntry::Thought {
                        text,
                        summary,
                        completed,
                        ..
                    } => {
                        let raw = if !text.trim().is_empty() {
                            text.as_str()
                        } else {
                            summary.as_str()
                        };
                        if !raw.trim().is_empty() {
                            segments.push(WorkSegment::Thought {
                                text: raw.to_string(),
                                live: !*completed && !self.completed,
                            });
                        }
                    }
                    WorkTimelineEntry::Tool { tool_id, .. } => {
                        let found = if let Some(ref map) = tool_map {
                            map.get(tool_id.as_str()).copied()
                        } else {
                            self.tools.iter().find(|tl| tl.id == *tool_id)
                        };
                        if let Some(tool) = found {
                            if seen_tools.insert(tool.id.as_str()) {
                                if let Some(WorkSegment::ToolBatch { tools, .. }) =
                                    segments.last_mut()
                                {
                                    tools.push(tool);
                                } else {
                                    let batch_idx = next_batch_idx;
                                    next_batch_idx += 1;
                                    segments.push(WorkSegment::ToolBatch {
                                        batch_idx,
                                        tools: vec![tool],
                                    });
                                }
                            }
                        }
                    }
                    WorkTimelineEntry::Steer {
                        text,
                        attachments,
                        status,
                        ..
                    } => {
                        if !text.trim().is_empty() || !attachments.is_empty() {
                            segments.push(WorkSegment::Steer {
                                text: text.as_str(),
                                attachments: attachments.as_slice(),
                                status: status.as_str(),
                            });
                        }
                    }
                    WorkTimelineEntry::Assistant { item_id, .. } => {
                        if let Some((id, text)) =
                            self.assistant_items.iter().find(|(id, _)| id == item_id)
                        {
                            if !text.trim().is_empty() && seen_assistants.insert(id.as_str()) {
                                segments.push(WorkSegment::Assistant {
                                    item_id: id.as_str(),
                                    text: text.as_str(),
                                });
                            }
                        }
                    }
                }
            }
            for tool in &self.tools {
                if seen_tools.insert(tool.id.as_str()) {
                    if let Some(WorkSegment::ToolBatch { tools, .. }) = segments.last_mut() {
                        tools.push(tool);
                    } else {
                        let batch_idx = next_batch_idx;
                        next_batch_idx += 1;
                        segments.push(WorkSegment::ToolBatch {
                            batch_idx,
                            tools: vec![tool],
                        });
                    }
                }
            }
            for (id, text) in &self.assistant_items {
                if !text.trim().is_empty() && seen_assistants.insert(id.as_str()) {
                    segments.push(WorkSegment::Assistant {
                        item_id: id.as_str(),
                        text: text.as_str(),
                    });
                }
            }
        } else {
            if let Some(thought) = self.all_thoughts_text() {
                let is_live = !self.completed
                    && self.tools.iter().all(|tl| tl.status != "running")
                    && self.assistant_items.is_empty();
                segments.push(WorkSegment::Thought {
                    text: thought,
                    live: is_live,
                });
            }
            if !self.tools.is_empty() {
                segments.push(WorkSegment::ToolBatch {
                    batch_idx: 0,
                    tools: self.tools.iter().collect(),
                });
            }
            for (id, text) in &self.assistant_items {
                if !text.trim().is_empty() {
                    segments.push(WorkSegment::Assistant {
                        item_id: id.as_str(),
                        text: text.as_str(),
                    });
                }
            }
        }

        let seg_len = segments.len();
        for (i, seg) in segments.iter_mut().enumerate() {
            if i + 1 < seg_len {
                if let WorkSegment::Thought { live, .. } = seg {
                    *live = false;
                }
            }
        }
        segments
    }

    /// Returns the tools belonging to `batch_idx` in either inline-thoughts or compact-thoughts mode.
    pub fn batch_tools(&self, batch_idx: usize, compact_thoughts: bool) -> Vec<&ToolItemState> {
        if !compact_thoughts {
            return self
                .work_segments()
                .into_iter()
                .find_map(|seg| match seg {
                    WorkSegment::ToolBatch {
                        batch_idx: bi,
                        tools,
                    } if bi == batch_idx => Some(tools),
                    _ => None,
                })
                .unwrap_or_default();
        }
        if self.work_timeline.is_empty() {
            return if batch_idx == 0 {
                self.tools.iter().collect()
            } else {
                Vec::new()
            };
        }
        let mut seen_tools: HashSet<&str> = HashSet::with_capacity(self.tools.len());
        let mut seen_assistants: HashSet<&str> = HashSet::with_capacity(self.assistant_items.len());
        let mut next_batch_idx = 0usize;
        let mut cur_has_any = false;
        let mut cur_tools: Vec<&ToolItemState> = Vec::new();
        let has_timeline_thought = self
            .work_timeline
            .iter()
            .any(|e| matches!(e, WorkTimelineEntry::Thought { .. }));
        if !has_timeline_thought && self.all_thoughts_text().is_some() {
            cur_has_any = true;
        }
        for entry in &self.work_timeline {
            match entry {
                WorkTimelineEntry::Thought { text, summary, .. } => {
                    let raw = if !text.trim().is_empty() {
                        text.as_str()
                    } else {
                        summary.as_str()
                    };
                    if !raw.trim().is_empty() {
                        cur_has_any = true;
                    }
                }
                WorkTimelineEntry::Tool { tool_id, .. } => {
                    if let Some(tool) = self.tools.iter().find(|tl| tl.id == *tool_id) {
                        if seen_tools.insert(tool.id.as_str()) {
                            cur_has_any = true;
                            cur_tools.push(tool);
                        }
                    }
                }
                WorkTimelineEntry::Steer {
                    text, attachments, ..
                } => {
                    if (!text.trim().is_empty() || !attachments.is_empty()) && cur_has_any {
                        if next_batch_idx == batch_idx {
                            return cur_tools;
                        }
                        next_batch_idx += 1;
                        cur_has_any = false;
                        cur_tools.clear();
                    }
                }
                WorkTimelineEntry::Assistant { item_id, .. } => {
                    let is_visible = self
                        .assistant_items
                        .iter()
                        .find(|(id, _)| id == item_id)
                        .is_some_and(|(id, text)| {
                            !text.trim().is_empty() && seen_assistants.insert(id.as_str())
                        });
                    if is_visible && cur_has_any {
                        if next_batch_idx == batch_idx {
                            return cur_tools;
                        }
                        next_batch_idx += 1;
                        cur_has_any = false;
                        cur_tools.clear();
                    }
                }
            }
        }
        for tool in &self.tools {
            if seen_tools.insert(tool.id.as_str()) {
                cur_has_any = true;
                cur_tools.push(tool);
            }
        }
        if cur_has_any && next_batch_idx == batch_idx {
            cur_tools
        } else {
            Vec::new()
        }
    }

    pub fn visible_assistant_text(&self, global_collapsed: bool) -> String {
        if self.assistant_items.is_empty() {
            return String::new();
        }
        if !self.is_folded(global_collapsed) || self.assistant_items.len() == 1 {
            return self
                .assistant_items
                .iter()
                .map(|(_, t)| t.as_str())
                .collect::<Vec<_>>()
                .join("\n\n");
        }
        let last_idx = self.assistant_items.len() - 1;
        let parts: Vec<&str> = self
            .assistant_items
            .iter()
            .enumerate()
            .filter(|(idx, (id, _))| *idx == last_idx || self.retained_assistant_ids.contains(id))
            .map(|(_, (_, t))| t.as_str())
            .collect();
        parts.join("\n\n")
    }

    /// The turn goes on after it had ended. The bridge counts from 1 again, and what comes now
    /// belongs below what is there.
    pub fn continue_after_end(&mut self) {
        for entry in &mut self.work_timeline {
            *entry.seq_mut() = None;
        }
    }

    pub fn record_assistant_in_timeline(&mut self, item_id: &str, seq: Option<u64>) {
        if let Some(pos) = self.work_timeline.iter().rposition(
            |e| matches!(e, WorkTimelineEntry::Assistant { item_id: id, .. } if id == item_id),
        ) {
            if let Some(new_seq) = seq {
                if self.work_timeline[pos].seq().is_none() {
                    let entry = self.work_timeline.remove(pos);
                    let updated = match entry {
                        WorkTimelineEntry::Assistant { item_id, .. } => {
                            WorkTimelineEntry::Assistant {
                                item_id,
                                seq: Some(new_seq),
                            }
                        }
                        other => other,
                    };
                    insert_work_entry(&mut self.work_timeline, updated);
                }
            }
            return;
        }
        insert_work_entry(
            &mut self.work_timeline,
            WorkTimelineEntry::Assistant {
                item_id: item_id.to_string(),
                seq,
            },
        );
    }

    #[cfg(test)]
    pub fn append_assistant_delta(&mut self, item_id: &str, delta: &str) {
        self.append_assistant_delta_with_seq(item_id, delta, None);
    }

    pub fn append_assistant_delta_with_seq(
        &mut self,
        item_id: &str,
        delta: &str,
        seq: Option<u64>,
    ) {
        if let Some((_, text)) = self
            .assistant_items
            .iter_mut()
            .find(|(id, _)| id == item_id)
        {
            text.push_str(delta);
        } else {
            self.assistant_items
                .push((item_id.to_string(), delta.to_string()));
        }
        if !delta.is_empty() {
            self.record_assistant_in_timeline(item_id, seq);
        }
    }

    #[cfg(test)]
    pub fn set_assistant_final(&mut self, item_id: &str, text: &str) {
        self.set_assistant_final_with_seq(item_id, text, None);
    }

    pub fn set_assistant_final_with_seq(&mut self, item_id: &str, text: &str, seq: Option<u64>) {
        if let Some((_, existing)) = self
            .assistant_items
            .iter_mut()
            .find(|(id, _)| id == item_id)
        {
            *existing = text.to_string();
        } else if !text.is_empty() {
            self.assistant_items
                .push((item_id.to_string(), text.to_string()));
        }
        if !text.is_empty() {
            self.record_assistant_in_timeline(item_id, seq);
        }
    }

    pub fn record_reasoning(
        &mut self,
        item_id: &str,
        delta: &str,
        full_text: Option<&str>,
        summary: &str,
        completed: bool,
        seq: Option<u64>,
    ) {
        let mut updated_existing = false;
        if !item_id.is_empty() {
            if let Some(WorkTimelineEntry::Thought {
                text,
                summary: cur_summary,
                completed: cur_completed,
                seq: cur_seq,
                ..
            }) = self
                .work_timeline
                .iter_mut()
                .rev()
                .find(|e| matches!(e, WorkTimelineEntry::Thought { id, .. } if id == item_id))
            {
                if completed {
                    if let Some(full) = full_text {
                        *text = full.to_string();
                    } else if !delta.is_empty() {
                        text.push_str(delta);
                    }
                    *cur_completed = true;
                } else if !delta.is_empty() {
                    text.push_str(delta);
                } else if let Some(full) = full_text.filter(|s| !s.is_empty()) {
                    *text = full.to_string();
                }
                if !summary.is_empty() {
                    *cur_summary = summary.to_string();
                }
                if cur_seq.is_none() && seq.is_some() {
                    *cur_seq = seq;
                }
                updated_existing = true;
            }
        } else if let Some(WorkTimelineEntry::Thought {
            text,
            summary: cur_summary,
            completed: cur_completed,
            seq: cur_seq,
            ..
        }) = self.work_timeline.last_mut()
        {
            if !*cur_completed {
                if completed {
                    if let Some(full) = full_text {
                        *text = full.to_string();
                    } else if !delta.is_empty() {
                        text.push_str(delta);
                    }
                    *cur_completed = true;
                } else if !delta.is_empty() {
                    text.push_str(delta);
                } else if let Some(full) = full_text.filter(|s| !s.is_empty()) {
                    *text = full.to_string();
                }
                if !summary.is_empty() {
                    *cur_summary = summary.to_string();
                }
                if cur_seq.is_none() && seq.is_some() {
                    *cur_seq = seq;
                }
                updated_existing = true;
            }
        }

        if !updated_existing {
            let initial_text = full_text
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| delta.to_string());
            if initial_text.is_empty() && summary.is_empty() {
                return;
            }
            let id = if item_id.is_empty() {
                format!("thought-{}", self.work_timeline.len())
            } else {
                item_id.to_string()
            };
            insert_work_entry(
                &mut self.work_timeline,
                WorkTimelineEntry::Thought {
                    id,
                    text: initial_text,
                    summary: summary.to_string(),
                    completed,
                    seq,
                },
            );
        }

        // Thoughts live canonically in `work_timeline`; keep `self.reasoning` empty to avoid
        // O(N^2) delta reallocation and duplicate persistence (legacy JSONL turns still fall back).
        if !self.reasoning.is_empty() {
            self.reasoning.clear();
        }

        if !summary.is_empty() {
            self.reasoning_summary = summary.to_string();
        } else if let Some(preview) = self.latest_thought_preview() {
            self.reasoning_summary = preview;
        }
    }

    pub fn record_tool_in_timeline(&mut self, tool_id: &str, seq: Option<u64>) {
        if let Some(WorkTimelineEntry::Tool { seq: cur_seq, .. }) =
            self.work_timeline.iter_mut().rev().find(
                |e| matches!(e, WorkTimelineEntry::Tool { tool_id: tid, .. } if tid == tool_id),
            )
        {
            if cur_seq.is_none() && seq.is_some() {
                *cur_seq = seq;
            }
            return;
        }
        insert_work_entry(
            &mut self.work_timeline,
            WorkTimelineEntry::Tool {
                tool_id: tool_id.to_string(),
                seq,
            },
        );
    }

    pub fn record_steer(
        &mut self,
        id: String,
        text: String,
        attachments: Vec<Attachment>,
        status: &str,
    ) {
        if let Some(WorkTimelineEntry::Steer {
            text: cur_text,
            attachments: cur_att,
            status: cur_status,
            ..
        }) = self.work_timeline.iter_mut().rev().find(
            |e| matches!(e, WorkTimelineEntry::Steer { id: existing_id, .. } if existing_id == &id),
        ) {
            *cur_text = text;
            *cur_att = attachments;
            *cur_status = status.to_string();
            return;
        }
        self.work_timeline.push(WorkTimelineEntry::Steer {
            id,
            text,
            attachments,
            status: status.to_string(),
            seq: None,
        });
    }

    pub fn update_steer_status(&mut self, id: &str, status: &str) -> bool {
        if let Some(WorkTimelineEntry::Steer {
            status: cur_status, ..
        }) = self.work_timeline.iter_mut().rev().find(
            |e| matches!(e, WorkTimelineEntry::Steer { id: existing_id, .. } if existing_id == id),
        ) {
            // Never downgrade a confirmed completed steer back to pending/sent.
            if cur_status == "completed" && status != "cancelled" {
                return true;
            }
            *cur_status = status.to_string();
            return true;
        }
        false
    }

    pub fn update_steer_seq(&mut self, id: &str, seq: u64) -> bool {
        let Some(pos) = self.work_timeline.iter().rposition(
            |e| matches!(e, WorkTimelineEntry::Steer { id: existing_id, .. } if existing_id == id),
        ) else {
            return false;
        };
        if self.work_timeline[pos].seq().is_some() {
            return true;
        }
        let entry = self.work_timeline.remove(pos);
        let updated = match entry {
            WorkTimelineEntry::Steer {
                id,
                text,
                attachments,
                status,
                ..
            } => WorkTimelineEntry::Steer {
                id,
                text,
                attachments,
                status,
                seq: Some(seq),
            },
            other => other,
        };
        insert_work_entry(&mut self.work_timeline, updated);
        true
    }

    pub fn remove_steer(&mut self, id: &str) -> Option<(String, Vec<Attachment>)> {
        let pos = self.work_timeline.iter().rposition(
            |e| matches!(e, WorkTimelineEntry::Steer { id: existing_id, .. } if existing_id == id),
        )?;
        match self.work_timeline.remove(pos) {
            WorkTimelineEntry::Steer {
                text, attachments, ..
            } => Some((text, attachments)),
            _ => None,
        }
    }

    /// Ends the turn when its harness is gone, so nothing in it can still be running.
    pub fn fail(&mut self, error: &str) {
        self.completed = true;
        self.status = "failed".into();
        self.error = Some(error.to_string());
        self.settle_pending_steers();
        for tool in self.tools.iter_mut().filter(|t| t.status == "running") {
            tool.status = "failed".into();
        }
    }

    pub fn settle_pending_steers(&mut self) {
        for entry in &mut self.work_timeline {
            if let WorkTimelineEntry::Steer { status, .. } = entry {
                if matches!(status.as_str(), "" | "sending" | "sent" | "pending") {
                    *status = "completed".into();
                }
            }
        }
    }

    pub fn steer_messages(&self) -> Vec<(&str, &[Attachment])> {
        self.work_timeline
            .iter()
            .filter_map(|e| match e {
                WorkTimelineEntry::Steer {
                    text, attachments, ..
                } => Some((text.as_str(), attachments.as_slice())),
                _ => None,
            })
            .collect()
    }

    pub fn thought_char_count(&self) -> usize {
        let mut count = 0usize;
        let mut saw_timeline_thought = false;
        for e in &self.work_timeline {
            if let WorkTimelineEntry::Thought { text, summary, .. } = e {
                saw_timeline_thought = true;
                let s = if !text.trim().is_empty() {
                    text.as_str()
                } else {
                    summary.as_str()
                };
                count += s.chars().count();
            }
        }
        if saw_timeline_thought {
            count
        } else {
            self.reasoning.chars().count()
        }
    }

    pub fn has_potential_media(&self) -> bool {
        if !self.attachments.is_empty() || !self.media_sizes.is_empty() {
            return true;
        }
        if self.tools.iter().any(|tl| tl.viewed_image_path.is_some()) {
            return true;
        }
        if self.work_timeline.iter().any(|e| {
            matches!(
                e,
                WorkTimelineEntry::Steer { attachments, .. } if !attachments.is_empty()
            )
        }) {
            return true;
        }
        self.assistant_items.iter().any(|(_, text)| {
            text.contains("![")
                || text.contains("⟦media:")
                || text.contains("⟦syw:")
                || ((text.contains("```") || text.contains("~~~"))
                    && text.to_ascii_lowercase().contains("mermaid"))
        })
    }

    pub fn has_any_thought(&self) -> bool {
        !self.reasoning.trim().is_empty()
            || !self.reasoning_summary.trim().is_empty()
            || self.work_timeline.iter().any(|e| {
                matches!(
                    e,
                    WorkTimelineEntry::Thought { text, summary, .. }
                    if !text.trim().is_empty() || !summary.trim().is_empty()
                )
            })
    }

    pub fn latest_thought_preview(&self) -> Option<String> {
        for entry in self.work_timeline.iter().rev() {
            if let WorkTimelineEntry::Thought {
                text,
                summary,
                completed,
                ..
            } = entry
            {
                let sum = summary.trim();
                if !sum.is_empty() {
                    return Some(sum.to_string());
                }
                let picked = if !*completed && !self.completed {
                    text.lines().rev().map(str::trim).find(|l| !l.is_empty())
                } else {
                    text.lines().map(str::trim).find(|l| !l.is_empty())
                };
                if let Some(line) = picked {
                    return Some(line.to_string());
                }
            }
        }
        let sum = self.reasoning_summary.trim();
        if !sum.is_empty() {
            return Some(sum.to_string());
        }
        let picked = if !self.completed {
            self.reasoning
                .lines()
                .rev()
                .map(str::trim)
                .find(|l| !l.is_empty())
        } else {
            self.reasoning
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
        };
        picked.map(str::to_string)
    }

    pub fn active_thought_text(&self) -> Option<String> {
        for entry in self.work_timeline.iter().rev() {
            if let WorkTimelineEntry::Thought { text, summary, .. } = entry {
                if !text.trim().is_empty() {
                    return Some(text.clone());
                }
                if !summary.trim().is_empty() {
                    return Some(summary.clone());
                }
            }
        }
        if !self.reasoning.trim().is_empty() {
            return Some(self.reasoning.clone());
        }
        if !self.reasoning_summary.trim().is_empty() {
            return Some(self.reasoning_summary.clone());
        }
        None
    }

    pub fn all_thoughts_text(&self) -> Option<String> {
        let parts: Vec<&str> = self
            .work_timeline
            .iter()
            .filter_map(|e| match e {
                WorkTimelineEntry::Thought { text, summary, .. } => {
                    if !text.trim().is_empty() {
                        Some(text.as_str())
                    } else if !summary.trim().is_empty() {
                        Some(summary.as_str())
                    } else {
                        None
                    }
                }
                WorkTimelineEntry::Tool { .. }
                | WorkTimelineEntry::Steer { .. }
                | WorkTimelineEntry::Assistant { .. } => None,
            })
            .collect();
        if !parts.is_empty() {
            return Some(parts.join("\n\n"));
        }
        if !self.reasoning.trim().is_empty() {
            return Some(self.reasoning.clone());
        }
        if !self.reasoning_summary.trim().is_empty() {
            return Some(self.reasoning_summary.clone());
        }
        None
    }

    pub fn compute_group_summary(&mut self) {
        if self.tools.is_empty() {
            self.group_summary.clear();
            return;
        }
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for tool in &self.tools {
            let bucket = match tool.action_kind.as_str() {
                "read" => "Read",
                "edit" => "Edited",
                "delete" => "Deleted",
                "command" => "Ran",
                "search" => "Searched",
                "web" => "Web",
                "compaction" => "Compacted",
                _ => "Used",
            };
            if let Some((_, c)) = counts.iter_mut().find(|(k, _)| *k == bucket) {
                *c += 1;
            } else {
                counts.push((bucket, 1));
            }
        }
        self.group_summary = counts
            .into_iter()
            .map(|(k, c)| format!("{k} {c}"))
            .collect::<Vec<_>>()
            .join(" · ");
    }
}

/// A mode that is not in force yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeChoice {
    pub mode: PermissionMode,
    /// When it goes to the bridge. None once it has.
    pub due: Option<std::time::Instant>,
}

pub use crate::state::requests::{PendingRequest, RequestOrigin, UserInputQuestion};

#[derive(Debug, Clone, Hash, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    Image,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Attachment {
    pub id: String,
    pub kind: AttachmentKind,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub stored_path: String,
    #[serde(default)]
    pub is_pasted_text: bool,
    #[serde(default)]
    pub dimensions: Option<(u32, u32)>,
    #[serde(default)]
    pub line_count: Option<usize>,
}

impl Attachment {
    pub fn to_chat_attachment_json(&self) -> Value {
        match self.kind {
            AttachmentKind::Image => serde_json::json!({
                "type": "image",
                "id": self.id,
                "name": self.name,
                "mimeType": self.mime_type,
                "sizeBytes": self.size_bytes,
            }),
            AttachmentKind::File => {
                let mut obj = serde_json::json!({
                    "type": "file",
                    "id": self.id,
                    "name": self.name,
                    "mimeType": self.mime_type,
                    "sizeBytes": self.size_bytes,
                });
                if self.is_pasted_text {
                    obj["source"] = serde_json::json!({ "_tag": "pasted-text" });
                }
                obj
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PastedBlock {
    pub id: u32,
    pub token: String,
    pub content: String,
    pub line_count: usize,
    pub char_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StashedDraft {
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub pasted_blocks: Vec<PastedBlock>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityState {
    Connecting,
    Idle,
    Reaped,
    Waiting,
    Thinking,
    Reading,
    Writing,
    Deleting,
    Running,
    Searching,
    Web,
    Tool,
    Responding,
    Compacting,
    Error,
}

impl ActivityState {
    pub fn from_action_kind(kind: &str) -> Self {
        match kind {
            "read" => Self::Reading,
            "edit" => Self::Writing,
            "delete" => Self::Deleting,
            "command" => Self::Running,
            "search" => Self::Searching,
            "web" => Self::Web,
            "compaction" => Self::Compacting,
            "error" => Self::Error,
            _ => Self::Tool,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Connecting => "Connecting",
            Self::Idle => "Idle",
            Self::Reaped => "Reaped",
            Self::Waiting => "Waiting",
            Self::Thinking => "Thinking",
            Self::Reading => "Reading",
            Self::Writing => "Writing",
            Self::Deleting => "Deleting",
            Self::Running => "Running",
            Self::Searching => "Searching",
            Self::Web => "Web",
            Self::Tool => "Tool",
            Self::Responding => "Responding",
            Self::Compacting => "Compacting",
            Self::Error => "Error",
        }
    }

    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Connecting
                | Self::Thinking
                | Self::Reading
                | Self::Writing
                | Self::Deleting
                | Self::Running
                | Self::Searching
                | Self::Web
                | Self::Tool
                | Self::Responding
                | Self::Compacting
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueuedPrompt {
    pub text: String,
    pub raw_text: String,
    pub pasted_blocks: Vec<PastedBlock>,
    pub attachments: Vec<Attachment>,
}

impl QueuedPrompt {
    pub fn new(text: String, attachments: Vec<Attachment>) -> Self {
        Self {
            raw_text: text.clone(),
            text,
            pasted_blocks: Vec::new(),
            attachments,
        }
    }
}

#[cfg(test)]
pub const QUICK_RETURN_WINDOW_SECS: u64 = crate::state::settings::DEFAULT_QUICK_RETURN_SECS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    Shortcuts,
    Bar,
    Colors,
    Plugins,
}

impl SettingsTab {
    pub const ALL: [Self; 5] = [
        Self::General,
        Self::Shortcuts,
        Self::Bar,
        Self::Colors,
        Self::Plugins,
    ];

    pub fn step(self, forward: bool) -> Self {
        let at = Self::ALL.iter().position(|tab| *tab == self).unwrap_or(0);
        let by = if forward { 1 } else { Self::ALL.len() - 1 };
        Self::ALL[(at + by) % Self::ALL.len()]
    }

    /// Whether it is one of the tabs of `settings_look.rs`.
    pub fn is_look(self) -> bool {
        matches!(self, Self::Bar | Self::Colors | Self::Plugins)
    }
}

/// What the settings remember while a text is edited, and between two keys.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SettingsEdit {
    /// Characters between the cursor and the end of the text.
    pub after_cursor: usize,
    /// Why the text was not saved.
    pub problem: Option<String>,
    /// The user has asked for a reset, and is to confirm it.
    pub reset_asked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingQuickReturn {
    pub session_id: String,
    pub turn_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// Being opened, switched or rebuilt.
    Opening,
    Live,
    /// Could not be opened. Sending a prompt or switching harness tries again.
    Failed,
}

/// A request that opens, replaces or rebuilds the session on screen.
#[derive(Debug)]
pub struct SessionRequest {
    pub(crate) id: u64,
    before: SessionState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageRole {
    User,
    #[allow(dead_code)] // handled everywhere, but no message of this role is clickable yet
    Assistant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageActionTarget {
    pub turn_idx: usize,
    pub role: MessageRole,
}

impl MessageActionTarget {
    /// Number of visible turns kept when forking or returning to this message.
    /// - User message: keeps turns strictly before this turn (`0..turn_idx`) so the prompt can be edited/resent.
    /// - Assistant message: keeps turns up to and including this turn (`0..=turn_idx`).
    pub fn kept_turns(self) -> usize {
        match self.role {
            MessageRole::User => self.turn_idx,
            MessageRole::Assistant => self.turn_idx.saturating_add(1),
        }
    }

    /// Number of visible turns dropped when returning to this message.
    pub fn dropped_turns(self, visible_turn_count: usize) -> usize {
        visible_turn_count.saturating_sub(self.kept_turns())
    }

    pub fn restores_prompt(self) -> bool {
        matches!(self.role, MessageRole::User)
    }

    pub fn can_return(self, visible_turn_count: usize) -> bool {
        self.dropped_turns(visible_turn_count) > 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RollbackConfirmStep {
    /// Step 1: review turns & scope, with per-operation outside-repo toggle (default off).
    Review,
    /// Step 2: explicit destructive confirmation warning uncommitted changes will be lost.
    ConfirmDestructive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackConfirmState {
    pub session_id: String,
    pub total_turns: usize,
    pub turns_to_drop: usize,
    pub restore_prompt: bool,
    /// ID of the first turn that will be dropped, to reject stale confirmations.
    pub first_dropped_turn_id: Option<String>,
    pub target_label: String,
    pub target_preview: String,
    /// Per-operation toggle: include recoverable changes outside repository (default false).
    pub include_outside_repo: bool,
    pub step: RollbackConfirmStep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackgroundCompactionState {
    #[default]
    Idle,
    Preparing,
    Ready,
    Applying,
}

impl BackgroundCompactionState {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Preparing | Self::Applying)
    }

    pub fn from_wire(s: &str) -> Self {
        match s {
            "preparing" => Self::Preparing,
            "ready" => Self::Ready,
            "applying" => Self::Applying,
            _ => Self::Idle,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SkillScopeTab {
    #[default]
    All,
    Project,
    Native,
    Global,
}

impl SkillScopeTab {
    pub const ALL_TABS: [Self; 4] = [Self::All, Self::Project, Self::Native, Self::Global];

    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Project,
            Self::Project => Self::Native,
            Self::Native => Self::Global,
            Self::Global => Self::All,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::All => Self::Global,
            Self::Project => Self::All,
            Self::Native => Self::Project,
            Self::Global => Self::Native,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Project => "project",
            Self::Native => "native",
            Self::Global => "global",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillSortMode {
    UsesDesc,
    RecentDesc,
    NameAsc,
    Origin,
    Cleanup,
}

impl SkillSortMode {
    pub fn next(self) -> Self {
        match self {
            Self::UsesDesc => Self::RecentDesc,
            Self::RecentDesc => Self::NameAsc,
            Self::NameAsc => Self::Origin,
            Self::Origin => Self::Cleanup,
            Self::Cleanup => Self::UsesDesc,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::UsesDesc => "uses↓",
            Self::RecentDesc => "recent↓",
            Self::NameAsc => "name↑",
            Self::Origin => "origin",
            Self::Cleanup => "cleanup",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DocViewerMode {
    #[default]
    Auto,
    Text,
    Diff,
    Markdown,
    Media {
        kind: String,
        path: String,
        mime: String,
        size_bytes: u64,
    },
    Url {
        url: String,
        qr_lines: Vec<String>,
    },
    BinaryFile {
        path: String,
        mime: String,
        size_bytes: u64,
    },
    Directory {
        path: String,
        entries: Vec<(String, bool)>,
    },
}

/// What was at the top of the timeline when it was last drawn, to have it there again.
#[derive(Debug, Clone, Default)]
pub struct TimelineAnchor {
    pub turn_id: String,
    /// The top of the screen, from the start of that turn. Below 0 if it is above the first turn.
    pub line: isize,
    pub turn_lines: usize,
    pub width: u16,
    /// `AppState::scroll_offset` at that time.
    pub scroll_offset: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillConfirmKind {
    Delete,
    Dedup { target_global: bool },
    DedupAll,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillConfirmState {
    pub skill_id: String,
    pub skill_name: String,
    pub kind: SkillConfirmKind,
    pub ok_focused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriverAvailability {
    pub kind: String,
    #[serde(default)]
    pub installed: bool,
    #[serde(default)]
    pub configured: bool,
    #[serde(default, alias = "supportsUsage")]
    pub supports_usage: bool,
    #[serde(default)]
    pub status: String,
    #[serde(default, alias = "authStatus")]
    pub auth_status: String,
}

impl DriverAvailability {
    /// Whether it is worth a try. Antigravity does not say if it is signed in until it runs.
    pub fn is_usable(&self) -> bool {
        self.configured || self.installed && self.auth_status == "unknown"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerTab {
    Harness,
    Model,
    Team,
}

impl PickerTab {
    pub const ALL: [Self; 3] = [Self::Harness, Self::Model, Self::Team];

    pub fn label(self) -> &'static str {
        match self {
            Self::Harness => "Harness",
            Self::Model => "Model",
            Self::Team => "Team",
        }
    }

    pub fn step(self, forward: bool) -> Self {
        let len = Self::ALL.len();
        let at = self as usize + if forward { 1 } else { len - 1 };
        Self::ALL[at % len]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeamRole {
    /// The session itself.
    Orchestrator,
    Executor,
}

/// What the picker changes when it closes. None leaves a thing as it is.
#[derive(Debug, Clone, Default)]
pub struct PickerDraft {
    pub driver: Option<String>,
    pub model: Option<HarnessDefaultModel>,
    pub executor: Option<TeamExecutor>,
    pub team_on: Option<bool>,
    /// Whose models the Team tab lists. None shows the two roles.
    pub listing: Option<TeamRole>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Overlay {
    None,
    /// Harness, model and team share one modal.
    Picker(PickerTab),
    Status,
    Context,
    Mcp,
    Skills,
    Rules,
    Resume,
    TurnJump,
    Find,
    DocDiff,
    Settings,
    Help,
    MessageActions,
    RollbackConfirm,
    Mode,
    /// The card of a plugin, which is in `AppState::plugins`.
    Plugin,
}

#[derive(Debug, Clone)]
pub struct PopupItem {
    pub label: String,
    pub value: String,
    pub description: Option<String>,
    pub badge: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TokenUsageDetails {
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
    pub cache_hit_percent: Option<f64>,
    pub prompt_cache_expires_at: Option<String>,
    pub prompt_cache_ttl_ms: Option<u64>,
    pub session_turns: u64,
    pub session_input_tokens: u64,
    pub session_cached_input_tokens: u64,
    pub session_output_tokens: u64,
    pub session_reasoning_tokens: u64,
    pub session_cost_usd: f64,
    pub session_cache_savings_usd: f64,
    pub session_speed_premium_usd: f64,
    pub session_priced_turns: u64,
}

impl TokenUsageDetails {
    /// Share of the input that came from the prompt cache, if it is known.
    pub fn cached_percent(&self) -> Option<f64> {
        if self.session_input_tokens == 0 {
            return self.cache_hit_percent;
        }
        let share = self.session_cached_input_tokens as f64 / self.session_input_tokens as f64;
        Some((share * 100.0).min(100.0))
    }
}

struct HookRunnerState {
    queue: std::collections::VecDeque<(u64, Box<dyn FnOnce(u64) + Send + 'static>)>,
    worker_running: bool,
    in_flight: bool,
}

struct HookRunnerInner {
    state: std::sync::Mutex<HookRunnerState>,
    work_cv: std::sync::Condvar,
    idle_cv: std::sync::Condvar,
    next_seq: std::sync::atomic::AtomicU64,
}

/// Strictly FIFO lifecycle hook runner so `started` / `open` / `ended` hooks
/// never race out of order across concurrent OS processes.
#[derive(Clone)]
pub struct HookRunner {
    inner: std::sync::Arc<HookRunnerInner>,
}

impl std::fmt::Debug for HookRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookRunner").finish_non_exhaustive()
    }
}

impl Default for HookRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl HookRunner {
    pub fn new() -> Self {
        // A hook ignores what is older than the last it saw, also of a process before this one.
        let since_epoch = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let first = since_epoch.map_or(0, |d| d.as_millis() as u64);
        Self {
            inner: std::sync::Arc::new(HookRunnerInner {
                state: std::sync::Mutex::new(HookRunnerState {
                    queue: std::collections::VecDeque::new(),
                    worker_running: false,
                    in_flight: false,
                }),
                work_cv: std::sync::Condvar::new(),
                idle_cv: std::sync::Condvar::new(),
                next_seq: std::sync::atomic::AtomicU64::new(first),
            }),
        }
    }

    pub fn enqueue(&self, job: impl FnOnce(u64) + Send + 'static) -> u64 {
        let seq = self
            .inner
            .next_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.queue.push_back((seq, Box::new(job)));
        let need_spawn = !guard.worker_running;
        if need_spawn {
            guard.worker_running = true;
        }
        self.inner.work_cv.notify_one();
        drop(guard);

        if need_spawn {
            let inner = std::sync::Arc::clone(&self.inner);
            let spawn_res = std::thread::Builder::new()
                .name("eixo-hook-runner".into())
                .spawn(move || Self::worker_loop(inner));
            if spawn_res.is_err() {
                let mut g = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
                g.worker_running = false;
                self.inner.idle_cv.notify_all();
            }
        }
        seq
    }

    /// Wait until all currently queued and in-flight hooks complete (or timeout).
    pub fn flush(&self, timeout: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let mut guard = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        while !guard.queue.is_empty() || guard.in_flight {
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            let (g, _) = self
                .inner
                .idle_cv
                .wait_timeout(guard, deadline.saturating_duration_since(now))
                .unwrap_or_else(|e| e.into_inner());
            guard = g;
        }
        true
    }

    fn worker_loop(inner: std::sync::Arc<HookRunnerInner>) {
        let mut guard = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some((seq, job)) = guard.queue.pop_front() {
                guard.in_flight = true;
                drop(guard);
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(seq)));
                guard = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                guard.in_flight = false;
                if guard.queue.is_empty() {
                    inner.idle_cv.notify_all();
                }
                continue;
            }
            let (g, wait_res) = inner
                .work_cv
                .wait_timeout(guard, std::time::Duration::from_secs(5))
                .unwrap_or_else(|e| e.into_inner());
            guard = g;
            if guard.queue.is_empty() && wait_res.timed_out() {
                guard.worker_running = false;
                inner.idle_cv.notify_all();
                return;
            }
        }
    }
}

#[derive(Debug)]
pub struct AppState {
    pub role: PaneRole,
    /// The executors of this session.
    pub team: crate::team::Team,
    /// What the daemon needs to open this session besides what is shown of it.
    pub session_extras: SessionExtras,
    /// Why the session could not be opened.
    pub open_error: Option<String>,
    pub session_id: String,
    pub driver: String,
    pub osc_app: String,
    pub display_name: String,
    pub model: String,
    pub model_name: Option<String>,
    pub effort: Option<String>,
    pub speed: Option<String>,
    pub orchestrator: OrchestratorConfig,
    pub interaction_mode: String,
    pub runtime_mode: String,
    /// Bypass for every session of the daemon. Only Plan is stronger.
    pub bypass_all: bool,
    /// The running turn still goes by the mode before.
    pub mode_next_turn: bool,
    /// The runtime modes that the harness has here. Empty means all.
    pub runtime_modes: Vec<String>,
    /// The mode that the user has picked, until the bridge confirms it.
    pub mode_choice: Option<ModeChoice>,
    /// Ends when the bridge has answered to the last change of the mode. The next prompt waits for it.
    pub mode_sent: Option<tokio::sync::oneshot::Receiver<()>>,
    /// Monotonic counter for `mode.set` requests so stale or superseded replies cannot win.
    pub mode_seq: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// Worker mode sync failed for the current target; blocks turns/retries until target changes.
    pub mode_sync_failed: bool,
    /// Explicit CLI permission mode constraint for headless runs (kept through turn dispatch).
    pub explicit_mode: Option<PermissionMode>,
    /// The request on screen and since when, so that a click meant for something else is no answer.
    pub request_shown: Option<(String, std::time::Instant)>,
    /// When the user last answered one. The next takes its place at once.
    pub request_answered_at: Option<std::time::Instant>,
    /// The requests that the terminal has been told of.
    pub reported_requests: Vec<String>,
    pub native_thread_id: Option<String>,
    pub acp_agent_id: Option<String>,
    pub cwd: String,
    pub git_branch: Option<String>,
    pub git_worktree: Option<String>,
    pub title: String,
    /// Whether the daemon has the session on screen. Prompts wait in the queue while it opens.
    pub session_state: SessionState,
    session_state_before_opening: Option<SessionState>,
    /// Identifies the newest request for a session, so a late answer to an older one can't win.
    pub session_request: u64,
    pub reconnecting_request: Option<u64>,
    pub conn_status: String, // "Connecting" | "Cold" | "Warm" | "Reaped" | "Error" | "Running"
    pub daemon_pid: Option<u32>,
    pub daemon_supports_rewind: bool,
    pub daemon_supports_bounded_fork: bool,
    pub cgroup_memory_bytes: Option<u64>,
    pub active_auth_flow_id: Option<String>,
    pub last_auth_url: Option<String>,

    pub models: Vec<ModelInfo>,
    pub option_descriptors: Vec<OptionDescriptor>,
    /// Commands and skills of the harness, without those that we have a command for.
    pub slash_commands: Vec<SlashCommandInfo>,
    pub capabilities: Value,

    pub turns: Vec<TurnState>,
    pub hidden_earlier_turns: usize,
    pub history_prefetch_in_flight: bool,
    /// Exclusive cross-process ownership lease for `session_id` while this pane is writable.
    pub session_owner: Option<std::sync::Arc<crate::state::history::SessionOwnerLease>>,
    pub todos: Vec<TodoItem>,
    pub todos_expanded: Option<bool>,
    pub pending_background_tasks: usize,
    pub background_tasks: Vec<BackgroundTaskItem>,
    pub bg_task_outputs: std::collections::HashMap<String, BgTaskOutputBuffer>,
    pub open_bg_task_id: Option<String>,
    pub open_subagent_id: Option<String>,
    pub closed_bg_snapshot: Option<ClosedBgTaskSnapshot>,
    pub bg_panel_expanded: bool,
    pub bg_list_scroll: u16,
    pub bg_list_total: u16,
    pub bg_list_viewport: u16,
    pub bg_terminal_scroll: u16,
    pub bg_terminal_follow_tail: bool,
    pub bg_terminal_total_lines: u16,
    pub bg_terminal_viewport_height: u16,
    pub subagents: Vec<SubagentState>,
    pub active_subagent_hooks: HashSet<String>,
    pub open_subagent_panes: HashSet<String>,
    pub active_bg_hooks: HashSet<String>,
    pub hook_runner: HookRunner,
    pub pending_requests: Vec<PendingRequest>,
    pub prompt_suggestion: Option<String>,
    pub queued_prompts: Vec<QueuedPrompt>,
    pub active_steers: Vec<(String, QueuedPrompt)>,
    pub steer_seq: u64,
    pub is_running: bool,
    pub active_turn_status_msg: Option<String>,
    pub activity: ActivityState,
    pub activity_detail: Option<String>,
    pub status_bar_expanded: bool,
    pub status_drawer_scroll: u16,
    pub status_drawer_follow_tail: bool,
    pub status_drawer_total_lines: u16,
    pub status_drawer_viewport_height: u16,
    pub turn_started_at: Option<std::time::Instant>,
    pub last_turn_duration: Option<std::time::Duration>,
    pub pending_quick_return: Option<PendingQuickReturn>,
    /// When a key last changed the draft.
    pub last_typed_at: Option<std::time::Instant>,
    pub pending_recovery: Option<PendingRecoveryState>,
    pub spinner_tick: u64,

    // Navigation & folding
    pub global_collapsed: bool,
    pub expanded_tools: HashSet<String>,
    pub focused_turn: Option<usize>,
    pub scroll_offset: usize, // lines from bottom when follow_tail = false
    pub follow_tail: bool,
    pub timeline_top: Option<TimelineAnchor>,
    pub timeline_total_lines: usize,
    pub timeline_viewport_height: u16,

    // Composer state
    pub composer_text: String,
    pub composer_cursor: usize, // byte offset
    pub composer_scroll: u16,
    pub composer_follow_cursor: bool,
    pub composer_total_lines: u16,
    pub composer_viewport_height: u16,
    pub composer_selection: Option<(usize, usize)>, // (anchor_byte, focus_byte)
    pub timeline_selection: Option<((usize, usize), (usize, usize))>, // ((anchor_line, anchor_col), (focus_line, focus_col))
    pub pasted_blocks: Vec<PastedBlock>,
    pub next_paste_id: u32,
    pub stashed_draft: Option<StashedDraft>,
    pub prompt_history: Vec<String>,
    pub history_idx: Option<usize>,
    pub attachments: Vec<Attachment>,
    pub slash_popup: Vec<PopupItem>,
    pub at_popup: Vec<PopupItem>,
    pub popup_selected: usize,
    pub slash_seq: u64,
    pub files_seq: u64,
    pub last_esc_ms: u128,
    pub pending_ctrl_x: bool,

    // Footer context & quota
    pub used_tokens: Option<u64>,
    pub context_window: Option<u64>,
    pub auto_compact_threshold: Option<u64>,
    pub token_details: TokenUsageDetails,
    pub bg_compaction: BackgroundCompactionState,
    /// What plugins show and offer. Empty for all but the main session.
    pub plugins: PluginBoard,
    /// What plugins have yet to be told.
    pub plugin_events: Vec<(String, Value)>,
    /// What the commands of the bar printed last, by command.
    pub bar_outputs: HashMap<String, String>,
    pub compaction_mode: String,
    pub card_scroll: u16,
    pub card_max_scroll: std::cell::Cell<u16>,
    pub configured_harnesses: Option<Vec<DriverAvailability>>,
    pub drivers_loading: bool,
    pub kitty_enabled: bool,

    // Overlays
    pub overlay: Overlay,
    pub overlay_query: String,
    pub overlay_selected: usize,
    pub overlay_data: Value,
    pub settings_tab: SettingsTab,
    pub settings_capturing_shortcut: Option<String>,
    pub settings_editing_text: Option<(String, String)>,
    pub settings_edit: SettingsEdit,
    pub skills_filter_mode: bool,
    pub rules_filter_mode: bool,
    pub skills_show_other_harness_internal: bool,
    pub skills_scope_tab: SkillScopeTab,
    pub skills_sort: SkillSortMode,
    pub skills_confirm: Option<SkillConfirmState>,
    pub skills_busy: Option<String>,
    pub message_action_target: Option<MessageActionTarget>,
    pub rollback_confirm: Option<RollbackConfirmState>,
    pub resume_cache: Vec<crate::state::history::SessionIndexEntry>,
    pub harness_carry_context: bool,
    pub picker_effort: Option<String>,
    pub picker_speed: Option<String>,
    pub picker_orchestrator: OrchestratorConfig,
    pub picker: PickerDraft,
    /// Models of harnesses other than that of the session, or why they could not be listed.
    pub harness_models: HashMap<String, Result<Vec<ModelInfo>, String>>,
    pub harness_models_loading: HashSet<String>,
    pub find_matches: Vec<(usize, String)>, // (turn_idx, snippet)
    pub find_idx: usize,
    pub find_scroll_pending: bool,
    pub doc_title: String,
    pub doc_path: Option<String>,
    pub doc_content: String,
    pub doc_is_diff: bool,
    pub doc_scroll: u16,
    pub doc_mode: DocViewerMode,
    pub doc_target_line: Option<usize>,
    pub doc_show_html_source: bool,
    pub status_toast: Option<(String, std::time::Instant)>,
    pub settings: Settings,
    /// The settings as they were last read from or written to the file.
    saved_settings: Settings,
    pub theme: crate::ui::theme::Theme,
    pub should_quit: bool,
    pub intentional_exit: bool,
    pub cli_socket: Option<String>,
    pub pending_binary_reload: bool,
    pub bridge_update_pending: bool,
    pub bridge_reloading: bool,
    pub reconnecting_bridge: bool,
    pub legacy_daemon_reload_pending: bool,
    pub hot_reload_requested: Option<String>,
    /// The user typed `/reload`, so the next start may take over what agents may do and run from the file.
    pub reload_trusts_files: bool,
}

pub fn is_orchestrator_slug(slug: &str) -> bool {
    slug.to_ascii_lowercase().contains("orchestrator")
}

/// Whether a model slug or display name is a synthetic placeholder rather than a real model.
pub fn is_placeholder_model(s: &str) -> bool {
    let trimmed = s.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("default")
        || trimmed.eq_ignore_ascii_case("[default]")
        || trimmed.eq_ignore_ascii_case("default model")
}

/// The models of one harness.
#[derive(Clone, Copy)]
pub struct ModelCatalog<'a> {
    pub driver: &'a str,
    pub models: &'a [ModelInfo],
    /// The model in use and its options, if a session of this harness is open.
    pub active_model: &'a str,
    active_descriptors: &'a [OptionDescriptor],
}

impl<'a> ModelCatalog<'a> {
    /// The harness's default concrete model (marked `is_default`, or first non-placeholder model).
    pub fn default_model(&self) -> Option<&'a ModelInfo> {
        self.models
            .iter()
            .find(|m| m.is_default && !is_placeholder_model(&m.slug))
            .or_else(|| self.models.iter().find(|m| !is_placeholder_model(&m.slug)))
    }

    pub fn has_orchestrator_models(&self) -> bool {
        self.driver == "antigravity" && self.models.iter().any(|m| is_orchestrator_slug(&m.slug))
    }

    pub fn model_display_name(&self, slug: &str) -> String {
        if let Some(m) = self
            .models
            .iter()
            .find(|m| m.slug.eq_ignore_ascii_case(slug))
        {
            if !m.name.trim().is_empty() {
                return m.name.clone();
            }
        }
        match slug.to_ascii_lowercase().as_str() {
            "gemini-4-neon" => "Gemini Neon".into(),
            "gemini-4-carbon" => "Gemini Carbon".into(),
            "gemini-4-argon" => "Gemini Argon".into(),
            "gemini-helium" => "Gemini Helium".into(),
            "gemini-4-hydrogen" => "Gemini Hydrogen".into(),
            "claude-opus-5-5" => "Claude Opus 5.5".into(),
            "claude-sonnet-5-5" => "Claude Sonnet 5.5".into(),
            _ => slug.to_string(),
        }
    }

    pub fn short_role_model_name(&self, slug: &str) -> String {
        let full = self.model_display_name(slug);
        full.strip_prefix("Gemini ")
            .or_else(|| full.strip_prefix("Claude "))
            .unwrap_or(&full)
            .to_string()
    }

    pub fn orchestrator_planner_candidates(&self) -> Vec<(String, String)> {
        const ORDER: &[&str] = &[
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-4-argon",
            "claude-opus-5-5",
        ];
        let mut out: Vec<(String, String)> = Vec::new();
        for &slug in ORDER {
            if let Some(m) = self
                .models
                .iter()
                .find(|m| m.slug.eq_ignore_ascii_case(slug))
            {
                let name = if m.name.trim().is_empty() {
                    self.model_display_name(&m.slug)
                } else {
                    m.name.clone()
                };
                out.push((m.slug.clone(), name));
            }
        }
        if out.is_empty() {
            if self
                .models
                .iter()
                .any(|m| m.slug.eq_ignore_ascii_case("gemini-pro-orchestrator-neon"))
            {
                out.push(("gemini-4-neon".into(), "Gemini Neon".into()));
            }
            if self
                .models
                .iter()
                .any(|m| m.slug.eq_ignore_ascii_case("gemini-pro-orchestrator"))
            {
                out.push(("gemini-4-carbon".into(), "Gemini Carbon".into()));
            }
        }
        if out.is_empty() {
            out.push(("gemini-4-neon".into(), "Gemini Neon".into()));
        }
        out
    }

    pub fn orchestrator_executor_candidates(&self) -> Vec<(String, String)> {
        const ORDER: &[&str] = &[
            "gemini-helium",
            "gemini-4-hydrogen",
            "gemini-4-neon",
            "claude-sonnet-5-5",
        ];
        let mut out: Vec<(String, String)> = Vec::new();
        for &slug in ORDER {
            if let Some(m) = self
                .models
                .iter()
                .find(|m| m.slug.eq_ignore_ascii_case(slug))
            {
                let name = if m.name.trim().is_empty() {
                    self.model_display_name(&m.slug)
                } else {
                    m.name.clone()
                };
                out.push((m.slug.clone(), name));
            }
        }
        if out.is_empty() {
            for m in self.models {
                if !is_orchestrator_slug(&m.slug) {
                    let name = if m.name.trim().is_empty() {
                        m.slug.clone()
                    } else {
                        m.name.clone()
                    };
                    out.push((m.slug.clone(), name));
                }
            }
        }
        if out.is_empty() {
            out.push(("gemini-helium".into(), "Gemini Helium".into()));
            out.push(("gemini-4-hydrogen".into(), "Gemini Hydrogen".into()));
        }
        out
    }

    pub fn resolved_orchestrator_config(
        &self,
        cfg: &OrchestratorConfig,
    ) -> (String, Option<String>, String, Option<String>) {
        let planners = self.orchestrator_planner_candidates();
        let executors = self.orchestrator_executor_candidates();
        let default_planner = if self
            .active_model
            .eq_ignore_ascii_case("gemini-pro-orchestrator")
        {
            planners
                .iter()
                .find(|(s, _)| s.eq_ignore_ascii_case("gemini-4-carbon"))
                .or_else(|| planners.first())
        } else {
            planners.first()
        }
        .map(|(s, _)| s.clone())
        .unwrap_or_else(|| "gemini-4-neon".into());
        let planner_slug = cfg
            .planner_model
            .as_deref()
            .and_then(|wanted| {
                planners
                    .iter()
                    .find(|(s, _)| s.eq_ignore_ascii_case(wanted))
                    .map(|(s, _)| s.clone())
            })
            .unwrap_or(default_planner);
        let planner_levels = self.effort_levels_for(Some(&planner_slug));
        let planner_effort = if planner_levels.is_empty() {
            None
        } else {
            cfg.planner_effort
                .as_deref()
                .and_then(|e| {
                    planner_levels
                        .iter()
                        .find(|l| l.eq_ignore_ascii_case(e))
                        .cloned()
                })
                .or_else(|| self.default_effort_for(Some(&planner_slug)))
        };

        let default_executor = executors
            .first()
            .map(|(s, _)| s.clone())
            .unwrap_or_else(|| "gemini-helium".into());
        let executor_slug = cfg
            .executor_model
            .as_deref()
            .and_then(|wanted| {
                executors
                    .iter()
                    .find(|(s, _)| s.eq_ignore_ascii_case(wanted))
                    .map(|(s, _)| s.clone())
            })
            .unwrap_or(default_executor);
        let executor_levels = self.effort_levels_for(Some(&executor_slug));
        let executor_effort = if executor_levels.is_empty() {
            None
        } else {
            cfg.executor_effort
                .as_deref()
                .and_then(|e| {
                    executor_levels
                        .iter()
                        .find(|l| l.eq_ignore_ascii_case(e))
                        .cloned()
                })
                .or_else(|| self.default_effort_for(Some(&executor_slug)))
        };

        (planner_slug, planner_effort, executor_slug, executor_effort)
    }

    pub fn resolve_orchestrator_slug(&self, planner_slug: &str) -> String {
        let find_orch = |target: &str| {
            self.models
                .iter()
                .find(|m| m.slug.eq_ignore_ascii_case(target))
                .map(|m| m.slug.clone())
        };
        if planner_slug.eq_ignore_ascii_case("gemini-4-carbon") {
            if let Some(s) = find_orch("gemini-pro-orchestrator") {
                return s;
            }
        }
        if planner_slug.eq_ignore_ascii_case("gemini-4-argon") {
            if let Some(s) = find_orch("gemini-pro-orchestrator-argon") {
                return s;
            }
        }
        if let Some(s) = find_orch("gemini-pro-orchestrator-neon") {
            return s;
        }
        self.models
            .iter()
            .find(|m| is_orchestrator_slug(&m.slug))
            .map(|m| m.slug.clone())
            .unwrap_or_else(|| "gemini-pro-orchestrator-neon".into())
    }

    /// The tiers the bridge can select for this model, in cycling order.
    pub fn speed_choices(&self, slug: &str) -> &'static [&'static str] {
        let model = self
            .models
            .iter()
            .find(|m| m.slug.eq_ignore_ascii_case(slug));
        let descriptors = match model {
            Some(m) if !m.option_descriptors.is_empty() => &m.option_descriptors[..],
            _ if slug.eq_ignore_ascii_case(self.active_model) => self.active_descriptors,
            _ => return &[],
        };
        // Match resolveModelAndTraits and serviceTierSpeed, including provider-specific IDs.
        if descriptors
            .iter()
            .any(|d| d.id == "fastMode" && d.kind == "boolean")
        {
            return &["fast"];
        }
        let Some(tier) = descriptors
            .iter()
            .find(|d| d.id == "serviceTier" && d.kind == "select")
        else {
            return &[];
        };
        let (mut fast, mut ultra) = (false, false);
        for option in &tier.options {
            match option.id.as_str() {
                "default" => (),
                "fast" | "priority" => fast = true,
                "ultrafast" => ultra = true,
                _ if option.label == "Fast" => fast = true,
                _ if option.label == "Ultrafast" => ultra = true,
                _ => (),
            }
        }
        match (fast, ultra) {
            (true, true) => &["fast", "ultrafast"],
            (true, false) => &["fast"],
            (false, true) => &["ultrafast"],
            _ => &[],
        }
    }

    fn effort_levels(&self) -> Vec<String> {
        if let Some(d) = reasoning_descriptor(self.active_descriptors) {
            let vals: Vec<String> = d.options.iter().map(|o| o.id.clone()).collect();
            if !vals.is_empty() {
                return vals;
            }
        }
        vec![
            "low".into(),
            "medium".into(),
            "high".into(),
            "xhigh".into(),
            "max".into(),
        ]
    }

    fn is_lazy_acp_driver(&self) -> bool {
        matches!(self.driver, "antigravity" | "acpRegistry")
    }

    fn sibling_reasoning_descriptor(&self) -> Option<&'a OptionDescriptor> {
        self.models.iter().find_map(|m| {
            reasoning_descriptor(&m.option_descriptors).filter(|d| !d.options.is_empty())
        })
    }

    pub fn effort_levels_for(&self, slug: Option<&str>) -> Vec<String> {
        if let Some(s) = slug {
            if self.driver == "antigravity" && is_orchestrator_slug(s) {
                return Vec::new();
            }
            if let Some(m) = self.models.iter().find(|m| m.slug.eq_ignore_ascii_case(s)) {
                if let Some(d) = reasoning_descriptor(&m.option_descriptors) {
                    let vals: Vec<String> = d.options.iter().map(|o| o.id.clone()).collect();
                    if !vals.is_empty() {
                        return vals;
                    }
                }
                if s.eq_ignore_ascii_case(self.active_model) {
                    if let Some(d) = reasoning_descriptor(self.active_descriptors) {
                        let vals: Vec<String> = d.options.iter().map(|o| o.id.clone()).collect();
                        if !vals.is_empty() {
                            return vals;
                        }
                    }
                }
                let has_own_reasoning = reasoning_descriptor(&m.option_descriptors)
                    .is_some_and(|d| !d.options.is_empty());
                if !has_own_reasoning && self.is_lazy_acp_driver() {
                    let mut vals: Vec<String> = if let Some(d) =
                        reasoning_descriptor(self.active_descriptors)
                            .filter(|d| !d.options.is_empty())
                            .or_else(|| self.sibling_reasoning_descriptor())
                    {
                        d.options.iter().map(|o| o.id.clone()).collect()
                    } else {
                        self.effort_levels()
                    };
                    if self.driver == "antigravity" && antigravity_model_lacks_xhigh(s) {
                        let filtered: Vec<String> = vals
                            .iter()
                            .filter(|v| !v.eq_ignore_ascii_case("xhigh"))
                            .cloned()
                            .collect();
                        if !filtered.is_empty() {
                            vals = filtered;
                        }
                    }
                    return vals;
                }
                if self.models.iter().any(|x| !x.option_descriptors.is_empty()) {
                    return Vec::new();
                }
            }
        }
        self.effort_levels()
    }

    pub fn default_effort_for(&self, slug: Option<&str>) -> Option<String> {
        let levels = self.effort_levels_for(slug);
        if levels.is_empty() {
            return None;
        }
        let desc = match slug {
            Some(s) => {
                let model_opt = self.models.iter().find(|m| m.slug.eq_ignore_ascii_case(s));
                let own = model_opt
                    .and_then(|m| reasoning_descriptor(&m.option_descriptors))
                    .filter(|d| !d.options.is_empty());
                if own.is_none()
                    && self.driver == "antigravity"
                    && antigravity_model_defaults_medium(s)
                {
                    if let Some(m) = levels.iter().find(|l| l.eq_ignore_ascii_case("medium")) {
                        return Some(m.clone());
                    }
                }
                own.or_else(|| {
                    let lazy_unprobed = self.is_lazy_acp_driver()
                        && model_opt.is_some_and(|m| {
                            reasoning_descriptor(&m.option_descriptors)
                                .is_none_or(|d| d.options.is_empty())
                        });
                    let unknown_or_active =
                        s.eq_ignore_ascii_case(self.active_model) || model_opt.is_none();
                    if unknown_or_active || lazy_unprobed {
                        reasoning_descriptor(self.active_descriptors)
                            .filter(|d| !d.options.is_empty())
                            .or_else(|| {
                                if lazy_unprobed {
                                    self.sibling_reasoning_descriptor()
                                } else {
                                    None
                                }
                            })
                    } else {
                        None
                    }
                })
            }
            None => reasoning_descriptor(self.active_descriptors).filter(|d| !d.options.is_empty()),
        };
        if let Some(d) = desc {
            if let Some(cur) = d
                .current_value
                .as_ref()
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
            {
                if let Some(matched) = levels.iter().find(|o| o.eq_ignore_ascii_case(cur)) {
                    return Some(matched.clone());
                }
            }
            if let Some(def) = d.options.iter().find(|o| o.is_default) {
                if let Some(matched) = levels.iter().find(|o| o.eq_ignore_ascii_case(&def.id)) {
                    return Some(matched.clone());
                }
            }
        }
        levels.into_iter().next()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRecoveryState {
    pub kind: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub attempt: usize,
    #[serde(default)]
    pub max_attempts: usize,
    #[serde(default)]
    pub retry_at_ms: u64,
    #[serde(default)]
    pub reset_at: Option<String>,
    #[serde(default)]
    pub message: String,
}

impl PendingRecoveryState {
    pub fn remaining_secs(&self) -> u64 {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        self.retry_at_ms.saturating_sub(now_ms).div_ceil(1000)
    }

    pub fn countdown_label(&self) -> String {
        let rem = self.remaining_secs();
        let wait_str = if rem >= 3600 {
            format!("{}h {:02}m", rem / 3600, (rem % 3600) / 60)
        } else if rem >= 60 {
            format!("{}m {:02}s", rem / 60, rem % 60)
        } else if rem > 0 {
            format!("{rem}s")
        } else {
            "now".into()
        };
        if self.kind == "usage_limit" {
            if self.reset_at.is_some() {
                format!("Quota resets in {wait_str} — auto-resuming")
            } else if self.max_attempts > 1 {
                format!(
                    "Rate limit — retrying in {wait_str} ({}/{})",
                    self.attempt, self.max_attempts
                )
            } else {
                format!("Rate limit — retrying in {wait_str}")
            }
        } else if self.max_attempts > 0 {
            format!(
                "Retrying in {wait_str} ({}/{})",
                self.attempt, self.max_attempts
            )
        } else {
            format!("Retrying in {wait_str}")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundTaskItem {
    pub task_id: String,
    pub kind: String,
    #[serde(default)]
    pub item_id: Option<String>,
    #[serde(default)]
    pub native_item_id: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub label: String,
    #[serde(default)]
    pub awaited: bool,
    #[serde(default)]
    pub needs_user_action: bool,
    #[serde(default)]
    pub started_at_ms: u64,
    #[serde(default)]
    pub log_path: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct BgTaskOutputBuffer {
    pub output: String,
    pub running: bool,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct ClosedBgTaskSnapshot {
    pub task: BackgroundTaskItem,
    pub status_label: String,
}

fn antigravity_model_lacks_xhigh(slug: &str) -> bool {
    let low = slug.to_ascii_lowercase();
    low == "gemini-4-carbon" || low.starts_with("claude-")
}

fn antigravity_model_defaults_medium(slug: &str) -> bool {
    slug.to_ascii_lowercase().starts_with("claude-")
}

fn is_reasoning_descriptor(d: &OptionDescriptor) -> bool {
    d.kind == "select"
        && (d.role.as_deref() == Some("reasoning")
            || matches!(
                d.id.as_str(),
                "reasoningEffort"
                    | "effort"
                    | "reasoning"
                    | "variant"
                    | "reasoning_effort"
                    | "thinking_level"
                    | "thought_level"
                    | "thinking"
            ))
}

fn reasoning_descriptor(descriptors: &[OptionDescriptor]) -> Option<&OptionDescriptor> {
    descriptors.iter().find(|d| is_reasoning_descriptor(d))
}

impl AppState {
    pub fn new(cwd: String, driver: String, osc_app: String) -> Self {
        let (git_branch, git_worktree) = read_git_info(&cwd);
        Self {
            role: PaneRole::Main,
            team: crate::team::Team::default(),
            session_extras: SessionExtras::default(),
            open_error: None,
            session_id: String::new(),
            driver,
            osc_app,
            display_name: "Connecting...".into(),
            model: String::new(),
            model_name: None,
            effort: None,
            speed: None,
            orchestrator: OrchestratorConfig::default(),
            interaction_mode: "default".into(),
            runtime_mode: "approval-required".into(),
            bypass_all: false,
            mode_next_turn: false,
            runtime_modes: Vec::new(),
            mode_choice: None,
            mode_sent: None,
            mode_seq: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            mode_sync_failed: false,
            explicit_mode: None,
            request_shown: None,
            request_answered_at: None,
            reported_requests: Vec::new(),
            native_thread_id: None,
            acp_agent_id: None,
            cwd,
            git_branch,
            git_worktree,
            title: "eixo".into(),
            session_state: SessionState::Opening,
            session_state_before_opening: None,
            session_request: 0,
            reconnecting_request: None,
            conn_status: "Connecting".into(),
            daemon_pid: None,
            daemon_supports_rewind: false,
            daemon_supports_bounded_fork: false,
            cgroup_memory_bytes: None,
            active_auth_flow_id: None,
            last_auth_url: None,
            models: Vec::new(),
            option_descriptors: Vec::new(),
            slash_commands: Vec::new(),
            capabilities: Value::Null,
            turns: Vec::new(),
            hidden_earlier_turns: 0,
            history_prefetch_in_flight: false,
            session_owner: None,
            todos: Vec::new(),
            todos_expanded: None,
            pending_background_tasks: 0,
            background_tasks: Vec::new(),
            bg_task_outputs: std::collections::HashMap::new(),
            open_bg_task_id: None,
            open_subagent_id: None,
            closed_bg_snapshot: None,
            bg_panel_expanded: true,
            bg_list_scroll: 0,
            bg_list_total: 0,
            bg_list_viewport: 0,
            bg_terminal_scroll: 0,
            bg_terminal_follow_tail: true,
            bg_terminal_total_lines: 0,
            bg_terminal_viewport_height: 0,
            subagents: Vec::new(),
            active_subagent_hooks: HashSet::new(),
            open_subagent_panes: HashSet::new(),
            active_bg_hooks: HashSet::new(),
            hook_runner: HookRunner::new(),
            pending_requests: Vec::new(),
            prompt_suggestion: None,
            queued_prompts: Vec::new(),
            active_steers: Vec::new(),
            steer_seq: 0,
            is_running: false,
            active_turn_status_msg: None,
            activity: ActivityState::Connecting,
            activity_detail: None,
            status_bar_expanded: false,
            status_drawer_scroll: 0,
            status_drawer_follow_tail: true,
            status_drawer_total_lines: 0,
            status_drawer_viewport_height: 0,
            turn_started_at: None,
            last_turn_duration: None,
            pending_quick_return: None,
            last_typed_at: None,
            pending_recovery: None,
            spinner_tick: 0,
            global_collapsed: true,
            expanded_tools: HashSet::new(),
            focused_turn: None,
            scroll_offset: 0,
            follow_tail: true,
            timeline_top: None,
            timeline_total_lines: 0,
            timeline_viewport_height: 20,
            composer_text: String::new(),
            composer_cursor: 0,
            composer_scroll: 0,
            composer_follow_cursor: true,
            composer_total_lines: 1,
            composer_viewport_height: 2,
            composer_selection: None,
            timeline_selection: None,
            pasted_blocks: Vec::new(),
            next_paste_id: 1,
            stashed_draft: None,
            prompt_history: Vec::new(),
            history_idx: None,
            attachments: Vec::new(),
            slash_popup: Vec::new(),
            at_popup: Vec::new(),
            popup_selected: 0,
            slash_seq: 0,
            files_seq: 0,
            last_esc_ms: 0,
            pending_ctrl_x: false,
            used_tokens: None,
            context_window: None,
            auto_compact_threshold: None,
            token_details: TokenUsageDetails::default(),
            bg_compaction: BackgroundCompactionState::Idle,
            plugins: PluginBoard::default(),
            plugin_events: Vec::new(),
            bar_outputs: HashMap::new(),
            compaction_mode: String::new(),
            card_scroll: 0,
            card_max_scroll: std::cell::Cell::new(0),
            configured_harnesses: None,
            drivers_loading: false,
            kitty_enabled: false,
            overlay: Overlay::None,
            overlay_query: String::new(),
            overlay_selected: 0,
            overlay_data: Value::Null,
            settings_tab: SettingsTab::General,
            settings_capturing_shortcut: None,
            settings_editing_text: None,
            settings_edit: SettingsEdit::default(),
            skills_filter_mode: false,
            rules_filter_mode: false,
            skills_show_other_harness_internal: false,
            skills_scope_tab: SkillScopeTab::All,
            skills_sort: SkillSortMode::UsesDesc,
            skills_confirm: None,
            skills_busy: None,
            message_action_target: None,
            rollback_confirm: None,
            resume_cache: Vec::new(),
            harness_carry_context: true,
            picker_effort: None,
            picker_speed: None,
            picker_orchestrator: OrchestratorConfig::default(),
            picker: PickerDraft::default(),
            harness_models: HashMap::new(),
            harness_models_loading: HashSet::new(),
            find_matches: Vec::new(),
            find_idx: 0,
            find_scroll_pending: false,
            doc_title: String::new(),
            doc_path: None,
            doc_content: String::new(),
            doc_is_diff: false,
            doc_scroll: 0,
            doc_mode: DocViewerMode::Auto,
            doc_target_line: None,
            doc_show_html_source: false,
            status_toast: None,
            settings: Settings::default(),
            saved_settings: Settings::default(),
            theme: crate::ui::theme::Theme::load(),
            should_quit: false,
            intentional_exit: false,
            cli_socket: None,
            pending_binary_reload: false,
            bridge_update_pending: false,
            bridge_reloading: false,
            reconnecting_bridge: false,
            legacy_daemon_reload_pending: false,
            hot_reload_requested: None,
            reload_trusts_files: false,
        }
    }

    pub fn set_toast(&mut self, msg: impl Into<String>) {
        self.status_toast = Some((msg.into(), std::time::Instant::now()));
    }

    pub fn active_open_bg_task(&self) -> Option<(&BackgroundTaskItem, Option<&str>)> {
        let open_id = self.open_bg_task_id.as_deref()?;
        if let Some(task) = self.background_tasks.iter().find(|t| t.task_id == open_id) {
            return Some((task, None));
        }
        if let Some(ref snap) = self.closed_bg_snapshot {
            if snap.task.task_id == open_id {
                return Some((&snap.task, Some(snap.status_label.as_str())));
            }
        }
        None
    }

    pub fn bg_task_output_text(&self, task: &BackgroundTaskItem) -> Option<String> {
        if let Some(ref item_id) = task.item_id {
            if let Some(buf) = self.bg_task_outputs.get(item_id) {
                if !buf.output.is_empty() {
                    return Some(buf.output.clone());
                }
            }
            for turn in self.turns.iter().rev() {
                if let Some(tl) = turn.tools.iter().find(|t| t.id == *item_id) {
                    if !tl.live_output.is_empty() {
                        return Some(tl.live_output.clone());
                    }
                    if let Some(ref out) = tl.expanded_output {
                        if !out.is_empty() {
                            return Some(out.clone());
                        }
                    }
                    if let Some(ref prev) = tl.detail_preview {
                        if !prev.is_empty() {
                            return Some(prev.clone());
                        }
                    }
                }
            }
        }
        if let Some(buf) = self.bg_task_outputs.get(&task.task_id) {
            if !buf.output.is_empty() {
                return Some(buf.output.clone());
            }
        }
        None
    }

    pub fn active_open_subagent(&self) -> Option<&SubagentState> {
        let open_id = self.open_subagent_id.as_deref()?;
        self.subagents.iter().find(|s| s.id == open_id)
    }

    pub fn has_active_subagents(&self) -> bool {
        self.subagents.iter().any(SubagentState::is_active)
    }

    pub fn open_bg_terminal(&mut self, task_id: String) {
        self.bg_panel_expanded = true;
        self.open_subagent_id = None;
        self.open_bg_task_id = Some(task_id);
        self.bg_terminal_scroll = 0;
        self.bg_terminal_follow_tail = true;
    }

    pub fn open_subagent_viewer(&mut self, subagent_id: String) {
        self.bg_panel_expanded = true;
        self.open_bg_task_id = None;
        self.closed_bg_snapshot = None;
        self.open_subagent_id = Some(subagent_id);
        self.bg_terminal_scroll = 0;
        self.bg_terminal_follow_tail = true;
    }

    pub fn toggle_bg_panel(&mut self) {
        self.bg_panel_expanded = !self.bg_panel_expanded;
        if !self.bg_panel_expanded {
            self.close_bg_terminal();
        }
    }

    pub fn close_bg_terminal(&mut self) {
        self.open_bg_task_id = None;
        self.open_subagent_id = None;
        self.closed_bg_snapshot = None;
        self.bg_terminal_scroll = 0;
        self.bg_terminal_follow_tail = true;
        self.bg_terminal_total_lines = 0;
        self.bg_terminal_viewport_height = 0;
    }

    pub fn current_compaction_config(&self) -> crate::state::settings::HarnessCompactionConfig {
        self.settings.compaction_for(&self.driver)
    }

    /// How the active harness performs background/auto compaction:
    /// `"native_background"`, `"prepared_fallback"`, or `"native_auto_only"`.
    pub fn effective_compaction_mode(&self) -> &str {
        if !self.compaction_mode.is_empty() {
            return &self.compaction_mode;
        }
        match self.driver.as_str() {
            "claudeAgent" | "codex" | "opencode" => "native_background",
            "pi" => "prepared_fallback",
            _ => "native_auto_only",
        }
    }

    /// Effective auto-compact percentage for the gauge marker, if known: either the harness's
    /// reported `auto_compact_threshold` (when earlier or when set to `Auto`), or the user's
    /// explicit percentage target. Returns `None` when left on `Auto` and the harness has not
    /// reported a threshold.
    pub fn compact_at_percent(&self) -> Option<u8> {
        let chosen = self.current_compaction_config().auto_compact_percent;
        let harness_pct = match (self.auto_compact_threshold, self.context_window) {
            (Some(point), Some(window)) if window > 0 => {
                Some((point.saturating_mul(100) / window).clamp(1, 100) as u8)
            }
            _ => None,
        };
        match (chosen, harness_pct) {
            (Some(c), Some(h)) => Some(c.min(h)),
            (Some(c), None) => Some(c),
            (None, Some(h)) => Some(h),
            (None, None) => None,
        }
    }

    pub fn are_todos_all_done(&self) -> bool {
        !self.todos.is_empty()
            && self.todos.iter().all(|t| {
                matches!(
                    t.status.as_str(),
                    "completed" | "done" | "skipped" | "cancelled"
                )
            })
    }

    pub fn has_active_running_todo(&self) -> bool {
        self.is_running
            && self
                .todos
                .iter()
                .any(|t| matches!(t.status.as_str(), "in_progress" | "running"))
    }

    /// Keep the checklist visible after a turn stops/interrupts/errors, but clear active
    /// `in_progress`/`running` markers so nothing keeps spinning while idle (or falsely
    /// resumes spinning on an unrelated next turn before the model updates the list).
    pub fn pause_active_todos(&mut self) {
        for td in &mut self.todos {
            if matches!(td.status.as_str(), "in_progress" | "running") {
                td.status = "paused".into();
            }
        }
    }

    pub fn clear_completed_todos_if_all_done(&mut self) {
        if self.are_todos_all_done() {
            self.todos.clear();
            self.todos_expanded = None;
        }
    }

    pub fn todos_is_expanded(&self) -> bool {
        if let Some(ov) = self.todos_expanded {
            return ov;
        }
        // Auto-expand while tasks are in progress; auto-collapse to a crisp 1-line summary once all done.
        !self.are_todos_all_done()
    }

    pub fn active_toast(&self) -> Option<&str> {
        let secs =
            crate::state::settings::clamp_toast_duration_secs(self.settings.toast_duration_secs);
        self.status_toast.as_ref().and_then(|(m, at)| {
            if at.elapsed() < std::time::Duration::from_secs(secs) {
                Some(m.as_str())
            } else {
                None
            }
        })
    }

    pub fn toast_expires_at(&self) -> Option<std::time::Instant> {
        let secs =
            crate::state::settings::clamp_toast_duration_secs(self.settings.toast_duration_secs);
        self.status_toast.as_ref().and_then(|(_, at)| {
            let deadline = *at + std::time::Duration::from_secs(secs);
            if std::time::Instant::now() < deadline {
                Some(deadline)
            } else {
                None
            }
        })
    }

    pub fn use_settings(&mut self, settings: Settings) {
        self.saved_settings = settings.clone();
        self.settings = settings;
        self.reload_theme();
    }

    /// Leaves word for the plugins, if there are any.
    pub fn tell_plugins(&mut self, event: &str, payload: Value) {
        if !self.plugins.list.is_empty() {
            self.plugin_events.push((event.into(), payload));
        }
    }

    pub fn save_settings(&mut self) -> Result<(), String> {
        self.settings.save(&self.saved_settings)?;
        self.saved_settings = self.settings.clone();
        Ok(())
    }

    pub fn close_overlay(&mut self) {
        self.overlay = Overlay::None;
        self.overlay_query.clear();
        self.picker = PickerDraft::default();
        self.message_action_target = None;
        self.rollback_confirm = None;
        self.settings_capturing_shortcut = None;
        self.settings_editing_text = None;
        self.settings_edit = SettingsEdit::default();
        self.skills_filter_mode = false;
        self.rules_filter_mode = false;
        self.skills_confirm = None;
        self.find_scroll_pending = false;
    }

    pub fn begin_session_request(&mut self) -> SessionRequest {
        let before = if self.session_state == SessionState::Opening {
            self.session_state_before_opening
                .unwrap_or(SessionState::Opening)
        } else {
            self.session_state_before_opening = Some(self.session_state);
            self.session_state
        };
        self.session_state = SessionState::Opening;
        self.session_request += 1;
        SessionRequest {
            id: self.session_request,
            before,
        }
    }

    /// Puts the session back in the state it had before `request`; success sets it live after this.
    /// False if a newer request took over, whose answer is the one that counts.
    pub fn end_session_request(&mut self, request: &SessionRequest) -> bool {
        if request.id != self.session_request {
            return false;
        }
        self.session_state_before_opening = None;
        self.session_state = match request.before {
            SessionState::Opening => SessionState::Failed,
            before => before,
        };
        true
    }

    pub fn reload_theme(&mut self) -> bool {
        let (next, _) = crate::ui::theme::Theme::for_settings(&self.settings, Some(&self.theme));
        if next != self.theme {
            self.theme = next;
            true
        } else {
            false
        }
    }

    /// Whether the chosen model hands work to other models.
    pub fn is_orchestrator(&self) -> bool {
        self.driver == "antigravity" && is_orchestrator_slug(&self.model)
    }

    /// The mode of the session, or the one that the user is about to give it.
    pub fn permission_mode(&self) -> PermissionMode {
        match &self.mode_choice {
            Some(choice) => choice.mode,
            None => PermissionMode::from_wire(&self.interaction_mode, &self.runtime_mode),
        }
    }

    /// Whether the harness has this mode here.
    pub fn has_mode(&self, mode: PermissionMode) -> bool {
        self.runtime_modes.is_empty()
            || mode
                .runtime()
                .is_none_or(|runtime| self.runtime_modes.iter().any(|m| m == runtime))
    }

    /// Whether bypass for all sessions is what decides here.
    pub fn is_lifted(&self) -> bool {
        self.bypass_all && self.permission_mode() != PermissionMode::Plan
    }

    pub fn set_permission_mode(&mut self, mode: PermissionMode) {
        self.interaction_mode = mode.interaction().into();
        if let Some(runtime) = mode.runtime() {
            self.runtime_mode = runtime.into();
        }
    }

    pub fn effective_activity(&self) -> ActivityState {
        if !self.pending_requests.is_empty()
            || (self.pending_recovery.is_some() && !self.is_running)
        {
            ActivityState::Waiting
        } else if self.conn_status == "Connecting" {
            ActivityState::Connecting
        } else if matches!(self.conn_status.as_str(), "Reaped" | "Cold") && !self.is_running {
            ActivityState::Reaped
        } else if self.conn_status == "Error" && !self.is_running {
            ActivityState::Error
        } else if !self.is_running {
            if self.activity == ActivityState::Compacting {
                ActivityState::Compacting
            } else if self.pending_background_tasks > 0 || !self.background_tasks.is_empty() {
                ActivityState::Waiting
            } else {
                ActivityState::Idle
            }
        } else {
            match self.activity {
                ActivityState::Idle
                | ActivityState::Reaped
                | ActivityState::Connecting
                | ActivityState::Error
                | ActivityState::Waiting => ActivityState::Thinking,
                other => other,
            }
        }
    }

    pub fn spinner_glyph(&self) -> &'static str {
        const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
        FRAMES[((self.spinner_tick / 2) % FRAMES.len() as u64) as usize]
    }

    pub fn format_elapsed_clock(dur: std::time::Duration) -> String {
        let total = dur.as_secs();
        let hrs = total / 3600;
        let mins = (total % 3600) / 60;
        let secs = total % 60;
        if hrs > 0 {
            format!("{hrs}:{mins:02}:{secs:02}")
        } else {
            format!("{mins:02}:{secs:02}")
        }
    }

    pub fn format_elapsed_compact(dur: std::time::Duration) -> String {
        let total = dur.as_secs();
        if total == 0 {
            "<1s".into()
        } else if total < 60 {
            format!("{total}s")
        } else if total < 3600 {
            format!("{}m {:02}s", total / 60, total % 60)
        } else {
            format!("{}h {:02}m", total / 3600, (total % 3600) / 60)
        }
    }

    fn clamp_composer_byte(&self, mut idx: usize) -> usize {
        idx = idx.min(self.composer_text.len());
        while idx > 0 && !self.composer_text.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    pub fn clamped_cursor(&self) -> usize {
        self.clamp_composer_byte(self.composer_cursor)
    }

    pub fn composer_selection_range(&self) -> Option<(usize, usize)> {
        let (a, b) = self.composer_selection?;
        let a = self.clamp_composer_byte(a);
        let b = self.clamp_composer_byte(b);
        let (s, e) = if a <= b { (a, b) } else { (b, a) };
        (s < e).then_some((s, e))
    }

    pub fn timeline_selection_range(&self) -> Option<((usize, usize), (usize, usize))> {
        let (a, b) = self.timeline_selection?;
        if a == b {
            return None;
        }
        Some(if a <= b { (a, b) } else { (b, a) })
    }

    pub fn has_selection(&self) -> bool {
        self.composer_selection_range().is_some() || self.timeline_selection_range().is_some()
    }

    pub fn clear_selection(&mut self) {
        self.composer_selection = None;
        self.timeline_selection = None;
    }

    pub fn set_composer_selection(&mut self, anchor: usize, focus: usize) {
        let a = self.clamp_composer_byte(anchor);
        let f = self.clamp_composer_byte(focus);
        self.timeline_selection = None;
        self.composer_selection = (a != f).then_some((a, f));
    }

    pub fn set_timeline_selection(&mut self, anchor: (usize, usize), focus: (usize, usize)) {
        self.composer_selection = None;
        self.timeline_selection = (anchor != focus).then_some((anchor, focus));
    }

    pub fn selected_composer_text(&self) -> Option<String> {
        let (s, e) = self.composer_selection_range()?;
        let slice = &self.composer_text[s..e];
        if self.pasted_blocks.is_empty() {
            return Some(slice.to_string());
        }
        let mut out = String::with_capacity(slice.len());
        let mut i = 0usize;
        while i < slice.len() {
            let rest = &slice[i..];
            if let Some(block) = self
                .pasted_blocks
                .iter()
                .find(|b| rest.starts_with(&b.token))
            {
                out.push_str(&block.content);
                i += block.token.len();
            } else if let Some(ch) = rest.chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        Some(out)
    }

    pub fn delete_composer_selection(&mut self) -> bool {
        let Some((s, e)) = self.composer_selection_range() else {
            return false;
        };
        self.composer_text.drain(s..e);
        self.composer_cursor = s;
        self.composer_selection = None;
        self.composer_follow_cursor = true;
        self.prune_orphan_pasted_blocks();
        true
    }

    pub fn select_all_composer(&mut self) {
        if self.composer_text.is_empty() {
            self.composer_selection = None;
            return;
        }
        self.timeline_selection = None;
        self.composer_selection = Some((0, self.composer_text.len()));
        self.composer_cursor = self.composer_text.len();
    }

    pub fn move_composer_cursor_to(&mut self, next_byte: usize, extend: bool) {
        let cur = self.clamped_cursor();
        let next = self.clamp_composer_byte(next_byte);
        if extend {
            let anchor = self
                .composer_selection
                .map(|(a, _)| self.clamp_composer_byte(a))
                .unwrap_or(cur);
            self.timeline_selection = None;
            self.composer_selection = (anchor != next).then_some((anchor, next));
        } else {
            self.composer_selection = None;
        }
        self.composer_cursor = next;
        self.composer_follow_cursor = true;
    }

    pub fn unlock_first_queued_to_composer(&mut self) -> bool {
        if self.queued_prompts.is_empty() {
            return false;
        }
        let q = self.queued_prompts.remove(0);
        if self.composer_text.is_empty() && self.attachments.is_empty() {
            let restored = if !q.raw_text.is_empty() {
                q.raw_text
            } else {
                q.text
            };
            let max_id = q.pasted_blocks.iter().map(|b| b.id).max().unwrap_or(0);
            if max_id >= self.next_paste_id {
                self.next_paste_id = max_id.wrapping_add(1).max(1);
            }
            self.composer_text = restored;
            self.composer_cursor = self.composer_text.len();
            self.pasted_blocks = q.pasted_blocks;
            self.attachments = q.attachments;
        } else {
            // Merge cleanly when composer already has a draft; resolve queued tokens to avoid ID collisions.
            let prefix = if self.pasted_blocks.is_empty()
                && q.pasted_blocks
                    .iter()
                    .all(|b| !self.composer_text.contains(&b.token))
            {
                let max_id = q.pasted_blocks.iter().map(|b| b.id).max().unwrap_or(0);
                if max_id >= self.next_paste_id {
                    self.next_paste_id = max_id.wrapping_add(1).max(1);
                }
                self.pasted_blocks.extend(q.pasted_blocks);
                if !q.raw_text.is_empty() {
                    q.raw_text
                } else {
                    q.text
                }
            } else {
                q.text
            };
            if !prefix.is_empty() {
                if self.composer_text.is_empty() {
                    self.composer_text = prefix;
                } else {
                    self.composer_text = format!("{prefix}\n{}", self.composer_text);
                }
            }
            if !q.attachments.is_empty() {
                let mut merged = q.attachments;
                merged.append(&mut self.attachments);
                self.attachments = merged;
            }
            self.composer_cursor = self.composer_text.len();
        }
        self.composer_scroll = 0;
        self.composer_follow_cursor = true;
        self.composer_selection = None;
        self.timeline_selection = None;
        true
    }

    pub fn can_quick_return_active_turn(&self) -> bool {
        let window_secs =
            crate::state::settings::clamp_quick_return_secs(self.settings.quick_return_secs);
        window_secs > 0
            && self.is_running
            && !self.session_id.is_empty()
            && !self.turns.is_empty()
            && self.turn_started_at.is_some_and(|started| {
                started.elapsed() < std::time::Duration::from_secs(window_secs)
            })
    }

    pub fn set_composer_text(&mut self, text: &str) {
        let norm = if text.contains('\r') {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.to_string()
        };
        self.composer_cursor = norm.len();
        self.composer_text = norm;
        self.composer_scroll = 0;
        self.composer_follow_cursor = true;
        self.composer_selection = None;
        self.pasted_blocks.clear();
    }

    pub fn insert_pasted_block(&mut self, content: String) -> u32 {
        self.delete_composer_selection();
        let id = self.next_paste_id;
        self.next_paste_id = self.next_paste_id.wrapping_add(1).max(1);
        let line_count = content.lines().count().max(1);
        let char_count = content.chars().count();
        let token = if line_count >= 2 {
            format!("[Pasted #{id} · {line_count} lines]")
        } else {
            format!("[Pasted #{id} · {char_count} chars]")
        };
        let cur = self.clamped_cursor();
        self.composer_text.insert_str(cur, &token);
        self.composer_cursor = cur + token.len();
        self.composer_follow_cursor = true;
        self.pasted_blocks.push(PastedBlock {
            id,
            token,
            content,
            line_count,
            char_count,
        });
        self.prune_orphan_pasted_blocks();
        id
    }

    pub fn expand_pasted_block(&mut self, id: u32) -> Option<(u32, usize)> {
        let idx = self.pasted_blocks.iter().position(|b| b.id == id)?;
        let block = self.pasted_blocks.remove(idx);
        let pos = self.composer_text.find(&block.token)?;
        let end = pos + block.token.len();
        self.composer_text.replace_range(pos..end, &block.content);
        self.composer_cursor = pos + block.content.len();
        self.composer_selection = None;
        self.composer_follow_cursor = true;
        Some((block.id, block.line_count))
    }

    pub fn prune_orphan_pasted_blocks(&mut self) {
        self.pasted_blocks
            .retain(|b| self.composer_text.contains(&b.token));
    }

    /// Single-pass left-to-right token expansion so pasted content containing another token literal
    /// is never recursively expanded.
    pub fn resolve_composer_text_for_send(&self) -> String {
        if self.pasted_blocks.is_empty() {
            return self.composer_text.clone();
        }
        let src = self.composer_text.as_str();
        let mut out = String::with_capacity(src.len());
        let mut i = 0usize;
        while i < src.len() {
            let rest = &src[i..];
            if let Some(block) = self
                .pasted_blocks
                .iter()
                .find(|b| rest.starts_with(&b.token))
            {
                out.push_str(&block.content);
                i += block.token.len();
            } else if let Some(ch) = rest.chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        out
    }

    pub fn remove_attachment_by_id(&mut self, id: &str) -> Option<Attachment> {
        let idx = self.attachments.iter().position(|a| a.id == id)?;
        Some(self.attachments.remove(idx))
    }

    pub fn insert_str(&mut self, s: &str) {
        self.delete_composer_selection();
        let norm = if s.contains('\r') {
            std::borrow::Cow::Owned(s.replace("\r\n", "\n").replace('\r', "\n"))
        } else {
            std::borrow::Cow::Borrowed(s)
        };
        let cur = self.clamped_cursor();
        self.composer_text.insert_str(cur, &norm);
        self.composer_cursor = cur + norm.len();
        self.composer_follow_cursor = true;
        self.prune_orphan_pasted_blocks();
    }

    pub fn backspace(&mut self) {
        if self.delete_composer_selection() {
            return;
        }
        let cur = self.clamped_cursor();
        if cur == 0 {
            self.composer_cursor = 0;
            return;
        }
        let before = &self.composer_text[..cur];
        if let Some(idx) = self
            .pasted_blocks
            .iter()
            .position(|b| before.ends_with(&b.token))
        {
            let block = self.pasted_blocks.remove(idx);
            let start = cur - block.token.len();
            self.composer_text.drain(start..cur);
            self.composer_cursor = start;
            self.composer_follow_cursor = true;
            self.prune_orphan_pasted_blocks();
            return;
        }
        let prev = before
            .grapheme_indices(true)
            .next_back()
            .map(|(idx, _)| idx)
            .unwrap_or(0);
        self.composer_text.drain(prev..cur);
        self.composer_cursor = prev;
        self.composer_follow_cursor = true;
        self.prune_orphan_pasted_blocks();
    }

    pub fn delete_forward(&mut self) {
        if self.delete_composer_selection() {
            return;
        }
        let cur = self.clamped_cursor();
        if cur >= self.composer_text.len() {
            self.composer_cursor = cur;
            return;
        }
        let after = &self.composer_text[cur..];
        if let Some(idx) = self
            .pasted_blocks
            .iter()
            .position(|b| after.starts_with(&b.token))
        {
            let block = self.pasted_blocks.remove(idx);
            self.composer_text.drain(cur..cur + block.token.len());
            self.composer_cursor = cur;
            self.composer_follow_cursor = true;
            self.prune_orphan_pasted_blocks();
            return;
        }
        if let Some(first) = after.graphemes(true).next() {
            self.composer_text.drain(cur..cur + first.len());
            self.composer_cursor = cur;
            self.composer_follow_cursor = true;
            self.prune_orphan_pasted_blocks();
        }
    }

    pub fn move_cursor_left(&mut self) {
        if let Some((s, _)) = self.composer_selection_range() {
            self.composer_cursor = s;
            self.composer_selection = None;
            self.composer_follow_cursor = true;
            return;
        }
        let cur = self.clamped_cursor();
        if cur == 0 {
            self.composer_cursor = 0;
            return;
        }
        let prev = self.composer_text[..cur]
            .grapheme_indices(true)
            .next_back()
            .map(|(idx, _)| idx)
            .unwrap_or(0);
        self.move_composer_cursor_to(prev, false);
    }

    pub fn move_cursor_left_selecting(&mut self) {
        let cur = self.clamped_cursor();
        let prev = if cur == 0 {
            0
        } else {
            self.composer_text[..cur]
                .grapheme_indices(true)
                .next_back()
                .map(|(idx, _)| idx)
                .unwrap_or(0)
        };
        self.move_composer_cursor_to(prev, true);
    }

    pub fn move_cursor_right(&mut self) {
        if let Some((_, e)) = self.composer_selection_range() {
            self.composer_cursor = e;
            self.composer_selection = None;
            self.composer_follow_cursor = true;
            return;
        }
        let cur = self.clamped_cursor();
        if cur >= self.composer_text.len() {
            self.composer_cursor = cur;
            return;
        }
        let next = self.composer_text[cur..]
            .graphemes(true)
            .next()
            .map(|first| cur + first.len())
            .unwrap_or(cur);
        self.move_composer_cursor_to(next, false);
    }

    pub fn move_cursor_right_selecting(&mut self) {
        let cur = self.clamped_cursor();
        let next = if cur >= self.composer_text.len() {
            cur
        } else {
            self.composer_text[cur..]
                .graphemes(true)
                .next()
                .map(|first| cur + first.len())
                .unwrap_or(cur)
        };
        self.move_composer_cursor_to(next, true);
    }

    pub fn move_cursor_home(&mut self) {
        let cur = self.clamped_cursor();
        let before = &self.composer_text[..cur];
        let target = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
        self.move_composer_cursor_to(target, false);
    }

    pub fn move_cursor_home_selecting(&mut self) {
        let cur = self.clamped_cursor();
        let before = &self.composer_text[..cur];
        let target = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
        self.move_composer_cursor_to(target, true);
    }

    pub fn move_cursor_end(&mut self) {
        let cur = self.clamped_cursor();
        let after = &self.composer_text[cur..];
        let target = match after.find('\n') {
            Some(off) => cur + off,
            None => self.composer_text.len(),
        };
        self.move_composer_cursor_to(target, false);
    }

    pub fn move_cursor_end_selecting(&mut self) {
        let cur = self.clamped_cursor();
        let after = &self.composer_text[cur..];
        let target = match after.find('\n') {
            Some(off) => cur + off,
            None => self.composer_text.len(),
        };
        self.move_composer_cursor_to(target, true);
    }

    pub fn move_cursor_doc_start(&mut self, extend: bool) {
        self.move_composer_cursor_to(0, extend);
    }

    pub fn move_cursor_doc_end(&mut self, extend: bool) {
        self.move_composer_cursor_to(self.composer_text.len(), extend);
    }

    fn prev_word_boundary(&self, from: usize) -> usize {
        if from == 0 {
            return 0;
        }
        let before = &self.composer_text[..from];
        if let Some(block) = self
            .pasted_blocks
            .iter()
            .find(|b| before.ends_with(&b.token))
        {
            return from - block.token.len();
        }
        let mut iter = before.char_indices().rev().peekable();
        while iter.peek().is_some_and(|&(_, c)| c.is_whitespace()) {
            iter.next();
        }
        let Some((mut idx, first)) = iter.next() else {
            return 0;
        };
        let is_word = first.is_alphanumeric() || first == '_';
        for (i, c) in iter {
            if c.is_whitespace() || (c.is_alphanumeric() || c == '_') != is_word {
                break;
            }
            idx = i;
        }
        idx
    }

    fn next_word_boundary(&self, from: usize) -> usize {
        let len = self.composer_text.len();
        if from >= len {
            return len;
        }
        let after = &self.composer_text[from..];
        if let Some(block) = self
            .pasted_blocks
            .iter()
            .find(|b| after.starts_with(&b.token))
        {
            return from + block.token.len();
        }
        let mut iter = after.char_indices().peekable();
        while iter.peek().is_some_and(|&(_, c)| c.is_whitespace()) {
            iter.next();
        }
        let Some((_, first)) = iter.next() else {
            return len;
        };
        let is_word = first.is_alphanumeric() || first == '_';
        for (i, c) in iter {
            if c.is_whitespace() || (c.is_alphanumeric() || c == '_') != is_word {
                return from + i;
            }
        }
        len
    }

    pub fn move_cursor_word_left(&mut self, extend: bool) {
        let cur = self.clamped_cursor();
        let target = self.prev_word_boundary(cur);
        self.move_composer_cursor_to(target, extend);
    }

    pub fn move_cursor_word_right(&mut self, extend: bool) {
        let cur = self.clamped_cursor();
        let target = self.next_word_boundary(cur);
        self.move_composer_cursor_to(target, extend);
    }

    pub fn delete_word_backward(&mut self) {
        if self.delete_composer_selection() {
            return;
        }
        let cur = self.clamped_cursor();
        if cur == 0 {
            self.composer_cursor = 0;
            return;
        }
        let start = self.prev_word_boundary(cur);
        self.composer_text.drain(start..cur);
        self.composer_cursor = start;
        self.composer_follow_cursor = true;
        self.prune_orphan_pasted_blocks();
    }

    pub fn delete_word_forward(&mut self) {
        if self.delete_composer_selection() {
            return;
        }
        let cur = self.clamped_cursor();
        if cur >= self.composer_text.len() {
            self.composer_cursor = cur;
            return;
        }
        let end = self.next_word_boundary(cur);
        self.composer_text.drain(cur..end);
        self.composer_cursor = cur;
        self.composer_follow_cursor = true;
        self.prune_orphan_pasted_blocks();
    }

    pub fn kill_to_line_end(&mut self) {
        if self.delete_composer_selection() {
            return;
        }
        let cur = self.clamped_cursor();
        if cur >= self.composer_text.len() {
            self.composer_cursor = cur;
            return;
        }
        let after = &self.composer_text[cur..];
        let end = match after.find('\n') {
            Some(0) => cur + 1,
            Some(off) => cur + off,
            None => self.composer_text.len(),
        };
        self.composer_text.drain(cur..end);
        self.composer_cursor = cur;
        self.composer_follow_cursor = true;
        self.prune_orphan_pasted_blocks();
    }

    pub fn clear_composer(&mut self) -> String {
        self.composer_cursor = 0;
        self.composer_scroll = 0;
        self.composer_follow_cursor = true;
        self.composer_selection = None;
        self.history_idx = None;
        self.pasted_blocks.clear();
        self.slash_popup.clear();
        self.at_popup.clear();
        self.popup_selected = 0;
        std::mem::take(&mut self.composer_text)
    }

    pub fn current_slash_query(&self) -> Option<&str> {
        let trimmed = self.composer_text.trim_start();
        if trimmed.starts_with('/') && !trimmed.contains('\n') && !trimmed.contains(' ') {
            Some(&trimmed[1..])
        } else {
            None
        }
    }

    /// The commands that `//` offers: the harness runs them, and we have none of that name.
    pub fn harness_commands(&self) -> impl Iterator<Item = &SlashCommandInfo> {
        let ours = |name: &str| self.plugins.command(&format!("/{}", name.to_lowercase()));
        self.slash_commands
            .iter()
            .filter(move |c| c.offered && ours(c.name.trim_start_matches('/')).is_none())
    }

    /// What the `//command ` in the composer takes, until its arguments are typed.
    pub fn harness_command_hint(&self) -> Option<&str> {
        let typed = self.composer_text.trim_start().strip_prefix("//")?;
        let name = typed.strip_suffix(' ')?;
        let command = self.harness_commands().find(|c| c.name == name)?;
        command.hint.as_deref()
    }

    pub fn current_at_query(&self) -> Option<&str> {
        let before = &self.composer_text[..self.clamped_cursor()];
        let token = before.split(char::is_whitespace).next_back()?;
        token.strip_prefix('@')
    }

    /// The models of the session, and what its harness says about them.
    pub fn catalog(&self) -> ModelCatalog<'_> {
        ModelCatalog {
            driver: &self.driver,
            models: &self.models,
            active_model: &self.model,
            active_descriptors: &self.option_descriptors,
        }
    }

    /// The models of any harness. None until they are known.
    pub fn catalog_for<'a>(&'a self, driver: &'a str) -> Option<ModelCatalog<'a>> {
        if driver == self.driver && !self.models.is_empty() {
            return Some(self.catalog());
        }
        let models = self.harness_models.get(driver)?.as_ref().ok()?;
        Some(ModelCatalog {
            driver,
            models,
            active_model: "",
            active_descriptors: &[],
        })
    }

    pub fn effort_levels_for_model(&self, slug: Option<&str>) -> Vec<String> {
        self.catalog().effort_levels_for(slug)
    }

    pub fn default_effort_for_model(&self, slug: Option<&str>) -> Option<String> {
        self.catalog().default_effort_for(slug)
    }

    pub fn model_display_name(&self, slug: &str) -> String {
        self.catalog().model_display_name(slug)
    }

    pub fn short_role_model_name(&self, slug: &str) -> String {
        self.catalog().short_role_model_name(slug)
    }

    pub fn resolved_orchestrator_config(
        &self,
        cfg: &OrchestratorConfig,
    ) -> (String, Option<String>, String, Option<String>) {
        self.catalog().resolved_orchestrator_config(cfg)
    }

    /// The harness chosen in the picker, or that of the session.
    pub fn picker_driver(&self) -> &str {
        self.picker.driver.as_deref().unwrap_or(&self.driver)
    }

    /// Whether closing the picker moves the session to another harness.
    pub fn picker_switches(&self) -> bool {
        self.picker_driver() != self.driver
    }

    /// The models of the harness chosen in the picker. Empty until they are known.
    pub fn picker_catalog(&self) -> ModelCatalog<'_> {
        let driver = self.picker_driver();
        if driver == self.driver {
            return self.catalog();
        }
        self.catalog_for(driver).unwrap_or(ModelCatalog {
            driver,
            models: &[],
            active_model: "",
            active_descriptors: &[],
        })
    }

    /// The concrete model slug in use, resolving placeholders from saved defaults or catalog.
    /// Returns an empty string when no concrete model is known yet (never `"default"`).
    pub fn effective_model_slug(&self) -> String {
        if !is_placeholder_model(&self.model) {
            return self.model.clone();
        }
        if let Some(saved) = self
            .settings
            .default_model_for(&self.driver, self.acp_agent_id.as_deref())
            .filter(|d| !is_placeholder_model(&d.model))
        {
            return saved.model.clone();
        }
        self.catalog()
            .default_model()
            .or_else(|| {
                self.catalog_for(&self.driver)
                    .and_then(|c| c.default_model())
            })
            .map(|m| m.slug.clone())
            .unwrap_or_default()
    }

    /// The concrete display name of the model in use (never `"[Default]"` or `"default"`).
    /// Returns an empty string when no concrete model is known yet.
    pub fn effective_model_name(&self) -> String {
        if self.is_orchestrator() {
            let (planner, _, executor, _) = self.resolved_orchestrator_config(&self.orchestrator);
            return format!(
                "Orchestrator ({}/{})",
                self.short_role_model_name(&planner),
                self.short_role_model_name(&executor)
            );
        }
        if let Some(name) = self
            .model_name
            .as_deref()
            .filter(|n| !is_placeholder_model(n))
        {
            return name.to_string();
        }
        let slug = self.effective_model_slug();
        if slug.is_empty() {
            String::new()
        } else {
            self.model_display_name(&slug)
        }
    }

    /// The model the session uses now, resolving placeholder values to the underlying model.
    pub fn session_model(&self) -> HarnessDefaultModel {
        let model = self.effective_model_slug();
        let saved = if is_placeholder_model(&self.model) && !model.is_empty() {
            self.settings
                .default_model_for(&self.driver, self.acp_agent_id.as_deref())
                .filter(|d| d.model.eq_ignore_ascii_case(&model))
        } else {
            None
        };
        HarnessDefaultModel {
            model,
            effort: self
                .effort
                .clone()
                .or_else(|| saved.and_then(|d| d.effort.clone())),
            speed: self
                .speed
                .clone()
                .or_else(|| saved.and_then(|d| d.speed.clone())),
            orchestrator: Some(self.orchestrator.clone()),
        }
    }

    /// The model the session has once the picker closes, resolving to the underlying concrete
    /// model from saved harness defaults or the catalog when no explicit model is set.
    pub fn picker_model(&self) -> HarnessDefaultModel {
        if let Some(chosen) = &self.picker.model {
            return chosen.clone();
        }
        if !self.picker_switches() {
            return self.session_model();
        }
        if let Some(saved) = self
            .settings
            .default_model_for(self.picker_driver(), None)
            .filter(|d| !is_placeholder_model(&d.model))
        {
            return saved.clone();
        }
        let default = self.picker_catalog().default_model();
        HarnessDefaultModel {
            model: default.map(|m| m.slug.clone()).unwrap_or_default(),
            ..Default::default()
        }
    }

    /// The executor as the picker shows it. One without a harness runs on that of the session.
    pub fn picker_executor(&self) -> TeamExecutor {
        let saved = || self.settings.team_executor.clone().unwrap_or_default();
        self.picker.executor.clone().unwrap_or_else(saved)
    }

    pub fn update_find_matches(&mut self) {
        const MAX_FIND_MATCHES: usize = 2000;
        self.find_matches.clear();
        self.find_idx = 0;
        let q = self.overlay_query.trim().to_lowercase();
        if q.is_empty() {
            return;
        }
        let mut matches: Vec<(usize, String)> = Vec::new();
        let push_all =
            |matches: &mut Vec<(usize, String)>, idx: usize, prefix: &str, text: &str| {
                if matches.len() >= MAX_FIND_MATCHES || text.is_empty() {
                    return;
                }
                let lower = text.to_lowercase();
                let mut offset = 0usize;
                while let Some(rel) = lower[offset..].find(&q) {
                    let byte_pos = offset + rel;
                    let char_pos = lower[..byte_pos].chars().count();
                    let start = char_pos.saturating_sub(20);
                    let snip: String = text.chars().skip(start).take(60).collect();
                    let entry = if prefix.is_empty() {
                        snip
                    } else {
                        format!("{prefix}{snip}")
                    };
                    matches.push((idx, entry));
                    if matches.len() >= MAX_FIND_MATCHES {
                        return;
                    }
                    offset = byte_pos + q.len();
                }
            };
        for (idx, turn) in self.turns.iter().enumerate() {
            if matches.len() >= MAX_FIND_MATCHES {
                break;
            }
            push_all(&mut matches, idx, "", &turn.user_prompt);
            push_all(&mut matches, idx, "Team: ", &turn.team_reports);
            if !turn.work_timeline.is_empty() {
                let mut seen_tools: HashSet<&str> = HashSet::new();
                let mut seen_items: HashSet<&str> = HashSet::new();
                for entry in &turn.work_timeline {
                    match entry {
                        WorkTimelineEntry::Steer { text, .. } => {
                            push_all(&mut matches, idx, "Steer: ", text)
                        }
                        WorkTimelineEntry::Thought { text, .. } => {
                            push_all(&mut matches, idx, "Thought: ", text)
                        }
                        WorkTimelineEntry::Tool { tool_id, .. } => {
                            seen_tools.insert(tool_id.as_str());
                            if let Some(tool) = turn.tools.iter().find(|t| t.id == *tool_id) {
                                push_all(&mut matches, idx, "", &tool.label);
                                if !tool.live_output.is_empty() {
                                    push_all(&mut matches, idx, "", &tool.live_output);
                                } else if let Some(ref diff) = tool.expanded_diff {
                                    push_all(&mut matches, idx, "", diff);
                                } else if let Some(ref out) = tool.expanded_output {
                                    push_all(&mut matches, idx, "", out);
                                } else if let Some(ref prev) = tool.detail_preview {
                                    push_all(&mut matches, idx, "", prev);
                                }
                            }
                        }
                        WorkTimelineEntry::Assistant { item_id, .. } => {
                            seen_items.insert(item_id.as_str());
                            if let Some((_, text)) =
                                turn.assistant_items.iter().find(|(id, _)| id == item_id)
                            {
                                push_all(&mut matches, idx, "", text);
                            }
                        }
                    }
                    if matches.len() >= MAX_FIND_MATCHES {
                        break;
                    }
                }
                for tool in &turn.tools {
                    if !seen_tools.contains(tool.id.as_str()) {
                        push_all(&mut matches, idx, "", &tool.label);
                        if !tool.live_output.is_empty() {
                            push_all(&mut matches, idx, "", &tool.live_output);
                        } else if let Some(ref diff) = tool.expanded_diff {
                            push_all(&mut matches, idx, "", diff);
                        } else if let Some(ref out) = tool.expanded_output {
                            push_all(&mut matches, idx, "", out);
                        } else if let Some(ref prev) = tool.detail_preview {
                            push_all(&mut matches, idx, "", prev);
                        }
                    }
                }
                for (id, text) in &turn.assistant_items {
                    if !seen_items.contains(id.as_str()) {
                        push_all(&mut matches, idx, "", text);
                    }
                }
            } else {
                for (steer_text, _) in turn.steer_messages() {
                    push_all(&mut matches, idx, "Steer: ", steer_text);
                }
                push_all(&mut matches, idx, "Thought: ", &turn.reasoning);
                for tool in &turn.tools {
                    push_all(&mut matches, idx, "", &tool.label);
                    if !tool.live_output.is_empty() {
                        push_all(&mut matches, idx, "", &tool.live_output);
                    } else if let Some(ref diff) = tool.expanded_diff {
                        push_all(&mut matches, idx, "", diff);
                    } else if let Some(ref out) = tool.expanded_output {
                        push_all(&mut matches, idx, "", out);
                    } else if let Some(ref prev) = tool.detail_preview {
                        push_all(&mut matches, idx, "", prev);
                    }
                }
                for (_, text) in &turn.assistant_items {
                    push_all(&mut matches, idx, "", text);
                }
            }
        }
        self.find_matches = matches;
    }

    /// How far the timeline can be scrolled up.
    pub fn max_timeline_scroll(&self) -> usize {
        self.timeline_total_lines
            .saturating_sub(self.timeline_viewport_height as usize)
    }

    pub fn current_timeline_scroll_y(&self) -> usize {
        let max_scroll = self.max_timeline_scroll();
        if self.follow_tail {
            max_scroll
        } else {
            max_scroll.saturating_sub(self.scroll_offset)
        }
    }

    /// Forgets how far a document was scrolled past its end, or the way back would seem stuck.
    /// Drawing it tells where that is.
    pub fn end_doc_scroll(&mut self) {
        if self.overlay == Overlay::DocDiff {
            self.doc_scroll = self.doc_scroll.min(self.card_max_scroll.get());
        }
    }

    pub fn jump_to_turn_at_line(&mut self, turn_idx: usize, prompt_line: Option<usize>) {
        if turn_idx >= self.turns.len() {
            return;
        }
        self.focused_turn = Some(turn_idx);
        let max_scroll = self.max_timeline_scroll();
        if let Some(line) = prompt_line {
            self.scroll_offset = max_scroll.saturating_sub(line);
            // The turn itself, as it may be drawn with more lines than there were.
            self.timeline_top = Some(TimelineAnchor {
                turn_id: self.turns[turn_idx].id.clone(),
                scroll_offset: self.scroll_offset,
                ..Default::default()
            });
        } else {
            let remaining_ratio = if self.turns.len() <= 1 {
                0.0
            } else {
                1.0 - (turn_idx as f32 / (self.turns.len() - 1) as f32)
            };
            self.scroll_offset = ((max_scroll as f32) * remaining_ratio).round() as usize;
        }
        self.follow_tail = turn_idx + 1 == self.turns.len() && self.scroll_offset == 0;
    }

    /// Navigate to the previous user prompt relative to the current timeline viewport,
    /// placing it at the top of the viewport whenever possible.
    pub fn jump_to_prev_prompt(&mut self, prompt_indices: &[usize]) {
        if self.turns.is_empty() {
            return;
        }
        if prompt_indices.len() == self.turns.len() {
            let max_scroll = self.max_timeline_scroll();
            let scroll_y = self.current_timeline_scroll_y();
            if let Some(target) = prompt_indices.iter().rposition(|&ln| ln < scroll_y) {
                self.jump_to_turn_at_line(target, Some(prompt_indices[target]));
            } else if max_scroll == 0 {
                // Entire timeline fits in the viewport: step focus backward across visible prompts.
                let cur = self
                    .focused_turn
                    .unwrap_or(self.turns.len().saturating_sub(1));
                let target = cur.saturating_sub(1);
                self.focused_turn = Some(target);
                self.follow_tail = target + 1 == self.turns.len() && self.scroll_offset == 0;
            } else {
                // Already at or above the first prompt; keep current scroll rather than scrolling down.
                self.focused_turn = Some(0);
            }
            return;
        }
        let cur = self
            .focused_turn
            .unwrap_or(self.turns.len().saturating_sub(1));
        let target = cur.saturating_sub(1);
        let ln = prompt_indices.get(target).copied();
        self.jump_to_turn_at_line(target, ln);
    }

    /// Navigate to the next user prompt relative to the current timeline viewport,
    /// placing it at the top of the viewport whenever possible (clamped to `max_scroll`).
    pub fn jump_to_next_prompt(&mut self, prompt_indices: &[usize]) {
        if self.turns.is_empty() {
            return;
        }
        if prompt_indices.len() == self.turns.len() {
            let max_scroll = self.max_timeline_scroll();
            let scroll_y = self.current_timeline_scroll_y();
            if scroll_y >= max_scroll {
                // Already at the bottom: step focus forward across prompts visible at/below scroll_y.
                if let Some(cur) = self.focused_turn {
                    if cur + 1 < self.turns.len() && prompt_indices[cur] >= scroll_y {
                        let target = cur + 1;
                        self.jump_to_turn_at_line(target, Some(prompt_indices[target]));
                        return;
                    }
                }
                if let Some(target) = prompt_indices.iter().position(|&ln| ln > scroll_y) {
                    if self.focused_turn.is_none_or(|cur| cur < target) {
                        self.jump_to_turn_at_line(target, Some(prompt_indices[target]));
                    }
                }
                return;
            }
            if let Some(target) = prompt_indices.iter().position(|&ln| ln > scroll_y) {
                self.jump_to_turn_at_line(target, Some(prompt_indices[target]));
            }
            return;
        }
        let cur = self.focused_turn.unwrap_or(0);
        let target = (cur + 1).min(self.turns.len() - 1);
        let ln = prompt_indices.get(target).copied();
        self.jump_to_turn_at_line(target, ln);
    }
}

pub fn read_git_info(cwd: &str) -> (Option<String>, Option<String>) {
    let branch_name = std::process::Command::new("git")
        .args(["-C", cwd, "symbolic-ref", "--short", "HEAD"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::process::Command::new("git")
                .args(["-C", cwd, "rev-parse", "--short", "HEAD"])
                .stderr(std::process::Stdio::null())
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
        });

    let worktree = std::process::Command::new("git")
        .args([
            "-C",
            cwd,
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
            "--show-toplevel",
        ])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            let text = String::from_utf8_lossy(&o.stdout);
            let lines: Vec<&str> = text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .collect();
            if lines.len() >= 3 && lines[0] != lines[1] {
                std::path::Path::new(lines[2])
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(String::from)
            } else {
                None
            }
        });

    (branch_name, worktree)
}

pub fn osc_app_for_driver(driver: &str) -> String {
    match driver {
        "claudeAgent" => "claude".into(),
        "acpRegistry" => "acp".into(),
        other => other.into(),
    }
}

#[cfg(test)]
mod tests;
