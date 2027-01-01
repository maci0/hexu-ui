use hexu_endpoint_api::{
    ENDPOINT, Endpoint, EndpointDisposition, EndpointResolver, ParseError, Relay,
};
use hexu_endpoint_plugin::EndpointPlugin;
use hexu_navigation_api::terminal::{TERMINAL_KEYS, TerminalKeys};
use hexu_navigation_api::{NAVIGATION, NavigationCatalog};
use hexu_navigation_plugin::{NavigationPlugin, TerminalKeysPlugin};
use hexu_plugin_api::{
    host::{Catalog, Context, Exports, Plugin},
    registry::{Deployment, Registry},
};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;
use std::{io, sync::LazyLock};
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
    disposition: EndpointDisposition,
}

impl From<Endpoint> for Connection {
    fn from(endpoint: Endpoint) -> Self {
        Self {
            url: endpoint.url,
            relay: endpoint.relay,
            disposition: endpoint.disposition,
        }
    }
}

struct Ui;

impl Plugin for Ui {
    fn id(&self) -> &'static str {
        "ui"
    }

    fn mount(&self, context: Context<'_>) -> io::Result<Exports> {
        context.require(ENDPOINT)?;
        context.require(NAVIGATION)?;
        context.require(TERMINAL_KEYS)?;
        Ok(Exports::default())
    }
}

const PROFILE: &str = include_str!("endpoint-plugins.json");

fn start(profile: Deployment) -> io::Result<Registry<Exports>> {
    let mut catalog = Catalog::default();
    catalog.register(EndpointPlugin)?;
    catalog.register(NavigationPlugin)?;
    catalog.register(TerminalKeysPlugin)?;
    catalog.register(Ui)?;
    catalog
        .start(profile)
        .map_err(|error| io::Error::other(format!("{error:?}")))
}

static HOST: LazyLock<Option<Registry<Exports>>> = LazyLock::new(|| {
    serde_json::from_str(PROFILE)
        .map_err(io::Error::from)
        .and_then(start)
        .map_err(|error| log::error!("UI plugin initialization failed: {error}"))
        .ok()
});

struct Services {
    endpoint: &'static dyn EndpointResolver,
    navigation: &'static dyn NavigationCatalog,
    terminal_keys: &'static dyn TerminalKeys,
}

static SERVICES: LazyLock<Option<Services>> = LazyLock::new(|| {
    let host = HOST.as_ref()?;
    Some(Services {
        endpoint: host.lookup("ui", ENDPOINT)?,
        navigation: host.lookup("ui", NAVIGATION)?,
        terminal_keys: host.lookup("ui", TERMINAL_KEYS)?,
    })
});

pub(crate) fn endpoint_resolver() -> Result<&'static dyn EndpointResolver, &'static str> {
    SERVICES
        .as_ref()
        .map(|services| services.endpoint)
        .ok_or("Endpoint parser is unavailable")
}

pub(crate) fn navigation_catalog() -> Result<&'static dyn NavigationCatalog, &'static str> {
    SERVICES
        .as_ref()
        .map(|services| services.navigation)
        .ok_or("Workspace navigation is unavailable")
}

pub(crate) fn terminal_keys() -> Result<&'static dyn TerminalKeys, &'static str> {
    SERVICES
        .as_ref()
        .map(|services| services.terminal_keys)
        .ok_or("Terminal key controls are unavailable")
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
        .map_err(|_| "Connection timed out")?
        .map_err(|error| error.to_string())
    }

    pub fn parse(input: &str) -> Result<Self, &'static str> {
        endpoint_resolver()?
            .parse(input)
            .map(Self::from)
            .map_err(ParseError::as_str)
    }

    /// The server ID in the address of a relay without the daemon key. A relay drops such clients.
    pub fn keyless_relay_server(&self) -> Option<&str> {
        match &self.disposition {
            EndpointDisposition::KeylessRelay { server_id } => Some(server_id),
            _ => None,
        }
    }

    pub fn rememberable(&self) -> bool {
        matches!(self.disposition, EndpointDisposition::Rememberable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{
        Engine,
        engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    };
    use hexu_plugin_api::lifecycle::Blocker;
    use serde_json::json;

    #[test]
    fn endpoint_profile_requires_a_live_compatible_provider() {
        let mut registry = start(serde_json::from_str(PROFILE).unwrap()).unwrap();
        assert_eq!(registry.blockers("endpoint"), [Blocker::RequiredBy("ui")]);
        assert!(!registry.unload("ui"));
        assert!(!registry.unload("endpoint"));
        assert!(registry.lookup("ui", ENDPOINT).is_some());
        assert!(registry.lookup("endpoint", ENDPOINT).is_none());

        let mut profile: Deployment = serde_json::from_str(PROFILE).unwrap();
        profile
            .instances
            .retain(|instance| instance.id != "endpoint");
        assert!(start(profile).is_err());

        let mut profile: Deployment = serde_json::from_str(PROFILE).unwrap();
        let consumer = profile
            .instances
            .iter_mut()
            .find(|instance| instance.id == "ui")
            .unwrap();
        consumer
            .needs
            .get_mut("connectivity.endpoint")
            .unwrap()
            .version = 2.try_into().unwrap();
        assert!(start(profile).is_err());
    }

    #[test]
    fn navigation_profile_requires_a_live_compatible_provider() {
        let mut registry = start(serde_json::from_str(PROFILE).unwrap()).unwrap();
        assert_eq!(registry.blockers("navigation"), [Blocker::RequiredBy("ui")]);
        assert!(!registry.unload("navigation"));
        assert!(registry.lookup("ui", NAVIGATION).is_some());
        assert!(registry.lookup("endpoint", NAVIGATION).is_none());
        assert!(std::ptr::eq(
            navigation_catalog().unwrap(),
            navigation_catalog().unwrap(),
        ));

        let mut profile: Deployment = serde_json::from_str(PROFILE).unwrap();
        profile
            .instances
            .retain(|instance| instance.id != "navigation");
        let Err(error) = start(profile) else {
            panic!("UI started without a navigation provider");
        };
        assert!(error.to_string().contains("workspace.navigation"));

        let mut profile: Deployment = serde_json::from_str(PROFILE).unwrap();
        let provider = profile
            .instances
            .iter_mut()
            .find(|instance| instance.id == "navigation")
            .unwrap();
        *provider.provides.get_mut("workspace.navigation").unwrap() = 2.try_into().unwrap();
        let Err(error) = start(profile) else {
            panic!("UI started with an incompatible navigation provider");
        };
        assert!(error.to_string().contains("workspace.navigation"));

        let mut profile: Deployment = serde_json::from_str(PROFILE).unwrap();
        let consumer = profile
            .instances
            .iter_mut()
            .find(|instance| instance.id == "ui")
            .unwrap();
        consumer.needs.remove("workspace.navigation").unwrap();
        let Err(error) = start(profile) else {
            panic!("UI started without declaring navigation as required");
        };
        assert!(error.to_string().contains("workspace.navigation"));
    }

    #[test]
    fn terminal_keys_profile_requires_a_live_compatible_provider() {
        let mut registry = start(serde_json::from_str(PROFILE).unwrap()).unwrap();
        assert_eq!(
            registry.blockers("terminal-keys"),
            [Blocker::RequiredBy("ui")]
        );
        assert!(!registry.unload("terminal-keys"));
        assert!(registry.lookup("ui", TERMINAL_KEYS).is_some());
        assert!(registry.lookup("endpoint", TERMINAL_KEYS).is_none());
        assert!(std::ptr::eq(
            terminal_keys().unwrap(),
            terminal_keys().unwrap(),
        ));

        let mut profile: Deployment = serde_json::from_str(PROFILE).unwrap();
        profile
            .instances
            .retain(|instance| instance.id != "terminal-keys");
        let Err(error) = start(profile) else {
            panic!("UI started without a terminal keys provider");
        };
        assert!(error.to_string().contains("terminal.keys"));

        let mut profile: Deployment = serde_json::from_str(PROFILE).unwrap();
        let provider = profile
            .instances
            .iter_mut()
            .find(|instance| instance.id == "terminal-keys")
            .unwrap();
        *provider.provides.get_mut("terminal.keys").unwrap() = 2.try_into().unwrap();
        let Err(error) = start(profile) else {
            panic!("UI started with an incompatible terminal keys provider");
        };
        assert!(error.to_string().contains("terminal.keys"));

        let mut profile: Deployment = serde_json::from_str(PROFILE).unwrap();
        let consumer = profile
            .instances
            .iter_mut()
            .find(|instance| instance.id == "ui")
            .unwrap();
        consumer.needs.remove("terminal.keys").unwrap();
        let Err(error) = start(profile) else {
            panic!("UI started without declaring terminal keys as required");
        };
        assert!(error.to_string().contains("terminal.keys"));
    }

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
        let target =
            Connection::parse("wss://relay.example:443/ws?serverId=srv_b&role=client&v=2").unwrap();
        assert_eq!(target.keyless_relay_server(), Some("srv_b"));
        let key = STANDARD.encode([17; 32]);
        for url in [
            "wss://host/ws?serverId=srv_b",
            "ws://localhost:6767/ws",
            &format!("relay://relay.example:443/srv_b?key={key}&ssl=true"),
        ] {
            let target = Connection::parse(url).unwrap();
            assert!(target.keyless_relay_server().is_none());
        }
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
