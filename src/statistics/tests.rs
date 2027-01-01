use super::prices::Prices;
use super::readers::{Conversations, Format, Source};
use super::report::{Favorite, Favorites, Filter, Metric, Part, Range, Report, Step};
use super::*;
use jiff::ZonedDateTime;
use jiff::civil::date;
use rusqlite::Connection;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;

struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!("hexu-ui-stats-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).expect("folder");
        Self(dir.canonicalize().expect("folder"))
    }

    fn write(&self, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        std::fs::write(&path, text).expect("file");
        path
    }

    fn homes(&self) -> agent_data::Homes {
        let homes = [
            ("claude", ".claude"),
            ("codex", ".codex"),
            ("opencode", "opencode"),
            ("antigravity", ".gemini/antigravity-cli"),
            ("microagent", ".microagent"),
            ("paseo", ".paseo"),
        ];
        homes.map(|(provider, folder)| (provider, self.0.join(folder))).into()
    }

    /// Counts what is new, and returns everything there is.
    fn count(&self) -> Data {
        self.count_with(&Known::default())
    }

    fn count_with(&self, known: &Known) -> Data {
        self.run(known, true).expect("data")
    }

    /// What the run sends to the page.
    fn run(&self, known: &Known, is_shown: bool) -> Option<Data> {
        let mut latest = None;
        let mut send = |news| match news {
            News::Data(data) => latest = Some(data),
            News::Failed(issue) => panic!("{issue}"),
        };
        let file = self.0.join("statistics.db");
        run(&file, &self.homes(), known, is_shown, &Shared::default(), &mut send).expect("run");
        latest
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn total(data: &Data) -> Amount {
    let mut total = Amount::default();
    data.rows.iter().for_each(|row| total += row.amount);
    total
}

/// The amounts of each context, by provider, model, effort and subagent.
fn by_context(data: &Data) -> Vec<(String, Amount)> {
    let mut sums: std::collections::BTreeMap<String, Amount> = std::collections::BTreeMap::new();
    for row in &data.rows {
        let c = &data.contexts[row.context as usize];
        let parts = [&*c.provider, &c.vendor, &c.model, &c.effort, &c.session, &c.subagent, &c.folder];
        *sums.entry(parts.join("|")).or_default() += row.amount;
    }
    sums.into_iter().collect()
}

fn claude_request(id: &str, session: &str, extra: &str) -> String {
    format!(
        r#"{{"parentUuid":null,"isSidechain":false,"message":{{"model":"claude-opus-5-5","id":"{id}","type":"message","role":"assistant","content":[{{"type":"text","text":"\"usage\":{{ no"}}],"usage":{{"input_tokens":3,"cache_creation_input_tokens":100,"cache_read_input_tokens":1000,"cache_creation":{{"ephemeral_5m_input_tokens":40,"ephemeral_1h_input_tokens":60}},"output_tokens":50,"output_tokens_details":{{"thinking_tokens":20}},"server_tool_use":{{"web_search_requests":2,"web_fetch_requests":1}},"service_tier":"standard","inference_geo":"global","speed":"standard"}}}},"type":"assistant","uuid":"u-{id}","timestamp":"2026-12-01T10:00:00.000Z","effort":"high","cwd":"/w/app","sessionId":"{session}"{extra}}}"#
    )
}

fn claude_edit(call: &str, result: &str) -> String {
    format!(
        r#"{{"type":"user","message":{{"role":"user","content":[{{"tool_use_id":"{call}","type":"tool_result","content":"ok"}}]}},"uuid":"e-{call}","timestamp":"2026-12-01T10:01:00.000Z","toolUseResult":{result},"cwd":"/w/app","sessionId":"s1"}}"#
    )
}

const CLAUDE: Amount = Amount {
    input: 3,
    cache_read: 1000,
    cache_write: 40,
    cache_write_hour: 60,
    output: 50,
    reasoning: 20,
    requests: 1,
    searches: 2,
    reported: 0,
    added: 0,
    removed: 0,
    edits: 0,
};

#[test]
fn a_claude_request_is_counted_once_however_many_lines_and_copies_it_has() {
    let temp = Temp::new();
    let error = claude_request("err", "s1", "").replace("claude-opus-5-5", "<synthetic>");
    let lines = [
        claude_request("m1", "s1", ""),
        claude_request("m1", "s1", r#","requestId":"r""#),
        error,
        "not json \"usage\":{".into(),
    ];
    temp.write(".claude/projects/-w-app/s1.jsonl", lines.join("\n") + "\n");
    // A fork starts with the lines of the session that it is from.
    let fork = [claude_request("m1", "s2", ""), claude_request("m2", "s2", "")];
    temp.write(".claude/projects/-w-app/s2.jsonl", fork.join("\n") + "\n");
    let own = claude_request("m3", "s1", "").replace("\"isSidechain\":false", "\"isSidechain\":true");
    let dir = ".claude/projects/-w-app/s1/subagents";
    temp.write(&format!("{dir}/agent-a1.jsonl"), own + "\n");
    temp.write(&format!("{dir}/agent-a1.meta.json"), r#"{"agentType":"Explore"}"#);
    let data = temp.count();
    let sum = total(&data);
    assert_eq!((sum.requests, sum.output, sum.cache_write_hour), (3, 150, 180));
    let contexts = by_context(&data);
    let subagent = contexts.iter().find(|(name, _)| name.contains("Explore")).expect("subagent");
    assert_eq!(subagent.0, "claude|anthropic|claude-opus-5-5|high|s1|Explore|/w/app");
    assert_eq!(subagent.1, CLAUDE);
}

#[test]
fn only_new_lines_are_read_and_a_line_that_is_being_written_waits() {
    let temp = Temp::new();
    let name = ".claude/projects/-w-app/s1.jsonl";
    let (first, second) = (claude_request("m1", "s1", ""), claude_request("m2", "s1", ""));
    let half = second.len() / 2;
    temp.write(name, format!("{first}\n{}", &second[..half]));
    assert_eq!(total(&temp.count()).requests, 1);
    let edit = claude_edit("t1", r#"{"filePath":"/a","structuredPatch":[{"lines":["+a"]}]}"#);
    temp.write(name, format!("{first}\n{second}\n{edit}\n"));
    let data = temp.count();
    assert_eq!((total(&data).requests, total(&data).added), (2, 1));
    // What the request before the edit said still holds, although that line is not read again.
    assert_eq!(by_context(&data).len(), 1);
    // A deleted transcript leaves its counts.
    std::fs::remove_file(temp.0.join(name)).expect("remove");
    temp.write(".claude/projects/-w-app/s3.jsonl", claude_request("m3", "s3", "") + "\n");
    assert_eq!(total(&temp.count()).requests, 3);
}

#[test]
fn claude_edits_count_the_lines_of_patches_and_new_files() {
    let temp = Temp::new();
    let lines = [
        claude_request("m1", "s1", ""),
        claude_edit(
            "t1",
            r#"{"filePath":"/a","structuredPatch":[{"lines":[" x","-old","+new","+more"]},{"lines":["-y"]}]}"#,
        ),
        claude_edit(
            "t2",
            r#"{"type":"create","filePath":"/b","content":"a\nb\nc\n","structuredPatch":[]}"#,
        ),
        claude_edit("t2", r#"{"type":"create","filePath":"/b","content":"a","structuredPatch":[]}"#),
    ];
    temp.write(".claude/projects/-w-app/s1.jsonl", lines.join("\n") + "\n");
    let sum = total(&temp.count());
    assert_eq!((sum.added, sum.removed, sum.edits, sum.requests), (5, 2, 2, 1));
}

#[test]
fn edits_of_claude_subagents_are_counted_from_the_call_when_it_worked() {
    let temp = Temp::new();
    let call = |id: &str, name: &str, input: &str| {
        let text = r#"{"type":"text","text":"\"usage\":{ no"}"#;
        let call = format!(r#"{{"type":"tool_use","id":"{id}","name":"{name}","input":{input}}}"#);
        let line = claude_request(&format!("m-{id}"), "s1", "").replace(text, &call);
        assert!(line.contains(&call));
        line
    };
    let result = |id: &str, error: bool| {
        format!(
            r#"{{"type":"user","message":{{"role":"user","content":[{{"tool_use_id":"{id}","type":"tool_result","content":"ok","is_error":{error}}}]}},"uuid":"r-{id}","timestamp":"2026-12-01T10:02:00.000Z","cwd":"/w/app","sessionId":"s1"}}"#
        )
    };
    let edit = r#"{"file_path":"/a","old_string":"a\nb\nc","new_string":"a\nB\nB2\nc"}"#;
    let first = [
        call("t1", "Edit", edit),
        result("t1", false),
        call("t2", "Edit", edit),
        result("t2", true),
        call("t3", "Write", r#"{"file_path":"/b","content":"1\n2\n3\n"}"#),
    ]
    .join("\n")
        + "\n";
    let name = ".claude/projects/-w-app/s1/subagents/agent-a1.jsonl";
    temp.write(name, &first);
    let sum = total(&temp.count());
    assert_eq!((sum.added, sum.removed, sum.edits, sum.requests), (2, 1, 1, 3));
    // The result comes after the last look.
    temp.write(name, first + &result("t3", false) + "\n");
    let sum = total(&temp.count());
    assert_eq!((sum.added, sum.removed, sum.edits, sum.requests), (5, 1, 2, 3));
}

fn codex_lines() -> String {
    let count = |input: u64, total: u64| {
        format!(
            r#"{{"timestamp":"2026-12-01T10:00:05.000Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{total},"cached_input_tokens":80,"output_tokens":10,"reasoning_output_tokens":4,"total_tokens":{total}}},"last_token_usage":{{"input_tokens":{input},"cached_input_tokens":80,"cache_write_input_tokens":5,"output_tokens":10,"reasoning_output_tokens":4,"total_tokens":110}},"model_context_window":1}},"rate_limits":null}}}}"#
        )
    };
    let empty = r#"{"timestamp":"2026-12-01T10:00:06.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":7},"last_token_usage":{"input_tokens":0}}}}"#;
    [
        r#"{"timestamp":"2026-12-01T10:00:00.000Z","type":"session_meta","payload":{"id":"child","session_id":"parent","cwd":"/w/app","model_provider":"openai","source":{"subagent":{"thread_spawn":{"agent_role":"explorer","depth":1}}}}}"#,
        r#"{"timestamp":"2026-12-01T10:00:00.000Z","type":"session_meta","payload":{"id":"parent","session_id":"parent","cwd":"/w/other","model_provider":"other","source":"cli"}}"#,
        r#"{"timestamp":"2026-12-01T10:00:01.000Z","type":"turn_context","payload":{"cwd":"/w/app","model":"gpt-6.2-sol","effort":"xhigh"}}"#,
        &count(100, 100),
        &count(100, 100),
        &count(100, 200),
        empty,
        r#"{"timestamp":"2026-12-01T10:00:07.000Z","type":"event_msg","payload":{"type":"token_count","info":null}}"#,
        r#"{"timestamp":"2026-12-01T10:00:08.000Z","type":"event_msg","payload":{"type":"item_completed","thread_id":"child","item":{"type":"FileChange","id":"c1","status":"completed","changes":{"/w/app/a":{"type":"update","unified_diff":"--- a\n+++ b\n@@ -1 +1,2 @@\n-x\n+y\n+++z\n","move_path":null},"/w/app/b":{"type":"add","content":"1\n2\n"}}}}}"#,
        r#"{"timestamp":"2026-12-01T10:00:08.000Z","type":"event_msg","payload":{"type":"item_completed","thread_id":"child","item":{"type":"FileChange","id":"c2","status":"failed","changes":{"/w/app/b":{"type":"add","content":"1\n2\n"}}}}}"#,
    ]
    .join("\n")
        + "\n"
}

#[test]
fn a_codex_session_is_counted_once_before_and_after_it_is_archived() {
    let temp = Temp::new();
    let path = temp.write(".codex/sessions/2026/12/01/rollout-a.jsonl", codex_lines());
    let check = |data: &Data| {
        let contexts = by_context(data);
        assert_eq!(contexts.len(), 1, "{contexts:?}");
        assert_eq!(contexts[0].0, "codex|openai|gpt-6.2-sol|xhigh|parent|explorer|/w/app");
        let expected = Amount {
            input: 30,
            cache_read: 160,
            cache_write: 10,
            output: 20,
            reasoning: 8,
            requests: 2,
            added: 4,
            removed: 1,
            edits: 1,
            ..Amount::default()
        };
        assert_eq!(contexts[0].1, expected);
    };
    check(&temp.count());
    std::fs::remove_file(path).expect("remove");
    // One frame of zstd whose only block is stored as it is.
    let text = codex_lines();
    let mut frame = vec![0x28, 0xb5, 0x2f, 0xfd, 0xa0];
    frame.extend((text.len() as u32).to_le_bytes());
    frame.extend(&((text.len() as u32) << 3 | 1).to_le_bytes()[..3]);
    frame.extend(text.as_bytes());
    temp.write(".codex/archived_sessions/rollout-a.jsonl.zst", &frame);
    check(&temp.count());
    // The archive alone gives the same.
    let other = Temp::new();
    other.write(".codex/archived_sessions/rollout-a.jsonl.zst", &frame);
    check(&other.count());
}

#[test]
fn opencode_messages_are_counted_when_they_are_complete() {
    let temp = Temp::new();
    let path = temp.write("opencode/opencode.db", "");
    let db = Connection::open(&path).expect("database");
    db.execute_batch(
        r#"CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT NOT NULL);
        CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT,
            time_created INTEGER, data TEXT);
        CREATE TABLE session_part (message_id TEXT, ordinal INTEGER, type TEXT, data TEXT);
        INSERT INTO session_v2 VALUES ('top', NULL, '/w/app'), ('sub', 'top', '/w/app');
        INSERT INTO session_message VALUES
            ('m1', 'sub', 'assistant', 1796119200000, '{"time":{"created":1796119200000,"completed":1796119201000},"agent":"explore","model":{"id":"glm-5.3","providerID":"opencode","variant":"high"},"cost":0.25,"tokens":{"input":10,"output":5,"reasoning":7,"cache":{"read":3,"write":0}}}'),
            ('m2', 'top', 'assistant', 1796119200000, '{"time":{"created":1796119200000},"agent":"build","model":{"id":"glm-5.3","providerID":"opencode"},"cost":0,"tokens":{"input":0,"output":0,"reasoning":0,"cache":{"read":0,"write":0}}}'),
            ('m3', 'top', 'user', 1796119200000, '{}');
        INSERT INTO session_part VALUES
            ('m1', 0, 'tool', '{"name":"edit","state":{"status":"completed","input":{"path":"a"},"metadata":{"files":[{"additions":4,"deletions":1}]}}}'),
            ('m1', 1, 'tool', '{"name":"write","state":{"status":"completed","input":{"content":"a\nb"},"metadata":{}}}'),
            ('m1', 2, 'tool', '{"name":"edit","state":{"status":"error","input":{},"metadata":{}}}');"#,
    )
    .expect("rows");
    let data = temp.count();
    let expected = Amount {
        input: 10,
        cache_read: 3,
        output: 12,
        reasoning: 7,
        requests: 1,
        reported: 250_000,
        added: 6,
        removed: 1,
        edits: 2,
        ..Amount::default()
    };
    assert_eq!(
        by_context(&data),
        [("opencode|opencode|glm-5.3|high|top|explore|/w/app".to_owned(), expected)]
    );
    db.execute_batch(
        r#"UPDATE session_message SET data = '{"time":{"created":1796119200000,"completed":1796119205000},"agent":"build","model":{"id":"glm-5.3","providerID":"opencode"},"cost":0,"tokens":{"input":9,"output":1,"reasoning":0,"cache":{"read":0,"write":0}}}' WHERE id = 'm2'; CREATE TABLE more (id TEXT);"#,
    )
    .expect("update");
    drop(db);
    let sum = total(&temp.count());
    assert_eq!((sum.requests, sum.input, sum.edits), (2, 19, 2));
}

/// A field of protobuf, whose number is below 16 or takes two bytes.
fn proto(number: u8, value: &[u8]) -> Vec<u8> {
    let tag = u16::from(number) << 3 | 2;
    let mut bytes = if tag < 128 { vec![tag as u8] } else { vec![tag as u8 | 0x80, (tag >> 7) as u8] };
    assert!(value.len() < 128);
    bytes.push(value.len() as u8);
    bytes.extend(value);
    bytes
}

fn proto_number(number: u8, mut value: u64) -> Vec<u8> {
    let mut bytes = vec![number << 3];
    while value >= 128 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
    bytes
}

#[test]
fn antigravity_conversations_have_their_model_time_and_folder() {
    let temp = Temp::new();
    let path = temp.write(".gemini/antigravity-cli/conversations/c1.db", "");
    let usage = [
        proto_number(2, 500),
        proto_number(3, 40),
        proto_number(5, 300),
        proto_number(9, 30),
        proto(7, b"answer"),
    ]
    .concat();
    let model = [proto(19, b"claude-opus-5-5-low"), proto(21, b"Claude Opus 5.5 (Low)")].concat();
    let request = proto(1, &[proto(4, &usage), model].concat());
    let step = [proto(1, &proto_number(1, 1_796_119_200)), proto(9, &proto(7, b"answer"))].concat();
    let db = Connection::open(&path).expect("database");
    db.execute_batch(
        "CREATE TABLE steps (idx INTEGER PRIMARY KEY, metadata BLOB);
         CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
    )
    .expect("tables");
    db.execute("INSERT INTO steps VALUES (0, ?1), (1, x'ff')", [&step]).expect("step");
    db.execute("INSERT INTO gen_metadata VALUES (0, ?1), (1, x'0a')", [&request]).expect("request");
    let summaries = temp.write(".gemini/antigravity-cli/conversation_summaries.db", "");
    Connection::open(summaries)
        .expect("database")
        .execute_batch(
            r#"CREATE TABLE conversation_summaries (conversation_id TEXT, workspace_uris TEXT,
                parent_conversation_id TEXT);
            INSERT INTO conversation_summaries VALUES
                ('c1', '', 'c0'), ('c0', '["file:///w/my%20app"]', '');"#,
        )
        .expect("summaries");
    let data = temp.count();
    let expected = Amount {
        input: 500,
        cache_read: 300,
        output: 40,
        reasoning: 30,
        requests: 1,
        ..Amount::default()
    };
    let name = "antigravity||claude-opus-5-5|low|c0|subagent|/w/my app".to_owned();
    assert_eq!(by_context(&data), [(name, expected)]);
    assert_eq!(data.rows[0].slot * SLOT_SECS, 1_796_119_200);
}

#[test]
fn an_antigravity_database_without_tables_is_not_read_again() {
    let temp = Temp::new();
    let path = temp.write(".gemini/antigravity-cli/conversations/c1.db", "");
    assert!(temp.count().rows.is_empty());
    let store = Store::open(&temp.0.join("statistics.db")).expect("store");
    assert!(store.marks().expect("marks").contains_key(path.to_str().expect("path")));
}

#[test]
fn microagent_requests_are_read_from_its_sessions() {
    let temp = Temp::new();
    let line = r#"{"ts":1796119200123,"turn":1,"cwd":"/w/app","model":"glm-5.3","usage":{"prompt_tokens":100,"cached_tokens":60,"completion_tokens":9,"reasoning_tokens":2}}"#;
    let tilde = r#"{"ts":1796119200125,"turn":2,"cwd":"~/Projects/demo","model":"glm-5.3","usage":{"prompt_tokens":50,"cached_tokens":10,"completion_tokens":5,"reasoning_tokens":0}}"#;
    let mock = r#"{"ts":1796119200124,"turn":3,"cwd":"/w/app","model":"mock","usage":{"prompt_tokens":0}}"#;
    temp.write(".microagent/sessions/abc.jsonl", format!("{line}\n{tilde}\n{mock}\n"));
    let data = temp.count();
    let expected_abs = Amount {
        input: 40,
        cache_read: 60,
        output: 9,
        reasoning: 2,
        requests: 1,
        ..Amount::default()
    };
    let expected_tilde = Amount {
        input: 40,
        cache_read: 10,
        output: 5,
        reasoning: 0,
        requests: 1,
        ..Amount::default()
    };
    let expanded = temp.0.join("Projects/demo").to_string_lossy().into_owned();
    let mut expected = vec![
        ("microagent||glm-5.3||abc||/w/app".to_owned(), expected_abs),
        (format!("microagent||glm-5.3||abc||{expanded}"), expected_tilde),
    ];
    expected.sort_by(|(a, _), (b, _)| a.cmp(b));
    assert_eq!(by_context(&data), expected);
}

#[test]
fn another_window_that_read_a_file_first_is_not_counted_twice() {
    let temp = Temp::new();
    let path = temp.write(".microagent/sessions/abc.jsonl", "");
    let file = temp.0.join("statistics.db");
    let (mut one, mut two) = (Store::open(&file).expect("store"), Store::open(&file).expect("store"));
    let event = |id| Event {
        id,
        at: 1_796_119_200,
        size_class: 0,
        context: Arc::default(),
        amount: Amount { requests: 1, ..Amount::default() },
        prompt: None,
    };
    let name = path.to_str().expect("path");
    let (start, end) = (Mark::default(), Mark { offset: 10, ..Mark::default() });
    assert!(one.add(name, &start, &[event(1)], &end).expect("add"));
    assert!(!two.add(name, &start, &[event(1), event(2)], &end).expect("add"));
    let further = Mark { offset: 20, ..Mark::default() };
    assert!(two.add(name, &end, &[event(1), event(3)], &further).expect("add"));
    let rows = one.load().expect("rows").1;
    assert_eq!(rows.iter().map(|row| row.amount.requests).sum::<u64>(), 2);
}

/// The history of the server with agents of the user (1 and 2), one of another agent, one of a schedule
/// and a subagent of the first.
fn paseo_history(temp: &Temp) -> Connection {
    let db = Connection::open(temp.write(".paseo/paseo.db", "")).expect("database");
    db.execute_batch(
        r#"CREATE TABLE schema_versions (module TEXT, version INTEGER, min_reader_version INTEGER);
        INSERT INTO schema_versions VALUES
            ('timeline', 1, 1), ('agent_catalog', 1, 1), ('workspace_registry', 1, 1);
        CREATE TABLE timeline_scopes
            (id INTEGER PRIMARY KEY, agent_id TEXT, subagent_id TEXT, descriptor TEXT);
        CREATE TABLE timeline_rows
            (scope_id INTEGER, item_type TEXT, row TEXT, retired_by INTEGER);
        CREATE TABLE agent_catalog_records
            (position INTEGER PRIMARY KEY, id TEXT, record TEXT, workspace_id TEXT DEFAULT '');
        CREATE TABLE agent_catalog_provider_handles
            (provider TEXT, handle TEXT, position INTEGER, previous INTEGER);
        INSERT INTO timeline_scopes VALUES
            (1, 'a', NULL, NULL), (2, 'b', NULL, NULL), (3, 'child', NULL, NULL),
            (4, 'timed', NULL, NULL), (5, 'a', 'sub', NULL);
        INSERT INTO agent_catalog_records (position, id, record) VALUES
            (1, 'a', '{"cwd":"/w/app","labels":{}}'), (2, 'b', '{"cwd":"/w/lib"}'),
            (3, 'child', '{"cwd":"/w/app","labels":{"paseo.parent-agent-id":"a"}}'),
            (4, 'timed', '{"cwd":"/w/app","labels":{"paseo.schedule-id":"s"}}');
        INSERT INTO agent_catalog_provider_handles VALUES ('claude', 's1', 1, 0);"#,
    )
    .expect("tables");
    db
}

/// Moves the agents to the tables of Paseo 0.23.0.
fn upgrade(db: &Connection) {
    db.execute_batch(
        "CREATE TABLE agents (id TEXT PRIMARY KEY, workspace_id TEXT, record_json TEXT NOT NULL);
        INSERT INTO agents SELECT id, workspace_id, record FROM agent_catalog_records;
        CREATE TABLE agent_provider_sessions
            (agent_id TEXT, provider TEXT, session_id TEXT, is_current INTEGER);
        INSERT INTO agent_provider_sessions SELECT a.id, h.provider, h.handle, 1 - h.previous
            FROM agent_catalog_provider_handles h JOIN agent_catalog_records a USING (position);
        CREATE TABLE agent_storage_meta (key TEXT PRIMARY KEY, value TEXT);
        DROP TABLE agent_catalog_provider_handles;
        DROP TABLE agent_catalog_records;",
    )
    .expect("new tables");
}

fn send(db: &Connection, scope: i64, provider: &str, id: &str, text: &str) {
    send_at(db, scope, provider, id, text, "2026-12-01T10:00:00.000Z");
}

fn send_at(db: &Connection, scope: i64, provider: &str, id: &str, text: &str, time: &str) {
    let row = serde_json::json!({
        "item": { "type": "user_message", "text": text, "messageId": id },
        "timestamp": time,
        "provider": provider,
    });
    let insert = "INSERT INTO timeline_rows VALUES (?1, 'user_message', ?2, NULL)";
    db.execute(insert, rusqlite::params![scope, row.to_string()]).expect("row");
}

/// Each prompt that was sent more than once, with its provider, session, folder and count.
fn sent(data: &Data) -> Vec<String> {
    let line = |sent: &Sent| {
        let c = &data.contexts[sent.context as usize];
        let text = &data.prompts.texts[sent.text as usize];
        format!("{text}|{}|{}|{}|{}", c.provider, c.session, c.folder, sent.count)
    };
    let mut lines: Vec<String> = data.prompts.sent.iter().map(line).collect();
    lines.sort();
    lines
}

#[test]
fn only_prompts_that_the_user_sent_more_than_once_are_kept() {
    keeps_repeated_prompts(|_| ());
}

#[test]
fn prompts_are_counted_with_the_tables_of_paseo_0_23() {
    keeps_repeated_prompts(upgrade);
}

fn keeps_repeated_prompts(prepare: fn(&Connection)) {
    let temp = Temp::new();
    temp.write(".paseo/config.json", r#"{"agents":{"resumePrompt":"Go on."}}"#);
    let db = paseo_history(&temp);
    prepare(&db);
    send(&db, 1, "claude", "m1", "Continue");
    send(&db, 1, "claude", "m1", "Continue");
    send(&db, 2, "grok", "m2", " continue. \n");
    send(&db, 2, "grok", "m3", "My secret plan");
    for (at, scope) in [3, 4, 5].into_iter().enumerate() {
        send(&db, scope, "claude", &format!("other-{at}"), "continue");
    }
    let automatic = [
        "<paseo-system>x",
        "Resume working.",
        "go on",
        "Continue exactly where you left off.",
        "/loop 5m x",
        "...",
        "continue\n\n<paseo-message kind=\"agent\"/>",
    ];
    for (at, text) in automatic.iter().chain(&automatic).enumerate() {
        send(&db, 1, "claude", &format!("auto-{at}"), text);
    }
    let first = ["continue.|claude|s1|/w/app|1", "continue.|grok||/w/lib|1"];
    assert_eq!(sent(&temp.count()), first);
    // What was sent once is not in the database.
    let store = Connection::open(temp.0.join("statistics.db")).expect("database");
    let texts: i64 =
        store.query_row("SELECT count(*) FROM prompt_texts", [], |row| row.get(0)).expect("texts");
    assert_eq!(texts, 1);
    // Later looks add what is new, also when the rows are numbered anew.
    send(&db, 1, "claude", "m4", "CONTINUE!");
    assert_eq!(sent(&temp.count()), ["continue.|claude|s1|/w/app|2", first[1]]);
    db.execute_batch("DELETE FROM timeline_rows").expect("delete");
    send(&db, 1, "claude", "m4", "continue");
    send(&db, 1, "claude", "m5", "continue");
    let data = temp.count();
    assert_eq!(sent(&data), ["continue.|claude|s1|/w/app|3", first[1]]);
    // They are no usage.
    assert!(data.rows.is_empty());
}

#[test]
fn messages_with_one_id_are_told_apart_by_their_time() {
    let temp = Temp::new();
    let db = paseo_history(&temp);
    send_at(&db, 2, "grok", "ui-msg-1", "next", "2026-12-01T10:00:00.000Z");
    send_at(&db, 2, "grok", "ui-msg-1", "next", "2026-12-01T10:00:01.000Z");
    // The same message in a copy of the chat.
    send_at(&db, 1, "grok", "ui-msg-1", "next", "2026-12-01T10:00:01.000Z");
    let count = |data: &Data| data.prompts.sent.iter().map(|sent| sent.count).sum::<u64>();
    assert_eq!(count(&temp.count()), 2);
    // Also when it is read later.
    send_at(&db, 1, "grok", "ui-msg-1", "next", "2026-12-01T10:00:02.000Z");
    assert_eq!(count(&temp.count()), 3);
}

#[test]
fn the_first_look_at_the_history_of_paseo_waits_for_the_page() {
    let temp = Temp::new();
    let db = paseo_history(&temp);
    let path = temp.0.join(".paseo/paseo.db");
    let offset = || {
        let store = Store::open(&temp.0.join("statistics.db")).expect("store");
        store.marks().expect("marks").get(path.to_str().expect("path")).map(|mark| mark.offset)
    };
    send(&db, 1, "claude", "m1", "status");
    temp.run(&Known::default(), false);
    assert_eq!(offset(), None);
    temp.count();
    assert_eq!(offset(), Some(1));
    send(&db, 1, "claude", "m2", "status");
    temp.run(&Known::default(), false);
    assert_eq!(offset(), Some(2));
}

#[test]
fn a_long_prompt_keeps_its_start() {
    let temp = Temp::new();
    let db = paseo_history(&temp);
    let long = |end: &str| format!("{} {end}", "é ".repeat(400));
    for (id, end) in [("m1", "a"), ("m2", "a"), ("m3", "b")] {
        send(&db, 1, "claude", id, &long(end));
    }
    let data = temp.count();
    // The third differs only where it is cut.
    assert_eq!((data.prompts.texts.len(), data.prompts.sent.len()), (1, 1));
    assert_eq!(data.prompts.sent[0].count, 2);
    assert_eq!(data.prompts.texts[0].chars().count(), 301);
}

#[cfg(unix)]
#[test]
fn the_database_is_private() {
    use std::os::unix::fs::PermissionsExt as _;
    let temp = Temp::new();
    temp.count();
    let mode = temp.0.join("statistics.db").metadata().expect("file").permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn counts_and_names_stay_when_the_folders_of_agents_and_paseo_are_gone() {
    let temp = Temp::new();
    temp.write(".claude/projects/-w-app/s1.jsonl", claude_request("m1", "s1", "") + "\n");
    temp.write(".codex/sessions/2026/12/01/rollout-1.jsonl", codex_lines());
    let agent = ("a1".to_owned(), "Fix it".to_owned());
    let known = Known {
        projects: [("/w/app".to_owned(), "/w".to_owned())].into(),
        agents: [("s1".to_owned(), agent.clone())].into(),
        ..Known::default()
    };
    let before = temp.count_with(&known);
    for folder in [".claude", ".codex"] {
        std::fs::remove_dir_all(temp.0.join(folder)).expect("remove");
    }
    // A new session, so that the counts are read again.
    temp.write(".claude/projects/-w-app/s3.jsonl", claude_request("m3", "s3", "") + "\n");
    let after = temp.count();
    assert_eq!(total(&after).requests, total(&before).requests + 1);
    assert_eq!(after.agents, HashMap::from([("s1".to_owned(), agent)]));
    let at = after.contexts.iter().position(|context| context.session == "s1").expect("session");
    assert_eq!(after.projects[at], "/w");
}

#[test]
fn names_are_kept_while_the_page_is_hidden() {
    let temp = Temp::new();
    temp.write(".claude/projects/-w-app/s1.jsonl", claude_request("m1", "s1", "") + "\n");
    let agent = ("a1".to_owned(), "Fix it".to_owned());
    let known = Known {
        projects: [("/w/app".to_owned(), "/w".to_owned())].into(),
        agents: [("s1".to_owned(), agent.clone())].into(),
        ..Known::default()
    };
    assert!(temp.run(&known, false).is_none());
    let after = temp.count();
    assert_eq!(after.projects, ["/w"]);
    assert_eq!(after.agents, HashMap::from([("s1".to_owned(), agent)]));
}

#[test]
fn a_stopped_read_counts_nothing() {
    let temp = Temp::new();
    let path = temp.write("s1.jsonl", claude_request("m1", "s1", "") + "\n");
    let source = Source { format: Format::Claude, path, size: 1, modified: 1 };
    let shared = Shared::default();
    shared.stop.store(true, Ordering::Relaxed);
    let read = readers::read(&source, &Mark::default(), &Conversations::new(), &shared);
    assert!(read.expect("read").is_none());
}

fn context(provider: &str, model: &str, session: &str) -> Context {
    Context {
        provider: provider.into(),
        vendor: if provider == "claude" { "anthropic".into() } else { "openai".into() },
        model: model.into(),
        session: session.into(),
        ..Context::default()
    }
}

/// Usage on some days of December 2026 in UTC, of which the 29th is today.
fn sample() -> (Data, ZonedDateTime) {
    let now = date(2026, 12, 29).at(15, 0, 0, 0).in_tz("UTC").expect("now");
    let at = |day: i8, hour: i8| {
        let time = date(2026, 12, day).at(hour, 0, 0, 0).in_tz("UTC").expect("time");
        time.timestamp().as_second() / SLOT_SECS
    };
    let row = |slot, context, output, added| Row {
        slot,
        context,
        size_class: 0,
        amount: Amount { output, requests: 1, added, ..Amount::default() },
    };
    let data = Data {
        contexts: vec![
            context("claude", "claude-opus-5-5", "a"),
            context("codex", "codex-auto-review", "b"),
        ],
        projects: vec!["/w/app".into(), "/w/lib".into()],
        rows: vec![
            row(at(1, 9), 0, 1_000_000, 5),
            row(at(21, 9), 0, 1_000_000, 0),
            row(at(27, 9), 0, 1_000_000, 0),
            row(at(28, 9), 1, 3_000_000, 0),
            row(at(29, 9), 0, 2_000_000, 7),
            row(at(29, 11), 1, 10, 0),
        ],
        prompts: Prompts {
            texts: vec!["continue".into(), "status".into()],
            sent: [(1, 0, 0, 1), (28, 1, 0, 2), (29, 0, 1, 2)]
                .map(|(day, context, text, count)| Sent { slot: at(day, 9), context, text, count })
                .into(),
        },
        agents: HashMap::new(),
    };
    (data, now)
}

#[test]
fn a_report_covers_its_range_and_compares_it_with_the_one_before() {
    let (data, now) = sample();
    let prices = Prices::bundled();
    let report = |range, metric| {
        let filter = Filter { range, ..Filter::default() };
        Report::new(&data, &prices, &filter, metric, Part::Model, &now)
    };
    let week = report(Range::Week, Metric::Cost);
    assert_eq!((week.total.amount.requests, week.sessions, week.bars.len()), (4, 2, 7));
    assert!((week.total.dollars.total() - 60.0).abs() < 1e-9, "{:?}", week.total);
    assert!((week.before.expect("before").dollars.total() - 20.0).abs() < 1e-9);
    assert_eq!(week.unpriced, [("codex-auto-review".to_owned(), 2)]);
    assert_eq!(week.lines[0].key, "claude-opus-5-5");
    assert_eq!(week.providers, ["codex", "claude"]);
    assert_eq!(week.bars[6].total().amount.output, 2_000_010);
    let by_tokens = report(Range::Week, Metric::Tokens);
    assert_eq!(by_tokens.lines[0].key, "codex-auto-review");
    let today = report(Range::Today, Metric::Cost);
    assert_eq!((today.step, today.bars.len()), (Step::Hour, 24));
    assert_eq!(today.bars[11].total().amount.output, 10);
    assert_eq!(report(Range::All, Metric::Cost).total.amount.requests, 6);
    assert_eq!(report(Range::All, Metric::Cost).before, None);
}

#[test]
fn a_calendar_ends_today_and_knows_the_streaks() {
    let (data, now) = sample();
    let filter = Filter { range: Range::Today, ..Filter::default() };
    let report =
        Report::new(&data, &Prices::bundled(), &filter, Metric::Tokens, Part::Model, &now);
    assert_eq!(report.calendar_start, Some(date(2025, 12, 29)));
    assert_eq!(report.calendar.len(), 52 * 7 + 2);
    let streaks = report.streaks;
    assert_eq!((streaks.current, streaks.longest, streaks.active_days), (3, 3, 5));
    let levels = report.levels(Metric::Tokens);
    assert_eq!(levels.iter().filter(|level| **level > 0).count(), 5);
    assert_eq!((levels[levels.len() - 1], levels[levels.len() - 2]), (3, 4));
}

#[test]
fn a_day_and_a_model_leave_the_rest_out() {
    let (data, now) = sample();
    let prices = Prices::bundled();
    let filter = Filter {
        range: Range::Week,
        day: Some(date(2026, 12, 21)),
        only: vec![(Part::Provider, "claude".into())],
    };
    let report = Report::new(&data, &prices, &filter, Metric::Cost, Part::Project, &now);
    assert_eq!((report.total.amount.requests, report.step), (1, Step::Hour));
    assert_eq!(report.lines.len(), 1);
    assert_eq!(report.lines[0].key, "/w/app");
    assert_eq!(report.providers, ["claude"]);
    // The calendar keeps all days, so that another one can be picked.
    assert_eq!(report.streaks.active_days, 4);
}

#[test]
fn favorites_are_what_had_the_most_requests_and_was_sent_the_most() {
    let (mut data, now) = sample();
    // Someone who was only sent prompts has no usage to show.
    data.contexts.push(context("grok", "", "c"));
    data.projects.push("/w/app".into());
    data.prompts.sent.push(Sent { context: 2, ..data.prompts.sent[0] });
    let prices = Prices::bundled();
    let report = |range, only: &[(Part, &str)]| {
        let only = only.iter().map(|(part, key)| (*part, (*key).to_owned())).collect();
        let filter = Filter { range, only, ..Filter::default() };
        Report::new(&data, &prices, &filter, Metric::Cost, Part::Model, &now)
    };
    let all = report(Range::All, &[]);
    let claude = |key: &str| Some(Favorite { key: key.into(), provider: "claude".into(), requests: 4 });
    let favorites = &all.favorites;
    assert_eq!(favorites.provider, claude("claude"));
    assert_eq!(favorites.model, claude("claude-opus-5-5"));
    assert_eq!(favorites.project, claude("/w/app"));
    assert_eq!(favorites.weekday, Some((jiff::civil::Weekday::Tuesday, 3)));
    assert_eq!(favorites.hour, Some((9, 5)));
    assert_eq!(favorites.prompts, [("continue".to_owned(), 4), ("status".to_owned(), 2)]);
    assert_eq!(all.providers, ["codex", "claude"]);
    // One that was sent once in this time is none.
    let status = [("status".to_owned(), 2)];
    assert_eq!(report(Range::Today, &[]).favorites.prompts, status);
    let codex = report(Range::All, &[(Part::Provider, "codex")]).favorites;
    assert_eq!(codex.model.map(|model| model.key).as_deref(), Some("codex-auto-review"));
    assert_eq!(codex.prompts, [("continue".to_owned(), 2)]);
    // Prompts do not say which model they went to.
    let model = report(Range::All, &[(Part::Model, "claude-opus-5-5")]).favorites;
    assert!(model.prompts_unknown && model.prompts.is_empty());
}

#[test]
fn the_favorite_hour_is_that_of_the_clock_when_it_changes() {
    // The clock goes back an hour at two.
    let time = |hour| date(2026, 11, 1).at(hour, 0, 0, 0).in_tz("America/New_York").expect("time");
    let amount = Amount { requests: 1, ..Amount::default() };
    let slot = time(10).timestamp().as_second() / SLOT_SECS;
    let data = Data {
        contexts: vec![context("claude", "claude-opus-5-5", "a")],
        projects: vec!["/w/app".into()],
        rows: vec![Row { slot, context: 0, size_class: 0, amount }],
        ..Data::default()
    };
    let filter = Filter { range: Range::Today, ..Filter::default() };
    let report =
        Report::new(&data, &Prices::bundled(), &filter, Metric::Cost, Part::Model, &time(15));
    assert_eq!(report.favorites.hour, Some((10, 1)));
    assert_eq!(report.favorites.weekday, Some((jiff::civil::Weekday::Sunday, 1)));
}

#[test]
fn a_report_of_nothing_is_empty() {
    let now = date(2026, 12, 29).at(15, 0, 0, 0).in_tz("UTC").expect("now");
    for (range, _) in Range::ALL {
        let filter = Filter { range, ..Filter::default() };
        let data = Data::default();
        let report =
            Report::new(&data, &Prices::bundled(), &filter, Metric::Cost, Part::Model, &now);
        assert!(report.total.is_empty() && report.lines.is_empty());
        assert_eq!(report.favorites, Favorites::default());
        assert!(report.levels(Metric::Cost).iter().all(|level| *level == 0));
    }
}

#[test]
fn a_run_that_failed_is_not_repeated_at_once() {
    let ended = Some(Instant::now());
    let new = Statistics { ended, ..Statistics::default() };
    assert_eq!(new.rest(true), None);
    assert!(new.rest(false) > Some(INTERVAL));
    let failed = Statistics { ended, issue: Some("It failed."), ..Statistics::default() };
    assert!(failed.rest(true) > Some(INTERVAL / 2));
}

fn state() -> AppState {
    let url = "ws://127.0.0.1:6767/ws".to_owned();
    let (theme, text) = (crate::theme::ThemeKind::HexuDark, fastframe_text::detect());
    AppState::new(url, None, theme, text, None, crate::config::AppConfig::default())
}

#[test]
fn a_hidden_window_wakes_for_the_next_run() {
    let mut state = state();
    state.active_view = crate::state::ActiveView::Statistics;
    let (tx, wakes) = crossbeam_channel::unbounded();
    let ctx = egui::Context::default();
    ctx.set_request_repaint_callback(move |info| drop(tx.send(info.delay)));
    state.work_while_hidden(&ctx);
    assert!(state.statistics.rest(false).is_some_and(|rest| rest <= FIRST_DELAY));
    assert!(wakes.try_iter().any(|delay| !delay.is_zero() && delay <= FIRST_DELAY));
}

#[test]
fn only_a_download_that_the_user_asked_for_shows_its_failure() {
    let state = state();
    for (asked, shown_issue) in [(false, None), (true, Some("It failed."))] {
        let (tx, download) = crossbeam_channel::bounded(1);
        tx.send(Err("It failed.")).expect("answer");
        let prices = Some(Arc::new(Prices::bundled()));
        let download = Some(download);
        let mut statistics =
            Statistics { prices, download, price_asked: asked, ..Statistics::default() };
        statistics.update(&state, &egui::Context::default(), true);
        assert!(!statistics.is_downloading());
        assert_eq!(statistics.price_issue, shown_issue);
        assert_eq!(statistics.prices().date, prices::BUNDLED_DATE);
    }
}

#[test]
fn statistics_recognizes_subagent_names_for_antigravity_codex_claude_opencode_and_microagent() {
    let temp = Temp::new();

    // 1. Antigravity: agent_name + spawner_conversation_id
    let child_path = temp.write(".gemini/antigravity-cli/conversations/c-child.db", "");
    let usage = [
        proto_number(2, 10),
        proto_number(3, 5),
        proto_number(5, 2),
        proto(7, b"ans-ag-1"),
    ]
    .concat();
    let model = [proto(19, b"claude-opus-5-5-high"), proto(21, b"Claude Opus (High)")].concat();
    let request = proto(1, &[proto(4, &usage), model].concat());
    let step =
        [proto(1, &proto_number(1, 1_796_119_200)), proto(9, &proto(7, b"ans-ag-1"))].concat();
    let child_db = Connection::open(&child_path).expect("child db");
    child_db
        .execute_batch(
            "CREATE TABLE steps (idx INTEGER PRIMARY KEY, metadata BLOB);
             CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
        )
        .expect("tables");
    child_db.execute("INSERT INTO steps VALUES (0, ?1)", [&step]).expect("step");
    child_db.execute("INSERT INTO gen_metadata VALUES (0, ?1)", [&request]).expect("request");

    let summaries = temp.write(".gemini/antigravity-cli/conversation_summaries.db", "");
    Connection::open(summaries)
        .expect("summaries db")
        .execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY, workspace_uris TEXT,
                parent_conversation_id TEXT, spawner_conversation_id TEXT, agent_name TEXT
            );
            CREATE TABLE conversation_parents (conversation_id TEXT PRIMARY KEY, parent_id TEXT);
            INSERT INTO conversation_summaries VALUES ('c-root', '[\"file:///w/app\"]', '', '', '');
            INSERT INTO conversation_summaries VALUES ('c-child', '', '', 'c-root', 'research');",
        )
        .expect("summaries");

    // 2. Codex: thread_spawn without payload.session_id uses parent_thread_id & agent_nickname
    temp.write(
        ".codex/sessions/2026/12/29/child.jsonl",
        [
            r#"{"timestamp":"2026-12-01T10:00:00.000Z","type":"session_meta","payload":{"id":"t-child","cwd":"/w/app","model_provider":"openai","source":{"subagent":{"thread_spawn":{"parent_thread_id":"t-parent","agent_nickname":"scout","depth":1}}}}}"#,
            r#"{"timestamp":"2026-12-01T10:00:01.000Z","type":"turn_context","payload":{"model":"gpt-6.2-sol","effort":"high"}}"#,
            r#"{"timestamp":"2026-12-01T10:00:02.000Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":50,"cached_input_tokens":10,"output_tokens":20,"total_tokens":70},"last_token_usage":{"input_tokens":50,"cached_input_tokens":10,"output_tokens":20,"total_tokens":70}}}}"#,
        ]
        .join("\n")
            + "\n",
    );

    // 3. Claude: transcript inside subagents/ with agentId even without agent- prefix
    temp.write(
        ".claude/projects/-w-app/s-claude/subagents/worker-1.jsonl",
        format!("{}\n", claude_request("msg-sub-1", "s-claude", r#","agentId":"a-worker-1""#)),
    );

    // 4. OpenCode: legacy `session` table fallback (when `session_v2` is absent)
    let oc_path = temp.write("opencode/opencode.db", "");
    Connection::open(oc_path)
        .expect("opencode db")
        .execute_batch(
            "CREATE TABLE session (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT NOT NULL);
             CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, time_created INTEGER, data TEXT);
             CREATE TABLE session_part (message_id TEXT, ordinal INTEGER, type TEXT, data TEXT);
             INSERT INTO session VALUES ('oc-root', NULL, '/w/app');
             INSERT INTO session VALUES ('oc-child', 'oc-root', '/w/app');
             INSERT INTO session_message VALUES ('m-oc-1', 'oc-child', 'assistant', 1796119200000,
                '{\"time\":{\"completed\":1796119201000},\"agent\":\"explore\",\"model\":{\"id\":\"claude-sonnet-5\",\"providerID\":\"anthropic\"},\"tokens\":{\"input\":12,\"output\":8,\"reasoning\":0,\"cache\":{\"read\":0,\"write\":0}}}');",
        )
        .expect("opencode");

    // 5. Microagent: optional subagent/parent_session metadata
    temp.write(
        ".microagent/sessions/m-child.jsonl",
        "{\"ts\":1796119200000,\"turn\":1,\"cwd\":\"/w/app\",\"model\":\"gpt-6.2-sol\",\"subagent\":\"helper\",\"parent_session\":\"m-parent\",\"usage\":{\"prompt_tokens\":30,\"cached_tokens\":5,\"completion_tokens\":10,\"reasoning_tokens\":0}}\n",
    );

    let data = temp.count();
    let contexts = by_context(&data);
    let keys: Vec<&str> = contexts.iter().map(|(k, _)| k.as_str()).collect();
    assert!(
        keys.contains(&"antigravity||claude-opus-5-5|high|c-root|research|/w/app"),
        "keys={keys:?}"
    );
    assert!(
        keys.contains(&"codex|openai|gpt-6.2-sol|high|t-parent|scout|/w/app"),
        "keys={keys:?}"
    );
    assert!(
        keys.contains(&"claude|anthropic|claude-opus-5-5|high|s-claude|subagent|/w/app"),
        "keys={keys:?}"
    );
    assert!(
        keys.contains(&"opencode|anthropic|claude-sonnet-5||oc-root|explore|/w/app"),
        "keys={keys:?}"
    );
    assert!(
        keys.contains(&"microagent||gpt-6.2-sol||m-parent|helper|/w/app"),
        "keys={keys:?}"
    );
}
