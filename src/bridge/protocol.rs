use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize)]
pub struct RpcRequest {
    pub id: u64,
    pub method: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RpcResponse {
    pub id: u64,
    pub result: Option<Value>,
    pub error: Option<RpcError>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default)]
    pub data: Option<Value>,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

#[derive(Debug, Clone, Deserialize)]
pub struct BridgeEvent {
    pub event: String,
    #[serde(rename = "sessionId")]
    pub session_id: Option<String>,
    pub payload: Value,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum InboundFrame {
    Response(RpcResponse),
    Event(BridgeEvent),
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonInfo {
    pub pid: u32,
    pub uptime_ms: u64,
    pub socket_path: String,
    pub active_sessions: usize,
    pub warm_harnesses: usize,
    pub reaped_sessions: usize,
    #[serde(default)]
    pub cgroup_memory_bytes: Option<u64>,
    #[serde(default)]
    pub loaded_drivers: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OrchestratorConfig {
    #[serde(default)]
    pub planner_model: Option<String>,
    #[serde(default)]
    pub planner_effort: Option<String>,
    #[serde(default)]
    pub executor_model: Option<String>,
    #[serde(default)]
    pub executor_effort: Option<String>,
}

/// A tool that this process offers to the agent of a session, and answers itself.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientTool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub annotations: Value,
    #[serde(rename = "_meta")]
    pub meta: Value,
}

/// Parts of a session that stay the same when it is opened again.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionExtras {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub client_tools: Vec<ClientTool>,
    /// Put in front of the first prompt, and again whenever the harness has lost it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<String>,
    /// Variables for the harness process.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherit_skills: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherit_mcp: Option<bool>,
    /// `core` or `read` leave out what the harness has besides files, commands and the web.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toolset: Option<String>,
    /// No title is generated for the session.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub title_locked: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SessionCreateParams {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub driver: String,
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orchestrator: Option<OrchestratorConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interaction_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_thread_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acp_agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handoff_context: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enabled_mcp_servers: Vec<String>,
    #[serde(default)]
    pub deferred_mcp: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_compaction_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_compact_percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headless: Option<bool>,
    /// Whether someone can answer what the session asks. Otherwise it is offered no way to ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_present: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_enabled: Option<bool>,
    #[serde(flatten)]
    pub extras: SessionExtras,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelOptionChoice {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionDescriptor {
    pub id: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub current_value: Option<Value>,
    #[serde(default)]
    pub options: Vec<ModelOptionChoice>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub short_name: Option<String>,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub option_descriptors: Vec<OptionDescriptor>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlashCommandInfo {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    /// What the command takes, e.g. `<objective>`.
    #[serde(default)]
    pub hint: Option<String>,
    /// Whether `//` offers it. The bridge leaves out skills and what is of no use here.
    #[serde(default)]
    pub offered: bool,
    #[serde(default)]
    pub tier: u8,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub badge: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub session_id: String,
    pub driver: String,
    pub osc_app: String,
    pub display_name: String,
    pub cwd: String,
    pub model: String,
    #[serde(default)]
    pub model_name: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub speed: Option<String>,
    #[serde(default)]
    pub orchestrator: Option<OrchestratorConfig>,
    pub interaction_mode: String,
    pub runtime_mode: String,
    /// The runtime modes that the harness has here. Empty means all.
    #[serde(default)]
    pub runtime_modes: Vec<String>,
    #[serde(default)]
    pub bypass_all: bool,
    #[serde(default)]
    pub mode_next_turn: bool,
    #[serde(default)]
    pub native_thread_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub harness_state: String,
    #[serde(default)]
    pub models: Vec<ModelInfo>,
    #[serde(default)]
    pub option_descriptors: Vec<OptionDescriptor>,
    #[serde(default)]
    pub slash_commands: Vec<SlashCommandInfo>,
    #[serde(default)]
    pub capabilities: Value,
    #[serde(default)]
    pub ambiguous_models: Vec<ModelInfo>,
    #[serde(default)]
    pub quota_pill: Option<String>,
    #[serde(default)]
    pub usage_summary: Option<Value>,
    #[serde(default)]
    pub session_usage: Option<Value>,
    #[serde(default)]
    pub bg_compaction_state: Option<String>,
    #[serde(default)]
    pub compaction_mode: Option<String>,
    #[serde(default)]
    pub is_running: bool,
    #[serde(default)]
    pub pending_requests: Vec<Value>,
    #[serde(default)]
    pub pending_background_tasks: usize,
    #[serde(default)]
    pub background_tasks: Vec<crate::state::app::BackgroundTaskItem>,
    #[serde(default)]
    pub subagents: Vec<crate::state::app::SubagentState>,
    #[serde(default)]
    pub pending_recovery: Option<crate::state::app::PendingRecoveryState>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbound_frame_distinguishes_response_and_event() {
        let resp: InboundFrame =
            serde_json::from_str(r#"{"id":7,"result":{"pid":123}}"#).expect("response");
        assert!(matches!(resp, InboundFrame::Response(r) if r.id == 7 && r.error.is_none()));

        let ev: InboundFrame = serde_json::from_str(
            r#"{"event":"assistant.delta","sessionId":"s1","payload":{"text":"hi"}}"#,
        )
        .expect("event");
        assert!(
            matches!(ev, InboundFrame::Event(e) if e.event == "assistant.delta" && e.session_id.as_deref() == Some("s1"))
        );
    }

    #[test]
    fn rpc_request_omits_none_params() {
        let json = serde_json::to_string(&RpcRequest {
            id: 1,
            method: "daemon.info".into(),
            params: None,
        })
        .unwrap();
        assert_eq!(json, r#"{"id":1,"method":"daemon.info"}"#);
    }
}
