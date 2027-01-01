use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Clone, Debug)]
pub enum QueueAction {
    List,
    Edit { id: String, text: String },
    Move { id: String, before: Option<String> },
    Delete { id: String },
}

#[derive(Clone, Debug)]
pub struct QueueRequest {
    pub request_id: String,
    pub agent_id: String,
    pub action: QueueAction,
}

impl QueueRequest {
    pub(crate) fn encode(&self) -> String {
        let mut message = match &self.action {
            QueueAction::List => json!({"type": "queue.list.request"}),
            QueueAction::Edit { id, text } => json!({
                "type": "queue.edit.request", "messageId": id, "text": text,
            }),
            QueueAction::Move { id, before } => json!({
                "type": "queue.edit.request", "messageId": id, "beforeId": before,
            }),
            QueueAction::Delete { id } => json!({
                "type": "queue.delete.request", "messageId": id,
            }),
        };
        message["agentId"] = json!(self.agent_id);
        message["requestId"] = json!(self.request_id);
        crate::protocol::wrap_session(message)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueueItemState {
    Queued,
    Dispatching,
}

#[derive(Clone, Debug, Deserialize)]
pub struct QueueItem {
    pub id: String,
    pub text: String,
    pub held: bool,
    pub editable: bool,
    pub state: QueueItemState,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueReply {
    pub request_id: String,
    pub agent_id: Option<String>,
    pub error: Option<String>,
    pub items: Option<Vec<QueueItem>>,
}

impl QueueReply {
    pub(crate) fn decode(kind: &str, payload: &Value) -> Option<Self> {
        let queue_reply = matches!(
            kind,
            "queue.list.response" | "queue.edit.response" | "queue.delete.response"
        );
        let queue_error = kind == "rpc_error"
            && payload.get("requestId").and_then(Value::as_str)
                .is_some_and(|id| id.starts_with("steer_queue-"));
        (queue_reply || queue_error).then(|| Self::deserialize(payload).ok()).flatten()
    }
}
