/**
 * Tools that the model gets at the start of a session. Looking one up takes a model step of 2 to 3 seconds, and these
 * answer what people ask of the open window. The rest is looked up, as every tool here costs context in each request.
 */
export const QUICK_TOOLS: ReadonlySet<string> = new Set([
  "manager_active_ui",
  "manager_agents_search",
  "manager_browser_action",
  "manager_layout_action",
  "manager_list_settings",
  "manager_resource_action",
  "manager_set_setting",
  "manager_settings_guide",
  "manager_statistics",
  "manager_terminal_action",
  "manager_ui_action",
  "manager_views_action",
  "manager_workspace_action",
]);

/** Settings that can be changed without listing them first. A test in hexu-ui checks each key and value. */
export const QUICK_SETTINGS: Readonly<Record<string, string>> = {
  "theme": "auto|light|hexuDark|paseoDark|zinc|midnight|claude|ghostty|nikus|pureBlack|antigravity|antigravityLight|afterburner|vistaAero|liquidGlass|windows2000|winXp|macOs9|tokyoNight|catppuccinMocha|catppuccinLatte|gruvboxDark|gruvboxLight|rosePine|rosePineDawn|highContrastDark|highContrastLight|nextStep|eInk",
  "titlebarStyle": "custom|system",
  "terminalTheme": "dark|classicConsole|matchApp|light|tokyoNight|gruvboxDark|solarizedDark|nord|catppuccinMocha|catppuccinLatte|gruvboxLight|rosePine|rosePineDawn",
  "settingsLevel": "simple|standard|expert|experimental",
  "zenMode": "boolean",
  "vibeMode": "boolean",
  "density": "compact|default|comfortable",
  "contentWidth": "narrow|default|wide|full",
  "sidebarSort": "statusPriority|updatedAt|createdAt|alphabeticalAsc|alphabeticalDesc",
  "uiFontSize": "number",
  "contentFontSize": "number",
  "codeFontSize": "number",
  "terminalFontSize": "number",
  "animateInterface": "boolean",
  "alertMode": "standard|needsInput|quiet",
  "alerts.sound": "boolean",
  "desktopAlerts": "boolean",
  "tabsOnLeft": "boolean",
  "nestedWorkspaces": "boolean",
  "bundleWorkspaces": "boolean",
  "sidebarShowAgents": "boolean",
  "showFpsHud": "boolean",
  "showCpuUse": "boolean",
  "showOverview": "boolean",
  "chatDisplay": "full|collapseToolCalls|collapseTurns",
  "muteOutputWhileDictating": "boolean",
};
