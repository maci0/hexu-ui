//! Browser URL, query parameter, renderer preference, viewport layout, and initial theme helpers.

use crate::theme::ThemeKind;

/// Viewport width breakpoints used to size side panels on desktop, tablet, and narrow browsers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewportBucket {
    /// Wide desktop viewport (`>= 1180` logical px): both sidebar and Explorer fit comfortably.
    Wide,
    /// Medium viewport (`760..1180` logical px): sidebar and conversation fit comfortably.
    Medium,
    /// Narrow / mobile browser viewport (`< 760` logical px): conversation takes focus by default.
    Narrow,
}

impl ViewportBucket {
    pub const WIDE_MIN_PX: f32 = 1180.0;
    pub const MEDIUM_MIN_PX: f32 = 760.0;

    pub fn from_width(width: f32) -> Self {
        if !width.is_finite() || width >= Self::WIDE_MIN_PX {
            Self::Wide
        } else if width >= Self::MEDIUM_MIN_PX {
            Self::Medium
        } else {
            Self::Narrow
        }
    }
}

/// Computes initial `(show_left_sidebar, show_right_explorer)` visibility for a browser width.
pub fn initial_panel_visibility_for_width(width: f32) -> (bool, bool) {
    match ViewportBucket::from_width(width) {
        ViewportBucket::Wide => (true, true),
        ViewportBucket::Medium => (true, false),
        ViewportBucket::Narrow => (false, false),
    }
}

/// Reconciles side panel visibility when the browser viewport crosses a breakpoint downward or
/// while operating on a narrow viewport where both side panels cannot fit at once.
///
/// Returns the updated `ViewportBucket` to store for the next frame.
pub fn reconcile_panels_for_viewport(
    prev_bucket: ViewportBucket,
    width: f32,
    prev_left: bool,
    prev_right: bool,
    show_left: &mut bool,
    show_right: &mut bool,
) -> ViewportBucket {
    let bucket = ViewportBucket::from_width(width);
    if bucket != prev_bucket {
        match (prev_bucket, bucket) {
            (ViewportBucket::Wide, ViewportBucket::Medium) => {
                if *show_left && *show_right {
                    *show_right = false;
                }
            }
            (ViewportBucket::Wide | ViewportBucket::Medium, ViewportBucket::Narrow) => {
                *show_left = false;
                *show_right = false;
            }
            _ => {}
        }
    } else if bucket == ViewportBucket::Narrow && *show_left && *show_right {
        // On narrow viewports keep sidebar and Explorer mutually exclusive so the conversation
        // never collapses to zero width when the user opens one while the other is visible.
        if !prev_left {
            *show_right = false;
        } else if !prev_right {
            *show_left = false;
        } else {
            *show_right = false;
        }
    }
    bucket
}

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

fn clean_query(search: &str) -> &str {
    let without_hash = search.split('#').next().unwrap_or(search);
    without_hash.strip_prefix('?').unwrap_or(without_hash)
}

/// Derives the default same-origin Hexu server WebSocket URL from a page location.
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

/// Extracts an optional non-empty query parameter from a page query string.
pub fn query_param(search: &str, key: &str) -> Option<String> {
    let query = clean_query(search);
    if query.is_empty() {
        return None;
    }
    url::form_urlencoded::parse(query.as_bytes())
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v.into_owned())
        .find(|v| !v.trim().is_empty())
}

/// Resolves the initial Hexu server WebSocket URL from browser location parts.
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

/// Tells whether `?demo` or `?demo=1` asks for the simulated server.
/// `?demo=0`, `?demo=false`, `?demo=no`, and `?demo=off` (case-insensitive) do not.
/// When `demo` appears more than once, the last occurrence wins.
pub fn wants_demo(search: &str) -> bool {
    let query = clean_query(search);
    let mut last: Option<String> = None;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if key == "demo" {
            last = Some(value.into_owned());
        }
    }
    let Some(value) = last else {
        return false;
    };
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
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

/// Validates and normalizes a user-supplied Hexu server URL into `ws://` or `wss://`.
///
/// Bare authorities default to `ws` on port `6767`, explicit `http`/`ws` and `https`/`wss`
/// normalize to `ws`/`wss` with standard scheme ports, empty or `/` paths normalize to `/ws`,
/// userinfo is stripped, and fragments or port `0` are rejected.
pub fn normalize_ws_url(raw: &str) -> Result<String, String> {
    crate::core_services::normalize_direct_ws(raw)
        .map(|endpoint| endpoint.url.to_string())
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Palette;

    #[test]
    fn derives_same_origin_ws_and_wss_urls() {
        assert_eq!(
            derive_same_origin_ws_url("http:", "127.0.0.1:6767").as_deref(),
            Some("ws://127.0.0.1:6767/ws")
        );
        assert_eq!(
            derive_same_origin_ws_url("https:", "hexu.example.com").as_deref(),
            Some("wss://hexu.example.com/ws")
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
            resolve_initial_ws_url("https:", "hexu.internal", ""),
            "wss://hexu.internal/ws"
        );
        assert_eq!(
            resolve_initial_ws_url("https:", "hexu.internal", "?url=http://127.0.0.1:9999"),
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
        for on in [
            "?demo",
            "?demo=1",
            "?demo=true",
            "?renderer=webgl2&demo",
            "?demo=0&demo=1",
            "?demo=1#section",
        ] {
            assert!(wants_demo(on), "{on}");
        }
        for off in [
            "",
            "?demo=0",
            "?demo=false",
            "?demo=FALSE",
            "?demo=off",
            "?demo=no",
            "?demo=false#section",
            "?demo=1&demo=0",
            "?url=ws://demo/ws",
            "?demos",
        ] {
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
            resolve_renderer_preference("?renderer=WGPU"),
            RendererPreference::WebGpuOnly
        );
        assert_eq!(
            resolve_renderer_preference("?renderer=webgl2"),
            RendererPreference::WebGl2Only
        );
        assert_eq!(
            resolve_renderer_preference("?renderer=glow"),
            RendererPreference::WebGl2Only
        );
    }

    #[test]
    fn parses_all_desktop_theme_query_params() {
        assert_eq!(resolve_initial_theme(""), ThemeKind::Light);
        assert_eq!(resolve_initial_theme("?demo"), ThemeKind::Light);
        assert_eq!(
            resolve_initial_theme("?theme=unknown-theme"),
            ThemeKind::Light
        );
        assert_eq!(
            resolve_initial_theme("?theme=&theme=midnight#top"),
            ThemeKind::Midnight
        );
        assert_eq!(resolve_initial_theme("?demo&theme=dark"), ThemeKind::PaseoDark);
        assert_eq!(resolve_initial_theme("?demo&theme=auto"), ThemeKind::Auto);
        assert_eq!(resolve_initial_theme("?demo&theme=midnight"), ThemeKind::Midnight);
        assert_eq!(resolve_initial_theme("?demo&theme=liquid-glass"), ThemeKind::LiquidGlass);
        assert_eq!(resolve_initial_theme("?demo&theme=vista-aero"), ThemeKind::VistaAero);
        assert_eq!(resolve_initial_theme("?demo&theme=win2k"), ThemeKind::Windows2000);
        assert_eq!(resolve_initial_theme("?demo&theme=winxp"), ThemeKind::WinXp);
        assert_eq!(resolve_initial_theme("?demo&theme=macos9"), ThemeKind::MacOs9);
    }

    #[test]
    fn reconciles_panels_across_responsive_breakpoints() {
        assert_eq!(initial_panel_visibility_for_width(1440.0), (true, true));
        assert_eq!(initial_panel_visibility_for_width(960.0), (true, false));
        assert_eq!(initial_panel_visibility_for_width(420.0), (false, false));

        // Shrinking from Wide to Medium collapses Explorer when both are open.
        let (mut left, mut right) = (true, true);
        let bucket = reconcile_panels_for_viewport(
            ViewportBucket::Wide,
            960.0,
            left,
            right,
            &mut left,
            &mut right,
        );
        assert_eq!(bucket, ViewportBucket::Medium);
        assert_eq!((left, right), (true, false));

        // Shrinking from Medium to Narrow collapses both panels.
        let bucket = reconcile_panels_for_viewport(
            bucket,
            480.0,
            left,
            right,
            &mut left,
            &mut right,
        );
        assert_eq!(bucket, ViewportBucket::Narrow);
        assert_eq!((left, right), (false, false));

        // On Narrow, opening Explorer while Sidebar is open closes Sidebar,
        // and opening Sidebar while Explorer is open closes Explorer.
        let mut last_panels = (true, false);
        left = true;
        right = true;
        let bucket = reconcile_panels_for_viewport(
            bucket,
            480.0,
            last_panels.0,
            last_panels.1,
            &mut left,
            &mut right,
        );
        assert_eq!(bucket, ViewportBucket::Narrow);
        assert_eq!((left, right), (false, true));
        last_panels = (left, right);

        // Next frame with no toggle stays on Explorer.
        let bucket = reconcile_panels_for_viewport(
            bucket,
            480.0,
            last_panels.0,
            last_panels.1,
            &mut left,
            &mut right,
        );
        assert_eq!((left, right), (false, true));

        // Now user opens Sidebar while Explorer is open -> Explorer closes.
        left = true;
        let bucket = reconcile_panels_for_viewport(
            bucket,
            480.0,
            last_panels.0,
            last_panels.1,
            &mut left,
            &mut right,
        );
        assert_eq!(bucket, ViewportBucket::Narrow);
        assert_eq!((left, right), (true, false));
    }

    #[test]
    fn html_host_theme_table_matches_every_builtin_theme() {
        let html = include_str!("../../web/index.html");
        let readme = include_str!("../../web/README.md");
        assert!(
            !html.contains('\u{2014}'),
            "web/index.html must not contain em dashes"
        );
        assert!(
            !readme.contains('\u{2014}'),
            "web/README.md must not contain em dashes"
        );

        let dark_start = html.find("var darkThemes = {").expect("darkThemes table");
        let light_start = html.find("var lightThemes = {").expect("lightThemes table");
        let light_end = html[light_start..]
            .find("};")
            .map(|i| light_start + i)
            .expect("end of lightThemes");
        let dark_block = &html[dark_start..light_start];
        let light_block = &html[light_start..light_end];

        for kind in ThemeKind::ALL {
            if kind == ThemeKind::Auto {
                continue;
            }
            let key: String = kind
                .name()
                .chars()
                .flat_map(char::to_lowercase)
                .map(|c| if c == 'é' { 'e' } else { c })
                .filter(|c| !matches!(c, ' ' | '-' | '_'))
                .collect();
            let bg = Palette::for_theme(kind).surface0;
            let expected_entry = format!("\"{key}\": \"#{:02x}{:02x}{:02x}\"", bg.r(), bg.g(), bg.b());
            if kind.is_dark() {
                assert!(
                    dark_block.contains(&expected_entry),
                    "missing dark theme entry {expected_entry} in web/index.html for {kind:?}"
                );
                assert!(
                    !light_block.contains(&format!("\"{key}\":")),
                    "dark theme {kind:?} must not appear in lightThemes"
                );
            } else {
                assert!(
                    light_block.contains(&expected_entry),
                    "missing light theme entry {expected_entry} in web/index.html for {kind:?}"
                );
                assert!(
                    !dark_block.contains(&format!("\"{key}\":")),
                    "light theme {kind:?} must not appear in darkThemes"
                );
            }
        }
    }
}
