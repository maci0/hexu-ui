use super::*;
use crate::plugin_aot::AotPluginTheme;
use crate::theme_list::ThemeRef;
use crate::config::{self, AlertMode, AppConfig, ChatDisplay, FilesViewMode, WorkspaceIsolation};
use crate::hexu_cli::{ConfigSetting, HexuCli};
use serde::Serialize;

/// The page of Settings that shows each key with the level it needs, or the view that has the key instead.
const SECTIONS: &[(&str, Option<SettingsLevel>, &str)] = {
    use SettingsLevel::{Experimental, Expert, Simple, Standard};
    &[
        ("General", None, "settingsLevel"),
        (
            "Appearance",
            Some(Simple),
            "onboardingPreset theme activePluginTheme autoLightTheme autoDarkTheme density terminalTheme zenMode",
        ),
        ("Appearance", Some(Standard), "titlebarStyle"),
        ("Text and layout", Some(Simple), "uiFontSize contentFontSize codeFontSize terminalFontSize"),
        ("Text and layout", Some(Standard), "monoFont contentWidth userBubblePercent splitPaneGap"),
        (
            "Animations & effects",
            Some(Standard),
            "animateInterface animateHome arenaVisualizations animationEffects.*",
        ),
        (
            "Sidebar",
            Some(Standard),
            "sidebarSort sidebarTrailing workspaceNames sidebarShowAgents listSubagents bundleWorkspaces nestedWorkspaces tabsOnLeft showCpuUse focusSets managerPinned sidebar.order sidebar.inbox.* sidebar.working.* sidebar.tools.* sidebar.showBadges sidebar.hiddenCategories sidebar.hiddenTools sidebar.pinnedTools",
        ),
        ("Keyboard shortcuts", Some(Standard), "keybindings.overrides"),
        ("Chat", Some(Simple), "keepLastModel keepLastThinking keepLastMode keepLastOptions sendShortcut spellcheck linkOpenTarget"),
        ("Chat", Some(Standard), "sendBehavior showAllUsageLimits chatDisplay showOverview autoExpandReasoning"),
        ("Notifications", Some(Simple), "alertMode desktopAlerts alerts.hidePreviews alerts.sound"),
        ("Notifications", Some(Standard), "alerts.permission alerts.error alerts.finished alerts.plugins"),
        ("Timeline & tasks", Some(Standard), "timelineTasks.*"),
        (
            "Voice",
            Some(Standard),
            "spaceHoldDictationDelayMs muteOutputWhileDictating reviewManagerDictationBeforeSend dictationContextBiasing dictationCustomTerms",
        ),
        ("Manager", Some(Standard), "managerName instantManagerCommands"),
        ("Manager", Some(Expert), "logManagerRequests"),
        ("Plugins", Some(Standard), "disabledPluginUis builtinPluginUis.*"),
        ("Budgets", Some(Standard), "budgets.tokens budgets.usd budgets.stopRunning"),
        (
            "Connection",
            Some(Standard),
            "clipboardSync.enabled clipboardSync.maxKib clipboardSync.excludeSensitive",
        ),
        ("Updates", Some(Simple), "downloadUpdates restartOnUpdate"),
        ("Bug reports", Some(Standard), "bugReports.*"),
        ("Performance", Some(Expert), "vsync maxFps showFpsHud adaptivePrefetch"),
        (
            "Experimental",
            Some(Experimental),
            "microvm.* microvm.limits.* experimentalResourceQos experimentalAotPlugins experimentalPluginCatalog",
        ),
        ("Resources", None, "autoOptimize agentPriorities"),
        ("New workspace", None, "newWorkspaceIsolation projectLocation"),
        ("Explorer", None, "explorerFilesView hideWhitespace"),
        ("Import sessions", None, "importTemporary"),
        ("Workspace Board", None, "ownerAvatar"),
        ("Agent Graph", None, "agentGraphMode"),
        ("Vibe", None, "vibeMode"),
    ]
};

fn encode(value: impl Serialize) -> Value {
    serde_json::to_value(value).expect("settings serialize to JSON")
}

fn node<'a>(document: &'a Value, key: &str) -> Option<&'a Value> {
    key.split('.')
        .try_fold(document, |value, part| value.get(part))
}

fn matches_query(query: &str, fields: &[&str]) -> bool {
    let text = fields.join(" ").to_ascii_lowercase();
    let compact: String = text.chars().filter(char::is_ascii_alphanumeric).collect();
    query.to_ascii_lowercase().split_whitespace().all(|word| {
        let word_key: String = word.chars().filter(char::is_ascii_alphanumeric).collect();
        text.contains(word) || (!word_key.is_empty() && compact.contains(&word_key))
    })
}

fn local_document(config: &AppConfig, vibe_mode: bool) -> Value {
    let mut doc = encode(config);
    doc["keybindings"]["overrides"] = encode(&config.keybindings.overrides);
    doc["alertMode"] = encode(config.alert_mode());
    doc["vibeMode"] = json!(vibe_mode);
    doc
}

fn local_key_matches(name: &str, key: &str) -> bool {
    let alias = match name {
        "animateInterface" => "motion",
        "zenMode" => "zen",
        "vibeMode" => "vibe",
        _ => name,
    };
    alias.eq_ignore_ascii_case(key)
        || name.bytes().map(|c| c.to_ascii_lowercase()).eq(key
            .bytes()
            .filter(|&c| c != b'_')
            .map(|c| c.to_ascii_lowercase()))
}

/// Every key with its page and level from [`SECTIONS`].
fn local_keys(doc: &Value) -> impl Iterator<Item = (&'static str, Option<SettingsLevel>, String)> + '_ {
    SECTIONS.iter().flat_map(move |&(section, level, keys)| {
        keys.split_whitespace().flat_map(move |key| {
            if let Some(prefix) = key.strip_suffix(".*") {
                node(doc, prefix)
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .filter(|(name, _)| !(prefix == "microvm" && name.as_str() == "limits"))
                    .map(|(name, _)| (section, level, format!("{prefix}.{name}")))
                    .collect::<Vec<_>>()
            } else {
                vec![(section, level, key.to_owned())]
            }
        })
    })
}

fn choices(key: &str, plugin_themes: &[AotPluginTheme]) -> Value {
    let for_auto = |dark| {
        let themes = ThemeKind::ALL.map(ThemeRef::Builtin).into_iter().chain(plugin_themes.iter().map(ThemeRef::Plugin));
        encode(themes.filter(|theme| theme.suits(dark)).map(ThemeRef::choice).collect::<Vec<_>>())
    };
    match key {
        // `hexuDark` is another name of `paseoDark`.
        "theme" => encode(ThemeKind::ALL.iter().map(encode).chain([json!("hexuDark")]).collect::<Vec<_>>()),
        "activePluginTheme" => encode(plugin_themes.iter().map(|theme| &theme.id).collect::<Vec<_>>()),
        "autoLightTheme" => for_auto(false),
        "autoDarkTheme" => for_auto(true),
        "titlebarStyle" => encode(TitlebarStyle::ALL),
        "terminalTheme" => encode(TerminalTheme::ALL),
        "settingsLevel" => encode(SettingsLevel::ALL),
        "onboardingPreset" => encode(config::OnboardingPreset::ALL),
        "density" => encode(DensityPreset::ALL),
        "sidebar.inbox.start" | "sidebar.working.start" | "sidebar.tools.start" => encode(config::SidebarStart::ALL),
        "sidebarSort" => encode(SidebarSort::ALL),
        "sidebarTrailing" => encode(SidebarTrailing::ALL),
        "workspaceNames" => encode(WorkspaceNames::ALL),
        "contentWidth" => encode(ContentWidthPreset::ALL),
        "sendShortcut" => encode(SendShortcut::ALL),
        "sendBehavior" => encode(SendBehavior::ALL),
        "linkOpenTarget" => encode(LinkOpenTarget::ALL),
        "alertMode" => encode(AlertMode::ALL),
        "chatDisplay" => encode(ChatDisplay::ALL),
        "agentGraphMode" => encode([
            config::GraphMode::Classic,
            config::GraphMode::Guild,
            config::GraphMode::Platinum,
            config::GraphMode::Sortie,
            config::GraphMode::Spydr,
            config::GraphMode::Unix3d,
        ]),
        "timelineTasks.agentSteps" => encode(config::AgentStepsLevel::ALL),
        "explorerFilesView" => encode([FilesViewMode::Tree, FilesViewMode::Folder]),
        "newWorkspaceIsolation" => encode([
            WorkspaceIsolation::ProjectFolder,
            WorkspaceIsolation::NewWorktree,
        ]),
        "bugReports.cause" | "bugReports.issue" | "bugReports.fix" | "bugReports.pull" => encode([
            crate::bug_reports::Consent::Off,
            crate::bug_reports::Consent::Ask,
            crate::bug_reports::Consent::Automatic,
        ]),
        _ => Value::Null,
    }
}

fn range(key: &str) -> Value {
    match key {
        "maxFps" => json!([config::MAX_FPS_RANGE.start(), config::MAX_FPS_RANGE.end()]),
        "splitPaneGap" => json!([0, config::MAX_SPLIT_PANE_GAP]),
        "uiFontSize" => json!([config::UI_FONT_RANGE.start(), config::UI_FONT_RANGE.end()]),
        "contentFontSize" => json!([
            config::CONTENT_FONT_RANGE.start(),
            config::CONTENT_FONT_RANGE.end()
        ]),
        "codeFontSize" | "terminalFontSize" => json!([
            config::CODE_FONT_RANGE.start(),
            config::CODE_FONT_RANGE.end()
        ]),
        "userBubblePercent" => json!([
            config::USER_BUBBLE_RANGE.start(),
            config::USER_BUBBLE_RANGE.end()
        ]),
        "spaceHoldDictationDelayMs" => json!([
            config::SPACE_HOLD_DICTATION_DELAY_MS_RANGE.start(),
            config::SPACE_HOLD_DICTATION_DELAY_MS_RANGE.end()
        ]),
        "clipboardSync.maxKib" => json!([
            config::CLIPBOARD_SYNC_MAX_KIB_RANGE.start(),
            config::CLIPBOARD_SYNC_MAX_KIB_RANGE.end()
        ]),
        "timelineTasks.detailsZoomPercent" => json!([60, 190]),
        "bugReports.daily" => json!([1, 20]),
        "bugReports.minutes" => json!([10, 600]),
        "microvm.limits.cpus" => json!([1, 16]),
        "microvm.limits.memoryMib" => json!([512, 32768]),
        "microvm.limits.diskGib" => json!([1, 128]),
        _ => Value::Null,
    }
}

fn value_type(key: &str, value: &Value) -> &'static str {
    match key {
        "maxFps" => "integer or null",
        "activePluginTheme" | "bugReports.mode" => "string or null",
        _ if value.is_boolean() => "boolean",
        _ if value.is_string() => "string",
        _ if value.is_u64() => "integer",
        _ if value.is_number() => "number",
        _ if value.is_array() => "array",
        _ => "object",
    }
}

fn displayed_value<'a>(key: &str, value: &'a Value) -> &'a Value {
    if matches!(
        key,
        "bugReports.words" | "bugReports.instructions" | "microvm.harness"
    ) && value.as_str().is_some_and(|s| !s.is_empty())
    {
        &Value::Null
    } else {
        value
    }
}

fn local_rows(doc: &Value, plugin_themes: &[AotPluginTheme], query: &str) -> Vec<Value> {
    local_keys(doc)
        .filter_map(|(section, level, key)| {
            let alias = match key.as_str() {
                "spaceHoldDictationDelayMs" => "hold to dictate delay",
                "reviewManagerDictationBeforeSend" => "review before sending dictation Manager Ctrl+Space chat hold Space release to send",
                "dictationContextBiasing" => "context biasing voice dictation vocabulary workspace terms",
                "dictationCustomTerms" => "custom vocabulary bias terms phrases dictation",
                "animateInterface" => "motion",
                "monoFont" => "terminal font code font fonts typography",
                "uiFontSize" | "contentFontSize" | "codeFontSize" | "terminalFontSize" => "fonts typography",
                _ => "",
            };
            if !matches_query(query, &[&key, section, alias, "hexu"]) {
                return None;
            }
            let value = node(doc, &key)?;
            let shown = displayed_value(&key, value);
            Some(json!({
                "key": key, "section": section, "level": level, "scope": "hexu-ui", "value": shown, "redacted": shown != value,
                "type": value_type(&key, value), "validValues": choices(&key, plugin_themes),
                "range": range(&key), "supportsUnset": true,
            }))
        })
        .collect()
}

fn change_config(
    config: &AppConfig,
    key: &str,
    value: &Value,
    plugin_themes: &[AotPluginTheme],
) -> Result<AppConfig, &'static str> {
    if key == "alertMode" {
        let mut updated = config.clone();
        updated.set_alert_mode(if value.is_null() {
            AppConfig::default().alert_mode()
        } else {
            serde_json::from_value(value.clone()).map_err(|_| "Invalid alert mode.")?
        });
        return Ok(updated);
    }

    let mut document = local_document(config, false);
    let value = if value.is_null() {
        node(&local_document(&AppConfig::default(), false), key)
            .ok_or("Unknown hexu setting.")?
            .clone()
    } else {
        let allowed = choices(key, plugin_themes);
        if allowed
            .as_array()
            .is_some_and(|items| !items.contains(value))
        {
            return Err("Value must be one of the listed choices.");
        }
        if let Some(n) = value.as_f64() {
            let bounds = range(key);
            if bounds[0].as_f64().is_some_and(|min| n < min)
                || bounds[1].as_f64().is_some_and(|max| n > max)
                || (key == "budgets.usd" && n < 0.0)
            {
                return Err("Value is outside the valid range.");
            }
        }
        if key == "monoFont" && value.as_str().is_some_and(|font| font.trim().is_empty()) {
            return Err("Enter a font family.");
        }
        value.clone()
    };
    let mut target = &mut document;
    for part in key.split('.') {
        target = target.get_mut(part).ok_or("Unknown hexu setting.")?;
    }
    *target = value;
    let mut updated: AppConfig =
        serde_json::from_value(document).map_err(|_| "Invalid setting value or type.")?;
    updated.clamp();
    Ok(updated)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ugit {
    On,
    Off,
    Auto,
}

impl Ugit {
    fn from_value(value: &Value) -> Result<Self, &'static str> {
        match value {
            Value::Bool(true) => Ok(Self::On),
            Value::Bool(false) => Ok(Self::Off),
            Value::Null => Ok(Self::Auto),
            Value::String(value) => match value.trim().to_ascii_lowercase().as_str() {
                "true" => Ok(Self::On),
                "false" => Ok(Self::Off),
                "auto" | "unset" => Ok(Self::Auto),
                _ => Err("Use true, false, or auto for ugit."),
            },
            _ => Err("Use true, false, or auto for ugit."),
        }
    }

    fn value(self) -> Value {
        match self {
            Self::On => json!(true),
            Self::Off => json!(false),
            Self::Auto => json!("auto"),
        }
    }

    fn patch(self) -> Option<Value> {
        match self {
            Self::On => Some(crate::ui::settings::use_ugit_patch(true)),
            Self::Off => Some(crate::ui::settings::use_ugit_patch(false)),
            Self::Auto => None,
        }
    }
}

fn daemon_section(key: &str) -> &'static str {
    match key {
        "ugit" | "worktrees-root" => "Git",
        key if key == "directory-shadows" || key.ends_with("-mount") => "Daemon Mounts",
        key if key.starts_with("workspace-") => "Workspace Sandbox",
        _ => "Daemon Resource Limits",
    }
}

fn daemon_rows(items: &[ConfigSetting], effective_ugit: Option<bool>, query: &str) -> Vec<Value> {
    items
        .iter()
        .filter_map(|item| {
            let key = item.name.as_str();
            let section = daemon_section(key);
            if !matches_query(
                query,
                &[key, section, &item.description, "daemon hexu config"],
            ) {
                return None;
            }
            let mut row = json!({
                "key": key, "section": section, "scope": "daemon",
                "value": item.value, "default": item.default, "description": item.description,
                "type": "string", "supportsUnset": true, "applyNote": item.apply_note(),
                "restartRequired": item.requires_restart(),
            });
            if key == "ugit" {
                let configured = Ugit::from_value(&json!(item.value)).ok().map(Ugit::value);
                row["value"] = json!(configured);
                row["configuredValue"] = json!(configured);
                row["effectiveValue"] = json!(effective_ugit);
                row["type"] = json!("boolean or auto");
                row["validValues"] = json!([true, false, "auto"]);
            }
            Some(row)
        })
        .collect()
}

enum Work {
    List { local: Vec<Value>, query: String },
    Set { key: String, value: Value },
}

enum Answer {
    Reply(Value),
    Git {
        old: Value,
        desired: Ugit,
        patch: Value,
    },
}

type Job = crossbeam_channel::Receiver<Result<Answer, String>>;

#[derive(Default)]
pub(super) struct SettingsRequests {
    job: Option<(String, Job)>,
    context: Option<(String, u64, bool, crossbeam_channel::Receiver<Option<bool>>)>,
    live_save: Option<(String, LiveSetting, Value, Value)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiveSetting {
    Ugit,
    Dictation,
    VoiceMode,
    AutoArchiveAfterMerge,
    IdleRuntimeCleanup,
    ResumeOnStartup,
    DefaultSystemPrompt,
    EnableTerminalAgentHooks,
    UsageEnabled,
    ToolsEnabled,
    ToolsOrchestration,
    ToolsSchedules,
    ToolsChangeRequests,
    ToolsBrowser,
    GitMaxProcessConcurrency,
    GitMaxProcessesPerSecond,
    AgentIsolationMode,
    AgentIsolationEgressAudit,
}

impl LiveSetting {
    const DAEMON_LIVE: [Self; 17] = [
        Self::Dictation,
        Self::VoiceMode,
        Self::AutoArchiveAfterMerge,
        Self::IdleRuntimeCleanup,
        Self::ResumeOnStartup,
        Self::DefaultSystemPrompt,
        Self::EnableTerminalAgentHooks,
        Self::UsageEnabled,
        Self::ToolsEnabled,
        Self::ToolsOrchestration,
        Self::ToolsSchedules,
        Self::ToolsChangeRequests,
        Self::ToolsBrowser,
        Self::GitMaxProcessConcurrency,
        Self::GitMaxProcessesPerSecond,
        Self::AgentIsolationMode,
        Self::AgentIsolationEgressAudit,
    ];

    const fn key(self) -> &'static str {
        match self {
            Self::Ugit => "ugit",
            Self::Dictation => "dictationEnabled",
            Self::VoiceMode => "voiceModeEnabled",
            Self::AutoArchiveAfterMerge => "autoArchiveAfterMerge",
            Self::IdleRuntimeCleanup => "idleRuntimeCleanup",
            Self::ResumeOnStartup => "resumeOnStartup",
            Self::DefaultSystemPrompt => "defaultSystemPrompt",
            Self::EnableTerminalAgentHooks => "enableTerminalAgentHooks",
            Self::UsageEnabled => "usageEnabled",
            Self::ToolsEnabled => "toolsEnabled",
            Self::ToolsOrchestration => "tools.orchestration",
            Self::ToolsSchedules => "tools.schedules",
            Self::ToolsChangeRequests => "tools.changeRequests",
            Self::ToolsBrowser => "tools.browser",
            Self::GitMaxProcessConcurrency => "git.maxProcessConcurrency",
            Self::GitMaxProcessesPerSecond => "git.maxProcessesPerSecond",
            Self::AgentIsolationMode => "agentIsolation.mode",
            Self::AgentIsolationEgressAudit => "agentIsolation.egressAudit",
        }
    }

    const fn section(self) -> &'static str {
        match self {
            Self::Ugit | Self::AutoArchiveAfterMerge | Self::GitMaxProcessConcurrency | Self::GitMaxProcessesPerSecond => "Git",
            Self::Dictation | Self::VoiceMode => "Voice",
            Self::AgentIsolationMode | Self::AgentIsolationEgressAudit => "Agent Isolation",
            _ => "Agents",
        }
    }

    const fn alias(self) -> &'static str {
        match self {
            Self::Dictation => "Enable dictation",
            Self::VoiceMode => "Enable voice mode",
            Self::AutoArchiveAfterMerge => "Auto archive merged workspaces",
            Self::IdleRuntimeCleanup => "Idle runtime cleanup",
            Self::ResumeOnStartup => "Resume agents on startup",
            Self::DefaultSystemPrompt => "Default system prompt",
            Self::EnableTerminalAgentHooks => "Terminal agent hooks",
            Self::UsageEnabled => "Check provider usage",
            Self::ToolsEnabled => "Agent tools enabled",
            Self::ToolsOrchestration => "Orchestration tools",
            Self::ToolsSchedules => "Schedule tools",
            Self::ToolsChangeRequests => "Change request tools",
            Self::ToolsBrowser => "Browser tools",
            Self::GitMaxProcessConcurrency => "Git concurrent processes",
            Self::GitMaxProcessesPerSecond => "Git process starts per second",
            Self::Ugit => "Use ugit",
            Self::AgentIsolationMode => "Agent isolation mode",
            Self::AgentIsolationEgressAudit => "Agent isolation egress audit",
        }
    }

    const fn value_type(self) -> &'static str {
        match self {
            Self::GitMaxProcessConcurrency | Self::GitMaxProcessesPerSecond => "integer",
            Self::Ugit => "boolean or auto",
            Self::ResumeOnStartup => "off, prompt, or auto",
            Self::AgentIsolationMode => "string",
            _ => "boolean",
        }
    }

    const fn env_key(self) -> Option<&'static str> {
        match self {
            Self::Dictation => Some("features.dictation.enabled"),
            Self::VoiceMode => Some("features.voiceMode.enabled"),
            _ => None,
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::DAEMON_LIVE
            .into_iter()
            .find(|setting| local_key_matches(setting.key(), key))
    }

    fn read(self, state: &AppState) -> Option<Value> {
        let cfg = state.confirmed_daemon_config.as_ref()?;
        match self {
            Self::Ugit => cfg.git?.use_ugit.map(|v| json!(v)),
            Self::Dictation => state
                .features()
                .speech_settings
                .then(|| cfg.features.as_ref().map(|f| json!(f.dictation.enabled)))
                .flatten(),
            Self::VoiceMode => state
                .features()
                .speech_settings
                .then(|| cfg.features.as_ref().map(|f| json!(f.voice_mode.enabled)))
                .flatten(),
            Self::AutoArchiveAfterMerge => cfg.auto_archive_after_merge.map(|v| json!(v)),
            Self::IdleRuntimeCleanup => cfg.idle_runtime_cleanup.map(|v| json!(v)),
            Self::ResumeOnStartup => cfg.resume_on_startup.map(|v| json!(v.as_str())),
            Self::DefaultSystemPrompt => cfg.default_system_prompt.map(|v| json!(v)),
            Self::EnableTerminalAgentHooks => cfg.enable_terminal_agent_hooks.map(|v| json!(v)),
            Self::UsageEnabled => cfg.usage.and_then(|u| u.enabled).map(|v| json!(v)),
            Self::ToolsEnabled => cfg.tools.and_then(|t| t.enabled).map(|v| json!(v)),
            Self::ToolsOrchestration => cfg.tools.and_then(|t| t.groups.orchestration).map(|v| json!(v)),
            Self::ToolsSchedules => cfg.tools.and_then(|t| t.groups.schedules).map(|v| json!(v)),
            Self::ToolsChangeRequests => cfg.tools.and_then(|t| t.groups.change_requests).map(|v| json!(v)),
            Self::ToolsBrowser => cfg
                .tools
                .and_then(|t| t.groups.browser)
                .or_else(|| cfg.browser_tools.and_then(|b| b.enabled))
                .map(|v| json!(v)),
            Self::GitMaxProcessConcurrency => cfg.git.and_then(|g| g.max_process_concurrency).map(|v| json!(v)),
            Self::GitMaxProcessesPerSecond => cfg.git.and_then(|g| g.max_processes_per_second).map(|v| json!(v)),
            Self::AgentIsolationMode => cfg.agent_isolation.as_ref().map(|iso| json!(iso.mode)),
            Self::AgentIsolationEgressAudit => cfg
                .agent_isolation
                .as_ref()
                .and_then(|iso| iso.egress_audit)
                .map(|v| json!(v)),
        }
    }

    fn parse_patch(self, state: &AppState, value: &Value) -> Result<(Value, Value), &'static str> {
        match self {
            Self::AgentIsolationMode => {
                let mode = value
                    .as_str()
                    .filter(|m| matches!(*m, "off" | "sandbox" | "strict"))
                    .ok_or("Expected one of: off, sandbox, strict.")?;
                Ok((json!(mode), json!({ "agentIsolation": { "mode": mode } })))
            }
            Self::GitMaxProcessConcurrency | Self::GitMaxProcessesPerSecond => {
                let n = value
                    .as_u64()
                    .filter(|&n| (1..=1000).contains(&n))
                    .ok_or("Expected a positive integer between 1 and 1000.")?;
                let field = if self == Self::GitMaxProcessConcurrency {
                    "maxProcessConcurrency"
                } else {
                    "maxProcessesPerSecond"
                };
                Ok((json!(n), json!({ "git": { field: n } })))
            }
            Self::Ugit => Err("Use the ugit handler."),
            Self::ResumeOnStartup => {
                let mode = if let Some(enabled) = value.as_bool() {
                    if enabled {
                        crate::protocol::ResumeOnStartupMode::Auto
                    } else {
                        crate::protocol::ResumeOnStartupMode::Off
                    }
                } else if let Some(text) = value.as_str() {
                    match text {
                        "off" => crate::protocol::ResumeOnStartupMode::Off,
                        "prompt" => crate::protocol::ResumeOnStartupMode::Prompt,
                        "auto" => crate::protocol::ResumeOnStartupMode::Auto,
                        _ => return Err("Expected \"off\", \"prompt\", \"auto\", or a boolean."),
                    }
                } else {
                    return Err("Expected \"off\", \"prompt\", \"auto\", or a boolean.");
                };
                let wire = mode.to_patch_value(state.features().interrupted_sessions);
                Ok((json!(mode.as_str()), json!({ "resumeOnStartup": wire })))
            }
            _ => {
                let enabled = value.as_bool().ok_or("Daemon toggle expects a boolean.")?;
                let patch = match self {
                    Self::Dictation => json!({ "features": { "dictation": { "enabled": enabled } } }),
                    Self::VoiceMode => json!({ "features": { "voiceMode": { "enabled": enabled } } }),
                    Self::AutoArchiveAfterMerge => json!({ "autoArchiveAfterMerge": enabled }),
                    Self::IdleRuntimeCleanup => json!({ "idleRuntimeCleanup": enabled }),
                    Self::DefaultSystemPrompt => json!({ "defaultSystemPrompt": enabled }),
                    Self::EnableTerminalAgentHooks => json!({ "enableTerminalAgentHooks": enabled }),
                    Self::UsageEnabled => json!({ "usage": { "enabled": enabled } }),
                    Self::ToolsEnabled => json!({ "tools": { "enabled": enabled } }),
                    Self::ToolsOrchestration => json!({ "tools": { "groups": { "orchestration": enabled } } }),
                    Self::ToolsSchedules => json!({ "tools": { "groups": { "schedules": enabled } } }),
                    Self::ToolsChangeRequests => json!({ "tools": { "groups": { "changeRequests": enabled } } }),
                    Self::ToolsBrowser => crate::protocol::browser_tools_patch(
                        enabled,
                        state
                            .confirmed_daemon_config
                            .as_ref()
                            .is_some_and(|cfg| cfg.browser_tools.is_some()),
                    ),
                    Self::AgentIsolationEgressAudit => {
                        json!({ "agentIsolation": { "egressAudit": enabled } })
                    }
                    Self::Ugit
                    | Self::ResumeOnStartup
                    | Self::GitMaxProcessConcurrency
                    | Self::GitMaxProcessesPerSecond
                    | Self::AgentIsolationMode => unreachable!(),
                };
                Ok((json!(enabled), patch))
            }
        }
    }
}

fn git_change(old: Value, new: Value, effective: Option<bool>) -> Value {
    let mut reply = json!({"key": "ugit", "scope": "daemon", "oldValue": old, "newValue": new,
        "effectiveValue": effective, "restartRequired": false});
    if reply["newValue"] == true || effective == Some(true) {
        reply["warning"] = json!(crate::ui::settings::UGIT_WARNING);
    }
    reply
}

fn run_hexu_config(cli: HexuCli, work: Work, effective: Option<bool>) -> Result<Answer, String> {
    let items = match cli.config_list() {
        Ok(list) => list.items,
        Err(err) => return daemon_fallback(work, effective, err.display_message().to_owned()),
    };
    match work {
        Work::List { mut local, query } => {
            local.extend(daemon_rows(&items, effective, &query));
            Ok(Answer::Reply(json!({"settings": local})))
        }
        Work::Set { key, value } => {
            let item = items
                .iter()
                .find(|item| item.name == key)
                .ok_or("Unknown daemon setting.")?;
            if key == "ugit" {
                let old = Ugit::from_value(&json!(item.value))?.value();
                let desired = Ugit::from_value(&value)?;
                if old == desired.value() {
                    return Ok(Answer::Reply(git_change(old, desired.value(), effective)));
                }
                if let Some(patch) = desired.patch() {
                    return Ok(Answer::Git {
                        old,
                        desired,
                        patch,
                    });
                }
                cli.config_unset(&key)
                    .map_err(|err| err.display_message().to_owned())?;
                return Ok(Answer::Reply(git_change(old, desired.value(), None)));
            }

            let change = match value {
                Value::Null => cli.config_unset(&key),
                Value::String(ref text) => cli.config_set(&key, text),
                Value::Number(_) | Value::Bool(_) => cli.config_set(&key, &value.to_string()),
                _ => {
                    return Err(
                        "Use a string, number, boolean, or unset for a daemon setting.".into(),
                    );
                }
            }
            .map_err(|err| err.display_message().to_owned())?;
            Ok(Answer::Reply(json!({
                "key": key, "scope": "daemon", "oldValue": item.value, "newValue": change.value,
                "restartRequired": change.changed && item.requires_restart(), "applyNote": item.apply_note(),
            })))
        }
    }
}

impl AppState {
    fn manager_effective_ugit(&self) -> Option<bool> {
        self.confirmed_daemon_config.as_ref()?.git?.use_ugit
    }

    fn manager_local_pid(&self) -> Option<u64> {
        let local_daemon = crate::local_diff::is_local_daemon(&self.daemon_url)
            && matches!(&self.connection, crate::state::ConnectionState::Connected(info) if info.is_hexu_daemon());
        local_daemon
            .then(|| self.daemon_status.as_ref()?.pid)
            .flatten()
    }

    fn request_manager_context(
        &mut self,
        ctx: &egui::Context,
        id: &str,
        include_spydr: bool,
    ) -> Result<Value, &'static str> {
        let Some(pid) = self.manager_local_pid() else {
            return Ok(live_manager_context(self, None, include_spydr));
        };
        if cfg!(test) || self.manager.settings_requests.context.is_some() {
            return Ok(live_manager_context(self, None, include_spydr));
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("manager-hexu-status".into())
            .spawn(move || {
                let managed = HexuCli::default().status().ok().map(|status| {
                    status
                        .daemon
                        .and_then(|d| d.worker_pid.or(d.pid))
                        .map(u64::from)
                        == Some(pid)
                });
                let _ = tx.send(managed);
                ctx.request_repaint();
            })
            .map_err(|_| "Could not check daemon status.")?;
        self.manager.settings_requests.context = Some((id.to_owned(), pid, include_spydr, rx));
        Ok(Value::Null)
    }

    pub(super) fn manager_settings(
        &mut self,
        ctx: &egui::Context,
        action: &str,
        input: &Value,
        id: &str,
    ) -> Result<Value, &'static str> {
        if action == "context" {
            return self.request_manager_context(ctx, id, input["includeHive"] != false);
        }
        let vibe = self.vibe.active || self.vibe.minimized;
        let doc = local_document(&self.config, vibe);
        let themes = self.plugin_themes().cloned().collect::<Vec<_>>();
        let scope = input["scope"].as_str().unwrap_or("all");
        let work = match action {
            "list" => {
                let query = input["query"].as_str().unwrap_or_default();
                let mut local = if scope == "daemon" {
                    vec![]
                } else {
                    local_rows(&doc, &themes, query)
                };
                if scope == "hexu-ui" {
                    return Ok(json!({"settings": local}));
                }
                for setting in LiveSetting::DAEMON_LIVE {
                    if let Some(value) = setting.read(self)
                        && matches_query(query, &[setting.key(), setting.alias(), setting.section(), "daemon"])
                    {
                        let mut row = json!({
                            "key": setting.key(),
                            "scope": "daemon",
                            "section": setting.section(),
                            "value": value,
                            "type": setting.value_type(),
                            "supportsUnset": false,
                            "restartRequired": false,
                        });
                        if matches!(
                            setting,
                            LiveSetting::GitMaxProcessConcurrency | LiveSetting::GitMaxProcessesPerSecond
                        ) {
                            row["range"] = json!([1, 1000]);
                        }
                        local.push(row);
                    }
                }
                Work::List {
                    local,
                    query: query.to_owned(),
                }
            }
            "set" => {
                let key = input["key"].as_str().ok_or("Missing setting key.")?.trim();
                let value = match (input.get("value"), input["unset"] == true) {
                    (Some(value), false) => value,
                    (None, true) => &Value::Null,
                    _ => return Err("Provide either a value or unset."),
                };
                if scope != "daemon"
                    && let Some((_, _, key)) =
                        local_keys(&doc).find(|(_, _, name)| local_key_matches(name, key))
                {
                    let old = node(&doc, &key).cloned().ok_or("Unknown hexu setting.")?;
                    self.change_manager_local(ctx, &key, value, &themes)?;
                    let new_doc =
                        local_document(&self.config, self.vibe.active || self.vibe.minimized);
                    return Ok(
                        json!({"key": key, "scope": "hexu-ui", "oldValue": displayed_value(&key, &old),
                        "newValue": node(&new_doc, &key).map(|v| displayed_value(&key, v)), "restartRequired": false}),
                    );
                }
                if scope == "hexu-ui" {
                    return Err("Unknown hexu setting.");
                }
                if input["confirm"] != true || input.get("dryRun").is_some_and(|value| value != false) {
                    return Err("Daemon settings require confirm: true and dryRun off.");
                }
                Work::Set {
                    key: key.to_ascii_lowercase(),
                    value: value.clone(),
                }
            }
            _ => return Err("Unknown settings action."),
        };

        if self.manager.settings_requests.job.is_some()
            || self.manager.settings_requests.live_save.is_some()
        {
            return Err("Another daemon settings request is in progress.");
        }
        if let Work::Set { key, value } = &work
            && let Some(setting) = LiveSetting::from_key(key)
        {
            let old = setting
                .read(self)
                .ok_or("This daemon setting is unavailable.")?;
            if let Some(env_key) = setting.env_key()
                && self
                    .confirmed_daemon_config
                    .as_ref()
                    .is_some_and(|config| config.env_overrides.contains_key(env_key))
            {
                return Err("This setting is controlled by the daemon environment.");
            }
            let (new_val, patch) = setting.parse_patch(self, value)?;
            self.submit_manager_live_setting(id.to_owned(), setting, old, new_val, patch)?;
            return Ok(Value::Null);
        }
        let effective = self.manager_effective_ugit();
        let expected_pid = self.manager_local_pid();
        let Some(expected_pid) = expected_pid else {
            return match work {
                Work::List { mut local, query } => {
                    append_live_git(&mut local, &query, effective);
                    Ok(json!({"settings": local, "daemonError": LOCAL_CONFIG_UNAVAILABLE}))
                }
                Work::Set { key, value } if key == "ugit" => {
                    let desired = Ugit::from_value(&value)?;
                    let patch = desired.patch().ok_or(LOCAL_CONFIG_UNAVAILABLE)?;
                    if effective.is_none() {
                        return Err("Git settings are unavailable.");
                    }
                    self.submit_manager_live_setting(
                        id.to_owned(),
                        LiveSetting::Ugit,
                        Value::Null,
                        desired.value(),
                        patch,
                    )?;
                    Ok(Value::Null)
                }
                _ => Err(LOCAL_CONFIG_UNAVAILABLE),
            };
        };

        if cfg!(test) {
            return Err("hexu config is disabled in tests.");
        }
        let (result, job) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("manager-hexu-config".into())
            .spawn(move || {
                let cli = HexuCli::default();
                let answer = match cli.status() {
                    Ok(status)
                        if status
                            .daemon
                            .as_ref()
                            .and_then(|d| d.worker_pid.or(d.pid))
                            .map(u64::from)
                            == Some(expected_pid) =>
                    {
                        run_hexu_config(cli, work, effective)
                    }
                    Ok(_) => daemon_fallback(work, effective, LOCAL_CONFIG_UNAVAILABLE.into()),
                    Err(err) => daemon_fallback(work, effective, err.display_message().to_owned()),
                };
                let _ = result.send(answer);
                ctx.request_repaint();
            })
            .map_err(|_| "Could not start the daemon settings request.")?;
        self.manager.settings_requests.job = Some((id.to_owned(), job));
        Ok(Value::Null)
    }

    /// The value of a hexu-ui setting, by the key that `manager_list_settings` shows.
    pub(crate) fn local_setting(&self, key: &str) -> Option<Value> {
        node(&local_document(&self.config, self.vibe.is_running()), key).cloned()
    }

    /// Changes a hexu-ui setting that needs no plugin theme, as `manager_set_setting` does.
    pub(crate) fn set_local_setting(&mut self, ctx: &egui::Context, key: &str, value: &Value) -> Result<(), &'static str> {
        self.change_manager_local(ctx, key, value, &[])
    }

    fn change_manager_local(
        &mut self,
        ctx: &egui::Context,
        key: &str,
        value: &Value,
        themes: &[AotPluginTheme],
    ) -> Result<(), &'static str> {
        if matches!(key, "microvm.writable" | "microvm.offline") {
            return Err("Use manager_microvm_action configure to change MicroVM workspace or network access.");
        }
        if key.starts_with("microvm.") && self.manager_microvm_busy() {
            return Err("Another MicroVM request is in progress.");
        }
        if key == "vibeMode" {
            if value.is_null() || value == false {
                self.exit_vibe_mode(ctx);
            } else if value == true {
                self.enter_vibe_mode(ctx);
            } else {
                return Err("Vibe Mode expects a boolean.");
            }
            return Ok(());
        }
        let mut next = change_config(&self.config, key, value, themes)?;
        if key == "theme" {
            next.active_plugin_theme = None;
        }
        if key == "autoOptimize" && next.auto_optimize && !self.resource_qos_available() {
            return Err("Auto-optimize requires Resource QoS on a supported host.");
        }
        if key == "managerName" {
            self.set_manager_name(&next.manager_name, true);
            return Ok(());
        }
        if key == "managerPinned" {
            self.set_manager_pinned(next.manager_pinned);
            return Ok(());
        }
        let previous = std::mem::replace(&mut self.config, next);
        if matches!(key, "theme" | "activePluginTheme") {
            self.theme = self.config.theme;
            self.command_center.preview_theme = None;
        }
        if previous.agent_priorities != self.config.agent_priorities {
            self.processes.qos_key = None;
        }
        if previous.clipboard_sync != self.config.clipboard_sync {
            if self.config.clipboard_sync.enabled && !previous.clipboard_sync.enabled {
                self.clipboard_sync.paused = false;
            }
            self.sync_clipboard_subscription();
        }
        self.adaptive_prefetch
            .set_enabled(self.config.adaptive_prefetch);
        self.apply_live_preferences(ctx, &previous);
        self.changes.everything();
        Ok(())
    }

    pub(super) fn finish_manager_settings(&mut self) {
        if let Some((_, _, _, rx)) = &self.manager.settings_requests.context
            && let result = rx.try_recv()
            && !matches!(result, Err(crossbeam_channel::TryRecvError::Empty))
        {
            let (id, pid, include_spydr, _) = self.manager.settings_requests.context.take().unwrap();
            let managed = result
                .ok()
                .flatten()
                .filter(|_| self.manager_local_pid() == Some(pid));
            self.surface_reply(&id, Ok(live_manager_context(self, managed, include_spydr)));
        }
        let Some((_, job)) = &self.manager.settings_requests.job else {
            return;
        };
        let answer = match job.try_recv() {
            Ok(answer) => answer,
            Err(crossbeam_channel::TryRecvError::Empty) => return,
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                Err("The settings worker stopped.".into())
            }
        };
        let (id, _) = self.manager.settings_requests.job.take().unwrap();
        match answer {
            Ok(Answer::Reply(data)) => self.surface_reply(&id, Ok(data)),
            Ok(Answer::Git {
                old,
                desired,
                patch,
            }) => {
                let result = match self.manager_effective_ugit() {
                    Some(_) => self.submit_manager_live_setting(
                        id.clone(),
                        LiveSetting::Ugit,
                        old,
                        desired.value(),
                        patch,
                    ),
                    None => Err("Git settings are unavailable."),
                };
                if let Err(error) = result {
                    self.surface_reply(&id, Err(error));
                }
            }
            Err(error) => self.surface_reply(&id, Err(&error)),
        }
    }

    fn submit_manager_live_setting(
        &mut self,
        id: String,
        key: LiveSetting,
        old: Value,
        new: Value,
        patch: Value,
    ) -> Result<(), &'static str> {
        if self.pending_daemon_config_saves != 0 {
            return Err("Another daemon settings save is in progress.");
        }
        self.manager.settings_requests.live_save = Some((id, key, old, new));
        self.submit_daemon_config_patch(patch);
        Ok(())
    }

    pub(crate) fn finish_manager_settings_save(&mut self, error: Option<&str>) {
        if let Some((id, key, old, new)) = self.manager.settings_requests.live_save.take() {
            self.surface_reply(&id, match error {
                Some(error) => Err(error),
                None => match key {
                    LiveSetting::Ugit => Ok(git_change(old, new, self.manager_effective_ugit())),
                    other => Ok(json!({
                        "key": other.key(),
                        "scope": "daemon",
                        "oldValue": old,
                        "newValue": other.read(self).unwrap_or(new),
                        "restartRequired": false,
                    })),
                },
            });
        }
    }
}

const LOCAL_CONFIG_UNAVAILABLE: &str =
    "hexu config requires a connection to the local daemon managed by hexu.";

fn append_live_git(rows: &mut Vec<Value>, query: &str, effective: Option<bool>) {
    if effective.is_some() && matches_query(query, &["ugit", "Use ugit", "Git", "daemon hexu config"])
    {
        rows.push(
            json!({"key":"ugit","scope":"daemon","section":"Git","value":null,
            "configuredValue":null,"effectiveValue":effective,"type":"boolean or auto",
            "validValues":[true,false,"auto"],"restartRequired":false}),
        );
    }
}

fn daemon_fallback(work: Work, effective: Option<bool>, error: String) -> Result<Answer, String> {
    match work {
        Work::List { mut local, query } => {
            append_live_git(&mut local, &query, effective);
            Ok(Answer::Reply(
                json!({"settings": local, "daemonError": error}),
            ))
        }
        Work::Set { key, value } if key == "ugit" && effective.is_some() => {
            let desired = Ugit::from_value(&value)?;
            let patch = desired.patch().ok_or(error)?;
            Ok(Answer::Git {
                old: Value::Null,
                desired,
                patch,
            })
        }
        Work::Set { .. } => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Manager plugin tells the model these keys and values, so that it does not list them first.
    #[test]
    fn the_quick_settings_of_the_plugin_exist() {
        let source = include_str!("../../bundled-plugins/manager/shared/quick-tools.ts");
        let (_, list) = source.split_once("QUICK_SETTINGS").expect("the list");
        let rows = local_rows(&local_document(&AppConfig::default(), false), &[], "");
        let mut seen = 0;
        for line in list.lines().filter(|line| line.starts_with("  \"")) {
            let [_, key, _, values, _] = line.split('"').collect::<Vec<_>>()[..] else { panic!("{line}") };
            let row = rows.iter().find(|row| row["key"] == key).unwrap_or_else(|| panic!("no setting {key}"));
            if let "boolean" | "number" = values {
                let kind = if row["type"] == "integer" { "number" } else { row["type"].as_str().unwrap() };
                assert_eq!(kind, values, "{key}");
            } else {
                let valid = row["validValues"].as_array().expect("choices");
                for value in values.split('|') {
                    assert!(valid.iter().any(|v| v == value), "{key} has no {value}: {valid:?}");
                }
            }
            seen += 1;
        }
        assert!(seen > 10, "{seen}");

        // Every built-in ThemeKind must be listed in QUICK_SETTINGS["theme"].
        let theme_line = list
            .lines()
            .find(|line| line.trim_start().starts_with("\"theme\":"))
            .expect("theme entry in QUICK_SETTINGS");
        let [_, _, _, values, _] = theme_line.split('"').collect::<Vec<_>>()[..] else {
            panic!("{theme_line}");
        };
        let listed_themes: std::collections::HashSet<&str> = values.split('|').collect();
        for theme in ThemeKind::ALL {
            let encoded = encode(theme);
            let name = encoded.as_str().expect("theme serializes to string");
            assert!(
                listed_themes.contains(name),
                "ThemeKind::{theme:?} ({name}) missing from QUICK_SETTINGS.theme"
            );
        }
    }

    #[test]
    fn manager_warns_when_ugit_is_enabled() {
        let warning = json!(crate::ui::settings::UGIT_WARNING);
        assert_eq!(git_change(json!(false), json!(true), Some(true))["warning"], warning);
        assert_eq!(git_change(json!(true), json!(true), None)["warning"], warning);
        assert!(git_change(json!(true), json!(false), Some(false)).get("warning").is_none());
        assert!(git_change(json!(true), json!("auto"), None).get("warning").is_none());
    }

    #[test]
    fn manager_sets_the_default_dark_theme_by_either_name() {
        let light = AppConfig { theme: ThemeKind::Light, ..AppConfig::default() };
        for name in ["hexuDark", "paseoDark"] {
            assert_eq!(change_config(&light, "theme", &json!(name), &[]).unwrap().theme, ThemeKind::HexuDark, "{name}");
        }
    }

    #[test]
    fn manager_covers_preferences_and_cli_catalog() {
        let doc = local_document(&AppConfig::default(), false);
        let rows = local_rows(&doc, &[], "");
        for row in &rows {
            let key = row["key"].as_str().unwrap();
            if key != "vibeMode" {
                change_config(&AppConfig::default(), key, &Value::Null, &[])
                    .unwrap_or_else(|e| panic!("{key}: {e}"));
            }
        }
        assert_eq!(
            local_rows(&doc, &[], "motion")[0]["key"],
            "animateInterface"
        );
        assert_eq!(
            local_rows(&doc, &[], "microvm.harness")[0]["redacted"],
            true
        );
        // A generic settings change must never redirect local microphone audio to a daemon.
        assert!(!local_keys(&doc).any(|(_, _, key)| local_key_matches(&key, "tinyasr")));
        for key in doc.as_object().unwrap().keys() {
            if matches!(
                key.as_str(),
                "tinyasr" | "hosts" | "daemonUrl" | "interfacePresetCustom" | "setupPending" | "setupCalm" | "dismissSelfInstall" | "dismissedUpdates" | "managerSeenOn" | "lastModel" | "lastThinking" | "lastMode" | "lastOptions" | "connectors"
            ) {
                continue;
            }
            let listed = rows
                .iter()
                .any(|row| row["key"].as_str().unwrap().split('.').next() == Some(key.as_str()));
            assert!(listed, "{key}");
        }
        assert_eq!(
            local_rows(&doc, &[], "agentGraphMode")[0]["validValues"],
            json!(["classic", "guild", "platinum", "sortie", "hive", "unix3d"])
        );
        let config = change_config(&AppConfig::default(), "agentGraphMode", &json!("guild"), &[]).unwrap();
        assert_eq!(config.agent_graph_mode, config::GraphMode::Guild);
        let hive_cfg = change_config(&AppConfig::default(), "agentGraphMode", &json!("hive"), &[]).unwrap();
        assert_eq!(hive_cfg.agent_graph_mode, config::GraphMode::Spydr);
        assert!(change_config(&AppConfig::default(), "agentGraphMode", &json!("spydr"), &[]).is_err());
        assert!(change_config(&config, "agentGraphMode", &json!("invalid"), &[]).is_err());
        let items: Vec<ConfigSetting> =
            serde_json::from_str(include_str!("../../testdata/cli-settings.json")).unwrap();
        for item in &items {
            let rows = daemon_rows(&items, None, &item.name);
            assert!(
                rows.iter().any(|row| row["key"] == item.name),
                "{}",
                item.name
            );
        }
    }

    #[test]
    fn every_listed_key_names_a_page_that_opens_at_its_level() {
        let rows = local_rows(&local_document(&AppConfig::default(), false), &[], "");
        let mut pages = std::collections::HashSet::new();
        for row in &rows {
            let (key, section) = (&row["key"], row["section"].as_str().unwrap());
            let mut level = SettingsLevel::Simple;
            let is_page = crate::ui::settings::open_section_by_name(section, &mut level);
            assert_eq!(is_page, !row["level"].is_null(), "{key} in {section}");
            if is_page {
                assert!(serde_json::from_value::<SettingsLevel>(row["level"].clone()).unwrap() >= level, "{key}");
                pages.insert(section);
            }
        }
        let level_of = |key: &str| rows.iter().find(|row| row["key"] == key).unwrap()["level"].clone();
        for (key, level) in [
            ("theme", "simple"), ("uiFontSize", "simple"), ("spellcheck", "simple"), ("downloadUpdates", "simple"),
            ("sidebarSort", "standard"), ("managerName", "standard"), ("bugReports.cause", "standard"),
            ("vsync", "expert"), ("logManagerRequests", "expert"),
            ("microvm.enabled", "experimental"), ("experimentalAotPlugins", "experimental"),
        ] {
            assert_eq!(level_of(key), level, "{key}");
        }
        assert!(pages.len() >= 15, "{pages:?}");
    }

    #[test]
    fn manager_lists_and_sets_macos9_theme() {
        let value = json!("macOs9");
        assert!(choices("theme", &[]).as_array().unwrap().contains(&value));
        let config = change_config(&AppConfig::default(), "theme", &value, &[]).unwrap();
        assert_eq!(config.theme, ThemeKind::MacOs9);
    }

    #[test]
    fn manager_offers_auto_only_the_themes_that_fit() {
        let night = AotPluginTheme { id: "night".into(), appearance: "dark".into(), ..Default::default() };
        let themes = [night];
        let listed = |key: &str| choices(key, &themes).as_array().unwrap().clone();
        assert!(listed("autoLightTheme").contains(&json!("light")) && !listed("autoLightTheme").contains(&json!("zinc")));
        assert!(listed("autoDarkTheme").contains(&json!("plugin:night")) && !listed("autoDarkTheme").contains(&json!("auto")));
        let config = change_config(&AppConfig::default(), "autoDarkTheme", &json!("plugin:night"), &themes).unwrap();
        assert_eq!(config.auto_dark_theme, crate::theme_list::ThemeChoice::Plugin("night".into()));
        let config = change_config(&config, "autoDarkTheme", &json!("midnight"), &themes).unwrap();
        assert!(change_config(&config, "autoDarkTheme", &json!("light"), &themes).is_err());
        let config = change_config(&config, "autoDarkTheme", &Value::Null, &themes).unwrap();
        assert_eq!(config, AppConfig::default());
    }

    #[test]
    fn manager_lists_and_filters_live_settings() {
        let config = AppConfig {
            space_hold_dictation_delay_ms: 400,
            ..AppConfig::default()
        };
        let doc = local_document(&config, true);
        let rows = local_rows(&doc, &[], "hold to dictate");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["value"], 400);
        assert_eq!(rows[0]["section"], "Voice");
        let review = local_rows(&doc, &[], "review chat hold Space");
        assert_eq!(review.len(), 1);
        assert_eq!(review[0]["key"], "reviewManagerDictationBeforeSend");
        assert_eq!(local_rows(&doc, &[], "vibe")[0]["value"], true);
        assert_eq!(local_rows(&doc, &[], "keybindings")[0]["value"], json!({}));
        let daemon = [
            ConfigSetting {
                name: "ugit".into(),
                value: "auto".into(),
                default: "auto".into(),
                ..ConfigSetting::default()
            },
            ConfigSetting {
                name: "tasks".into(),
                value: "100".into(),
                ..ConfigSetting::default()
            },
        ];
        let rows = daemon_rows(&daemon, Some(false), "ugit");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["configuredValue"], "auto");
        assert_eq!(rows[0]["effectiveValue"], false);
        assert_eq!(rows[0]["validValues"], json!([true, false, "auto"]));
        assert_eq!(
            daemon_rows(&daemon, Some(true), "tasks")[0]["restartRequired"],
            true
        );
    }

    #[test]
    fn manager_validates_and_resets_hexu_ui_settings() {
        let config = AppConfig::default();
        let config = change_config(&config, "spaceHoldDictationDelayMs", &json!(800), &[]).unwrap();
        assert_eq!(config.space_hold_dictation_delay_ms, 800);
        let config = change_config(&config, "splitPaneGap", &json!(7), &[]).unwrap();
        assert_eq!(config.split_pane_gap, 7);
        assert!(change_config(&config, "splitPaneGap", &json!(30), &[]).is_err());
        assert!(change_config(&config, "density", &json!("invalid"), &[]).is_err());
        assert!(change_config(&config, "animateInterface", &json!("false"), &[]).is_err());
        assert_eq!(
            change_config(&config, "splitPaneGap", &Value::Null, &[])
                .unwrap()
                .split_pane_gap,
            config::DEFAULT_SPLIT_PANE_GAP
        );
    }

    #[cfg(unix)]
    #[test]
    fn manager_ugit_auto_unsets_the_persisted_value() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "manager-ugit-{}-{}",
            std::process::id(),
            crate::time::SystemTime::now()
                .duration_since(crate::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let script = dir.join("hexu");
        fs::write(
            &script,
            r#"#!/bin/sh
case "$*" in
  'config list --json')
    echo '{"items":[{"name":"ugit","value":"false","default":"auto"}]}'
    ;;
  'config unset ugit --json')
    echo '{"name":"ugit","value":"auto","changed":true}'
    ;;
  *)
    exit 9
    ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let answer = run_hexu_config(
            HexuCli::with_program(script),
            Work::Set {
                key: "ugit".into(),
                value: json!("auto"),
            },
            Some(false),
        );
        fs::remove_dir_all(dir).unwrap();
        let Answer::Reply(result) = answer.unwrap() else {
            panic!("Expected a saved value")
        };
        assert_eq!(result["oldValue"], false);
        assert_eq!(result["newValue"], "auto");
        assert_eq!(result["restartRequired"], false);
    }

    #[test]
    fn manager_ugit_values_use_live_patch_or_unset() {
        assert_eq!(
            Ugit::from_value(&json!(false)).unwrap().patch(),
            Some(json!({"git":{"useUgit":false}}))
        );
        assert_eq!(
            Ugit::from_value(&json!(true)).unwrap().patch(),
            Some(json!({"git":{"useUgit":true}}))
        );
        for value in [json!("auto"), json!("unset"), Value::Null] {
            let desired = Ugit::from_value(&value).unwrap();
            assert_eq!(desired, Ugit::Auto);
            assert_eq!(desired.patch(), None);
        }
        assert!(Ugit::from_value(&json!(1)).is_err());
    }

    #[test]
    fn every_app_config_leaf_key_and_live_daemon_setting_is_accounted_for_in_manager() {
        /// Explicit exclusions for internal, transient, or credential-bearing `AppConfig` fields
        /// that MUST NOT be exposed as generic Manager settings.
        const EXCLUDED_APP_CONFIG_KEYS: &[(&str, &str)] = &[
            ("tinyasr", "Only the user chooses whether microphone audio can leave this computer"),
            ("hosts", "Contains saved host passwords/endpoints; use manager_system_action hosts/switch_host"),
            ("daemonUrl", "Active transport endpoint; switch via saved hosts"),
            ("sidebar.allHosts", "The user chooses which computers the sidebar lists"),
            ("sidebar.hiddenHosts", "The user chooses which computers the sidebar lists"),
            ("sidebar.splitProjects", "The user chooses which computers share a project in the sidebar"),
            ("interfacePresetCustom", "Internal state of the Interface preset selector"),
            ("setupPending", "Internal first-run wizard state"),
            ("setupCalm", "Internal first-run wizard choice"),
            ("dismissSelfInstall", "Internal update banner dismissal"),
            ("dismissedUpdates", "Internal update notice dismissal list"),
            ("managerSeenOn", "Internal per-daemon Manager presence tracking"),
            ("lastModel", "Internal record of the models the user picked, used by keepLastModel"),
            ("lastThinking", "Internal record of the levels the user picked, used by keepLastThinking"),
            ("lastMode", "Internal record of the permission modes the user picked, used by keepLastMode"),
            ("lastOptions", "Internal record of the agent options the user picked, used by keepLastOptions"),
            ("alerts.needsInputOnly", "Private backing flag exposed via alertMode"),
            ("keybindings", "Managed via keybindings.overrides map"),
            ("ownerAvatar", "Tagged enum exposed as whole setting ownerAvatar"),
            ("bugReports.agent", "Nested agent choice object exposed via bugReports.agent"),
            ("connectors", "External connector bindings and secret references; managed via Settings -> Connectors"),
        ];

        fn collect_leaves(prefix: &str, value: &Value, out: &mut Vec<String>) {
            match value {
                Value::Object(map) if !map.is_empty() => {
                    for (k, v) in map {
                        let next = if prefix.is_empty() {
                            k.clone()
                        } else {
                            format!("{prefix}.{k}")
                        };
                        if matches!(
                            next.as_str(),
                            "ownerAvatar" | "bugReports.agent" | "keybindings.overrides" | "agentPriorities"
                        ) {
                            out.push(next);
                        } else {
                            collect_leaves(&next, v, out);
                        }
                    }
                }
                _ => out.push(prefix.to_owned()),
            }
        }

        let cfg = AppConfig::default();
        let raw = encode(&cfg);
        let mut leaves = Vec::new();
        collect_leaves("", &raw, &mut leaves);

        let doc = local_document(&cfg, false);
        let rows = local_rows(&doc, &[], "");
        let listed: std::collections::HashSet<&str> = rows
            .iter()
            .filter_map(|row| row["key"].as_str())
            .collect();
        let excluded: std::collections::HashSet<&str> = EXCLUDED_APP_CONFIG_KEYS
            .iter()
            .map(|(k, _)| *k)
            .collect();

        for leaf in &leaves {
            let is_listed = listed.contains(leaf.as_str());
            let is_excluded = excluded.contains(leaf.as_str())
                || leaf.split('.').next().is_some_and(|top| excluded.contains(top));
            assert!(
                is_listed || is_excluded,
                "AppConfig leaf key `{leaf}` is neither exposed in manager/settings.rs nor listed in EXCLUDED_APP_CONFIG_KEYS"
            );
        }

        // Verify all LiveSetting::DAEMON_LIVE entries read, validate, and build patches cleanly.
        let mut state = AppState::new(
            config::DEFAULT_DAEMON_URL.into(),
            None,
            ThemeKind::HexuDark,
            fastframe_text::detect(),
            None,
            AppConfig::default(),
        );
        let mut server = crate::protocol::ServerInfo::default();
        server.features.speech_settings = true;
        state.connection = ConnectionState::Connected(server);
        state.confirmed_daemon_config = Some(crate::protocol::DaemonConfig {
            auto_archive_after_merge: Some(false),
            idle_runtime_cleanup: Some(true),
            resume_on_startup: Some(crate::protocol::ResumeOnStartupMode::Off),
            default_system_prompt: Some(true),
            enable_terminal_agent_hooks: Some(false),
            usage: Some(crate::protocol::UsageSettings { enabled: Some(true) }),
            tools: Some(crate::protocol::ToolSettings {
                enabled: Some(true),
                groups: crate::protocol::ToolGroups {
                    orchestration: Some(true),
                    schedules: Some(true),
                    change_requests: Some(false),
                    browser: Some(true),
                },
            }),
            git: Some(crate::protocol::GitSettings {
                max_process_concurrency: Some(4),
                max_processes_per_second: Some(8),
                use_ugit: Some(false),
            }),
            features: Some(crate::protocol::SpeechFeatures {
                dictation: crate::protocol::DictationFeatureSettings {
                    enabled: true,
                    ..Default::default()
                },
                voice_mode: crate::protocol::VoiceModeFeatureSettings {
                    enabled: false,
                    ..Default::default()
                },
            }),
            agent_isolation: Some(crate::protocol::AgentIsolationSettings {
                mode: "off".into(),
                egress_audit: Some(false),
                ..Default::default()
            }),
            ..Default::default()
        });

        for setting in LiveSetting::DAEMON_LIVE {
            assert_eq!(LiveSetting::from_key(setting.key()), Some(setting));
            let val = setting
                .read(&state)
                .unwrap_or_else(|| panic!("expected readable live setting {}", setting.key()));
            let sample = if setting.value_type() == "integer" {
                json!(12)
            } else if setting.value_type() == "off, prompt, or auto" {
                json!("prompt")
            } else if setting.value_type() == "string" {
                json!("strict")
            } else {
                json!(!val.as_bool().unwrap())
            };
            let (parsed, patch) = setting
                .parse_patch(&state, &sample)
                .unwrap_or_else(|e| panic!("{}: {e}", setting.key()));
            assert_eq!(parsed, sample);
            assert!(patch.is_object(), "{} patch must be JSON object", setting.key());

            // Wrong type must be rejected.
            let bad = if setting.value_type() == "integer" {
                json!(0)
            } else if setting.value_type() == "string" {
                json!("invalid-mode")
            } else {
                json!("not-a-bool")
            };
            assert!(
                setting.parse_patch(&state, &bad).is_err(),
                "{} must reject invalid value {bad}",
                setting.key()
            );
        }
    }
}
