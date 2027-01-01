//! Versioned placements for compiled plugin contributions.
use crate::config::AppConfig;
use crate::plugin_aot::{AotPluginHost, AotPluginScreen, PluginUiEvent, show_composer_item};
use crate::theme::Palette;

const PREFIX: &str = "hexu.slot.";
const VERSION: &str = "v1";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Slot {
    Message,
    NewSession,
    ModelSelector,
}

impl Slot {
    const ALL: [Self; 3] = [Self::Message, Self::NewSession, Self::ModelSelector];

    fn name(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::NewSession => "new_session",
            Self::ModelSelector => "model_selector",
        }
    }
}

pub(crate) fn is_reserved(id: &str) -> bool {
    id.starts_with(PREFIX)
}

fn parse(id: &str) -> Option<Slot> {
    let (version, rest) = id.strip_prefix(PREFIX)?.split_once('.')?;
    if version != VERSION {
        return None;
    }
    let (name, key) = rest.split_once('.')?;
    if key.is_empty()
        || !key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return None;
    }
    Slot::ALL.into_iter().find(|slot| slot.name() == name)
}

/// Schema for a slot declaration passed to the existing composer contribution API.
pub(crate) fn schema() -> serde_json::Value {
    let names = Slot::ALL.map(Slot::name).join("|");
    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Hexu native plugin slot declaration",
        "type": "object",
        "required": ["id"],
        "properties": {
            "id": {
                "type": "string",
                "pattern": format!(r"^hexu\.slot\.{VERSION}\.({names})\.[A-Za-z0-9_-]+$")
            }
        }
    })
}

type SlotItem<'a> = (&'a str, &'a AotPluginScreen);
pub(crate) type SlotItems<'a> = [SlotItem<'a>];
pub(crate) type SlotEvent = (String, PluginUiEvent);

pub(crate) fn items<'a>(
    config: &AppConfig,
    host: &'a AotPluginHost,
    slot: Slot,
) -> Vec<SlotItem<'a>> {
    let mut items = Vec::new();
    if !config.experimental_aot_plugins {
        return items;
    }
    for (plugin, output) in host
        .loaded_outputs()
        .filter(|(id, _)| config.uses_compiled_plugin_ui(id))
    {
        for item in &output.composer_items {
            if parse(&item.id) == Some(slot)
                && !item.tree.is_effectively_empty()
                && item.tree.render_error().is_none()
            {
                items.push((plugin, item));
            }
        }
    }
    items.sort_by_key(|&(plugin, item)| (plugin, item.id.as_str()));
    items.dedup_by_key(|&mut (plugin, item)| (plugin, item.id.as_str()));
    items
}

pub(crate) fn show(ui: &mut egui::Ui, p: &Palette, items: &SlotItems<'_>) -> Option<SlotEvent> {
    let mut event = None;
    for &(plugin, item) in items {
        if let Some(action) = ui
            .push_id((plugin, &item.id), |ui| show_composer_item(ui, p, item))
            .inner
        {
            event = Some((plugin.to_owned(), action));
        }
    }
    event
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_unknown_versions_and_invalid_slot_ids() {
        for slot in Slot::ALL {
            assert!(parse(&format!("{PREFIX}{VERSION}.{}.item_1", slot.name())) == Some(slot));
        }
        for id in [
            "ordinary-item",
            "hexu.slot.v2.message.item",
            "hexu.slot.v1.unknown.item",
            "hexu.slot.v1.message.",
            "hexu.slot.v1.message.item.more",
        ] {
            assert!(parse(id).is_none(), "{id}");
        }
        assert!(is_reserved("hexu.slot.v2.message.item"));
    }

    #[test]
    fn collects_only_enabled_supported_slot_items() {
        let mut config = AppConfig {
            experimental_aot_plugins: true,
            ..Default::default()
        };
        let mut host = AotPluginHost::default();
        host.show_output("fixture", serde_json::json!({
            "composerItems": [
                { "id": "hexu.slot.v2.message.future", "tree": { "kind": "text", "text": "Future" } },
                { "id": "hexu.slot.v1.message.current", "tree": { "kind": "text", "text": "Current" } },
                { "id": "hexu.slot.v1.new_session.draft", "tree": { "kind": "text", "text": "Draft" } },
                { "id": "hexu.slot.v1.model_selector.pick", "tree": { "kind": "text", "text": "Pick" } }
            ]
        }));
        for (slot, id) in [
            (Slot::Message, "hexu.slot.v1.message.current"),
            (Slot::NewSession, "hexu.slot.v1.new_session.draft"),
            (Slot::ModelSelector, "hexu.slot.v1.model_selector.pick"),
        ] {
            let selected = items(&config, &host, slot);
            assert_eq!(selected.len(), 1);
            assert_eq!(selected[0].1.id, id);
        }
        config.experimental_aot_plugins = false;
        assert!(items(&config, &host, Slot::Message).is_empty());
    }
}
