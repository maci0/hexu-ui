/// Splits compiled plugin composer contributions into toolbar selects and strip pills,
/// keeping at most one item per `(plugin_id, item_id)` so paired toolbar/pill items do not duplicate.
pub(super) fn partition_aot_composer_items<'a>(
    outputs: impl Iterator<Item = (&'a str, &'a crate::plugin_aot::AotPluginOutput)>,
) -> (
    Vec<(String, String, crate::plugin_aot::PluginUiNode)>,
    Vec<(String, crate::plugin_aot::AotPluginScreen)>,
) {
    let loaded: Vec<_> = outputs.collect();
    let mut seen_keys: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();
    let mut selects = Vec::new();
    for (pid, out) in &loaded {
        for item in &out.composer_items {
            if !crate::plugin_slots::is_reserved(&item.id)
                && item.tree.render_error().is_none()
                && !item.tree.is_effectively_empty()
                && item.tree.as_select().is_some()
                && seen_keys.insert(((*pid).to_owned(), item.id.clone()))
            {
                selects.push(((*pid).to_owned(), item.id.clone(), item.tree.clone()));
            }
        }
    }
    let mut pills = Vec::new();
    for (pid, out) in loaded {
        for item in &out.composer_items {
            if !crate::plugin_slots::is_reserved(&item.id)
                && item.tree.render_error().is_none()
                && !item.tree.is_effectively_empty()
                && item.tree.as_select().is_none()
                && seen_keys.insert((pid.to_owned(), item.id.clone()))
            {
                pills.push((pid.to_owned(), item.clone()));
            }
        }
        for item in &out.chat_footers {
            if item.tree.render_error().is_none() && !item.tree.is_effectively_empty() {
                pills.push((pid.to_owned(), item.clone()));
            }
        }
    }
    (selects, pills)
}

pub(super) fn aot_select_tooltip(sel: &crate::plugin_aot::ComposerSelect<'_>) -> String {
    match sel
        .options
        .iter()
        .find(|o| o.value == sel.value)
        .map(|o| o.detail.as_str())
        .filter(|d| !d.is_empty())
    {
        Some(detail) => format!("{} · {detail}", sel.label),
        None => sel.label.to_owned(),
    }
}

/// Extracts a trailing percentage such as `"work · 85%"` -> `Some(85.0)`.
pub(super) fn parse_trailing_percent(text: &str) -> Option<f64> {
    let before = text.trim_end().strip_suffix('%')?;
    let digits = before.rsplit(|c: char| !c.is_ascii_digit()).next()?;
    if digits.is_empty() {
        return None;
    }
    digits.parse::<f64>().ok()
}

/// Extracts the highest percentage mentioned in a usage summary (e.g. `"5-hour 42% · Weekly 80%"` -> `Some(80.0)`).
pub(super) fn parse_max_percent(text: &str) -> Option<f64> {
    let mut best: Option<f64> = None;
    let bytes = text.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b != b'%' || idx == 0 {
            continue;
        }
        let mut start = idx;
        while start > 0 && bytes[start - 1].is_ascii_digit() {
            start -= 1;
        }
        if start < idx
            && let Ok(val) = text[start..idx].parse::<f64>()
        {
            best = Some(best.map_or(val, |prev| prev.max(val)));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn aot_composer_items_deduplicate_same_id_and_surface_selected_detail() {
        use crate::plugin_aot::AotPluginOutput;

        let select_node = json!({
            "kind": "vstack",
            "children": [{
                "kind": "select",
                "label": "ChatGPT account",
                "value": "codex-main",
                "display": "Work · 50%",
                "icon": "CircleUserRound",
                "options": [{
                    "value": "codex-main",
                    "label": "Work",
                    "detail": "Weekly 50% (resets 3d)",
                    "actionId": "p_1"
                }],
                "disabled": false
            }]
        });
        let pill_node = json!({
            "kind": "pill",
            "icon": "provider:codex",
            "label": "Work · 50%",
            "tooltip": "ChatGPT account: Work",
            "actionId": "p_2",
            "disabled": false
        });
        let out: AotPluginOutput = serde_json::from_value(json!({
            "composerItems": [
                { "id": "account", "title": "Composer", "tree": select_node },
                { "id": "account", "title": "Account", "tree": pill_node }
            ]
        }))
        .expect("valid AotPluginOutput");
        let (selects, pills) =
            partition_aot_composer_items(std::iter::once(("paseo-subscriptions", &out)));
        assert_eq!(selects.len(), 1);
        assert!(pills.is_empty(), "same-id pill should be suppressed when select renders");
        let sel = selects[0].2.as_select().expect("select");
        assert_eq!(sel.shown, "Work · 50%");
        assert_eq!(aot_select_tooltip(&sel), "ChatGPT account · Weekly 50% (resets 3d)");
        assert_eq!(parse_trailing_percent("Work · 85%"), Some(85.0));
        assert_eq!(parse_trailing_percent("Work"), None);
        assert_eq!(
            parse_max_percent("5-hour 42% (resets 2h13m) · Weekly 88% (resets 3d11h)"),
            Some(88.0)
        );
        assert_eq!(parse_max_percent("No usage data"), None);

        // Duplicate non-select items with the same id also collapse to one pill.
        let dup_non_select: AotPluginOutput = serde_json::from_value(json!({
            "composerItems": [
                { "id": "account", "title": "Composer", "tree": pill_node },
                { "id": "account", "title": "Account", "tree": pill_node }
            ]
        }))
        .expect("valid AotPluginOutput");
        let (selects, pills) =
            partition_aot_composer_items(std::iter::once(("paseo-subscriptions", &dup_non_select)));
        assert!(selects.is_empty());
        assert_eq!(pills.len(), 1);
    }
}
