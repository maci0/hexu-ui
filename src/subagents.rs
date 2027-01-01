//! Which agents were started by other agents. The server keeps such subagents with the agent that
//! started them, so the lists leave them out unless the settings ask for them.

use crate::protocol::{AgentSnapshot, AgentStatus, ProviderSubagentDescriptor, ToolCallDetail};
use crate::state::AgentEntry;
use std::collections::HashMap;

pub const PARENT_LABEL: &str = "paseo.parent-agent-id";

pub fn parent_id(agent: &AgentSnapshot) -> Option<&str> {
    let id = agent.labels.as_ref()?.get(PARENT_LABEL)?.trim();
    (!id.is_empty()).then_some(id)
}

#[derive(Clone, Debug, Default)]
struct Links {
    children: std::ops::Range<usize>,
    owner: Option<usize>,
    below: Option<AgentStatus>,
    orphan: bool,
}

/// How the agents known to the app are related.
#[derive(Clone, Debug, Default)]
pub struct Subagents {
    index: HashMap<String, usize>,
    links: Vec<Links>,
    /// The agents each agent started, oldest first, in adjacent slices.
    children: Vec<String>,
    /// One name per owner, shared by every descendant.
    roots: Vec<String>,
    has_orphans: bool,
    has_activity: bool,
    #[cfg(test)]
    edges_visited: usize,
}

impl Subagents {
    pub fn new(agents: &HashMap<String, AgentEntry>) -> Self {
        let mut indexed = Self::default();
        let nodes: Vec<_> = agents.iter().filter_map(|(id, entry)| {
            Some((id, &entry.snapshot, parent_id(&entry.snapshot)?))
        }).collect();
        if nodes.is_empty() {
            return indexed;
        }
        indexed.index = nodes.iter().enumerate().map(|(i, (id, ..))| ((*id).clone(), i)).collect();
        // Reuse the edge buffer for the walk once the child ranges are filled.
        let mut edges = Vec::with_capacity(nodes.len());
        let mut roots = Vec::new();
        for (i, &(id, _, parent)) in nodes.iter().enumerate() {
            let p = if let Some(&p) = indexed.index.get(parent) {
                p
            } else if agents.contains_key(parent) {
                let p = indexed.index.len();
                indexed.index.insert(parent.to_owned(), p);
                roots.push((p, parent));
                p
            } else {
                roots.push((i, id));
                continue;
            };
            edges.push((p, i));
        }

        // Size the links once, after discovering all roots. Counted slots give each parent one range.
        indexed.links = vec![Links::default(); indexed.index.len()];
        for &(parent, _) in &edges {
            indexed.links[parent].children.end += 1;
        }
        let mut offset = 0;
        for link in &mut indexed.links {
            offset += link.children.end;
            link.children = offset..offset;
        }
        let mut order = vec![0; edges.len()];
        for (p, i) in edges.drain(..) {
            let start = &mut indexed.links[p].children.start;
            *start -= 1;
            order[*start] = i;
        }
        for link in &indexed.links {
            order[link.children.clone()].sort_unstable_by(|&a, &b| {
                let key = |i: usize| (nodes[i].1.created_at.as_deref(), nodes[i].0);
                key(a).cmp(&key(b))
            });
        }
        indexed.children = order.iter().map(|&i| nodes[i].0.clone()).collect();

        // Each agent has at most one parent. Starting only at roots (including orphans)
        // leaves cycles and their descendants ownerless, while preserving their child lists.
        for (root, name) in roots {
            // Only an orphan is both a root and a node with a parent label.
            if root < nodes.len() {
                indexed.links[root].orphan = true;
                indexed.has_orphans = true;
            }
            let children = &order[indexed.links[root].children.clone()];
            if children.is_empty() {
                continue;
            }
            let owner = indexed.roots.len();
            indexed.roots.push(name.to_owned());
            edges.extend(children.iter().map(|&child| (root, child)));
            let mut i = 0;
            while i < edges.len() {
                let (_, child) = edges[i];
                let link = &mut indexed.links[child];
                link.owner = Some(owner);
                edges.extend(order[link.children.clone()].iter().map(|&next| (child, next)));
                i += 1;
            }
            // Children contribute before their parents, even through an idle or failed agent.
            for (parent, child) in edges.drain(..).rev() {
                #[cfg(test)]
                { indexed.edges_visited += 1; }
                let own = nodes[child].1.agent_status();
                let status = indexed.links[child].below.map_or(own, |below| own.min(below));
                if matches!(status, AgentStatus::NeedsInput | AgentStatus::Running) {
                    indexed.has_activity = true;
                    let below = indexed.links[parent].below.get_or_insert(status);
                    *below = status.min(*below);
                }
            }
        }
        indexed
    }

    pub fn is_empty(&self) -> bool {
        self.roots.is_empty() && !self.has_orphans
    }

    fn get(&self, id: &str) -> Option<&Links> {
        self.index.get(id).map(|&i| &self.links[i])
    }

    /// The agents that `id` started, oldest first.
    pub fn of(&self, id: &str) -> &[String] {
        self.get(id).map_or(&[], |link| &self.children[link.children.clone()])
    }

    /// The agent a subagent is kept with. `None` for an agent that stands on its own.
    pub fn owner(&self, id: &str) -> Option<&str> {
        Some(&self.roots[self.get(id)?.owner?])
    }

    /// Owned descendants in depth-first order, oldest sibling first.
    pub(crate) fn descendants<'a>(&'a self, id: &str) -> impl Iterator<Item = &'a str> + use<'a> {
        let mut next = self.of(id);
        // Each child has one parent. A branch is either rooted throughout or entirely ownerless.
        if next.first().is_some_and(|child| self.owner(child).is_none()) {
            next = &[];
        }
        let mut pending = Vec::new();
        std::iter::from_fn(move || {
            let (child, siblings) = next.split_first()?;
            let children = self.of(child);
            next = if children.is_empty() {
                if siblings.is_empty() { pending.pop().unwrap_or_default() } else { siblings }
            } else {
                if !siblings.is_empty() {
                    pending.push(siblings);
                }
                children
            };
            Some(child.as_str())
        })
    }

    /// Whether `id` is a subagent that no agent here leads to.
    pub fn is_orphan(&self, id: &str) -> bool {
        self.has_orphans && self.get(id).is_some_and(|link| link.orphan)
    }

    /// `own`, the status of agent `id`, with what its subagents do.
    pub fn status(&self, id: &str, own: AgentStatus) -> AgentStatus {
        if !self.has_activity {
            return own;
        }
        match (own, self.get(id).and_then(|link| link.below)) {
            (_, Some(AgentStatus::NeedsInput)) => AgentStatus::NeedsInput,
            (AgentStatus::Unread | AgentStatus::Idle, Some(below)) => below,
            _ => own,
        }
    }
}

/// Orders provider subagents in deterministic parent-before-child tree order with nesting depth.
pub fn order_provider_subagents_tree<'a>(
    descs: &'a [ProviderSubagentDescriptor],
) -> Vec<(usize, &'a ProviderSubagentDescriptor)> {
    // Newest sibling first, so popping the stack restores input order. Removing the head
    // when visiting an ID also cuts cycles and duplicate descriptors.
    let end = descs.len();
    let mut heads: HashMap<&str, usize> = descs.iter().map(|d| (d.id.as_str(), end)).collect();
    let mut sibling = vec![end; end];
    let mut roots = Vec::new();
    for (index, desc) in descs.iter().enumerate() {
        let parent = desc
            .parent_subagent_id
            .as_deref()
            .map(str::trim)
            .filter(|pid| !pid.is_empty() && *pid != desc.id.as_str());
        if let Some(head) = parent.and_then(|pid| heads.get_mut(pid)) {
            sibling[index] = std::mem::replace(head, index);
        } else {
            roots.push(index);
        }
    }
    let mut ordered = Vec::with_capacity(heads.len());
    let mut pending = Vec::new();
    // After the roots, start any remaining cycles in input order.
    for root in roots.into_iter().chain(0..end) {
        if heads.is_empty() {
            break;
        }
        pending.push((root, 0));
        while let Some((index, depth)) = pending.pop() {
            let node = &descs[index];
            let Some(mut child) = heads.remove(node.id.as_str()) else { continue };
            ordered.push((depth, node));
            while child != end {
                pending.push((child, depth + 1));
                child = sibling[child];
            }
        }
    }
    ordered
}

/// Returns the first swarm title advertised by a coordinator's provider subagents, if any.
pub fn swarm_title_of(descs: &[ProviderSubagentDescriptor]) -> Option<&str> {
    descs.iter().find_map(ProviderSubagentDescriptor::swarm_title)
}

/// Combines an agent's status with active provider-internal subagents (e.g. background Claude,
/// Codex, Antigravity, OpenCode, Pi, OMP, or Muse subagents still working after the parent stops).
pub fn provider_status(own: AgentStatus, children: &[ProviderSubagentDescriptor]) -> AgentStatus {
    if !matches!(own, AgentStatus::Unread | AgentStatus::Idle) {
        return own;
    }
    if children
        .iter()
        .any(|desc| !desc.is_archived() && desc.agent_status() == AgentStatus::Running)
    {
        AgentStatus::Running
    } else {
        own
    }
}

/// What a provider-internal subagent tool call does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InternalSubagentAction {
    Spawn,
    Message,
    Wait,
    Manage,
    Stop,
    Define,
    Workflow,
    Swarm,
}

/// Classification of a provider-internal (non-hexu) subagent tool call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InternalSubagentCall {
    pub action: InternalSubagentAction,
    pub label: String,
}

/// The server's own orchestration tools manage separate hexu agents rather than provider-internal
/// subagents, so they must never be classified as internal subagent tool calls.
pub fn is_paseo_orchestration_tool(name: &str) -> bool {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("paseo.")
        || lower.starts_with("paseo_")
        || lower.starts_with("mcp__paseo__")
        || lower.starts_with("mcp_paseo_")
    {
        return true;
    }
    matches!(
        lower.as_str(),
        "create_agent"
            | "send_agent_prompt"
            | "get_agent_status"
            | "get_agent_activity"
            | "list_agents"
            | "kill_agent"
            | "cancel_agent"
            | "archive_agent"
            | "subscribe_agent"
            | "unsubscribe_agent"
            | "list_agent_subscriptions"
            | "update_agent"
            | "set_agent_mode"
            | "set_agent_progress"
    )
}

/// Normalizes a tool name from camelCase/kebab-case/spaces to lowercase `snake_case`.
fn normalize_tool_name(name: &str) -> String {
    let trimmed = name.trim();
    let mut out = String::with_capacity(trimmed.len() + 4);
    let mut prev_lower_or_digit = false;
    for ch in trimmed.chars() {
        if ch == '-' || ch == ' ' || ch == '/' {
            if !out.ends_with('_') {
                out.push('_');
            }
            prev_lower_or_digit = false;
            continue;
        }
        if ch.is_ascii_uppercase() {
            if prev_lower_or_digit && !out.ends_with('_') {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            prev_lower_or_digit = false;
        } else {
            out.push(ch.to_ascii_lowercase());
            prev_lower_or_digit = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        }
    }
    out
}

fn has_subagent_input_hint(detail: Option<&ToolCallDetail>) -> bool {
    let Some(detail) = detail else {
        return false;
    };
    if detail.kind == "sub_agent"
        || detail.sub_agent_type.as_deref().is_some_and(|s| !s.trim().is_empty())
        || detail.child_session_id.as_deref().is_some_and(|s| !s.trim().is_empty())
    {
        return true;
    }
    let Some(input) = detail.input.as_ref() else {
        return false;
    };
    let text = input.text.as_str();
    [
        "subagent_type:",
        "subAgentType:",
        "agent_type:",
        "agentType:",
        "TypeName:",
        "Role:",
        "prompt:",
        "Prompt:",
        "run_in_background:",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

fn action_from_label(label: &str) -> InternalSubagentAction {
    let lower = label.trim().to_ascii_lowercase();
    if lower.starts_with("wait") {
        InternalSubagentAction::Wait
    } else if lower.starts_with("message ") || lower.starts_with("send ") {
        InternalSubagentAction::Message
    } else if lower.starts_with("close ") || lower.starts_with("stop ") {
        InternalSubagentAction::Stop
    } else if lower == "workflow" || lower.starts_with("run workflow") {
        InternalSubagentAction::Workflow
    } else if lower == "swarm" || lower.starts_with("swarm ") {
        InternalSubagentAction::Swarm
    } else {
        InternalSubagentAction::Spawn
    }
}

/// Recognizes provider-internal (non-hexu) subagent tool calls across Claude Code, Codex,
/// Antigravity, OpenCode, Microagent, Pi, OMP, Muse, and generic ACP providers.
pub fn classify_internal_subagent_call(
    name: &str,
    detail: Option<&ToolCallDetail>,
) -> Option<InternalSubagentCall> {
    if is_paseo_orchestration_tool(name) {
        return None;
    }
    if let Some(d) = detail
        && d.kind == "sub_agent"
    {
        let label = d
            .sub_agent_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Task")
            .to_owned();
        let action = if label != "Task" {
            action_from_label(&label)
        } else {
            action_from_label(name)
        };
        return Some(InternalSubagentCall { action, label });
    }

    let trimmed = name.trim();
    // Skip third-party MCP server tools (`server.tool` or `mcp__server__tool`).
    if trimmed.contains("__") || trimmed.contains('.') {
        return None;
    }
    let norm = normalize_tool_name(trimmed);
    let call = match norm.as_str() {
        // Claude Code
        "task" if trimmed == "Task" || has_subagent_input_hint(detail) => {
            (InternalSubagentAction::Spawn, "Task")
        }
        "agent" if trimmed == "Agent" || has_subagent_input_hint(detail) => {
            (InternalSubagentAction::Spawn, "Sub-agent")
        }
        "send_message" => (InternalSubagentAction::Message, "Message sub-agent"),
        "team_create" => (InternalSubagentAction::Manage, "Create team"),
        "task_output" | "agent_output" | "subagent_read_result" => {
            (InternalSubagentAction::Wait, "Sub-agent output")
        }
        "task_stop" => (InternalSubagentAction::Stop, "Task stop"),
        // Codex
        "spawn_agent" | "collab_agent_tool_call" | "sub_agent" => {
            (InternalSubagentAction::Spawn, "Sub-agent")
        }
        "send_input" | "message_sub_agent" | "send_subagent_message" => {
            (InternalSubagentAction::Message, "Message sub-agent")
        }
        "wait_agent" | "wait_for_sub_agent" => {
            (InternalSubagentAction::Wait, "Wait for sub-agent")
        }
        "close_agent" | "close_sub_agent" => (InternalSubagentAction::Stop, "Close sub-agent"),
        "resume_agent" | "resume_sub_agent" => {
            (InternalSubagentAction::Spawn, "Resume sub-agent")
        }
        // Antigravity
        "invoke_subagent" => (InternalSubagentAction::Spawn, "Sub-agent"),
        "define_subagent" => (InternalSubagentAction::Define, "Define subagent"),
        "manage_subagents" => (InternalSubagentAction::Manage, "Manage subagents"),
        "run_workflow" | "workflow" => (InternalSubagentAction::Workflow, "Workflow"),
        "swarm" => (InternalSubagentAction::Swarm, "Swarm"),
        "post_message" | "board_post" => (InternalSubagentAction::Message, "Board post"),
        "read_board" => (InternalSubagentAction::Message, "Read board"),
        "swarm_wait" => (InternalSubagentAction::Wait, "Wait for swarm"),
        // Microagent, Pi, OMP, Muse, Gemini CLI, Goose, Hermes, Mistral Vibe, Cursor, Copilot, ACP
        "subagent"
        | "subagents"
        | "subagent_spawn"
        | "run_subagent"
        | "spawn_subagent"
        | "agent_spawn"
        | "delegate"
        | "delegate_task"
        | "delegate_to_agent" => (InternalSubagentAction::Spawn, "Sub-agent"),
        other if other.starts_with("subagent_") => (InternalSubagentAction::Manage, "Sub-agent"),
        _ => return None,
    };
    let explicit_label = detail
        .and_then(|d| d.sub_agent_type.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    Some(InternalSubagentCall {
        action: call.0,
        label: explicit_label.unwrap_or(call.1).to_owned(),
    })
}

/// Whether `label` is a generic subagent placeholder that should yield to a linked descriptor's
/// explicit title when one is available.
pub fn is_generic_subagent_label(label: &str) -> bool {
    matches!(
        label.trim(),
        "Sub-agent"
            | "Subagent"
            | "Task"
            | "Agent"
            | "Codex subagent"
            | "Invoke subagent"
            | "Spawn agent"
            | "Swarm"
    )
}

/// Extracts candidate subagent IDs referenced by `detail` (such as `child_session_id`, Antigravity
/// `Recipient`/`Conversation IDs`, Claude `to`/`agentId`/`task_id`, Codex `thread_id`/`id`, or
/// OpenCode `task_id: ses_...`), used to link follow-up tool calls to `ProviderSubagentDescriptor`s.
pub fn referenced_subagent_ids<'a>(name: &str, detail: Option<&'a ToolCallDetail>) -> Vec<&'a str> {
    let Some(detail) = detail else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    let mut push = |candidate: &'a str| {
        let candidate = candidate
            .trim()
            .trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | ')' | ']' | '}'));
        if !candidate.is_empty()
            && !candidate.chars().any(char::is_whitespace)
            && !ids.contains(&candidate)
        {
            ids.push(candidate);
        }
    };
    if let Some(child_id) = detail.child_session_id.as_deref() {
        push(child_id);
    }
    if classify_internal_subagent_call(name, Some(detail)).is_none() {
        return ids;
    }
    if let Some(label) = detail.label.as_deref() {
        for prefix in ["To ", "Output ", "Stop "] {
            if let Some(rest) = label.strip_prefix(prefix) {
                push(rest);
            }
        }
    }
    const KEYS: [&str; 16] = [
        "Recipient:",
        "Conversation IDs:",
        "conversationId:",
        "conversation_id:",
        "childSessionId:",
        "child_session_id:",
        "new_thread_id:",
        "newThreadId:",
        "thread_id:",
        "threadId:",
        "agentId:",
        "agent_id:",
        "task_id:",
        "taskId:",
        "session_id:",
        "to:",
    ];
    let texts = [
        detail.input.as_ref().map(|i| i.text.as_str()),
        detail.output.as_deref(),
        detail.result.as_deref(),
        detail.text.as_deref(),
    ];
    for text in texts.into_iter().flatten() {
        for line in text.lines() {
            let trimmed = line.trim();
            for key in KEYS {
                if let Some(rest) = trimmed.strip_prefix(key) {
                    if key == "Conversation IDs:" {
                        for part in rest.split(',') {
                            push(part);
                        }
                    } else {
                        push(rest);
                    }
                }
            }
            // Also scan inline JSON keys like `"conversationId": "uuid"` or `agentId: a123`.
            for needle in [
                "\"conversationId\":",
                "\"conversation_id\":",
                "\"new_thread_id\":",
                "\"thread_id\":",
                "\"agentId\":",
                "\"agent_id\":",
                "\"sessionId\":",
                "\"sessionID\":",
                "agentId:",
                "task_id:",
            ] {
                if let Some(pos) = trimmed.find(needle) {
                    let rest = trimmed[pos + needle.len()..].trim_start();
                    if let Some(token) = rest.split(|c: char| c.is_whitespace() || matches!(c, ',' | '}' | ']')).next() {
                        push(token);
                    }
                }
            }
        }
    }
    ids
}

/// Extracts candidate swarm worker roster names referenced by `swarm`, `post_message`, or
/// `read_board` tool calls (such as `Name: parser`, `@parser`, or `"name": "parser"`).
pub fn referenced_swarm_names<'a>(name: &str, detail: Option<&'a ToolCallDetail>) -> Vec<&'a str> {
    let Some(detail) = detail else {
        return Vec::new();
    };
    let norm = normalize_tool_name(name);
    if !matches!(norm.as_str(), "swarm" | "post_message" | "read_board" | "swarm_wait") {
        return Vec::new();
    }
    let mut names = Vec::new();
    let mut push = |candidate: &'a str| {
        let candidate = candidate
            .trim()
            .trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | ':' | '.' | ')' | ']' | '}'));
        if !candidate.is_empty()
            && !matches!(candidate, "all" | "coordinator")
            && !candidate.starts_with('#')
            && candidate
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            && !names.contains(&candidate)
        {
            names.push(candidate);
        }
    };
    let texts = [
        detail.input.as_ref().map(|i| i.text.as_str()),
        detail.output.as_deref(),
        detail.result.as_deref(),
        detail.text.as_deref(),
    ];
    for text in texts.into_iter().flatten() {
        for line in text.lines() {
            let trimmed = line.trim();
            for key in ["Name:", "Fork:"] {
                if let Some(rest) = trimmed.strip_prefix(key) {
                    push(rest);
                }
            }
            // Match `"name":"worker"` or `"name": "worker"` inside JSON tool output.
            let mut rest = trimmed;
            while let Some(pos) = rest.find("\"name\":") {
                rest = rest[pos + "\"name\":".len()..].trim_start();
                if let Some(token) =
                    rest.split(|c: char| c.is_whitespace() || matches!(c, ',' | '}' | ']')).next()
                {
                    push(token);
                }
            }
            // Match `@worker` mentions in board messages.
            for token in trimmed.split_whitespace() {
                if let Some(mention) = token.strip_prefix('@') {
                    push(mention);
                }
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agents(list: &[(&str, Option<&str>, &str, &str)]) -> HashMap<String, AgentEntry> {
        list.iter()
            .enumerate()
            .map(|(at, (id, parent, workspace, status))| {
                let snapshot = AgentSnapshot {
                    id: (*id).into(),
                    status: (*status).into(),
                    workspace_id: Some((*workspace).into()),
                    created_at: Some(format!("2026-01-01T00:00:{at:02}Z")),
                    labels: parent.map(|p| [(PARENT_LABEL.to_owned(), p.to_owned())].into()),
                    ..Default::default()
                };
                ((*id).to_owned(), AgentEntry::from_snapshot(snapshot, None))
            })
            .collect()
    }

    fn links(list: &[(&str, Option<&str>, &str, &str)]) -> Subagents {
        Subagents::new(&agents(list))
    }

    #[test]
    fn subagents_belong_to_the_top_of_their_chain() {
        let links = links(&[
            ("main", None, "w1", "idle"),
            ("child", Some("main"), "w1", "idle"),
            ("grandchild", Some("child"), "w1", "running"),
            ("sibling", Some("main"), "w1", "idle"),
        ]);
        assert_eq!(links.owner("main"), None);
        assert_eq!(links.owner("child"), Some("main"));
        assert_eq!(links.owner("grandchild"), Some("main"));
        assert_eq!(links.of("main"), ["child", "sibling"]);
        assert_eq!(links.of("child"), ["grandchild"]);
        assert!(links.descendants("main").eq(["child", "grandchild", "sibling"]));
        for id in ["main", "child"] {
            assert_eq!(links.status(id, AgentStatus::Idle), AgentStatus::Running);
        }
        assert_eq!(links.status("sibling", AgentStatus::Idle), AgentStatus::Idle);
        assert_eq!(links.status("main", AgentStatus::Failed), AgentStatus::Failed);
    }

    #[test]
    fn a_subagent_in_another_workspace_stays_with_its_agent() {
        let links = links(&[
            ("main", None, "w1", "idle"),
            ("elsewhere", Some("main"), "w2", "running"),
        ]);
        assert_eq!(links.owner("elsewhere"), Some("main"));
        assert_eq!(links.of("main"), ["elsewhere"]);
        assert_eq!(links.status("main", AgentStatus::Idle), AgentStatus::Running);
    }

    #[test]
    fn subagents_without_a_reachable_parent_have_no_owner() {
        let links = links(&[
            ("orphan", Some("archived"), "w1", "idle"),
            ("loop-a", Some("loop-b"), "w1", "idle"),
            ("loop-b", Some("loop-a"), "w1", "idle"),
        ]);
        for id in ["orphan", "loop-a", "loop-b"] {
            assert_eq!(links.owner(id), None, "{id}");
            assert_eq!(links.is_orphan(id), id == "orphan", "{id}");
        }
    }

    #[test]
    fn disjoint_trees_sort_siblings_by_creation_then_id_and_keep_activity_local() {
        let mut tree = agents(&[
            ("a", None, "w", "idle"),
            ("z", Some("a"), "w", "running"),
            ("b", Some("a"), "w", "idle"),
            ("c", Some("a"), "w", "idle"),
            ("root", None, "w", "idle"),
            ("child", Some("root"), "w", "idle"),
        ]);
        tree.get_mut("c").unwrap().snapshot.created_at = None;
        tree.get_mut("b").unwrap().snapshot.created_at = tree["z"].snapshot.created_at.clone();
        let links = Subagents::new(&tree);
        assert_eq!(links.links.capacity(), links.index.len());
        assert_eq!(links.of("a"), ["c", "b", "z"]);
        assert_eq!(links.owner("b"), Some("a"));
        assert_eq!(links.owner("child"), Some("root"));
        assert_eq!(links.status("a", AgentStatus::Idle), AgentStatus::Running);
        assert_eq!(links.status("root", AgentStatus::Idle), AgentStatus::Idle);
    }

    #[test]
    fn only_rooted_edges_propagate_activity_once() {
        let mut tree = agents(&[
            ("root", Some("gone"), "w", "idle"),
            ("failed", Some("root"), "w", "error"),
            ("loop", Some("loop"), "w", "idle"),
            ("tail", Some("loop"), "w", "running"),
        ]);
        let mut parent = "failed".to_owned();
        for n in 0..2048 {
            let id = format!("child-{n}");
            tree.extend(agents(&[(&id, Some(&parent), "w", "running")]));
            parent = id;
        }
        let links = Subagents::new(&tree);
        assert_eq!(links.edges_visited, 2049);
        assert_eq!(links.of("failed"), ["child-0"]);
        assert_eq!(links.children.len(), 2051);
        assert_eq!(links.children.capacity(), links.children.len());
        assert_eq!(links.roots, ["root"]);
        assert!(std::ptr::eq(links.owner("failed").unwrap(), links.owner(&parent).unwrap()));
        assert!(links.is_orphan("root"));
        assert!(!links.is_orphan("failed"));
        assert_eq!(links.owner(&parent), Some("root"));
        assert_eq!(links.status("root", AgentStatus::Idle), AgentStatus::Running);
        assert_eq!(links.status("failed", AgentStatus::Failed), AgentStatus::Failed);
        assert_eq!(links.owner("tail"), None);
        assert_eq!(links.status("loop", AgentStatus::Idle), AgentStatus::Idle);
        assert_eq!(links.of("loop"), ["loop", "tail"]);
        assert_eq!(links.descendants("root").count(), 2049);
        assert_eq!(links.descendants("loop").next(), None);
    }

    #[test]
    fn classifies_internal_subagent_calls_across_all_providers_and_excludes_paseo() {
        let sub_input = |val: serde_json::Value| ToolCallDetail {
            kind: "unknown".into(),
            input: Some(val.into()),
            ..Default::default()
        };

        // Claude Code
        assert_eq!(
            classify_internal_subagent_call("Task", None).map(|c| (c.action, c.label)),
            Some((InternalSubagentAction::Spawn, "Task".into()))
        );
        assert_eq!(
            classify_internal_subagent_call("Agent", None).map(|c| (c.action, c.label)),
            Some((InternalSubagentAction::Spawn, "Sub-agent".into()))
        );
        assert_eq!(
            classify_internal_subagent_call("SendMessage", None).map(|c| c.action),
            Some(InternalSubagentAction::Message)
        );
        assert_eq!(
            classify_internal_subagent_call("TeamCreate", None).map(|c| c.action),
            Some(InternalSubagentAction::Manage)
        );
        assert_eq!(
            classify_internal_subagent_call("AgentOutput", None).map(|c| c.action),
            Some(InternalSubagentAction::Wait)
        );
        assert_eq!(
            classify_internal_subagent_call("TaskStop", None).map(|c| c.action),
            Some(InternalSubagentAction::Stop)
        );

        // Codex (both snake_case and camelCase)
        for name in ["spawn_agent", "spawnAgent", "collab_agent_tool_call", "collabAgentToolCall"] {
            assert_eq!(
                classify_internal_subagent_call(name, None).map(|c| c.action),
                Some(InternalSubagentAction::Spawn),
                "{name}"
            );
        }
        for name in ["send_input", "sendInput"] {
            assert_eq!(
                classify_internal_subagent_call(name, None).map(|c| c.action),
                Some(InternalSubagentAction::Message),
                "{name}"
            );
        }
        for name in ["wait_agent", "waitAgent", "Wait for sub-agent"] {
            assert_eq!(
                classify_internal_subagent_call(name, None).map(|c| c.action),
                Some(InternalSubagentAction::Wait),
                "{name}"
            );
        }
        for name in ["close_agent", "closeAgent", "Close sub-agent"] {
            assert_eq!(
                classify_internal_subagent_call(name, None).map(|c| c.action),
                Some(InternalSubagentAction::Stop),
                "{name}"
            );
        }
        for name in ["resume_agent", "resumeAgent"] {
            assert_eq!(
                classify_internal_subagent_call(name, None).map(|c| c.action),
                Some(InternalSubagentAction::Spawn),
                "{name}"
            );
        }

        // Antigravity
        assert_eq!(
            classify_internal_subagent_call("invoke_subagent", None).map(|c| c.action),
            Some(InternalSubagentAction::Spawn)
        );
        assert_eq!(
            classify_internal_subagent_call("define_subagent", None).map(|c| c.action),
            Some(InternalSubagentAction::Define)
        );
        assert_eq!(
            classify_internal_subagent_call("send_message", None).map(|c| c.action),
            Some(InternalSubagentAction::Message)
        );
        assert_eq!(
            classify_internal_subagent_call("manage_subagents", None).map(|c| c.action),
            Some(InternalSubagentAction::Manage)
        );
        assert_eq!(
            classify_internal_subagent_call("run_workflow", None).map(|c| c.action),
            Some(InternalSubagentAction::Workflow)
        );
        assert_eq!(
            classify_internal_subagent_call("swarm", None).map(|c| c.action),
            Some(InternalSubagentAction::Swarm)
        );

        // OpenCode `task` requires subagent input hint so plain todo tools stay separate
        let oc_sub = sub_input(serde_json::json!({ "subagent_type": "explore", "prompt": "Audit" }));
        assert_eq!(
            classify_internal_subagent_call("task", Some(&oc_sub)).map(|c| c.action),
            Some(InternalSubagentAction::Spawn)
        );
        let plain_todo = sub_input(serde_json::json!({ "title": "Buy milk" }));
        assert_eq!(classify_internal_subagent_call("task", Some(&plain_todo)), None);

        // Microagent, Muse, Pi, OMP, Gemini CLI, Goose, Hermes, Mistral Vibe, Cursor, Copilot, ACP
        for name in [
            "subagent",
            "sub_agent",
            "subagents",
            "subagent_spawn",
            "run_subagent",
            "spawn_subagent",
            "delegate",
            "delegate_task",
            "delegate_to_agent",
        ] {
            assert_eq!(
                classify_internal_subagent_call(name, None).map(|c| c.action),
                Some(InternalSubagentAction::Spawn),
                "{name}"
            );
        }
        assert_eq!(
            classify_internal_subagent_call("subagent_read_result", None).map(|c| c.action),
            Some(InternalSubagentAction::Wait)
        );

        // hexu orchestration tools MUST NEVER be classified as provider-internal subagents
        for paseo_tool in [
            "create_agent",
            "paseo.create_agent",
            "mcp__paseo__create_agent",
            "paseo.send_agent_prompt",
            "send_agent_prompt",
            "paseo.get_agent_status",
            "paseo.kill_agent",
            "paseo.archive_agent",
        ] {
            let detail = ToolCallDetail {
                kind: "sub_agent".into(),
                sub_agent_type: Some("Sub-agent".into()),
                ..Default::default()
            };
            assert!(is_paseo_orchestration_tool(paseo_tool), "{paseo_tool}");
            assert_eq!(
                classify_internal_subagent_call(paseo_tool, Some(&detail)),
                None,
                "{paseo_tool}"
            );
        }
    }

    #[test]
    fn referenced_subagent_ids_extracts_ids_from_followup_calls() {
        let agy_send = ToolCallDetail {
            kind: "plain_text".into(),
            label: Some("To conv-123".into()),
            text: Some("Check error handling".into()),
            ..Default::default()
        };
        assert_eq!(referenced_subagent_ids("send_message", Some(&agy_send)), ["conv-123"]);

        let agy_manage = ToolCallDetail {
            kind: "plain_text".into(),
            text: Some("Action: kill\nConversation IDs: conv-1, conv-2".into()),
            ..Default::default()
        };
        assert_eq!(
            referenced_subagent_ids("manage_subagents", Some(&agy_manage)),
            ["conv-1", "conv-2"]
        );

        let codex_send = ToolCallDetail {
            kind: "unknown".into(),
            input: Some(serde_json::json!({ "thread_id": "thr-77", "message": "Ping" }).into()),
            ..Default::default()
        };
        assert_eq!(referenced_subagent_ids("send_input", Some(&codex_send)), ["thr-77"]);

        let claude_out = ToolCallDetail {
            kind: "plain_text".into(),
            label: Some("Output agent-55".into()),
            ..Default::default()
        };
        assert_eq!(referenced_subagent_ids("AgentOutput", Some(&claude_out)), ["agent-55"]);
    }

    #[test]
    fn provider_status_propagates_running_from_active_internal_subagents() {
        let mk = |status: &str, archived: bool| ProviderSubagentDescriptor {
            id: "sub-1".into(),
            status: status.into(),
            archived_at: archived.then(|| "2026-12-29T00:00:00Z".into()),
            ..Default::default()
        };
        assert_eq!(provider_status(AgentStatus::Idle, &[mk("running", false)]), AgentStatus::Running);
        assert_eq!(provider_status(AgentStatus::Unread, &[mk("running", false)]), AgentStatus::Running);
        assert_eq!(provider_status(AgentStatus::Idle, &[mk("completed", false)]), AgentStatus::Idle);
        assert_eq!(provider_status(AgentStatus::Idle, &[mk("running", true)]), AgentStatus::Idle);
        assert_eq!(provider_status(AgentStatus::Failed, &[mk("running", false)]), AgentStatus::Failed);
        assert_eq!(
            provider_status(AgentStatus::NeedsInput, &[mk("running", false)]),
            AgentStatus::NeedsInput
        );
    }

    #[test]
    fn provider_order_keeps_the_first_visit_of_duplicates_and_cycle_remnants() {
        let node = |id: &str, parent: &str| ProviderSubagentDescriptor {
            id: id.into(),
            parent_subagent_id: Some(parent.into()),
            ..Default::default()
        };
        let nodes = [
            node("a", "b"), node("b", "a"), node("child", " root "), node("root", "missing"),
            node("next", "root"), node("child", "child"), node("leaf", "b"),
        ];
        let order = order_provider_subagents_tree(&nodes);
        assert!(std::ptr::eq(order[1].1, &nodes[2]));
        assert!(order.iter().map(|(depth, node)| (*depth, node.id.as_str())).eq([
            (0, "root"), (1, "child"), (1, "next"), (0, "a"), (1, "b"), (2, "leaf"),
        ]));
        let chain: Vec<_> = (1..=4096).map(|i| node(&i.to_string(), &(i - 1).to_string())).collect();
        let order = order_provider_subagents_tree(&chain);
        assert_eq!(order.len(), chain.len());
        assert!(order.iter().enumerate().all(|(i, (depth, node))| *depth == i && std::ptr::eq(*node, &chain[i])));
    }

    #[test]
    fn swarm_metadata_tree_ordering_and_name_extraction_work() {
        let lead = ProviderSubagentDescriptor {
            id: "w-lead".into(),
            parent_agent_id: "coord".into(),
            provider: "antigravity".into(),
            title: Some("lead".into()),
            subtitle: Some("Swarm: Parser rewrite · waiting · Model A (High)".into()),
            status: "completed".into(),
            ..Default::default()
        };
        let helper = ProviderSubagentDescriptor {
            id: "w-helper".into(),
            parent_agent_id: "coord".into(),
            parent_subagent_id: Some("w-lead".into()),
            provider: "antigravity".into(),
            title: Some("lead-helper".into()),
            subtitle: Some("Swarm: Parser rewrite · working · Model B (Low)".into()),
            status: "running".into(),
            ..Default::default()
        };
        let killed = ProviderSubagentDescriptor {
            id: "w-killed".into(),
            parent_agent_id: "coord".into(),
            provider: "antigravity".into(),
            title: Some("old-worker".into()),
            subtitle: Some("Swarm: Parser rewrite · killed · Model A (High)".into()),
            status: "canceled".into(),
            ..Default::default()
        };
        assert!(lead.is_swarm());
        assert_eq!(lead.swarm_title(), Some("Parser rewrite"));
        assert_eq!(lead.swarm_state(), Some("waiting"));
        assert_eq!(lead.swarm_model(), Some("Model A (High)"));
        assert_eq!(helper.state_label(), "working");
        assert_eq!(killed.state_label(), "killed");

        // Helper listed before parent still orders parent first with depth 0 and helper depth 1.
        let items = [helper.clone(), lead.clone(), killed.clone()];
        let ordered = order_provider_subagents_tree(&items);
        let summary: Vec<(usize, &str)> = ordered.iter().map(|(d, s)| (*d, s.id.as_str())).collect();
        assert_eq!(summary, [(0, "w-lead"), (1, "w-helper"), (0, "w-killed")]);
        assert_eq!(swarm_title_of(&[lead, helper, killed]), Some("Parser rewrite"));

        let post_detail = ToolCallDetail {
            kind: "plain_text".into(),
            text: Some("@lead @lead-helper please verify @all".into()),
            ..Default::default()
        };
        assert_eq!(
            referenced_swarm_names("post_message", Some(&post_detail)),
            ["lead", "lead-helper"]
        );
        let kill_detail = ToolCallDetail {
            kind: "plain_text".into(),
            text: Some("Action: kill\nName: old-worker".into()),
            ..Default::default()
        };
        assert_eq!(referenced_swarm_names("swarm", Some(&kill_detail)), ["old-worker"]);
    }
}
