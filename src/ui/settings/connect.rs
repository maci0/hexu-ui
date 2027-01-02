//! The "Connect another computer" card: hosts on the local network, and any host by its pairing link.

use super::*;
use crate::config::relay_key_fingerprint;
use crate::connection::Connection;
use crate::ui::widgets::busy_button;
use egui::Id;

const MISSING_KEY: &str = "This relay address has no encryption key, so it cannot connect. On the other computer, open \
    Settings, Connection, click “Copy pairing link”, and paste that link here.";
const INCOMPLETE: &str = "This pairing link is incomplete. Copy it again on the other computer.";
const WEB_PAGE: &str = "This is the address of a web page. Paste the pairing link of the other computer.";
const NOT_A_LINK: &str = "Paste a pairing link, or an address such as ws://192.168.1.20:6767/ws.";
/// The name of a host whose link does not say which computer it is.
const UNNAMED: &str = "Another computer";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Route {
    Relay(String),
    EncryptedLan,
    Tls,
    Plain,
}

/// Where a link leads, without its secrets.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    place: String,
    server_id: Option<String>,
    route: Route,
    fingerprint: Option<String>,
}

/// What is known about a pasted link before anything connects.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Preview {
    Empty,
    Invalid(&'static str),
    MissingKey,
    Ready(Target),
}

impl Preview {
    fn of(draft: &str) -> Self {
        let link = draft.trim();
        if link.is_empty() {
            return Self::Empty;
        }
        let lower = link.to_ascii_lowercase();
        if let Err(reason) = check_connection(link) {
            return if lower.starts_with("relay://") && !lower.contains("key=") {
                Self::MissingKey
            } else if lower.contains("#offer=") || lower.contains("#connect=") || lower.starts_with("relay://") {
                Self::Invalid(INCOMPLETE)
            } else if lower.starts_with("http://") || lower.starts_with("https://") {
                Self::Invalid(WEB_PAGE)
            } else if Connection::parse(link).is_ok() {
                Self::Invalid(reason)
            } else {
                Self::Invalid(NOT_A_LINK)
            };
        }
        let Ok(parsed) = Connection::parse(link) else {
            return Self::Invalid(NOT_A_LINK);
        };
        let host = parsed.url.host_str().unwrap_or_default();
        if parsed.relay.is_none() && (parsed.keyless_relay_server().is_some() || host.starts_with("relay.")) {
            return Self::MissingKey;
        }
        let address = || match parsed.url.port_or_known_default() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_owned(),
        };
        let is_lan = is_encrypted_lan(link, &parsed);
        // A version 3 offer names a route, not the server.
        let server_id = parsed.relay.as_ref().and_then(|_| {
            let (_, id) = parsed.url.query_pairs().find(|(name, _)| name == "serverId")?;
            (!id.starts_with("rt-")).then(|| id.into_owned())
        });
        let (place, route) = match &parsed.relay {
            Some(_) if is_lan => (address(), Route::EncryptedLan),
            Some(_) => (server_id.clone().unwrap_or_else(|| UNNAMED.to_owned()), Route::Relay(host.to_owned())),
            None if parsed.url.scheme() == "wss" => (address(), Route::Tls),
            None => (address(), Route::Plain),
        };
        Self::Ready(Target { place, server_id, route, fingerprint: relay_key_fingerprint(link) })
    }
}

/// LAN pairing hands out `relay://` links that lead straight to the host, without TLS.
fn is_encrypted_lan(link: &str, parsed: &Connection) -> bool {
    parsed.relay.is_some() && parsed.url.scheme() == "ws" && link.starts_with("relay://")
}

/// Whether a saved host is known only by a relay address without its key, which never connects.
pub(crate) fn needs_pairing_link(host: &SavedHost) -> bool {
    is_keyless(&host.ws_url) && host.relay_url.as_deref().and_then(relay_key_fingerprint).is_none()
}

pub(super) fn is_keyless(url: &str) -> bool {
    Connection::parse(url).is_ok_and(|parsed| parsed.keyless_relay_server().is_some())
}

/// Shows what the link in `draft` leads to. Returns whether it can be connected to.
pub(in crate::ui) fn show_preview(ui: &mut Ui, p: &Palette, draft: &str, own_fingerprint: Option<&str>) -> bool {
    let target = match Preview::of(draft) {
        Preview::Empty => return false,
        Preview::Invalid(reason) => {
            notice(ui, p, Icon::Info, Tone::Neutral, reason);
            return false;
        }
        Preview::MissingKey => {
            notice(ui, p, Icon::TriangleAlert, Tone::Warning, MISSING_KEY);
            return false;
        }
        Preview::Ready(target) => target,
    };
    if target.fingerprint.is_some() && target.fingerprint.as_deref() == own_fingerprint {
        let own = "This link leads to the computer you are connected to now. Paste it on your other computer instead.";
        notice(ui, p, Icon::Info, Tone::Neutral, own);
        return false;
    }
    let place = &target.place;
    let key = target.fingerprint.as_deref().unwrap_or_default();
    let (icon, tone, text) = match &target.route {
        Route::Relay(relay) => {
            (Icon::ShieldCheck, Tone::Success, format!("{place} through {relay}\nEnd-to-end encrypted · key {key}"))
        }
        Route::EncryptedLan => {
            (Icon::ShieldCheck, Tone::Success, format!("{place} on this network\nEnd-to-end encrypted · key {key}"))
        }
        Route::Tls => (Icon::Lock, Tone::Success, format!("{place}, direct\nEncrypted with TLS")),
        Route::Plain if crate::local_diff::is_local_daemon(draft.trim()) => {
            (Icon::Info, Tone::Neutral, format!("{place}\nThis computer"))
        }
        Route::Plain => {
            (Icon::Info, Tone::Neutral, format!("{place}, direct\nNot encrypted. Use it only on a network you trust."))
        }
    };
    notice(ui, p, icon, tone, &text);
    true
}

/// Why `target` may not be the computer that the saved `host` stands for.
fn mismatch(host: &SavedHost, target: &Target) -> Option<String> {
    let differs = |saved: Option<&String>, found: Option<&String>| saved.zip(found).is_some_and(|(a, b)| a != b);
    let label = &host.label;
    if differs(host.key_fingerprint.as_ref(), target.fingerprint.as_ref()) {
        return Some(format!("The key differs from the one saved for {label}. Continue only if {label} was reinstalled."));
    }
    differs(host.server_id.as_ref(), target.server_id.as_ref())
        .then(|| format!("This link leads to another computer than {label}. Continuing replaces {label}."))
}

/// Saves the host of a link that [`Preview::of`] accepts, or updates the one it belongs to. `repair` is
/// the ID of a saved host that gets this link whatever address it had.
fn save_host(config: &mut AppConfig, link: &str, name: &str, password: Option<String>, repair: Option<&str>) -> Option<SavedHost> {
    let link = link.trim();
    let Preview::Ready(target) = Preview::of(link) else { return None };
    let is_relay = matches!(target.route, Route::Relay(_));
    let fingerprint = target.fingerprint;
    let known = config.hosts.iter_mut().find(|host| match repair {
        Some(id) => host.id == id,
        None => host.is_at(link) || fingerprint.is_some() && host.key_fingerprint == fingerprint,
    });
    if let Some(host) = known {
        if fingerprint.is_some() || repair.is_some() {
            if is_relay {
                host.relay_url = Some(link.to_owned());
            }
            // A direct address stays the first choice, with the relay behind it.
            if repair.is_some() || host.is_relay || !is_relay || host.is_at(link) {
                host.ws_url = link.to_owned();
                host.is_relay = is_relay;
            }
            host.key_fingerprint = fingerprint.or(host.key_fingerprint.take());
            if target.server_id.is_some() {
                host.server_id = target.server_id;
            }
        }
        if !name.trim().is_empty() {
            host.label = name.trim().to_owned();
        }
        host.password = password.or(host.password.take());
        return Some(host.clone());
    }
    let millis = crate::time::SystemTime::now().duration_since(crate::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let host = SavedHost {
        id: format!("remote-{millis}"),
        label: if name.trim().is_empty() { target.place } else { name.trim().to_owned() },
        ws_url: link.to_owned(),
        relay_url: is_relay.then(|| link.to_owned()),
        server_id: target.server_id,
        key_fingerprint: fingerprint,
        password,
        is_relay,
        status: "saved".into(),
    };
    config.hosts.push(host.clone());
    Some(host)
}

/// Gives the host at `url` the name and the ID it reports, unless it was named by hand. Returns whether
/// that changed it.
pub(crate) fn adopt_identity(config: &mut AppConfig, url: &str, info: &crate::protocol::ServerInfo) -> bool {
    let Some(host) = config.hosts.iter_mut().find(|host| host.id.starts_with("remote-") && host.is_at(url)) else {
        return false;
    };
    let mut changed = false;
    if host.server_id.is_none() && !info.server_id.is_empty() {
        host.server_id = Some(info.server_id.clone());
        changed = true;
    }
    if !info.hostname.is_empty()
        && host.label != info.hostname
        && matches!(Preview::of(&host.ws_url), Preview::Ready(target) if target.place == host.label)
    {
        host.label.clone_from(&info.hostname);
        changed = true;
    }
    changed
}

fn focus_id() -> Id {
    Id::unique("settings/focus_pairing_link")
}

/// Scrolls to the link field and focuses it once the Connection section shows.
pub(super) fn focus_link(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(focus_id(), true));
    ctx.request_repaint();
}

/// The text of the clipboard if it can be a link. Empty in a browser, which hands it over only on Ctrl+V.
fn clipboard_link() -> Option<String> {
    if cfg!(test) {
        return None;
    }
    let text = crate::clipboard::read_clipboard_text()?;
    let link = text.trim();
    (link.len() <= 8192 && !link.contains(char::is_whitespace)).then(|| link.to_owned())
}

/// Asks for the pairing link of a saved host, and takes it from the clipboard if it is there.
pub(super) fn start_repair(ctx: &egui::Context, lan: &mut LanPairingState, link: &mut String, host_id: &str) {
    lan.repair_host = Some(host_id.to_owned());
    *link = clipboard_link().filter(|link| relay_key_fingerprint(link).is_some()).unwrap_or_default();
    focus_link(ctx);
}

pub(super) fn show(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    tone: ConnectionTone,
    (link, password): (&mut String, &mut String),
    lan_supported: bool,
    lan: &mut LanPairingState,
    action: &mut SettingsAction,
) {
    section_heading(
        ui,
        p,
        "Connect another computer",
        "Work on a computer running hexu from this window. Pick it on your network, or paste its pairing link.",
    );
    card(ui, p, |ui| {
        show_network(ui, config, p, tone, lan_supported, lan, action);
        row_rule(ui, p);
        show_link(ui, config, p, (link, password), lan, action);
    });
}

fn show_link(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    (link, password): (&mut String, &mut String),
    lan: &mut LanPairingState,
    action: &mut SettingsAction,
) {
    let repair = lan.repair_host.as_ref().and_then(|id| config.hosts.iter().find(|host| host.id == *id)).cloned();
    let subtitle = match &repair {
        Some(host) => format!("Paste the pairing link of {}. It brings back the missing encryption key.", host.label),
        None => "Paste the pairing link of the other computer. You find it there in Settings, Connection, \
            “Copy pairing link”."
            .to_owned(),
    };
    setting_row(ui, p, "From anywhere", &subtitle, |ui| {
        if !cfg!(target_arch = "wasm32")
            && TextButton::new(ButtonKind::Secondary, "Paste").icon(Icon::ClipboardPaste).show(ui, p).clicked()
            && let Some(text) = clipboard_link()
        {
            *link = text;
        }
    });
    ui.add_space(10.0);
    let mono = FieldStyle { mono: true, ..Default::default() };
    let hint = "Pairing link or ws:// address";
    let field = text_field(ui, p, "connect_link", link, hint, ui.available_width(), mono);
    field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, ui.is_enabled(), "Pairing link or address"));
    if ui.data_mut(|d| d.remove_temp::<bool>(focus_id())).is_some() {
        field.request_focus();
        field.scroll_to_me(Some(Align::Center));
    }
    if link.trim().is_empty() {
        if repair.is_some() {
            ui.add_space(12.0);
            if TextButton::new(ButtonKind::Secondary, "Cancel").show(ui, p).clicked() {
                lan.repair_host = None;
            }
        }
        return;
    }
    ui.add_space(8.0);
    let is_ready = show_preview(ui, p, link, lan.self_fingerprint.as_deref());
    if is_ready
        && let Some(host) = &repair
        && let Preview::Ready(target) = Preview::of(link)
        && let Some(warning) = mismatch(host, &target)
    {
        ui.add_space(8.0);
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, &warning);
    }
    let mut name_submitted = false;
    let mut password_submitted = false;
    let enter_pressed = ui.input(|i| i.key_pressed(egui::Key::Enter));
    if is_ready {
        ui.add_space(12.0);
        let name_hint = repair.as_ref().map_or("Such as Studio Mac", |host| host.label.as_str());
        let masked = FieldStyle { password: true, ..Default::default() };
        if ui.available_width() >= ui_row(360.0) {
            let half = ((ui.available_width() - 12.0) * 0.5).floor();
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                ui.vertical(|ui| {
                    ui.set_width(half);
                    field_label(ui, p, "Name (optional)");
                    let resp = text_field(ui, p, "connect_name", &mut lan.manual_label, name_hint, half, FieldStyle::default());
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, ui.is_enabled(), "Name (optional)"));
                    name_submitted = resp.lost_focus() && enter_pressed;
                });
                ui.vertical(|ui| {
                    ui.set_width(half);
                    field_label(ui, p, "Password");
                    let resp = text_field(ui, p, "connect_password", password, "Only if it has one", half, masked);
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, ui.is_enabled(), "Password"));
                    password_submitted = resp.lost_focus() && enter_pressed;
                });
            });
        } else {
            let width = ui.available_width();
            field_label(ui, p, "Name (optional)");
            let name_resp = text_field(ui, p, "connect_name", &mut lan.manual_label, name_hint, width, FieldStyle::default());
            name_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, ui.is_enabled(), "Name (optional)"));
            name_submitted = name_resp.lost_focus() && enter_pressed;
            ui.add_space(10.0);
            field_label(ui, p, "Password");
            let pw_resp = text_field(ui, p, "connect_password", password, "Only if it has one", width, masked);
            pw_resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, ui.is_enabled(), "Password"));
            password_submitted = pw_resp.lost_focus() && enter_pressed;
        }
    }
    ui.add_space(14.0);
    let submitted = (field.lost_focus() && enter_pressed) || name_submitted || password_submitted;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        let connect = TextButton::new(ButtonKind::Primary, "Connect").icon(Icon::Plug).enabled(is_ready).show(ui, p);
        let save = is_ready
            && repair.is_none()
            && TextButton::new(ButtonKind::Secondary, "Save for later").show(ui, p).clicked();
        let connect = is_ready && (connect.clicked() || submitted);
        let cancel = TextButton::new(ButtonKind::Secondary, "Cancel").show(ui, p).clicked();
        if connect || save {
            let password = (!password.is_empty()).then(|| password.clone());
            let id = repair.as_ref().map(|host| host.id.as_str());
            let host = save_host(config, link, &lan.manual_label, password, id);
            action.config_changed = true;
            action.connect_host = host.filter(|_| connect);
        }
        if connect || save || cancel {
            link.clear();
            password.clear();
            lan.manual_label.clear();
            lan.repair_host = None;
        }
    });
}

fn show_network(
    ui: &mut Ui,
    config: &AppConfig,
    p: &Palette,
    tone: ConnectionTone,
    supported: bool,
    lan: &mut LanPairingState,
    action: &mut SettingsAction,
) {
    let is_available = tone == ConnectionTone::Connected && supported;
    let hint = if tone != ConnectionTone::Connected {
        "Connect to this computer first to see the others on your network."
    } else if !supported {
        "This daemon cannot look for other computers. Use a pairing link."
    } else if lan.peers.is_empty() {
        "No other computer found yet. Start hexu on it and it appears here by itself."
    } else {
        "Click Pair, then enter the 6-digit PIN that the other computer shows."
    };
    setting_row(ui, p, "On this network", hint, |ui| {
        if is_available
            && TextButton::new(ButtonKind::Secondary, "Refresh").icon(Icon::RefreshCw).show(ui, p).clicked()
        {
            action.lan_action = Some(LanSettingsAction::RefreshDiscovery);
        }
    });
    if !is_available {
        return;
    }
    for peer in lan.peers.clone() {
        row_rule(ui, p);
        show_peer(ui, config, p, &peer, lan, action);
    }
    if let Some(started) = lan.active_outbound.clone() {
        row_rule(ui, p);
        show_pin(ui, p, &started, lan, action);
    } else if let Some(err) = lan.error.as_deref() {
        row_rule(ui, p);
        notice(ui, p, Icon::CircleAlert, Tone::Danger, err);
    }
}

fn show_peer(
    ui: &mut Ui,
    config: &AppConfig,
    p: &Palette,
    peer: &crate::protocol::LanDiscoveredPeer,
    lan: &mut LanPairingState,
    action: &mut SettingsAction,
) {
    let is_paired = peer.paired_host_id.is_some()
        || config.hosts.iter().any(|host| host.key_fingerprint.as_deref() == Some(peer.key_fingerprint.as_str()));
    let mut subtitle = format!("{} · key {}", peer.address, peer.key_fingerprint);
    if let Some(version) = peer.version.as_deref().filter(|version| !version.is_empty()) {
        subtitle.push_str(&format!(" · v{version}"));
    }
    let is_starting = lan.starting_discovery_id.as_deref() == Some(peer.discovery_id.as_str());
    let label = if is_starting {
        "Requesting a PIN"
    } else if is_paired {
        "Pair again"
    } else {
        "Pair"
    };
    // The row is laid out from its right edge.
    setting_row(ui, p, &peer.label, &subtitle, |ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let is_free = lan.starting_discovery_id.is_none() && lan.active_outbound.is_none();
        ui.add_enabled_ui(is_free, |ui| {
            if busy_button(TextButton::new(ButtonKind::Secondary, label), is_starting).show(ui, p).clicked() {
                lan.error = None;
                lan.starting_discovery_id = Some(peer.discovery_id.clone());
                action.lan_action = Some(LanSettingsAction::StartPairing {
                    discovery_id: peer.discovery_id.clone(),
                    include_relay: lan.include_relay,
                });
            }
        });
        if is_paired {
            badge(ui, p, Tone::Success, "Paired");
        }
    });
}

/// Asks for the PIN that the other computer shows. The sixth digit sends it.
fn show_pin(
    ui: &mut Ui,
    p: &Palette,
    started: &crate::protocol::LanPairingStarted,
    lan: &mut LanPairingState,
    action: &mut SettingsAction,
) {
    let pin_label = format!("PIN shown on {}", started.peer_label);
    field_label(ui, p, &pin_label);
    let mono = FieldStyle { mono: true, ..Default::default() };
    let width = ui_row(220.0).min(ui.available_width());
    let field = text_field(ui, p, "lan_pairing_pin", &mut lan.pin_draft, "123 456", width, mono);
    field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, ui.is_enabled(), pin_label.clone()));
    let is_new = ui.data_mut(|d| {
        let asked = d.get_temp_mut_or_default::<String>(Id::unique("lan-pin-asked"));
        let is_new = *asked != started.pairing_id;
        asked.clone_from(&started.pairing_id);
        is_new
    });
    if is_new {
        field.request_focus();
        field.scroll_to_me(None);
    }
    ui.add_space(16.0);
    setting_row(
        ui,
        p,
        "Connect through the relay too",
        "Reaches the computer from outside this network. The relay cannot read the traffic.",
        |ui| {
            toggle_switch(ui, p, &mut lan.include_relay, "Connect through the relay too");
        },
    );
    if let Some(err) = lan.error.as_deref() {
        ui.add_space(8.0);
        notice(ui, p, Icon::CircleAlert, Tone::Danger, err);
    }
    ui.add_space(16.0);
    let digits = lan.pin_draft.chars().filter(char::is_ascii_digit).count();
    let is_complete = digits >= 6 && !lan.submitting_pin;
    let is_entered = field.changed() && digits == 6 || field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        let label = if lan.submitting_pin { "Pairing" } else { "Pair" };
        let button = busy_button(TextButton::new(ButtonKind::Primary, label), lan.submitting_pin);
        let clicked = ui.add_enabled_ui(is_complete, |ui| button.show(ui, p).clicked()).inner;
        if is_complete && (clicked || is_entered) {
            lan.submitting_pin = true;
            lan.error = None;
            action.lan_action = Some(LanSettingsAction::SubmitPin {
                pairing_id: started.pairing_id.clone(),
                pin: lan.pin_draft.clone(),
                include_relay: lan.include_relay,
            });
        }
        if TextButton::new(ButtonKind::Secondary, "Cancel").show(ui, p).clicked() {
            lan.active_outbound = None;
            lan.pin_draft.clear();
            lan.submitting_pin = false;
            lan.error = None;
            action.lan_action = Some(LanSettingsAction::CancelPairing { pairing_id: started.pairing_id.clone() });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::super::tests::{show_screen, with_everything};
    use super::*;
    use crate::client::UiCommand;
    use crate::protocol::{LanDiscoveredPeer, LanPairingStarted, ServerInfo};
    use crate::state::{AppState, ConnectionState};

    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA%3D";
    const FINGERPRINT: &str = "51643eac9777b63a";
    const BARE: &str = "wss://relay.paseo.sh:443/ws?serverId=srv_b&role=client&v=2";

    fn link() -> String {
        format!("relay://relay.paseo.sh:443/srv_b?ssl=true&key={KEY}")
    }

    fn bare_host() -> SavedHost {
        SavedHost {
            id: "srv_b".into(),
            label: "Studio".into(),
            ws_url: BARE.into(),
            server_id: Some("srv_b".into()),
            is_relay: true,
            status: "saved".into(),
            ..Default::default()
        }
    }

    fn screen(ctx: &egui::Context, state: &mut AppState) -> Vec<String> {
        // The results of the events of a frame show in the next one.
        show_screen(ctx, state, 1100.0);
        show_screen(ctx, state, 1100.0).texts
    }

    fn shows(texts: &[String], text: &str) -> bool {
        texts.iter().any(|shown| shown.contains(text))
    }

    fn click(ctx: &egui::Context, state: &mut AppState, name: &str) {
        let nodes = show_screen(ctx, state, 1100.0).nodes;
        let is_button = |role: egui::accesskit::Role| role == egui::accesskit::Role::Button;
        let pos = nodes.iter().find_map(|(role, label, rect)| (is_button(*role) && label == name).then(|| rect.center()));
        let pos = pos.unwrap_or_else(|| panic!("no button {name}: {nodes:?}"));
        let p = state.palette;
        for pressed in [true, false] {
            let button = egui::PointerButton::Primary;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 9000.0))),
                events: vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton { pos, button, pressed, modifiers: Default::default() },
                ],
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| crate::ui::settings_view::show_settings(ui, state, &p));
            });
            output.drop_without_applying_deltas();
        }
    }

    fn connection_page() -> (egui::Context, AppState) {
        let (ctx, mut state) = with_everything();
        state.config.settings_level = SettingsLevel::Simple;
        open_connection_section();
        show_screen(&ctx, &mut state, 1100.0);
        (ctx, state)
    }

    fn ready(link: &str) -> Target {
        match Preview::of(link) {
            Preview::Ready(target) => target,
            other => panic!("{link}: {other:?}"),
        }
    }

    #[test]
    fn a_preview_names_the_host_the_route_and_the_key() {
        use base64::Engine as _;
        let relay = Route::Relay("relay.paseo.sh".into());
        let offer = json!({
            "v": 2, "serverId": "srv_b", "daemonPublicKeyB64": format!("{}=", "A".repeat(43)),
            "relay": {"endpoint": "relay.paseo.sh:443", "useTls": true},
        });
        let offer = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(offer.to_string());
        let connect = percent_encoding::utf8_percent_encode(&link(), percent_encoding::NON_ALPHANUMERIC).to_string();
        for link in [
            link(),
            format!("  {}\n", link()),
            format!("https://app.paseo.sh/#offer={offer}"),
            format!("https://app.paseo.sh/#connect={connect}"),
        ] {
            let target = ready(&link);
            assert_eq!((target.place.as_str(), &target.route), ("srv_b", &relay), "{link}");
            assert_eq!(target.fingerprint.as_deref(), Some(FINGERPRINT), "{link}");
        }
        let lan = ready(&format!("relay://192.168.1.20:46768/srv_b?ssl=false&key={KEY}"));
        assert_eq!((lan.place.as_str(), lan.route), ("192.168.1.20:46768", Route::EncryptedLan));
        let plain = ready("ws://192.168.1.20:6767/ws");
        assert_eq!((plain.place.as_str(), plain.route, plain.fingerprint), ("192.168.1.20:6767", Route::Plain, None));
        let tls = ready("wss://studio.example/ws");
        assert_eq!((tls.place.as_str(), tls.route), ("studio.example:443", Route::Tls));
        // A version 3 route is no name.
        let routed = ready(&format!("{}&route=rt-{}", link(), "a".repeat(52)));
        assert_eq!((routed.place.as_str(), routed.server_id), (UNNAMED, None));
    }

    #[test]
    fn a_preview_says_what_is_wrong_with_a_link() {
        assert_eq!(Preview::of(" "), Preview::Empty);
        for link in [BARE, "wss://relay.paseo.sh", "wss://relay.paseo.sh/ws", "relay://relay.paseo.sh:443/srv_b?ssl=true"] {
            assert_eq!(Preview::of(link), Preview::MissingKey, "{link}");
        }
        for link in ["https://app.paseo.sh/#offer=abc", "paseo://pair#connect=x", "relay://relay.paseo.sh:443/a?key=b"] {
            assert_eq!(Preview::of(link), Preview::Invalid(INCOMPLETE), "{link}");
        }
        assert_eq!(Preview::of("https://app.paseo.sh/"), Preview::Invalid(WEB_PAGE));
        assert_eq!(Preview::of("studio"), Preview::Invalid(NOT_A_LINK));
        assert_eq!(Preview::of("ws://studio:0/ws"), Preview::Invalid("Use a port from 1 to 65535."));
    }

    #[test]
    fn the_page_previews_a_link_before_it_connects() {
        let (ctx, mut state) = connection_page();
        assert_eq!(state.config.settings_level, SettingsLevel::Standard);
        let texts = screen(&ctx, &mut state);
        for text in ["Connect another computer", "On this network", "From anywhere", pairing::HEADING] {
            assert!(shows(&texts, text), "no {text}");
        }
        assert!(!shows(&texts, "Name (optional)"), "only the link is asked for at first");

        state.settings_url_draft = link();
        let texts = screen(&ctx, &mut state);
        assert!(shows(&texts, "srv_b through relay.paseo.sh"));
        assert!(shows(&texts, &format!("End-to-end encrypted · key {FINGERPRINT}")));
        assert!(shows(&texts, "Name (optional)"));

        state.settings_url_draft = "wss://relay.paseo.sh:443".into();
        let texts = screen(&ctx, &mut state);
        assert!(shows(&texts, "has no encryption key") && shows(&texts, "Copy pairing link"));
        click(&ctx, &mut state, "Connect");
        assert!(matches!(state.connection, ConnectionState::Connected(_)), "a link without a key does not connect");

        state.settings_url_draft = link();
        state.lan.self_fingerprint = Some(FINGERPRINT.into());
        assert!(shows(&screen(&ctx, &mut state), "the computer you are connected to now"));
    }

    #[test]
    fn connect_saves_the_host_and_switches_to_it() {
        let (ctx, mut state) = connection_page();
        state.settings_url_draft = link();
        state.lan.manual_label = "Studio".into();
        click(&ctx, &mut state, "Connect");
        let host = state.config.hosts.last().unwrap();
        assert_eq!((host.label.as_str(), host.is_relay), ("Studio", true));
        assert_eq!(host.key_fingerprint.as_deref(), Some(FINGERPRINT));
        assert_eq!(state.daemon_url, link());
        assert!(state.settings_url_draft.is_empty(), "the key does not stay in the field");
    }

    #[test]
    fn a_host_without_its_key_is_labelled_and_repaired() {
        let (ctx, mut state) = connection_page();
        state.config.hosts.push(bare_host());
        assert!(shows(&screen(&ctx, &mut state), "Needs pairing link"));
        click(&ctx, &mut state, "Paste pairing link");
        assert_eq!(state.lan.repair_host.as_deref(), Some("srv_b"));
        assert!(shows(&screen(&ctx, &mut state), "Paste the pairing link of Studio."));

        state.settings_url_draft = link();
        click(&ctx, &mut state, "Connect");
        let host = state.config.hosts.iter().find(|host| host.id == "srv_b").unwrap();
        assert_eq!((host.label.as_str(), host.ws_url.clone()), ("Studio", link()));
        assert!(!needs_pairing_link(host));
        assert_eq!(state.daemon_url, link());
        assert_eq!(state.lan.repair_host, None);
    }

    #[test]
    fn only_hosts_known_by_a_bare_relay_address_need_a_link() {
        assert!(needs_pairing_link(&bare_host()));
        assert!(!needs_pairing_link(&SavedHost { relay_url: Some(link()), ..bare_host() }));
        assert!(!needs_pairing_link(&SavedHost { ws_url: link(), ..bare_host() }));
        for url in ["ws://127.0.0.1:6767/ws", "wss://relay.home.example/ws"] {
            assert!(!needs_pairing_link(&SavedHost { ws_url: url.into(), ..bare_host() }), "{url}");
        }
    }

    #[test]
    fn a_link_updates_the_host_it_belongs_to() {
        let mut config = AppConfig::default();
        let direct = "ws://192.168.1.20:6767/ws";
        config.hosts = vec![SavedHost {
            id: "srv_b".into(),
            label: "Studio".into(),
            ws_url: direct.into(),
            key_fingerprint: Some(FINGERPRINT.into()),
            password: Some("old".into()),
            ..Default::default()
        }];
        let host = save_host(&mut config, &link(), " ", None, None).unwrap();
        assert_eq!(config.hosts.len(), 1);
        assert_eq!((host.ws_url.as_str(), host.relay_url), (direct, Some(link())));
        assert_eq!((host.label.as_str(), host.password.as_deref()), ("Studio", Some("old")));

        let host = save_host(&mut config, direct, "Mac", Some("new".into()), None).unwrap();
        assert_eq!((config.hosts.len(), host.label.as_str(), host.password.as_deref()), (1, "Mac", Some("new")));
        assert!(save_host(&mut config, BARE, "", None, None).is_none());
    }

    #[test]
    fn a_repair_warns_about_another_key_or_computer() {
        let target = ready(&link());
        assert_eq!(mismatch(&bare_host(), &target), None);
        let pinned = SavedHost { key_fingerprint: Some("0000000000000000".into()), ..bare_host() };
        assert!(mismatch(&pinned, &target).unwrap().contains("The key differs"));
        let other = SavedHost { server_id: Some("srv_c".into()), ..bare_host() };
        assert!(mismatch(&other, &target).unwrap().contains("another computer than Studio"));
    }

    #[test]
    fn a_host_without_a_name_takes_the_one_it_reports() {
        let info = ServerInfo { hostname: "studio".into(), server_id: "srv_b".into(), ..Default::default() };
        let mut config = AppConfig::default();
        save_host(&mut config, "ws://192.168.1.20:6767/ws", "", None, None).unwrap();
        assert!(adopt_identity(&mut config, "ws://192.168.1.20:6767/ws", &info));
        let host = config.hosts.last().unwrap();
        assert_eq!((host.label.as_str(), host.server_id.as_deref()), ("studio", Some("srv_b")));
        assert!(!adopt_identity(&mut config, "ws://192.168.1.20:6767/ws", &info));

        save_host(&mut config, &link(), "Mine", None, None).unwrap();
        adopt_identity(&mut config, &link(), &info);
        assert_eq!(config.hosts.last().unwrap().label, "Mine");
    }

    #[test]
    fn the_sixth_digit_sends_the_pin() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(ThemeKind::Light);
        let started = LanPairingStarted { pairing_id: "p1".into(), peer_label: "Studio".into(), ..Default::default() };
        let mut lan = LanPairingState::default();
        let mut frame = |text: &str| {
            let mut action = SettingsAction::default();
            let events = if text.is_empty() { vec![] } else { vec![egui::Event::Text(text.into())] };
            let output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                show_pin(ui, &p, &started, &mut lan, &mut action);
            });
            output.drop_without_applying_deltas();
            action.lan_action
        };
        assert!(frame("").is_none());
        assert!(frame("12345").is_none());
        assert!(matches!(frame("6"), Some(LanSettingsAction::SubmitPin { pin, include_relay: true, .. }) if pin == "123456"));
        assert!(frame("").is_none(), "sent once");
    }

    #[test]
    fn a_discovered_host_pairs_with_one_click() {
        let (ctx, mut state) = connection_page();
        let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
        let (_events, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        state.lan.peers = vec![LanDiscoveredPeer { discovery_id: "d1".into(), label: "Studio".into(), ..Default::default() }];
        click(&ctx, &mut state, "Pair");
        let started = std::iter::from_fn(|| sent.try_recv().ok())
            .any(|command| matches!(command, UiCommand::LanPairingStart { discovery_id, include_relay: true } if discovery_id == "d1"));
        assert!(started);
    }
}
