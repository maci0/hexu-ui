//! Picker hints. Rates are scoped to a billing route. Sources and refresh steps in docs/guides/model-usage.md.
mod catalog;
mod factory;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Usage {
    pub label: &'static str,
    pub note: &'static str,
    modes: &'static [(&'static str, &'static str)],
}

impl Usage {
    fn new(label: &'static str, note: &'static str) -> Self {
        Self {
            label,
            note,
            modes: &[],
        }
    }

    fn with_modes(mut self, modes: &'static [(&'static str, &'static str)]) -> Self {
        self.modes = modes;
        self
    }

    fn api(label: &'static str, modes: &'static [(&'static str, &'static str)]) -> Self {
        let note = if modes.iter().any(|(k, _)| *k == "reasoning") {
            "API price per reasoning token compared with a regular output token."
        } else {
            "API input and output prices compared with standard speed, where supported."
        };
        Self { label, note, modes }
    }

    pub fn mode(self, id: &str) -> &'static str {
        let key = if id.eq_ignore_ascii_case("fast_mode")
            || id.eq_ignore_ascii_case("fast-mode")
            || id.eq_ignore_ascii_case("fastmode")
            || id.eq_ignore_ascii_case("fast mode")
        {
            "fast"
        } else if id.eq_ignore_ascii_case("ultra_fast")
            || id.eq_ignore_ascii_case("ultra-fast")
            || id.eq_ignore_ascii_case("ultra fast")
        {
            "ultrafast"
        } else {
            id
        };
        self.modes
            .iter()
            .find_map(|&(k, rate)| key.eq_ignore_ascii_case(k).then_some(rate))
            .unwrap_or("")
    }

    pub fn hint(self, key: &str) -> (&'static str, &'static str) {
        let detail = self.mode(key);
        (detail, if detail.is_empty() { "" } else { self.note })
    }
}

pub(super) fn effort_hint(agent: &str, model: &str, level: &str) -> Option<(&'static str, &'static str)> {
    let id = model.rsplit('/').next()?.trim_end_matches("[1m]");
    match level {
        "max" if matches!(id, "claude-opus-5-5" | "claude-opus-5.5" | "claude-opus-5-5-fast") => Some((
            "5–10× vs Extra high (sample)",
            "In three runs of one prompt, Anthropic measured 5–10× as many output tokens as Extra high on Opus 5.5. Actual usage varies.",
        )),
        "xhigh" if matches!(agent, "claude" | "claude-cloud") => Some((
            "Ultrathink · more tokens",
            "On supported Claude Code clients, ultrathink can raise one turn to Extra high. Token use varies by task.",
        )),
        _ => None,
    }
}

const FAST_TWO: &[(&str, &str)] = &[("fast", "2×")];
const HAIKU: Usage = Usage {
    label: "5× over 100K",
    note: "Above 100K input tokens, the higher rate applies to the full request.",
    modes: &[],
};
const GPT6: &[&str] = &[
    "gpt-6-astra",
    "gpt-6-sol",
    "gpt-6-luna",
    "gpt-6.1-sol",
    "gpt-6.1-terra",
    "gpt-6.2-astra",
    "gpt-6.2-sol",
    "gpt-6.3-astra",
];

fn codex(id: &str) -> Usage {
    match id {
        "gpt-6.3-astra" => Usage::new("Fast 2×", "Included usage or credits. Business Fast is 1× through Dec 31, 2026.")
            .with_modes(FAST_TWO),
        "gpt-6.2-astra" | "gpt-6.2-sol" => Usage::new(
            "Fast 2× · Ultrafast 6×",
            "Included usage. Business Fast is 1× through Dec 31, 2026. Eligible Ultrafast overages are 3× through Feb 28, 2027 PT, then 6×.",
        ).with_modes(&[("fast", "2×"), ("ultrafast", "6× included")]),
        "gpt-6-astra" | "gpt-6.1-sol" => Usage::new(
            "Fast 2.5× · Ultrafast 8×",
            "Included usage. Credits or pay-as-you-go cost 2× and 6×. Business Fast is 1× through Dec 31, 2026.",
        ).with_modes(&[("fast", "2.5× included"), ("ultrafast", "8× included")]),
        "gpt-6-sol" | "gpt-6-luna" | "gpt-6.1-terra" => Usage::new(
            "Fast 2.5×",
            "Included usage. Credits or pay-as-you-go cost 2×. Business Fast is 1× through Dec 31, 2026.",
        ).with_modes(&[("fast", "2.5× included")]),
        _ => Usage::default(),
    }
}

fn claude(id: &str) -> Usage {
    match id {
        "claude-opus-5" | "claude-opus-5-5" | "claude-fable-5-2" => Usage::new(
            "Fast 2×",
            "Fast doubles token prices. On subscriptions it uses paid usage credits only.",
        )
        .with_modes(&[("fast", "2× · credits only")]),
        "claude-haiku-5-5" => HAIKU,
        _ => Usage::default(),
    }
}

fn grok(id: &str) -> Usage {
    match id {
        "grok-4.7" => Usage::new(
            "Fast 2× · 3× over 256K",
            "Additional usage vs standard. Above 256K input tokens, standard costs 2× and Fast 3×.",
        )
        .with_modes(&[("fast", "2× · 3× over 256K")]),
        "grok-4.7-500k" => Usage::new(
            "2× · Fast 3×",
            "Additional usage vs regular Grok 4.7. Fast costs 1.5× the 500K rate.",
        )
        .with_modes(&[("fast", "1.5× vs 500K")]),
        "grok-4.6" | "claude-opus-5-6" | "claude-opus-5-5" | "claude-opus-5" | "claude-opus-4-8" => {
            Usage::new("Fast 2×", "Fast doubles input and output prices.").with_modes(FAST_TWO)
        }
        "claude-opus-4-7" => Usage::new("Fast 6×", "Fast preview costs 6× per token.").with_modes(&[("fast", "6×")]),
        "grok-4.5" => Usage::new(
            "Fast 2× in · 3× out",
            "Fast doubles input and cache prices and triples output prices.",
        )
        .with_modes(&[("fast", "2× in · 3× out")]),
        "composer-2.5" => Usage::new(
            "Fast 6×",
            "Fast costs 6× for input and output and 2.5× for cache reads.",
        )
        .with_modes(&[("fast", "6× in/out")]),
        "claude-haiku-5-5" => HAIKU,
        _ if GPT6.contains(&id) => Usage::new(
            "Fast 2×",
            "Above 272K input tokens, multiply either speed’s prices by 2 for input and cache and 1.5 for output.",
        )
        .with_modes(FAST_TWO),
        _ => Usage::default(),
    }
}

fn copilot(id: &str) -> Usage {
    match id {
        "claude-opus-4.8" | "claude-opus-4-8" => {
            Usage::new("Fast 2×", "Fast preview doubles token prices.").with_modes(FAST_TWO)
        }
        "claude-haiku-5.5" | "claude-haiku-5-5" => HAIKU,
        _ if id == "gpt-5.6-sol" || GPT6.contains(&id) => Usage::new(
            "Over 272K · 2× in / 1.5× out",
            "Above 272K input tokens, input and cache prices double and output costs 1.5×.",
        ),
        _ => Usage::default(),
    }
}

fn kiro(id: &str) -> Usage {
    let rate = match id {
        "auto" => "1×",
        "gpt-5.6-sol" => "4.4× · 8.8× over 272K",
        "gpt-5.6-terra" => "2.2× · 4.4× over 272K",
        "gpt-5.6-luna" => "0.6× · 1.2× over 272K",
        "gpt-6-luna" => "0.2× · 0.4× over 272K",
        "gpt-6.2-astra" => "7.2× · 14.4× over 272K",
        "claude-fable-5.2" | "claude-fable-5.1" => "6×",
        "claude-opus-5.5" => "2×",
        "claude-opus-5" | "claude-opus-4.8" | "claude-opus-4.7" | "claude-opus-4.6" | "claude-opus-4.5" => "2.2×",
        "claude-sonnet-5.6" | "claude-sonnet-5.5" | "claude-sonnet-5" | "claude-sonnet-4.6" | "claude-sonnet-4.5"
        | "claude-sonnet-4.0" | "claude-sonnet-4" => "1.3×",
        "claude-haiku-5.5" => "0.06× · 0.3× over 100K",
        "claude-haiku-4.5" => "0.4×",
        "grok-4.7" => "2.7× · 5.4× over 200K",
        "amazon-ergo" => "1.2×",
        "kimi-k3" => "2.4×",
        "deepseek-3.2" | "deepseek-v3.2" | "minimax-m2.5" => "0.25×",
        "glm-5" => "0.5×",
        "minimax-m2.1" => "0.15×",
        "qwen3-coder-next" => "0.05×",
        _ => return Usage::default(),
    };
    Usage::new(
        rate,
        "Kiro credit multiplier compared with Auto. Longer requests can cross a pricing threshold.",
    )
}

fn qoder(id: &str) -> Usage {
    let mut buf = [0u8; 32];
    let lower = if id.len() <= buf.len() {
        for (dst, &src) in buf.iter_mut().zip(id.as_bytes()) {
            *dst = src.to_ascii_lowercase();
        }
        std::str::from_utf8(&buf[..id.len()]).unwrap_or("")
    } else {
        return Usage::default();
    };
    let rate = match lower {
        "auto" => "≈0.3×",
        "ultimate" => "≈2×",
        "fast" => "≈0.6×",
        "efficient" => {
            return Usage::new(
                "0.1× · promo 0×",
                "Temporarily free on paid plans. Service accounts pay 0.1×.",
            );
        }
        "qwen4-max" => "≈0.4×",
        "qwen3.8-max" | "deepseek-v4-pro" => "≈0.5×",
        "glm-5.3" | "kimi-k2.8-preview" => "≈0.8×",
        "qwen3.8-flash" | "deepseek-flash" | "glm-5.3-flash" | "minimax-m3.1-flash" => "≈0.1×",
        "kimi-k3.1-pro" => "≈1×",
        _ => return Usage::default(),
    };
    Usage::new(
        rate,
        "Qoder reference credit multiplier. Actual usage varies with settings and time of day.",
    )
}

pub(super) fn lookup(agent: &str, id: &str) -> Usage {
    let agent = agent.strip_prefix("acp:").unwrap_or(agent);
    let (provider, model) = match agent {
        "opencode" | "pi" | "omp" | "cline" | "kilo" | "goose" | "hermes" => {
            let Some(route) = id.split_once('/') else {
                return Usage::default();
            };
            route
        }
        _ => (agent, id),
    };
    match provider {
        "codex" | "codex-cloud" | "openai-codex" => codex(model),
        "openai" if matches!(model, "gpt-6.2-astra" | "gpt-6.2-sol") => Usage::new(
            "Fast 2× · Ultrafast 3×/6×",
            "API token prices. Ultrafast costs 3× through Feb 28, 2027 PT, then 6×.",
        )
        .with_modes(&[("fast", "2×"), ("ultrafast", "3× promo / 6×")]),
        "claude" | "claude-cloud" => claude(model.strip_suffix("[1m]").unwrap_or(model)),
        "anthropic" if model == "claude-haiku-5-5" => HAIKU,
        "grok" | "grok-cloud" | "cursor" | "cursor-acp" => grok(model.strip_suffix("-fast").unwrap_or(model)),
        "copilot" | "copilot-acp" | "github-copilot" => copilot(model.strip_suffix("-fast").unwrap_or(model)),
        "kiro" => kiro(model),
        "qoder" => qoder(model),
        "junie" if model == "eco" => Usage::new("Lower cost", "Eco switches to a cheaper model after planning."),
        "amp-acp" => match model {
            "low" => Usage::new("Lower cost", "Amp routes by capability and cost."),
            "high" | "ultra" => Usage::new("Higher cost", "Amp routes by capability and cost."),
            _ => Usage::default(),
        },
        "factory" | "factory-droid" => factory::lookup(model),
        _ => catalog::lookup(provider, model),
    }
}

pub(super) fn agent_mode(provider: &str, model: &str, mode: &str) -> (&'static str, &'static str) {
    match provider.strip_prefix("acp:").unwrap_or(provider) {
        "amp-acp" | "qoder" | "junie" => {
            let usage = lookup(provider, mode);
            (usage.label, usage.note)
        }
        _ => lookup(provider, model).hint(mode),
    }
}

/// Rate multiplier detail and note for a provider option choice across all harnesses
/// (e.g., Codex `service_tier`, Claude/OMP `fast_mode`, Cursor ACP `fast` select with `on`/`off`,
/// Grok/OpenCode/Factory/OCI speed tiers).
pub(super) fn option_choice_hint(
    provider: &str,
    model: &str,
    control_key: &str,
    choice_value: &str,
    choice_label: &str,
) -> (&'static str, &'static str) {
    let usage = lookup(provider, model);
    let value_key = choice_value.trim();
    let (detail, note) = usage.hint(value_key);
    if !detail.is_empty() {
        return (detail, note);
    }
    let label_key = choice_label.trim();
    if !label_key.eq_ignore_ascii_case(value_key) {
        let (detail, note) = usage.hint(label_key);
        if !detail.is_empty() {
            return (detail, note);
        }
    }
    if value_key.eq_ignore_ascii_case("priority") {
        let (detail, note) = usage.hint("fast");
        if !detail.is_empty() {
            return (detail, note);
        }
    }
    let key_norm = control_key.trim();
    let is_fast_key = ["fast", "fast_mode", "fast-mode", "fastmode"]
        .iter()
        .any(|k| key_norm.eq_ignore_ascii_case(k));
    let is_speed_key = is_fast_key
        || ["service_tier", "servicetier", "speed", "tier", "ultrafast"]
            .iter()
            .any(|k| key_norm.eq_ignore_ascii_case(k));
    let is_inactive = |s: &str| {
        ["default", "standard", "normal", "off", "false", "disabled", "none"]
            .iter()
            .any(|k| s.eq_ignore_ascii_case(k))
    };
    let inactive_choice = value_key.is_empty() || is_inactive(value_key) || is_inactive(label_key);
    if is_fast_key && !inactive_choice {
        return usage.hint("fast");
    }
    if is_speed_key && (value_key.eq_ignore_ascii_case("flex") || label_key.eq_ignore_ascii_case("flex")) {
        return (
            "Slower · lower cost",
            "Lower-cost, slower processing that may wait for spare capacity. Best for background work.",
        );
    }
    if is_speed_key && inactive_choice {
        return ("", "Standard processing speed and normal usage rate.");
    }
    ("", "")
}

pub(super) fn command(provider: &str, model: &str, command: &str) -> &'static str {
    let provider = provider.strip_prefix("acp:").unwrap_or(provider);
    let claude_model = model.strip_suffix("[1m]").unwrap_or(model);
    match command {
        "/ultrathink" if matches!(provider, "claude" | "claude-cloud") => "Deeper reasoning for one turn",
        "/ultracode" if matches!(provider, "claude" | "claude-cloud") => "Extra agent work",
        "/fast" if matches!(provider, "claude" | "claude-cloud") && !claude(claude_model).mode("fast").is_empty() => {
            "2× · paid credits on plans"
        }
        "/fast" if matches!(provider, "claude" | "claude-cloud") => "May switch model · paid credits on plans",
        "/fast" | "/priority" | "/ultrafast" | "/flex" => lookup(provider, model).mode(&command[1..]),
        "/speed" if matches!(provider, "codex" | "codex-cloud" | "grok" | "grok-cloud" | "cursor" | "cursor-acp") => {
            lookup(provider, model).label
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_billing_and_api_routes_are_distinct() {
        for (agent, model, mode, expected) in [
            ("codex", "gpt-6-astra", "fast_mode", "2.5× included"),
            ("codex", "gpt-6.2-astra", "ultrafast", "6× included"),
            ("opencode", "openai/gpt-6-astra", "fast", "2×"),
            ("pi", "openai-codex/gpt-6-astra", "ultrafast", "8× included"),
            ("omp", "openai/gpt-6-astra", "flex", "0.5×"),
            ("opencode", "vercel/openai/gpt-4o", "fast", "1.7×"),
            ("openai", "gpt-6.2-sol", "ultrafast", "3× promo / 6×"),
            ("grok", "grok-4.5", "fast", "2× in · 3× out"),
            ("cursor", "grok-4.7-500k", "fast", "1.5× vs 500K"),
            ("claude", "claude-opus-5-5", "fast", "2× · credits only"),
            ("claude", "claude-opus-4-8", "fast", ""),
            ("github-copilot", "claude-opus-4.8", "fast", "2×"),
            ("google-vertex-anthropic", "claude-opus-5-6@default", "fast", "2×"),
            ("factory-droid", "gpt-6.2-astra", "ultrafast", "3×"),
            ("oci", "xai.grok-4.6", "priority", "2×"),
            ("alibaba-cn", "qwen-plus", "reasoning", "≈4×"),
            ("opencode", "unknown/gpt-6-astra", "fast", ""),
            ("opencode", "gpt-6-astra", "fast", ""),
            ("codex", "gpt-6.3-astra", "ultra", ""),
            ("grok", "grok-4-fast", "fast", ""),
            ("custom", "gpt-6.2-astra", "fast", ""),
        ] {
            assert_eq!(lookup(agent, model).mode(mode), expected, "{agent}/{model} {mode}");
        }
    }

    #[test]
    fn context_and_model_multipliers_do_not_apply_to_effort() {
        for (agent, model, label) in [
            ("claude", "claude-haiku-5-5", "5× over 100K"),
            ("acp:kiro", "claude-haiku-5.5", "0.06× · 0.3× over 100K"),
            ("kiro", "grok-4.7", "2.7× · 5.4× over 200K"),
            ("factory-droid", "gpt-5.5-fast", "5×"),
            ("qoder", "Fast", "≈0.6×"),
            ("custom", "ultra", ""),
        ] {
            let usage = lookup(agent, model);
            assert_eq!(usage.label, label);
            assert_eq!(usage.mode("max"), "");
        }
        assert!(effort_hint("claude", "claude-opus-5-6", "max").is_none());
        assert!(effort_hint("claude", "claude-opus-5-5", "high").is_none());
        assert!(
            effort_hint("opencode", "anthropic/claude-opus-5-5", "max")
                .unwrap()
                .0
                .contains("sample")
        );
    }

    #[test]
    fn option_choice_hint_covers_all_harnesses_and_option_shapes() {
        for (provider, model, key, value, label, expected) in [
            ("codex", "gpt-6.2-sol", "service_tier", "priority", "Fast", "2×"),
            ("codex", "gpt-6.2-sol", "service_tier", "priority", "Priority", "2×"),
            ("codex", "gpt-6.2-sol", "service_tier", "flex", "Flex", "Slower · lower cost"),
            ("codex", "gpt-6.2-sol", "service_tier", "ultrafast", "Ultrafast", "6× included"),
            ("codex", "gpt-6.2-sol", "service_tier", "default", "Normal", ""),
            ("claude", "claude-opus-5-5", "fast_mode", "fast_mode", "Fast", "2× · credits only"),
            ("cursor", "grok-4.7-500k", "fast", "on", "On", "1.5× vs 500K"),
            ("cursor", "grok-4.7-500k", "fast", "off", "Off", ""),
            ("acp:cursor", "claude-opus-5-5", "fast", "true", "Enabled", "2×"),
            ("grok", "grok-4.5", "service_tier", "fast", "Fast", "2× in · 3× out"),
            ("omp", "openai/gpt-6-astra", "fast_mode", "fast_mode", "Fast", "2×"),
            ("opencode", "openai/gpt-6.2-sol", "service_tier", "ultrafast", "Ultrafast", "3× promo / 6×"),
            ("opencode", "openai/gpt-5.4", "service_tier", "flex", "Flex", "0.5×"),
            ("factory", "gpt-6.2-sol", "service_tier", "ultrafast", "Ultrafast", "3×"),
            ("factory-droid", "gpt-6.2-astra", "service_tier", "fast", "Fast", "2×"),
            ("copilot", "claude-opus-4.8", "fast", "on", "On", "2×"),
            ("opencode", "oci/xai.grok-4.6", "service_tier", "priority", "Priority", "2×"),
        ] {
            assert_eq!(
                option_choice_hint(provider, model, key, value, label).0,
                expected,
                "{provider}/{model} {key}={value} ({label})"
            );
        }
    }

    #[test]
    fn command_hints_handle_context_suffixes_and_acp_prefixes() {
        assert_eq!(command("claude", "claude-opus-5-5[1m]", "/fast"), "2× · paid credits on plans");
        assert_eq!(command("claude-cloud", "claude-opus-5-5", "/ultrathink"), "Deeper reasoning for one turn");
        assert_eq!(command("acp:cursor", "grok-4.7", "/speed"), "Fast 2× · 3× over 256K");
        assert_eq!(option_choice_hint("codex", "gpt-6.2-sol", "Service_Tier", "PRIORITY", "Fast").0, "2×");
    }
}
