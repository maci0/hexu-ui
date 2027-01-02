use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use snow::{Builder, TransportState};
use std::time::Duration;
use tokio::{net::TcpStream, time};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{Message, protocol::CloseFrame},
};

pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
const PROLOGUE: &[u8] = b"paseo-relay-e2ee/1";
const TAG_LEN: usize = 16;
const CHUNK_HEADER_LEN: usize = 6;
const CHUNK_OVERHEAD: usize = 2 + CHUNK_HEADER_LEN + TAG_LEN;
const MAX_CHUNK: usize = u16::MAX as usize - TAG_LEN - CHUNK_HEADER_LEN;
pub const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const INVALID_RECORD: &str = "Invalid protected relay record";
const HANDSHAKE_FAILED: &str =
    "Could not verify the daemon through the relay. Check the host and try a fresh pairing link.";
const DAEMON_UNREACHABLE: &str = "The daemon did not answer through the relay. Check that the host is online and relay access is enabled.";
const RELAY_INTERRUPTED: &str =
    "The relay connection closed during pairing. Check that the host is online and retry.";

pub fn close_reason(frame: Option<&CloseFrame>) -> Option<&str> {
    let frame = frame?;
    handshake_close_reason(frame).or_else(|| {
        let reason = frame.reason.trim();
        (!reason.is_empty()).then_some(reason)
    })
}

fn handshake_close_reason(frame: &CloseFrame) -> Option<&'static str> {
    match (u16::from(frame.code), frame.reason.trim()) {
        (1012, "Server disconnected") => Some(DAEMON_UNREACHABLE),
        (_, "E2EE re-handshake key mismatch" | "E2EE re-handshake transcript mismatch") => {
            Some(HANDSHAKE_FAILED)
        }
        _ => None,
    }
}

pub struct Channel {
    noise: TransportState,
    binary_wire: bool,
    tx_chunk: Vec<u8>,
    rx_plain: Vec<u8>,
}

impl Channel {
    pub async fn open(socket: &mut Socket, daemon_key: &[u8; 32]) -> Result<Self, &'static str> {
        time::timeout(Duration::from_secs(12), Self::handshake(socket, daemon_key))
            .await
            .map_err(|_| DAEMON_UNREACHABLE)?
    }

    async fn handshake(socket: &mut Socket, daemon_key: &[u8; 32]) -> Result<Self, &'static str> {
        let builder = Builder::new("Noise_NK_25519_ChaChaPoly_SHA256".parse().unwrap())
            .prologue(PROLOGUE)
            .and_then(|builder| builder.remote_public_key(daemon_key))
            .map_err(|_| HANDSHAKE_FAILED)?;
        // The envelope key is separate from the Noise ephemeral.
        let envelope_key = builder.generate_keypair().map_err(|_| HANDSHAKE_FAILED)?;
        let mut noise = builder.build_initiator().map_err(|_| HANDSHAKE_FAILED)?;
        let mut buffer = [0; 50];
        let written = noise
            .write_message(&[1, 1], &mut buffer)
            .map_err(|_| HANDSHAKE_FAILED)?;
        let hello = json!({
            "type": "e2ee_hello",
            "key": STANDARD.encode(envelope_key.public),
            "capabilities": { "binaryCiphertext": true },
            "protected": { "v": 1, "message": STANDARD.encode(&buffer[..written]) }
        })
        .to_string();
        let mut retry = time::interval(Duration::from_secs(1));
        retry.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = retry.tick() => socket.send(Message::Text(hello.clone().into())).await
                    .map_err(|_| RELAY_INTERRUPTED)?,
                message = socket.next() => match message {
                    Some(Ok(Message::Text(ready))) => {
                        let ready: Value = serde_json::from_str(&ready).map_err(|_| HANDSHAKE_FAILED)?;
                        if ready["type"] != "e2ee_ready" {
                            return Err(HANDSHAKE_FAILED);
                        }
                        let protected = &ready["protected"];
                        if protected.is_null() {
                            return Err("This daemon does not support protected relay pairing. Update the daemon on the host and get a fresh pairing link.");
                        }
                        if protected["v"] != 1 {
                            return Err(HANDSHAKE_FAILED);
                        }
                        let message = protected["message"].as_str().ok_or(HANDSHAKE_FAILED)?;
                        let size = STANDARD.decode_slice(message, &mut buffer).map_err(|_| HANDSHAKE_FAILED)?;
                        let mut params = [0; 2];
                        let length = noise.read_message(&buffer[..size], &mut params).map_err(|_| HANDSHAKE_FAILED)?;
                        if length != 2 || params[0] != 1 || params[1] > 1 {
                            return Err(HANDSHAKE_FAILED);
                        }
                        return Ok(Self {
                            noise: noise.into_transport_mode().map_err(|_| HANDSHAKE_FAILED)?,
                            binary_wire: params[1] == 1,
                            tx_chunk: Vec::with_capacity(1024),
                            rx_plain: Vec::with_capacity(4096),
                        });
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(Message::Close(frame))) => {
                        return Err(frame.as_ref().and_then(handshake_close_reason).unwrap_or(RELAY_INTERRUPTED));
                    }
                    Some(Ok(_)) => return Err(HANDSHAKE_FAILED),
                    Some(Err(_)) | None => return Err(RELAY_INTERRUPTED),
                }
            }
        }
    }

    pub fn send(&mut self, text: String) -> Result<Message, &'static str> {
        self.send_kind(0, text.as_bytes())
    }

    pub fn send_binary(&mut self, bytes: &[u8]) -> Result<Message, &'static str> {
        self.send_kind(1, bytes)
    }

    fn send_kind(&mut self, kind: u8, bytes: &[u8]) -> Result<Message, &'static str> {
        let count = bytes.len().div_ceil(MAX_CHUNK).max(1);
        let wire_len = bytes.len() + count * CHUNK_OVERHEAD;
        let message_len = if self.binary_wire {
            wire_len
        } else {
            wire_len.div_ceil(3) * 4
        };
        if message_len > MAX_MESSAGE {
            return Err("Message is too large for the relay");
        }
        let mut wire = Vec::with_capacity(wire_len);
        let chunk = &mut self.tx_chunk;
        for index in 0..count {
            let start = index * MAX_CHUNK;
            let end = (start + MAX_CHUNK).min(bytes.len());
            chunk.clear();
            chunk.extend([kind, flags(index, count)]);
            chunk.extend((bytes.len() as u32).to_be_bytes());
            chunk.extend(&bytes[start..end]);
            let encrypted_len = (chunk.len() + TAG_LEN) as u16;
            wire.extend(encrypted_len.to_be_bytes());
            let offset = wire.len();
            wire.resize(offset + encrypted_len as usize, 0);
            self.noise
                .write_message(chunk, &mut wire[offset..])
                .map_err(|_| INVALID_RECORD)?;
        }
        Ok(if self.binary_wire {
            Message::Binary(wire.into())
        } else {
            Message::Text(STANDARD.encode(wire).into())
        })
    }

    pub fn receive(&mut self, frame: Message) -> Result<Option<Message>, &'static str> {
        let wire = match frame {
            Message::Text(text) => {
                if text.trim_start().starts_with('{') {
                    let envelope: Value =
                        serde_json::from_str(&text).map_err(|_| INVALID_RECORD)?;
                    if envelope["type"] == "e2ee_ready" {
                        return Ok(None);
                    }
                    return Err(INVALID_RECORD);
                }
                STANDARD
                    .decode(text.as_bytes())
                    .map_err(|_| INVALID_RECORD)?
                    .into()
            }
            Message::Binary(wire) => wire,
            other => return Ok(Some(other)),
        };
        let mut remaining = wire.as_ref();
        let need_plain = wire.len().min(MAX_CHUNK + CHUNK_HEADER_LEN);
        if self.rx_plain.len() < need_plain {
            self.rx_plain.resize(need_plain, 0);
        }
        let plaintext = &mut self.rx_plain[..need_plain];
        let mut text = Vec::new();
        let mut expected = None;
        let mut index = 0;
        while let Some((prefix, rest)) = remaining.split_first_chunk::<2>() {
            let size = u16::from_be_bytes(*prefix) as usize;
            let (encrypted, tail) = rest.split_at_checked(size).ok_or(INVALID_RECORD)?;
            let size = self
                .noise
                .read_message(encrypted, plaintext)
                .map_err(|_| INVALID_RECORD)?;
            let (header, data) = plaintext[..size]
                .split_first_chunk::<CHUNK_HEADER_LEN>()
                .ok_or(INVALID_RECORD)?;
            let total = u32::from_be_bytes(header[2..6].try_into().unwrap()) as usize;
            let count = total.div_ceil(MAX_CHUNK).max(1);
            if header[0] > 1
                || index >= count
                || header[1] != flags(index, count)
                || expected.is_some_and(|previous| previous != (header[0], total))
                || data.len() != total.saturating_sub(text.len()).min(MAX_CHUNK)
            {
                return Err(INVALID_RECORD);
            }
            if index == 0 {
                if wire.len() != total + count * CHUNK_OVERHEAD {
                    return Err(INVALID_RECORD);
                }
                text.reserve_exact(total);
                expected = Some((header[0], total));
            }
            text.extend_from_slice(data);
            remaining = tail;
            index += 1;
        }
        let Some((kind, total)) = expected else {
            return Err(INVALID_RECORD);
        };
        if !remaining.is_empty() || total != text.len() {
            return Err(INVALID_RECORD);
        }
        if kind == 1 {
            Ok(Some(Message::Binary(text.into())))
        } else {
            String::from_utf8(text)
                .map(|text| Some(Message::Text(text.into())))
                .map_err(|_| INVALID_RECORD)
        }
    }
}

fn flags(index: usize, count: usize) -> u8 {
    u8::from(index == 0) | (u8::from(index == count - 1) << 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
    use tokio_tungstenite::{accept_async, connect_async};

    #[tokio::test]
    async fn relay_closes_with_distinct_offline_and_key_mismatch_errors() {
        for (code, reason, action) in [
            (
                CloseCode::Restart,
                "Server disconnected",
                "Check that the host is online",
            ),
            (
                CloseCode::Policy,
                "E2EE re-handshake key mismatch",
                "try a fresh pairing link",
            ),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let peer = async {
                let (stream, _) = listener.accept().await.unwrap();
                let mut socket = accept_async(stream).await.unwrap();
                assert!(matches!(socket.next().await, Some(Ok(Message::Text(_)))));
                socket
                    .close(Some(CloseFrame {
                        code,
                        reason: reason.into(),
                    }))
                    .await
                    .unwrap();
            };
            let client = async {
                let key = Builder::new("Noise_NK_25519_ChaChaPoly_SHA256".parse().unwrap())
                    .generate_keypair()
                    .unwrap();
                let (mut socket, _) = connect_async(format!("ws://{address}")).await.unwrap();
                let result = Channel::open(&mut socket, &key.public.try_into().unwrap()).await;
                assert!(matches!(result, Err(error) if error.contains(action)));
            };
            time::timeout(Duration::from_secs(2), async {
                tokio::join!(client, peer);
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn pairing_requires_a_protected_handshake() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let hello = socket.next().await.unwrap().unwrap().into_text().unwrap();
            let hello: Value = serde_json::from_str(&hello).unwrap();
            assert_eq!(hello["type"], "e2ee_hello");
            assert_eq!(hello["protected"]["v"], 1);
            socket
                .send(Message::Text(r#"{"type":"e2ee_ready"}"#.into()))
                .await
                .unwrap();
        });
        let daemon_key = Builder::new("Noise_NK_25519_ChaChaPoly_SHA256".parse().unwrap())
            .generate_keypair()
            .unwrap();
        let (mut socket, _) = connect_async(format!("ws://{address}")).await.unwrap();
        assert!(matches!(
            Channel::open(&mut socket, &daemon_key.public.try_into().unwrap()).await,
            Err(error) if error.contains("Update the daemon on the host")
        ));
        peer.await.unwrap();
    }
}
