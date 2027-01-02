use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
};
use percent_encoding::percent_decode_str;
use serde::Deserialize;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{
        Error,
        client::IntoClientRequest,
        http::{HeaderValue, header::SEC_WEBSOCKET_PROTOCOL},
        protocol::WebSocketConfig,
    },
};
use url::Url;

pub struct Connection {
    pub url: Url,
    pub relay: Option<Relay>,
}

pub struct Relay {
    pub key: [u8; 32],
    pub password: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Offer {
    v: u8,
    server_id: String,
    daemon_public_key_b64: String,
    relay: RelayOffer,
    #[serde(rename = "minimumSecurityMode")]
    _minimum_security_mode: Option<SecurityMode>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum SecurityMode {
    Protected,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelayOffer {
    endpoint: String,
    use_tls: Option<bool>,
    route_id: Option<String>,
}

#[cfg(not(target_arch = "wasm32"))]
const TURBOPASEO_WS_PROTOCOL: &str = "turbopaseo";

#[cfg(not(target_arch = "wasm32"))]
pub const MISSING_RELAY_KEY: &str =
    "This relay host is missing its encryption key. Re-pair the host or paste its pairing link in Connection settings.";

impl Connection {
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn open_socket(
        &self,
        config: Option<WebSocketConfig>,
        disable_nagle: bool,
    ) -> Result<crate::relay::Socket, String> {
        if self.keyless_relay_server().is_some() {
            return Err(MISSING_RELAY_KEY.into());
        }
        if self.relay.is_some() {
            return tokio::time::timeout(
                Duration::from_secs(12),
                connect_async_with_config(self.url.as_str(), config, disable_nagle),
            )
            .await
            .map_err(|_| "The relay did not answer. Check your internet connection and retry.")?
            .map(|(socket, _)| socket)
            .map_err(|error| match error {
                Error::Http(response) => format!(
                    "The relay refused the connection (HTTP {}). Check the relay address and retry.",
                    response.status().as_u16(),
                ),
                _ => "Could not reach the relay. Check the relay address and your internet connection.".into(),
            });
        }

        tokio::time::timeout(Duration::from_secs(12), async {
            let mut request = self.url.as_str().into_client_request()?;
            request.headers_mut().insert(
                SEC_WEBSOCKET_PROTOCOL,
                HeaderValue::from_static(TURBOPASEO_WS_PROTOCOL),
            );
            match connect_async_with_config(request, config, disable_nagle).await {
                // Legacy daemons may echo unknown subprotocols.
                Ok((socket, response))
                    if response
                        .headers()
                        .get("x-turbopaseo-protocol")
                        .is_some_and(|v| v == "1" || v == "3") =>
                {
                    return Ok(socket);
                }
                Ok(_) | Err(Error::Protocol(_) | Error::Http(_)) => {}
                Err(error) => return Err(error),
            }
            connect_async_with_config(self.url.as_str(), config, disable_nagle)
                .await
                .map(|(socket, _)| socket)
        })
        .await
        .map_err(|_| "Connection timed out. Check the address and that the host is reachable.")?
        .map_err(|error| error.to_string())
    }

    pub fn parse(input: &str) -> Result<Self, &'static str> {
        let input = input.trim();
        if let Some((_, encoded)) = input.split_once("#offer=") {
            return Self::from_offer(encoded).ok_or("Invalid pairing link");
        }
        if let Some((_, encoded)) = input.split_once("#connect=") {
            let uri = percent_decode_str(encoded)
                .decode_utf8()
                .map_err(|_| "Invalid pairing link")?;
            return Self::from_relay_uri(&uri).ok_or("Invalid pairing link");
        }
        if input.starts_with("relay://") {
            return Self::from_relay_uri(input).ok_or("Invalid relay URL");
        }
        let url = Url::parse(input).map_err(|_| "Enter a WebSocket URL or pairing link")?;
        if !matches!(url.scheme(), "ws" | "wss")
            || !valid_authority(&url)
            || url.fragment().is_some()
        {
            return Err("Enter a WebSocket URL or pairing link");
        }
        Ok(Self { url, relay: None })
    }

    /// The server ID in the address of a relay without the daemon key. A relay drops such clients.
    pub fn keyless_relay_server(&self) -> Option<String> {
        if self.relay.is_some() {
            return None;
        }
        let query = |name: &str| {
            let (_, value) = self.url.query_pairs().find(|(key, _)| key == name)?;
            Some(value.into_owned())
        };
        query("serverId").filter(|_| query("role").as_deref() == Some("client"))
    }

    pub fn rememberable(&self) -> bool {
        self.relay.is_none() && self.url.query().is_none()
    }

    fn from_offer(encoded: &str) -> Option<Self> {
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded)
            .or_else(|_| URL_SAFE.decode(encoded))
            .ok()?;
        let Offer {
            v,
            server_id,
            daemon_public_key_b64,
            relay,
            ..
        } = serde_json::from_slice(&bytes).ok()?;
        if server_id.trim().is_empty() {
            return None;
        }
        let route = match v {
            2 => server_id.as_str(),
            3 => relay
                .route_id
                .as_deref()
                .filter(|route| valid_route_id(route))?,
            _ => return None,
        };
        let endpoint = Url::parse(&format!("relay://{}", relay.endpoint)).ok()?;
        if !matches!(endpoint.path(), "" | "/") || endpoint.query().is_some() {
            return None;
        }
        let use_tls = relay.use_tls.unwrap_or(endpoint.port() == Some(443));
        Self::relay(endpoint, route, use_tls, &daemon_public_key_b64, None)
    }

    fn from_relay_uri(input: &str) -> Option<Self> {
        let endpoint = Url::parse(input).ok()?;
        let server_id = percent_decode_str(endpoint.path().strip_prefix('/')?)
            .decode_utf8()
            .ok()?
            .into_owned();
        if server_id.trim().is_empty() || server_id.contains('/') {
            return None;
        }
        let mut key = None;
        let mut route = None;
        let mut password = None;
        let mut tls = false;
        for (name, value) in endpoint.query_pairs() {
            match name.as_ref() {
                "route" if route.is_none() && valid_route_id(&value) => {
                    route = Some(value.into_owned())
                }
                "route" => return None,
                "key" if key.is_none() => key = Some(value.into_owned()),
                "key" => return None,
                "password" if !value.is_empty() => password = Some(value.into_owned()),
                "ssl" => tls = value == "true",
                "security" if value != "protected" => return None,
                _ => {}
            }
        }
        Self::relay(
            endpoint,
            route.as_deref().unwrap_or(&server_id),
            tls,
            &key?,
            password,
        )
    }

    fn relay(
        endpoint: Url,
        route: &str,
        tls: bool,
        key: &str,
        password: Option<String>,
    ) -> Option<Self> {
        if endpoint.scheme() != "relay"
            || !valid_authority(&endpoint)
            || endpoint.fragment().is_some()
        {
            return None;
        }
        let host = endpoint.host_str()?;
        let port = endpoint.port().filter(|port| *port != 0)?;
        let scheme = if tls { "wss" } else { "ws" };
        let mut url = Url::parse(&format!("{scheme}://{host}:{port}/ws")).ok()?;
        url.query_pairs_mut()
            .append_pair("serverId", route)
            .append_pair("role", "client")
            .append_pair("v", "2");
        let key = STANDARD
            .decode(key)
            .or_else(|_| STANDARD_NO_PAD.decode(key))
            .or_else(|_| URL_SAFE.decode(key))
            .or_else(|_| URL_SAFE_NO_PAD.decode(key))
            .ok()?
            .try_into()
            .ok()?;
        Some(Self {
            url,
            relay: Some(Relay { key, password }),
        })
    }
}

fn valid_authority(url: &Url) -> bool {
    url.host_str().is_some() && url.username().is_empty() && url.password().is_none()
}

fn valid_route_id(route: &str) -> bool {
    route.strip_prefix("rt-").is_some_and(|id| {
        id.len() == 52
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || matches!(b, b'2'..=b'7'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn relay_upgrades_once_without_a_subprotocol() {
        use futures_util::StreamExt;
        use tokio::net::TcpListener;
        use tokio_tungstenite::{
            accept_hdr_async,
            tungstenite::handshake::server::{Request, Response},
        };

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("relay://{}/daemon?key={}", listener.local_addr().unwrap(), STANDARD.encode([17; 32]));
        let client = async {
            let mut socket = Connection::parse(&url).unwrap().open_socket(None, false).await.unwrap();
            socket.close(None).await.unwrap();
        };
        let server = async {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = accept_hdr_async(stream, |request: &Request, response: Response| {
                assert!(!request.headers().contains_key(SEC_WEBSOCKET_PROTOCOL));
                Ok(response)
            }).await.unwrap();
            tokio::select! {
                frame = socket.next() => assert!(matches!(frame, Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_))))),
                _ = listener.accept() => panic!("relay received a second connection"),
            }
        };
        tokio::time::timeout(Duration::from_secs(2), async { tokio::join!(client, server); })
            .await.unwrap();
    }

    #[tokio::test]
    async fn prefers_turbopaseo_and_retries_legacy_upgrades() {
        use tokio::net::TcpListener;
        use tokio_tungstenite::{
            accept_async, accept_hdr_async,
            tungstenite::handshake::server::{Request, Response},
        };

        for (echoes_protocol, confirms_turbopaseo) in [(true, true), (true, false), (false, false)]
        {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("ws://{}/ws", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                accept_hdr_async(stream, |request: &Request, mut response: Response| {
                    assert_eq!(
                        request.headers()[SEC_WEBSOCKET_PROTOCOL],
                        TURBOPASEO_WS_PROTOCOL
                    );
                    if echoes_protocol {
                        response.headers_mut().insert(
                            SEC_WEBSOCKET_PROTOCOL,
                            HeaderValue::from_static(TURBOPASEO_WS_PROTOCOL),
                        );
                    }
                    if confirms_turbopaseo {
                        response
                            .headers_mut()
                            .insert("x-turbopaseo-protocol", HeaderValue::from_static("1"));
                    }
                    Ok(response)
                })
                .await
                .unwrap();

                if !confirms_turbopaseo {
                    let (stream, _) = listener.accept().await.unwrap();
                    accept_async(stream).await.unwrap();
                }
            });
            let connection = Connection::parse(&url).unwrap();
            connection.open_socket(None, false).await.unwrap();
            server.await.unwrap();
        }
    }

    #[test]
    fn only_relay_addresses_without_a_key_are_keyless() {
        let server = |url: &str| Connection::parse(url).unwrap().keyless_relay_server();
        assert_eq!(server("wss://relay.example:443/ws?serverId=srv_b&role=client&v=2").as_deref(), Some("srv_b"));
        assert_eq!(server("wss://host/ws?serverId=srv_b"), None);
        assert_eq!(server("ws://localhost:6767/ws"), None);
        let key = STANDARD.encode([17; 32]);
        assert_eq!(server(&format!("relay://relay.example:443/srv_b?key={key}&ssl=true")), None);
    }

    #[test]
    fn pairing_offers_use_the_correct_relay_route() {
        for v in [2, 3] {
            let route = format!("rt-{}", "a".repeat(52));
            let key = [17; 32];
            let offer = json!({
                "v": v, "serverId": "daemon", "daemonPublicKeyB64": STANDARD.encode(key),
                "relay": { "endpoint": "relay.example:443", "routeId": route },
                "minimumSecurityMode": "protected",
            });
            let link = format!(
                "https://app.paseo.sh/#offer={}",
                URL_SAFE_NO_PAD.encode(offer.to_string())
            );
            let target = Connection::parse(&link).unwrap();
            assert!(!target.rememberable());
            assert_eq!(target.url.scheme(), "wss");
            assert_eq!(target.url.path(), "/ws");
            assert_eq!(
                target
                    .url
                    .query_pairs()
                    .find(|(name, _)| name == "serverId")
                    .unwrap()
                    .1,
                if v == 2 { "daemon" } else { &route }
            );
            assert_eq!(target.relay.unwrap().key, key);
        }
    }

    #[test]
    fn relay_credentials_stay_out_of_the_websocket_url() {
        let key = STANDARD.encode([17; 32]);
        let uri = format!("relay://[::1]:6767/daemon?key={key}&password=do%2Bnot%2Bsave");
        let link = format!(
            "paseo://pair#connect={}",
            percent_encoding::utf8_percent_encode(&uri, percent_encoding::NON_ALPHANUMERIC)
        );
        let target = Connection::parse(&link).unwrap();
        assert_eq!(
            target.url.as_str(),
            "ws://[::1]:6767/ws?serverId=daemon&role=client&v=2"
        );
        assert_eq!(
            target.relay.unwrap().password.as_deref(),
            Some("do+not+save")
        );
        assert!(Connection::parse("https://app.paseo.sh/#offer=invalid").is_err());
        assert!(Connection::parse("ws://user:password@host/ws").is_err());
        assert!(Connection::parse("wss://host/ws").unwrap().rememberable());
    }
}
