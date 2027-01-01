//! Browser URL, query parameter, renderer preference, and initial theme helpers.

use crate::theme::ThemeKind;
use url::Url;

/// Preferred graphics backend requested via `?renderer=...`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RendererPreference {
    /// Start directly on fast opaque WebGL2, falling back to WebGPU if WebGL2 is unavailable.
    #[default]
    Auto,
    /// Require WebGPU without falling back to WebGL2.
    WebGpuOnly,
    /// Skip WebGPU and start directly on WebGL2.
    WebGl2Only,
}

/// Derives the default same-origin Paseo WebSocket URL from a page location.
///
/// `http:` maps to `ws://<host>/ws`; `https:` maps to `wss://<host>/ws`.
/// Returns `None` if `host` is empty or the protocol is unsupported.
pub fn derive_same_origin_ws_url(protocol: &str, host: &str) -> Option<String> {
    let host = host.trim();
    if host.is_empty() {
        return None;
    }
    let scheme = match protocol.trim().to_ascii_lowercase().as_str() {
        "https:" | "https" => "wss",
        "http:" | "http" => "ws",
        _ => return None,
    };
    let candidate = format!("{scheme}://{host}/ws");
    normalize_ws_url(&candidate).ok()
}

/// Extracts an optional query parameter from a page query string.
pub fn query_param(search: &str, key: &str) -> Option<String> {
    let query = search.strip_prefix('?').unwrap_or(search);
    if query.is_empty() {
        return None;
    }
    let parsed = Url::parse(&format!("http://localhost/?{query}")).ok()?;
    parsed
        .query_pairs()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .filter(|v| !v.trim().is_empty())
}

/// Resolves the initial daemon WebSocket URL from browser location parts.
///
/// Priority:
/// 1. Valid `?url=` query parameter (`ws://`, `wss://`, `http://`, `https://`, or bare `host:port`).
/// 2. Same-origin derived URL (`ws://<host>/ws` or `wss://<host>/ws`).
/// 3. Fallback `ws://127.0.0.1:6767/ws` when opened from a non-HTTP origin such as `file:`.
pub fn resolve_initial_ws_url(protocol: &str, host: &str, search: &str) -> String {
    if let Some(override_url) = query_param(search, "url")
        && let Ok(normalized) = normalize_ws_url(&override_url)
    {
        return normalized;
    }
    derive_same_origin_ws_url(protocol, host).unwrap_or_else(|| "ws://127.0.0.1:6767/ws".to_owned())
}

/// Tells whether `?demo` or `?demo=1` asks for the simulated server. `?demo=0` does not.
pub fn wants_demo(search: &str) -> bool {
    let query = search.strip_prefix('?').unwrap_or(search);
    url::form_urlencoded::parse(query.as_bytes())
        .any(|(key, value)| key == "demo" && !matches!(value.as_ref(), "0" | "false"))
}

/// Parses an optional `?renderer=auto|webgpu|webgl|webgl2` query parameter.
pub fn resolve_renderer_preference(search: &str) -> RendererPreference {
    match query_param(search, "renderer")
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("webgpu" | "wgpu") => RendererPreference::WebGpuOnly,
        Some("webgl" | "webgl2" | "glow") => RendererPreference::WebGl2Only,
        _ => RendererPreference::Auto,
    }
}

/// Parses an optional `?theme=...` query parameter using every desktop `ThemeKind` alias.
/// Defaults to `ThemeKind::Light` so the hosted web demo matches the default showcase look.
pub fn resolve_initial_theme(search: &str) -> ThemeKind {
    query_param(search, "theme")
        .as_deref()
        .map(str::trim)
        .and_then(ThemeKind::from_name)
        .unwrap_or(ThemeKind::Light)
}

/// Validates and normalizes a user-supplied Paseo daemon URL into `ws://` or `wss://`.
///
/// Appends `/ws` when the path is empty or `/`.
pub fn normalize_ws_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(
            "Enter a daemon WebSocket URL (for example, ws://127.0.0.1:6767/ws).".into(),
        );
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("ws://{trimmed}")
    };
    let mut parsed =
        Url::parse(&with_scheme).map_err(|err| format!("Invalid daemon URL: {err}"))?;
    match parsed.scheme() {
        "ws" | "wss" => {}
        "http" => {
            parsed
                .set_scheme("ws")
                .map_err(|()| "Could not convert http URL to ws".to_owned())?;
        }
        "https" => {
            parsed
                .set_scheme("wss")
                .map_err(|()| "Could not convert https URL to wss".to_owned())?;
        }
        other => {
            return Err(format!(
                "Unsupported URL scheme '{other}'. Use ws:// or wss://."
            ));
        }
    }
    if parsed.host_str().is_none_or(|h| h.is_empty()) {
        return Err("Daemon URL is missing a host.".into());
    }
    if parsed.path().is_empty() || parsed.path() == "/" {
        parsed.set_path("/ws");
    }
    Ok(parsed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_same_origin_ws_and_wss_urls() {
        assert_eq!(
            derive_same_origin_ws_url("http:", "127.0.0.1:6767").as_deref(),
            Some("ws://127.0.0.1:6767/ws")
        );
        assert_eq!(
            derive_same_origin_ws_url("https:", "paseo.example.com").as_deref(),
            Some("wss://paseo.example.com/ws")
        );
        assert_eq!(derive_same_origin_ws_url("file:", ""), None);
        assert_eq!(derive_same_origin_ws_url("ftp:", "example.com"), None);
    }

    #[test]
    fn resolves_query_override_before_same_origin() {
        assert_eq!(
            resolve_initial_ws_url(
                "http:",
                "localhost:4173",
                "?url=wss%3A%2F%2Fremote.example.com%3A6767%2Fws"
            ),
            "wss://remote.example.com:6767/ws"
        );
        assert_eq!(
            resolve_initial_ws_url("https:", "paseo.internal", ""),
            "wss://paseo.internal/ws"
        );
        assert_eq!(
            resolve_initial_ws_url("https:", "paseo.internal", "?url=http://127.0.0.1:9999"),
            "ws://127.0.0.1:9999/ws"
        );
    }

    #[test]
    fn normalizes_user_entered_urls() {
        assert_eq!(
            normalize_ws_url("127.0.0.1:6767").unwrap(),
            "ws://127.0.0.1:6767/ws"
        );
        assert_eq!(
            normalize_ws_url("https://host.local:7000").unwrap(),
            "wss://host.local:7000/ws"
        );
        assert!(normalize_ws_url("").is_err());
        assert!(normalize_ws_url("javascript:alert(1)").is_err());
    }

    #[test]
    fn demo_needs_its_query_parameter() {
        for on in ["?demo", "?demo=1", "?renderer=webgl2&demo"] {
            assert!(wants_demo(on), "{on}");
        }
        for off in ["", "?demo=0", "?demo=false", "?url=ws://demo/ws", "?demos"] {
            assert!(!wants_demo(off), "{off}");
        }
    }

    #[test]
    fn parses_renderer_preference_query_param() {
        assert_eq!(resolve_renderer_preference(""), RendererPreference::Auto);
        assert_eq!(
            resolve_renderer_preference("?renderer=webgpu"),
            RendererPreference::WebGpuOnly
        );
        assert_eq!(
            resolve_renderer_preference("?renderer=webgl2"),
            RendererPreference::WebGl2Only
        );
    }

    #[test]
    fn parses_all_desktop_theme_query_params() {
        assert_eq!(resolve_initial_theme(""), ThemeKind::Light);
        assert_eq!(resolve_initial_theme("?demo"), ThemeKind::Light);
        assert_eq!(resolve_initial_theme("?demo&theme=dark"), ThemeKind::HexuDark);
        assert_eq!(resolve_initial_theme("?demo&theme=midnight"), ThemeKind::Midnight);
        assert_eq!(resolve_initial_theme("?demo&theme=liquid-glass"), ThemeKind::LiquidGlass);
        assert_eq!(resolve_initial_theme("?demo&theme=vista-aero"), ThemeKind::VistaAero);
        assert_eq!(resolve_initial_theme("?demo&theme=win2k"), ThemeKind::Windows2000);
        assert_eq!(resolve_initial_theme("?demo&theme=winxp"), ThemeKind::WinXp);
        assert_eq!(resolve_initial_theme("?demo&theme=macos9"), ThemeKind::MacOs9);
    }
}
