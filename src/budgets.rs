use crate::protocol::AgentSnapshot;
use hexu_usage_api::budget::BudgetLimits;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BudgetSettings {
    pub tokens: u64,
    pub usd: f64,
    pub stop_running: bool,
}

impl BudgetSettings {
    pub fn limits(self) -> BudgetLimits {
        BudgetLimits {
            tokens: self.tokens,
            usd: self.usd,
        }
    }

    pub fn enabled(self) -> bool {
        self.limits().enabled()
    }

    fn usd_limit(self) -> Option<f64> {
        (self.usd.is_finite() && self.usd > 0.0).then_some(self.usd)
    }

    pub fn reached(self, agent: &AgentSnapshot) -> Reached {
        let usage = SessionUsage::from_snapshot(agent);
        Reached {
            tokens: self.tokens > 0 && usage.tokens.is_some_and(|n| n >= self.tokens),
            usd: self
                .usd_limit()
                .zip(usage.usd)
                .is_some_and(|(limit, usd)| usd >= limit),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reached {
    tokens: bool,
    usd: bool,
}

impl Reached {
    pub fn label(self) -> Option<&'static str> {
        match (self.tokens, self.usd) {
            (false, false) => None,
            (true, false) => Some("Token budget reached"),
            (false, true) => Some("Cost budget reached"),
            (true, true) => Some("Token and cost budgets reached"),
        }
    }
}

#[derive(Default)]
pub struct BudgetNotices {
    reached: std::collections::HashMap<String, Reached>,
    cancel_requested: std::collections::HashSet<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct BudgetAction {
    pub notify: Option<&'static str>,
    pub cancel: bool,
}

impl BudgetNotices {
    pub fn observe(&mut self, settings: BudgetSettings, agent: &AgentSnapshot) -> BudgetAction {
        let reached = settings.reached(agent);
        let Some(label) = reached.label() else {
            self.remove(&agent.id);
            return BudgetAction::default();
        };
        let previous = self.reached.get(&agent.id).copied().unwrap_or_default();
        let notify = ((reached.tokens && !previous.tokens) || (reached.usd && !previous.usd))
            .then_some(label);
        if previous != reached {
            self.reached.insert(agent.id.clone(), reached);
        }

        let cancel = if settings.stop_running && agent.status == "running" {
            if self.cancel_requested.contains(&agent.id) {
                false
            } else {
                self.cancel_requested.insert(agent.id.clone())
            }
        } else {
            self.cancel_requested.remove(&agent.id);
            false
        };
        BudgetAction { notify, cancel }
    }

    pub fn remove(&mut self, id: &str) {
        self.reached.remove(id);
        self.cancel_requested.remove(id);
    }
}

#[derive(Default)]
struct SessionUsage {
    tokens: Option<u64>,
    usd: Option<f64>,
}

impl SessionUsage {
    fn from_snapshot(agent: &AgentSnapshot) -> Self {
        let mut totals = Self::default();
        if let Some(usage) = &agent.last_usage {
            // Pi and OMP publish cumulative counters. Other providers can put
            // the last turn or request here instead.
            if matches!(agent.provider.as_str(), "pi" | "omp") {
                totals.tokens = usage
                    .input_tokens
                    .zip(usage.output_tokens)
                    .map(|(input, output)| input.saturating_add(output));
                totals.usd = usage
                    .total_cost_usd
                    .filter(|usd| usd.is_finite() && *usd >= 0.0);
            }
        }
        totals.tokens = totals.tokens.or_else(|| {
            agent
                .session_metrics
                .iter()
                .filter(|metric| metric.label == "Total tokens")
                .find_map(|metric| metric.value.parse::<u64>().ok())
        });
        // Formatted session totals can round up. Compare their lower bound so
        // they never request a stop before a configured limit.
        for metric in &agent.session_metrics {
            match metric.label.as_str() {
                "Tokens" if totals.tokens.is_none() => {
                    totals.tokens = token_pair_floor(&metric.value)
                }
                "Cost" if totals.usd.is_none() => totals.usd = cost_floor(&metric.value),
                _ => {}
            }
        }
        totals
    }
}

fn token_pair_floor(value: &str) -> Option<u64> {
    let (input, output) = value.split_once(" ↑ · ")?;
    Some(token_floor(input)?.saturating_add(token_floor(output.strip_suffix(" ↓")?)?))
}

fn token_floor(value: &str) -> Option<u64> {
    if let Ok(exact) = value.parse::<u64>() {
        return Some(exact);
    }
    let (number, step) = value
        .strip_suffix('K')
        .map(|n| (n, 100u64))
        .or_else(|| value.strip_suffix('M').map(|n| (n, 100_000)))?;
    let (whole, fraction) = number.split_once('.')?;
    if fraction.len() != 1 || !fraction.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    whole
        .parse::<u64>()
        .ok()?
        .checked_mul(10)?
        .checked_add(u64::from(fraction.as_bytes()[0] - b'0'))?
        .checked_mul(step)?
        .checked_sub(step / 2)
}

fn cost_floor(value: &str) -> Option<f64> {
    let value = value.strip_prefix('$')?;
    let (whole, fraction) = value.split_once('.')?;
    let half_step = match fraction.len() {
        2 => 0.005,
        3 => 0.0005,
        _ => return None,
    };
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let displayed = value.parse::<f64>().ok()?;
    displayed
        .is_finite()
        .then(|| (displayed - half_step).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{AgentMetric, AgentUsage};

    #[test]
    fn checks_only_session_totals_and_allows_missing_cost() {
        let settings = BudgetSettings {
            tokens: 1000,
            usd: 0.5,
            stop_running: true,
        };
        let mut agent = AgentSnapshot {
            provider: "codex".into(),
            last_usage: Some(AgentUsage {
                input_tokens: Some(1000),
                output_tokens: Some(50),
                context_window_used_tokens: Some(10_000),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(settings.reached(&agent).label(), None);
        agent.provider = "pi".into();
        assert_eq!(
            settings.reached(&agent).label(),
            Some("Token budget reached")
        );
    }

    #[test]
    fn rounded_metrics_can_only_trigger_above_their_lower_bound() {
        let agent = AgentSnapshot {
            session_metrics: vec![
                AgentMetric {
                    label: "Tokens".into(),
                    value: "1.0K ↑ · 11 ↓".into(),
                    tone: None,
                },
                AgentMetric {
                    label: "Cost".into(),
                    value: "$1.00".into(),
                    tone: None,
                },
            ],
            ..Default::default()
        };
        let settings = BudgetSettings {
            tokens: 1000,
            usd: 1.00,
            stop_running: true,
        };
        assert_eq!(settings.reached(&agent).label(), None);
        let settings = BudgetSettings {
            tokens: 961,
            usd: 0.99,
            ..settings
        };
        assert_eq!(
            settings.reached(&agent).label(),
            Some("Token and cost budgets reached")
        );
        assert_eq!(token_pair_floor("1.0M ↑ · 1.3K ↓"), Some(951_250));
        assert_eq!(token_pair_floor("1.23K ↑ · 1 ↓"), None);
        assert_eq!(cost_floor("<$0.001"), None);
        assert_eq!(cost_floor("$+1.23"), None);
    }

    #[test]
    fn exact_session_tokens_win_over_rounded_display_metrics() {
        let agent = AgentSnapshot {
            session_metrics: vec![
                AgentMetric {
                    label: "Tokens".into(),
                    value: "3.0K ↑ · 1 ↓".into(),
                    tone: None,
                },
                AgentMetric {
                    label: "Total tokens".into(),
                    value: "1000".into(),
                    tone: None,
                },
            ],
            ..Default::default()
        };
        assert!(
            BudgetSettings {
                tokens: 1000,
                ..Default::default()
            }
            .reached(&agent)
            .tokens
        );
        assert!(
            !BudgetSettings {
                tokens: 1001,
                ..Default::default()
            }
            .reached(&agent)
            .tokens
        );
    }

    #[test]
    fn warns_once_and_requests_cancel_once_per_running_period() {
        let mut settings = BudgetSettings {
            tokens: 10,
            ..Default::default()
        };
        let mut agent = AgentSnapshot {
            id: "a".into(),
            provider: "omp".into(),
            status: "running".into(),
            last_usage: Some(AgentUsage {
                input_tokens: Some(8),
                output_tokens: Some(2),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut notices = BudgetNotices::default();
        assert_eq!(
            notices.observe(settings, &agent),
            BudgetAction {
                notify: Some("Token budget reached"),
                cancel: false,
            }
        );
        settings.stop_running = true;
        assert_eq!(
            notices.observe(settings, &agent),
            BudgetAction {
                notify: None,
                cancel: true
            }
        );
        assert_eq!(notices.observe(settings, &agent), BudgetAction::default());
        agent.status = "idle".into();
        assert_eq!(notices.observe(settings, &agent), BudgetAction::default());
        agent.status = "initializing".into();
        assert_eq!(notices.observe(settings, &agent), BudgetAction::default());
        agent.status = "running".into();
        assert!(notices.observe(settings, &agent).cancel);
    }

    #[test]
    fn missing_counters_reset_only_the_affected_agent() {
        let settings = BudgetSettings {
            tokens: 10,
            usd: f64::NAN,
            stop_running: true,
        };
        assert!(settings.enabled());
        assert!(
            !BudgetSettings {
                tokens: 0,
                ..settings
            }
            .enabled()
        );
        let mut notices = BudgetNotices::default();
        let mut agent = AgentSnapshot {
            provider: "pi".into(),
            status: "running".into(),
            last_usage: Some(AgentUsage {
                input_tokens: Some(10),
                output_tokens: Some(0),
                ..Default::default()
            }),
            ..Default::default()
        };
        let reached = BudgetAction {
            notify: Some("Token budget reached"),
            cancel: true,
        };
        for id in ["a", "b"] {
            agent.id = id.into();
            assert_eq!(notices.observe(settings, &agent), reached);
            assert_eq!(notices.observe(settings, &agent), BudgetAction::default());
        }
        agent.last_usage.as_mut().unwrap().output_tokens = None;
        assert_eq!(notices.observe(settings, &agent), BudgetAction::default());
        agent.last_usage.as_mut().unwrap().output_tokens = Some(0);
        assert_eq!(notices.observe(settings, &agent), reached);
        agent.id = "a".into();
        assert_eq!(notices.observe(settings, &agent), BudgetAction::default());
        notices.remove("a");
        assert_eq!(notices.observe(settings, &agent), reached);
    }
}
