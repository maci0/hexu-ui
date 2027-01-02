// Loopback daemon for exercising both native shells without a live agent.
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{accept_async, tungstenite::Message};

#[tokio::main]
async fn main() {
    let listener = TcpListener::bind("127.0.0.1:17677").await.unwrap();
    while let Ok((socket, _)) = listener.accept().await {
        tokio::spawn(serve(socket));
    }
}

async fn serve(socket: TcpStream) {
    let Ok(mut ws) = accept_async(socket).await else {
        return;
    };
    let mut entries =
        vec![json!({"item":{"type":"assistant_message","text":"Ready for a message."}})];
    while let Some(Ok(Message::Text(text))) = ws.next().await {
        let Ok(frame) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if frame["type"] == "hello" {
            match frame["auth"]["password"].as_str() {
                Some("wait") => continue,
                Some("bad") => {
                    let rejection = json!({"type":"hello.rejected","message":"Invalid password"});
                    let _ = ws.send(Message::Text(rejection.to_string().into())).await;
                    return;
                }
                _ => {}
            }
        }
        let m = &frame["message"];
        let request = &m["requestId"];
        let kind = m["type"].as_str().unwrap_or("hello");
        println!("{kind}");
        let (kind, payload) = match kind {
            "hello" => ("status", json!({"status":"server_info","serverId":"fixture","hostname":"Fixture"})),
            "fetch_workspaces_request" => (
                "fetch_workspaces_response",
                json!({"entries":[{"id":"fixture", "name":"Fixture",
                    "workspaceKind":"local", "workspaceDirectory":"/tmp/hexu-ui", "status":"ready"}]}),
            ),
            "fetch_agents_request" => (
                "fetch_agents_response",
                json!({"entries":[{"agent":{
                    "id":"test","title":"Mobile test","cwd":"/tmp/hexu-ui","status":"idle",
                    "workspaceId":"fixture"
                }}]}),
            ),
            "fetch_agent_timeline_request" => (
                "fetch_agent_timeline_response",
                json!({
                    "agentId":"test","requestId":request,"entries":entries
                }),
            ),
            "send_agent_message_request" if m["text"] == "reject" => (
                "send_agent_message_response",
                json!({"requestId":request,"accepted":false,"error":"Message rejected"}),
            ),
            "send_agent_message_request" => {
                assert_eq!(m["agentId"], "test");
                entries.push(json!({"item":{"type":"user_message","text":m["text"]}}));
                (
                    "send_agent_message_response",
                    json!({"requestId":request,"accepted":true}),
                )
            }
            "ping" => ("pong", json!({"requestId":request})),
            _ => continue,
        };
        let reply = json!({"type":"session","message":{"type":kind,"payload":payload}});
        if ws
            .send(Message::Text(reply.to_string().into()))
            .await
            .is_err()
        {
            break;
        }
    }
}
