import type { SettingsGuideEntry } from "../shared/contracts";

export const SETTINGS_GUIDE_CATALOG: readonly SettingsGuideEntry[] = [
  {
    id: "views",
    title: "Workspace views and settings levels",
    category: "navigation",
    settingsSection: null,
    pingTarget: null,
    configPath: null,
    configKey: "settingsLevel / tabsOnLeft / splitPaneGap",
    cli: null,
    shortcut: "Ctrl+K",
    summary:
      "Horizontal or vertical tabs, tab groups and split panes. Arena compares answers with a judge. Settings levels: Simple (appearance, text, new chats, notifications, updates), Standard (sidebar, shortcuts, voice, agents, plugins, hosts, bug reports), Expert (tuning, diagnostics), Experimental (opt-in). Opening a page raises the level. Open named views with manager_ui_action open_view. Plugin views depend on installed plugins.",
    tags: ["conversation", "new_workspace", "tasks", "schedules", "processes", "skills", "subscriptions", "aliases", "cleanup", "yolo", "settings", "agent_graph", "arena", "hive", "terminal", "browser", "statistics", "map", "sweep", "import_sessions", "bug_reports"],
  },
  {
    id: "resource-qos",
    title: "Resources and Auto-optimize",
    category: "system",
    settingsSection: null,
    pingTarget: null,
    configPath: null,
    configKey: "experimentalResourceQos / autoOptimize / agentPriorities",
    cli: null,
    shortcut: null,
    summary:
      "Turn on Auto-optimize in Settings -> Experimental on a supported host. Auto-optimize makes background agents yield CPU and disk time under pressure; open its decision log in Resources with manager_views_action auto_optimize.",
    tags: ["processes", "qos", "priority", "auto-optimize", "log"],
  },
  {
    id: "hexu-config",
    title: "Daemon limits, workspace sandbox and mounts",
    category: "system",
    settingsSection: "local_daemon",
    pingTarget: "settings.local_daemon",
    configPath: null,
    configKey: "memory / swap / cpu / tasks / sandbox / tmp-mount / var-tmp-mount / cache-mount / scratch-mount / npm-mount / ugit / worktrees-root / workspace-sandbox / workspace-memory / workspace-swap / workspace-cpu / workspace-tasks",
    cli: "hexu config list --json",
    shortcut: null,
    summary:
      "Check active host, daemon version and hexu management with manager_context_snapshot. On a verified local daemon, manager_list_settings with daemon scope returns hexu config values, defaults and restart requirements. For ugit, distinguish configured auto from the effective boolean.",
    tags: ["hexu", "config", "limits", "daemon", "mounts", "git"],
  },
  {
    id: "appearance-theme",
    title: "Theme & Appearance",
    category: "display",
    settingsSection: "appearance",
    pingTarget: "settings.theme",
    configPath: "~/.hexu/ui/config.json",
    configKey: "theme / activePluginTheme / autoLightTheme / autoDarkTheme / density / terminalTheme / zenMode",
    cli: null,
    shortcut: "Ctrl+K -> Theme",
    summary:
      "Built-in themes (Auto, Light, Dark, Zinc, Midnight, Claude, Ghostty, Nikus, Pure Black, Antigravity, Afterburner, Vista Aero, Liquid Glass, Windows 2000, Windows XP, Mac OS 9, High Contrast Dark, High Contrast Light, Catppuccin Mocha, Catppuccin Latte, Tokyo Night, Gruvbox Dark, Gruvbox Light, Rosé Pine, Rosé Pine Dawn, NeXTSTEP, E-ink), plugin themes, the light and dark themes Auto uses, density, terminal colors and Zen Mode.",
    tags: ["theme", "dark", "light", "appearance", "zen", "glass", "aero", "win2k", "density", "compact"],
  },
  {
    id: "window-titlebar",
    title: "Window Titlebar Style",
    category: "display",
    settingsSection: "appearance",
    pingTarget: "settings.window_titlebar",
    configPath: "~/.hexu/ui/config.json",
    configKey: "titlebarStyle",
    cli: null,
    shortcut: null,
    summary:
      "How the window titlebar and frame are drawn: Settings -> Appearance -> Window.",
    tags: ["window", "titlebar", "chrome", "frame", "decorations", "appearance"],
  },
  {
    id: "motion-animations",
    title: "Motion & Interface Animations",
    category: "display",
    settingsSection: "animations",
    pingTarget: "settings.motion",
    configPath: "~/.hexu/ui/config.json",
    configKey: "animateInterface / animateHome / arenaVisualizations / animationEffects",
    cli: null,
    shortcut: null,
    summary:
      "Turn all motion or single effects off: Settings -> Animations & effects.",
    tags: ["motion", "animations", "animate", "reduced-motion", "transitions"],
  },
  {
    id: "terminal-font-size",
    title: "Terminal Font Size & Monospace Font",
    category: "display",
    settingsSection: "typography",
    pingTarget: "settings.terminal_font_size",
    configPath: "~/.hexu/ui/config.json",
    configKey: "terminalFontSize / monoFont",
    cli: null,
    shortcut: null,
    summary:
      "Terminal text size (including the quick terminal) and monospace font family: Settings -> Text and layout.",
    tags: ["terminal", "font", "size", "terminal-font-size", "mono", "monospace", "text", "typography"],
  },
  {
    id: "typography-layout",
    title: "Text, Fonts & Reading Width",
    category: "display",
    settingsSection: "typography",
    pingTarget: "settings.ui_font_size",
    configPath: "~/.hexu/ui/config.json",
    configKey: "uiFontSize / contentFontSize / codeFontSize / terminalFontSize / monoFont / contentWidth / userBubblePercent / splitPaneGap",
    cli: null,
    shortcut: null,
    summary:
      "UI, conversation, code and terminal font sizes, monospace font family, conversation and message width, gap between split panes.",
    tags: ["font", "typography", "text", "width", "ui", "content", "code", "reading"],
  },
  {
    id: "sidebar-layout",
    title: "Sidebar Organization & Pinned Manager",
    category: "display",
    settingsSection: "sidebar",
    pingTarget: "settings.manager_pinned",
    configPath: "~/.hexu/ui/config.json",
    configKey: "sidebarSort / sidebarTrailing / workspaceNames / nestedWorkspaces / bundleWorkspaces / sidebarShowAgents / listSubagents / managerPinned",
    cli: null,
    shortcut: "Ctrl+B (toggle sidebar) | Hold Ctrl+Space anywhere for Manager dictation",
    summary:
      "Workspace grouping and sorting, trailing detail, nested projects, subagent listing, section order, hidden tools, and pinning the Manager chat atop the left sidebar and side-tab rail.",
    tags: ["sidebar", "workspaces", "sort", "group", "pin", "manager", "subagents", "nested", "sections", "tools"],
  },
  {
    id: "manager-name",
    title: "Manager Assistant Name",
    category: "workflow",
    settingsSection: "manager",
    pingTarget: "settings.manager_name",
    configPath: "~/.hexu/ui/config.json",
    configKey: "managerName",
    cli: null,
    shortcut: "Right-click pinned Manager row -> Rename...",
    summary:
      "Custom name for the persistent Manager assistant (such as Jarvis or Alfred), synced across pinned sidebar row, side-tab rail, Manager agent title, and Cmd+Space / Alt+Space dictation prompt. Empty uses the default 'Manager'.",
    tags: ["manager", "name", "rename", "jarvis", "alfred", "assistant", "persona"],
  },
  {
    id: "manager-commands",
    title: "Manager Commands & Log",
    category: "workflow",
    settingsSection: "manager",
    pingTarget: "settings.manager",
    configPath: "~/.hexu/ui/config.json",
    configKey: "instantManagerCommands / logManagerRequests",
    cli: null,
    shortcut: "Ctrl+Space",
    summary:
      "Install the Manager, run simple interface commands right away, and log slow or failed requests (Expert).",
    tags: ["manager", "instant", "commands", "log", "install"],
  },
  {
    id: "chat-composer",
    title: "Chat: Default Agent, Sending & Tool Display",
    category: "conversations",
    settingsSection: "chat",
    pingTarget: "settings.chat",
    configPath: "~/.hexu/ui/config.json",
    configKey: "sendShortcut / sendBehavior / spellcheck / chatDisplay / showOverview / autoExpandReasoning / linkOpenTarget",
    cli: null,
    shortcut: "Enter / Ctrl+Enter",
    summary:
      "Default agent and model of new chats (settings.default_agent), Enter vs Ctrl+Enter to send, spellcheck, active-turn send behavior (Steer, Queue, Interrupt), tool call collapse mode, auto-expand reasoning, built-in vs external browser for links.",
    tags: ["chat", "composer", "send", "steer", "queue", "interrupt", "reasoning", "links", "browser", "spellcheck", "default agent", "model", "harness"],
  },
  {
    id: "timeline-tasks",
    title: "Timeline & tasks",
    category: "conversations",
    settingsSection: "timeline_tasks",
    pingTarget: "settings.timeline_tasks",
    configPath: "~/.hexu/ui/config.json",
    configKey: "timelineTasks",
    cli: null,
    shortcut: null,
    summary:
      "Agent step detail level, reply details, block details zoom, and the Tasks board. The sidebar Tasks card is in Settings -> Sidebar.",
    tags: ["tasks", "kanban", "steps", "timeline"],
  },
  {
    id: "voice-dictation",
    title: "Voice & Dictation",
    category: "conversations",
    settingsSection: "voice",
    pingTarget: "settings.voice",
    configPath: "~/.hexu/ui/config.json & ~/.paseo/config.json",
    configKey: "spaceHoldDictationDelayMs / features.dictation / features.voiceMode",
    cli: null,
    shortcut: "Hold Space in empty composer",
    summary:
      "Local speech-to-text models, microphone dictation, hold-Space delay, Vibe Mode voice settings. manager_views_action minimize_vibe also starts Vibe Mode, without fullscreen. hexu runs simple spoken interface commands itself. Users find slow or failed Manager requests with hexu-ui --manager-log.",
    tags: ["voice", "dictation", "speech", "stt", "whisper", "vibe", "microphone"],
  },
  {
    id: "notifications-alerts",
    title: "Notifications & Sound Alerts",
    category: "conversations",
    settingsSection: "notifications",
    pingTarget: "settings.notifications",
    configPath: "~/.hexu/ui/config.json",
    configKey: "desktopAlerts / alerts",
    cli: null,
    shortcut: null,
    summary:
      "Desktop notifications and audio alerts for permission requests, errors, finished turns, and plugin notifications (Standard, Needs input, Quiet).",
    tags: ["notifications", "alerts", "sound", "quiet", "permissions"],
  },
  {
    id: "agents-providers",
    title: "Agents, Providers & System Prompt",
    category: "workflow",
    settingsSection: "agents",
    pingTarget: "settings.agents",
    configPath: "~/.paseo/config.json",
    configKey: "agents / providers / appendSystemPrompt / agentShell / agentProfiles / terminalProfiles",
    cli: "paseo config",
    shortcut: "Ctrl+N (new workspace/agent)",
    summary:
      "AI providers (Claude, Codex, Antigravity, OpenCode, etc.), default shell, custom agent profiles, terminal profiles, resume-on-startup, global system prompt.",
    tags: ["agents", "providers", "claude", "codex", "antigravity", "opencode", "profiles", "shell", "prompt"],
  },
  {
    id: "budgets",
    title: "Usage Budgets & Limits",
    category: "workflow",
    settingsSection: "budgets",
    pingTarget: "settings.budgets",
    configPath: "~/.hexu/ui/config.json",
    configKey: "budgets",
    cli: null,
    shortcut: null,
    summary:
      "Spending or token budget notices and provider subscription usage limits. manager_statistics queries recorded local usage read-only by project, model, effort, agent, provider, or day.",
    tags: ["budgets", "cost", "usage", "limits", "tokens", "subscriptions", "statistics"],
  },
  {
    id: "skills",
    title: "Agent Skills",
    category: "workflow",
    settingsSection: "skills",
    pingTarget: "settings.skills",
    configPath: "~/.paseo/config.json",
    configKey: "skills.selection",
    cli: null,
    shortcut: null,
    summary:
      "Install, update, and toggle agent skills.",
    tags: ["skills", "instructions", "reconcile", "hexu-ui"],
  },
  {
    id: "mcp",
    title: "MCP Servers",
    category: "workflow",
    settingsSection: "mcp",
    pingTarget: "settings.mcp",
    configPath: null,
    configKey: null,
    cli: null,
    shortcut: null,
    summary:
      "Preview MCP servers configured on the connected host and test their connections. Testing a stdio server runs its command on the host.",
    tags: ["mcp", "servers", "tools", "connection"],
  },
  {
    id: "hive",
    title: "Hive Multi-Agent Task Orchestrator",
    category: "workflow",
    settingsSection: "plugins",
    pingTarget: "sidebar.tool.hive",
    configPath: "~/.hexu/ui/config.json",
    configKey: "builtinPluginUis.hive",
    cli: null,
    shortcut: null,
    summary:
      "Open the Hive workspace tab to split work into parallel subtasks. Select a run, then Timeline for the Execution Timeline; click a bar for task details. Hive settings: depth, concurrency, merging, root approval, role presets.",
    tags: ["hive", "execution timeline", "queen", "bees", "honeycomb", "decompose", "subtasks", "multi-agent", "tree", "presets", "workers", "concurrency", "orchestrator"],
  },
  {
    id: "git-worktrees",
    title: "Git & Worktrees",
    category: "workflow",
    settingsSection: "git",
    pingTarget: "settings.git",
    configPath: "~/.paseo/config.json",
    configKey: "worktrees.root / git / autoArchiveAfterMerge / newWorkspaceIsolation",
    cli: null,
    shortcut: null,
    summary:
      "Worktree root folder, git concurrency limits, experimental ugit, auto-archive after merge, default workspace isolation (Project folder vs New worktree).",
    tags: ["git", "worktrees", "branch", "diff", "merge", "isolation"],
  },
  {
    id: "connectors",
    title: "Connectors",
    category: "system",
    settingsSection: "connectors",
    pingTarget: "settings.connectors",
    configPath: "~/.hexu/ui/config.json",
    configKey: "connectors",
    cli: null,
    shortcut: null,
    summary: "Open Settings → Connectors to manage integrations. Users complete sign-in and credential setup there.",
    tags: ["connectors", "integrations", "oauth", "mcp"],
  },
  {
    id: "plugins-management",
    title: "Plugins (Enable, Disable, Reload)",
    category: "system",
    settingsSection: "plugins",
    pingTarget: "settings.plugins",
    configPath: "~/.paseo/config.json & ~/.hexu/ui/config.json",
    configKey: "pluginsEnabled / plugins.<id>.enabled / builtinPluginUis",
    cli: "hexu plugins sync | paseo plugin list",
    shortcut: null,
    summary:
      "Enable, disable, reload, remove, browse, or inspect logs of plugins. Target one with settings.plugin.<id> (for example settings.plugin.sortie).",
    tags: ["plugins", "enable", "disable", "reload", "sortie", "cua", "yolo", "alias", "manager"],
  },
  {
    id: "connection-hosts",
    title: "Daemon Connection, Remote Hosts & Relay",
    category: "system",
    settingsSection: "connection",
    pingTarget: "settings.connection",
    configPath: "~/.hexu/ui/config.json & ~/.paseo/hosts.json",
    configKey: "daemonUrl / hosts / relay / clipboardSync",
    cli: "paseo host list",
    shortcut: null,
    summary:
      "Switch between local and remote daemons, pair LAN peers with PIN, configure encrypted relay connections, sync the clipboard.",
    tags: ["clipboard", "connection", "daemon", "host", "remote", "lan", "relay", "pairing", "websocket"],
  },
  {
    id: "local-daemon",
    title: "Local Daemon Control & Database",
    category: "system",
    settingsSection: "local_daemon",
    pingTarget: "settings.local_daemon",
    configPath: "~/.paseo/config.json",
    configKey: "daemon.listen / idleRuntimeCleanup",
    cli: "hexu status | hexu doctor | paseo daemon status",
    shortcut: null,
    summary:
      "Local daemon status, port, logs, and SQLite database compaction. Never restart port 6767 while active agents rely on it without user confirmation.",
    tags: ["daemon", "local", "port", "sqlite", "compact", "restart", "status"],
  },
  {
    id: "doctor-diagnostics",
    title: "Doctor",
    category: "system",
    settingsSection: "doctor",
    pingTarget: "settings.doctor",
    configPath: null,
    configKey: null,
    cli: "hexu doctor",
    shortcut: null,
    summary:
      "Health of the local installation, daemon port and skills.",
    tags: ["doctor", "diagnostics", "health", "check"],
  },
  {
    id: "performance",
    title: "Frame Rate & Frame Timing",
    category: "system",
    settingsSection: "performance",
    pingTarget: "settings.max_fps",
    configPath: "~/.hexu/ui/config.json",
    configKey: "vsync / adaptiveSync / maxFps / showFpsHud",
    cli: null,
    shortcut: null,
    summary:
      "VSync, Adaptive Sync (Windows DX12), FPS cap, frame timing HUD.",
    tags: ["performance", "fps", "hud", "vsync", "adaptive sync", "vrr", "frame", "refresh"],
  },
  {
    id: "updates-releases",
    title: "hexu Updates & Releases",
    category: "system",
    settingsSection: "updates",
    pingTarget: "settings.updates",
    configPath: "~/.hexu/ui/config.json",
    configKey: "downloadUpdates / restartOnUpdate",
    cli: "hexu update | hexu install",
    shortcut: null,
    summary:
      "Check for hexu updates, toggle automatic downloads, sync bundled plugins via hexu.",
    tags: ["updates", "release", "upgrade", "hexu", "install"],
  },
  {
    id: "bug-reports",
    title: "Bug Reports",
    category: "system",
    settingsSection: "bug_reports",
    pingTarget: "settings.bug_reports",
    configPath: "~/.hexu/ui/config.json",
    configKey: "bugReports",
    cli: null,
    shortcut: null,
    summary:
      "What hexu does after a crash, Git failure or filed report: approval steps, investigator, GitHub, privacy.",
    tags: ["bug", "crash", "report", "issue", "privacy", "github"],
  },
  {
    id: "keyboard-shortcuts",
    title: "Keyboard Shortcuts",
    category: "display",
    settingsSection: "keyboard_shortcuts",
    pingTarget: "settings.keyboard_shortcuts",
    configPath: "~/.hexu/ui/config.json",
    configKey: "keybindings.overrides",
    cli: null,
    shortcut: null,
    summary:
      "Change or reset shortcuts and find conflicts.",
    tags: ["shortcuts", "keybindings", "hotkeys", "keys", "remap"],
  },
  {
    id: "experimental",
    title: "Experimental Features",
    category: "system",
    settingsSection: "experimental",
    pingTarget: "settings.experimental",
    configPath: "~/.hexu/ui/config.json",
    configKey: "microvm / experimentalResourceQos / experimentalAotPlugins / experimentalPluginCatalog",
    cli: null,
    shortcut: null,
    summary:
      "Opt-in features with their risks: agents in microVMs (settings.microvm), Auto-optimize, compiled plugins (settings.experimental_aot_plugins), plugin catalog, Agent Freeze, Shared Board.",
    tags: ["experimental", "preview", "labs", "microvm", "aot", "porffor", "freeze", "board", "catalog"],
  },
  {
    id: "sortie-vms",
    title: "Sortie Ephemeral VMs & Sessions",
    category: "sortie",
    settingsSection: "plugins",
    pingTarget: "settings.plugin.sortie",
    configPath: null,
    configKey: "plugins.sortie.enabled",
    cli: "sortie ls | sortie profiles | sortie run -d --keep --no-hold shell | sortie sync | sortie exec | sortie cp | sortie rm",
    shortcut: "Explorer -> Sortie tab (or Composer Sortie pill)",
    summary:
      "Install the standalone Sortie plugin for the desktop panel. Use the Sortie CLI for remote builds, tests and benchmarks.",
    tags: ["sortie", "vm", "sessions", "launch", "profiles", "sync", "exec", "rm", "benchmark", "cargo"],
  },
  {
    id: "explorer-panels",
    title: "Explorer tabs",
    category: "navigation",
    settingsSection: null,
    pingTarget: null,
    configPath: null,
    configKey: "explorerTab",
    cli: null,
    shortcut: "Toggle right Explorer panel in top bar",
    summary:
      "manager_views_action explorer opens Files, Changes, Disk, Processes (Resources), Subagents, Tasks, Board, Memory, Computer Use (CUA) and, when installed, Sortie sessions.",
    tags: ["explorer", "files", "changes", "diff", "disk", "processes", "subagents", "board", "memory", "tasks", "sortie", "cua"],
  },
  {
    id: "command-palette-shortcuts",
    title: "Command Palette, Focus Mode & Split Panes",
    category: "navigation",
    settingsSection: null,
    pingTarget: null,
    configPath: null,
    configKey: null,
    cli: null,
    shortcut: "Ctrl+K (palette) | Ctrl+B (sidebar) | Ctrl+N (new workspace) | Shift+click (open beside)",
    summary:
      "Ctrl+K jumps to any workspace, conversation, setting, theme, or action. Focus Mode hides chrome. Shift+click a sidebar item or pinned Manager chat to open it in a split pane.",
    tags: ["shortcuts", "keys", "palette", "focus", "split", "panes", "navigation", "tour"],
  },
  {
    id: "yolo-auto-approve",
    title: "YOLO Auto-Approval Mode",
    category: "workflow",
    settingsSection: "plugins",
    pingTarget: "settings.plugin.yolo",
    configPath: "~/.paseo/config.json",
    configKey: "plugins.yolo.enabled",
    cli: "/yolo | /yolo off",
    shortcut: "Tools -> YOLO",
    summary:
      "Temporarily auto-approve agents' non-question permission requests. Can be timed; turn off via Tools -> YOLO or /yolo off.",
    tags: ["yolo", "permissions", "auto-approve", "safety", "tools"],
  },
];

export function searchSettingsGuide(options: {
  query?: string;
  category?: string;
  limit?: number;
}): { entries: SettingsGuideEntry[]; totalCatalogSize: number } {
  const categoryFilter = options.category?.trim().toLowerCase() || "";
  const rawQuery = options.query?.trim().toLowerCase() || "";
  const limit = Math.max(1, Math.min(60, options.limit ?? 15));

  const tokens = rawQuery
    ? rawQuery
        .split(/[^a-z0-9_.-]+/)
        .map((t) => t.trim())
        .filter((t) => t.length > 0)
    : [];

  const scored: Array<{ entry: SettingsGuideEntry; score: number }> = [];

  for (const entry of SETTINGS_GUIDE_CATALOG) {
    if (
      categoryFilter &&
      entry.category.toLowerCase() !== categoryFilter &&
      entry.settingsSection?.toLowerCase() !== categoryFilter
    ) {
      continue;
    }

    if (tokens.length === 0) {
      scored.push({ entry, score: 1 });
      continue;
    }

    const titleLower = entry.title.toLowerCase();
    const summaryLower = entry.summary.toLowerCase();
    const keyLower = (entry.configKey ?? "").toLowerCase();
    const cliLower = (entry.cli ?? "").toLowerCase();
    const sectionLower = (entry.settingsSection ?? "").toLowerCase();
    const pingLower = (entry.pingTarget ?? "").toLowerCase();
    const idLower = entry.id.toLowerCase();

    let score = 0;
    if (idLower === rawQuery || sectionLower === rawQuery || pingLower === rawQuery) score += 100;
    if (titleLower.includes(rawQuery)) score += 60;
    if (summaryLower.includes(rawQuery)) score += 30;

    let hits = 0;
    for (const token of tokens) {
      let matched = false;
      if (titleLower.includes(token)) {
        score += 30;
        matched = true;
      }
      if (entry.tags.some((tag) => tag === token || tag.includes(token))) {
        score += 25;
        matched = true;
      }
      if (sectionLower.includes(token) || idLower.includes(token) || pingLower.includes(token)) {
        score += 20;
        matched = true;
      }
      if (keyLower.replace(/[-_]/g, "").includes(token.replace(/[-_]/g, "")) || cliLower.includes(token)) {
        score += 18;
        matched = true;
      }
      if (summaryLower.includes(token)) {
        score += 10;
        matched = true;
      }
      if (matched) hits += 1;
    }

    if (hits > 0) {
      if (tokens.length > 1 && hits === tokens.length) score += 20;
      scored.push({ entry, score });
    }
  }

  scored.sort((a, b) => b.score - a.score);
  return {
    entries: scored.slice(0, limit).map((item) => item.entry),
    totalCatalogSize: SETTINGS_GUIDE_CATALOG.length,
  };
}
