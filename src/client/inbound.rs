use super::DaemonEvent;
use super::requests::Requests;
use super::session::handle_inbound_session_value;
use crate::protocol::{build_browser_automation_response, build_hello_proof, hello_rejection_message};
use crossbeam_channel::Sender;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Deserializes valid items from a list, skipping malformed ones.
pub(super) fn readable<T: DeserializeOwned>(list: &Value) -> Option<Vec<T>> {
    let read = |item: &Value| {
        T::deserialize(item)
            .inspect_err(|err| log::warn!(target: super::LOG_TARGET, "skipped a {}: {err}", std::any::type_name::<T>()))
            .ok()
    };
    Some(list.as_array()?.iter().filter_map(read).collect())
}

pub(super) fn handle_inbound_text(
    text: &str,
    tx: &Sender<DaemonEvent>,
    ctx: &egui::Context,
    requests: &mut Requests,
) -> Option<Vec<String>> {
    let val: Value = serde_json::from_str(text).ok()?;
    handle_inbound_value(&val, tx, ctx, requests)
}

pub(super) fn handle_inbound_value(
    val: &Value,
    tx: &Sender<DaemonEvent>,
    ctx: &egui::Context,
    requests: &mut Requests,
) -> Option<Vec<String>> {
    let top_type = val.get("type")?.as_str()?;

    if requests.handshake_failure.is_some() {
        return None;
    }
    if top_type == "hello.challenge" {
        let (Some(nonce), Some(daemon_pub)) = (val["nonce"].as_str(), val["daemonPublicKeyB64"].as_str()) else {
            requests.handshake_failure = Some("The daemon sent an incomplete sign-in challenge. Check for updates on the host and retry.".into());
            return None;
        };
        let server_id = val.get("serverId").and_then(Value::as_str).unwrap_or("");
        if let Some(expected_pub) = requests.pinned_daemon_public_key_b64.as_deref()
            && expected_pub != daemon_pub
        {
            requests.handshake_failure = Some(
                "The daemon key differs from the pairing link. Verify the host and get a fresh pairing link.".into(),
            );
            return None;
        }
        let sig = crate::device_auth::DeviceIdentity::global()
            .sign_challenge(server_id, daemon_pub, nonce);
        return Some(vec![build_hello_proof(&sig)]);
    }

    if top_type == "hello.rejected" {
        requests.handshake_failure = Some(hello_rejection_message(val));
        return None;
    }

    if top_type != "session" {
        return None;
    }

    let message = val.get("message")?;
    let msg_type = message.get("type")?.as_str()?;
    let payload = message.get("payload").unwrap_or(&Value::Null);
    if cfg!(any(target_os = "ios", target_os = "android")) && !requests.handshake_accepted
        && (msg_type != "status" || payload["status"].as_str() != Some("server_info"))
    {
        return None;
    }
    if msg_type == "browser.automation.execute.request" {
        if let (Some(host), Some(reply_tx)) =
            (requests.browser_host.clone(), requests.browser_reply_tx.clone())
        {
            let req = message.clone();
            let fallback_ws = requests.active_workspace_id.clone();
            tokio::spawn(async move {
                let rx = host.execute_automation(req, fallback_ws);
                if let Ok(payload) = rx.await {
                    let _ = reply_tx.send(build_browser_automation_response(payload));
                }
            });
        }
        return None;
    }
    handle_inbound_session_value(msg_type, payload, tx, ctx, requests)
}
