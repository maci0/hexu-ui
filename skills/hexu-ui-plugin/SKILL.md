---
name: hexu-ui-plugin
description: Make a Paseo plugin's UI work in hexu-ui, the native hexu desktop client. Use to write, port, compile, preview, or debug a plugin for hexu-ui when it works in Paseo but is missing, empty, or broken in hexu-ui, or when hexu-ui shows "Plugin error" or fails to compile.
---

Always write the product name `hexu` in lowercase, even in headings and at the start of sentences.

hexu-ui compiles `index.client.tsx` via Porffor into a native lib using hexu-ui widgets; the daemon runs `index.server.ts` the same for all clients. Layout/server/install/publishing: `paseo-plugin` skill. hexu-ui stubs part of the Paseo SDK; most gaps fail silently.

## Requirements

- **Linux only.** `hexu`-installed Linux x64 releases ship precompiled client libs; hexu-ui verifies files/ABI/platform/checksum on load; if missing/incompatible, uses a cached/fresh local build.
- Plugin installed on a (usually local) daemon, plugin dir locally readable.
- Local builds need `node` and a C compiler. Installed hexu-server ships `plugin-runtime/build-porffor-plugin-so.mjs`, `esbuild`, `porf`. From a hexu-server checkout instead: `make porffor-compiler` once, `HEXU_PASEO_DIR` / `../hexu-paseo` `node_modules` for `esbuild`, and `HEXU_UI_PLUGIN_COMPILER` = its `scripts/build-porffor-plugin-so.mjs`.

`build-porffor-plugin-so.mjs` is authoritative: search `export function NAME`/`export const NAME`, `createPluginContext`(`client`), `__createPaseoApi`(`usePaseo()`).

## What hexu-ui shows

- `addScreen`/`addWorkspacePanel`: Page; 1 sidebar row/plugin under **Tools** (1st screen title); in-page buttons switch screens; command palette lists all.
- `addSettingsScreen`: Page behind plugin page gear.
- `addSidebarFooterIcon`: Sidebar-footer button+badge (`openPopover` works; clipped if no room).
- `addSidebarHeaderItem`/`addSidebarFooterItem`: Only icon/count on plugin sidebar row (`onPress` ignored; no row without screen).
- `addComposerItem`/`addComposerPillItem`: Lone `Select`/`Combobox` in composer; else above it (text wraps 1 char/line unless in `ComposerPill`/`Pressable`). `openPopover` works.
- `addChatFooterItem`: Above composer (not chat), same wrap limit.
- `addCommandCenterItem`/`addAction`: Command palette entry (no hotkeys); actions need `run`, listed alone only if unreferenced by Command Center item.
- `addSlashCommand`/`addTheme`: Slash command/theme.
- **No-op** (accepted, nothing shown/run): `addWorkspaceRowBadgeItem`/`addAttachmentSource`/`addFilePanel`/`addHeaderButton`/`addComposerPill`/`addKeybinding`/`addTimelineTransformer`/`addTimelineRenderer`.
- **Missing** (aborts `contribute` -> "Plugin error" page): `addAgentPanel`/`addSidebarView`/`addMarkdownMatcher`/`addCodeBlockRenderer`/`addNewWorkspaceItem`/`onNotificationOpen`/`workspaceLayout`/`sidebarView`/`playAudio`/`i18n`.

If all requested features are in the last 2 bullets, tell the user hexu-ui cannot show them before coding.

## Write code for both clients

**Imports:** These named imports are missing and fail (`No matching export`):
- `/client`: `useAgents`/`useWorkspaces`/`useProject`/`useProjects`/`useTerminal`/`useTerminals`/`useComposers`/`useNewWorkspace`/`useTabState`/`useTranslation`/`useFileBytes`
- `/client/ui`: `AgentChat`/`ExternalLink`/`Loading`/`ProjectIcon`/`SettingsGroup`/`Shortcut`/`SidebarSeparator`/`StreamedText`
- `react`: `Suspense`/`lazy`/`use`/`createRef`/`StrictMode`
- `react-native`: `Alert`/`Appearance`/`AppState`/`SectionList`/`RefreshControl`/`KeyboardAvoidingView`/`useColorScheme`

Namespace-import+feature-check (warns only): `import * as ui from "@getpaseo/plugin/client/ui"; const chat = ui.AgentChat ? <ui.AgentChat agentId={id} /> : <Text>{title}</Text>;`

**Registrations:** hexu-ui-supported first, guard the rest: `client.addScreen({ id: "main", title: "Reviews", icon: "ListChecks", Component: Main }); if (typeof client.addAgentPanel === "function") client.addAgentPanel(panel);`

**Navigation:** Commands get `args`/`agent`/`workspace`/`paseo`/`rpc`/`openScreen`/`toast` (no `workspaceLayout`; fallback `openScreen({ screenId })` accepts workspace-panel/settings IDs; `params` dropped). Components lack `navigation`/`tab`.

**Paseo calls:** `usePaseo()` has `agents.list`, `agents.ref(id).{reload,archive,send(text)}`, `workspaces.{list,archive}`, `projects.list`. `providers.snapshot` empty; `setMetadata` rejects; other methods (e.g. `agents.ref(id).cancel`) absent: use server RPC.

**Server data:** `useRpc`/`useQuery`/`useMutation`/`useSettings`/`useSubscription`/`client.subscribe` work. Without daemon `pluginSubscriptions`, subscriptions stay `connecting` (poll `refetchInterval`). No binary events; `fetch` rejects.

**IDs:** Without active workspace/agent, components get `ws_1`/`ag_1` (`useWorkspace`/`useAgent`=`undefined`).

**zod:** No-op stub (`safeParse` always passes, `transform` skipped, no `z.coerce`): validate server-side.

**Manager:** Every RPC/settings/command is a Manager action (zod input), confirmed unless `managerActions` in `paseo-plugin.json` marks it read-only (`docs/reference/plugin-interface.md#actions`).

**Input:** Only `onPress`(no event arg; `event.stopPropagation()` throws)/`onChangeText`/`onValueChange`/`onSelect`/`onOpenChange`/`onLayout`(width); no hover/focus/long-press/submit-key/drag. `SettingsInput` resets to `initialValue` per run; pass the current draft.

**Look:** `theme` exposes only `colors`(`surface0`-`surface2`/`foreground`/`foregroundMuted`/`foregroundExtraMuted`/`accent`/`accentForeground`/`border`/`statusSuccess`/`statusWarning`/`statusDanger`); give others fallbacks (`theme.fontSize?.base ?? 14`). Numeric sizes (`%` only `width`/`left`); supported styles in `mergeStyleInto`(`scripts/plugin-host/elements.js`; `minWidth`/`maxHeight`/`transform`/shadows ignored). Icons: Lucide names in `resolve_icon`(`native/hexu-ui/src/plugin_aot.rs`; unknown=blocks). `Image` blank, `Markdown` plain text, `Animated` static.

**State:** Closed pages drop state; `localStorage`/module vars last until exit/recompile; persist in `useSettings`/server. Never reuse built-in IDs (`subscriptions`/`alias`/`cleanup`/`yolo`/`nested-workspaces`), else hexu-ui shows its own page.

## Preview without a window

`scripts/preview.ts` (`bun`+`node`; locates compiler like hexu-ui) bundles, prints text UI, runs steps (~1s, skips Porffor; runs in Bun, so trusted code only):
```bash
bun scripts/preview.ts /path/to/plugin
bun scripts/preview.ts /path/to/plugin '[{"type":"Grace"},{"press":"Greet"},{"answer":{"message":"Hello"},"to":"greeting.create"}]'
```
`->` lines=requests (RPCs/toasts/opened pages); `--help` lists steps. Fix relevant `No matching export`/`Plugin error`/`NOT SHOWN`/`Plugin action error`.

## Show it in hexu-ui

1. Typecheck, `paseo plugin install /path/to/plugin` or `paseo plugin reload ID`; check `running` in `paseo plugin ls`.
2. Ask the user to turn on **Settings -> Experimental -> Compiled plugins** in hexu-ui, open the plugin in **Settings -> Plugins**, and choose **Compile** (**Recompile** after client edits; `paseo plugin reload` reloads only the server).

hexu-ui-only UI: `index.hexu.tsx`+`hexu/plugin` (`examples/plugins/`). Direct native compile (~10s): `node scripts/build-porffor-plugin-so.mjs /path/to/plugin/index.client.tsx /path/to/output.so`.

- **No sidebar row:** **Tools** collapsed, no screen, compiled plugins off, or uncompiled.
- **"Plugin error" page:** `contribute` threw (usually missing API; prior registrations work; preview shows full error beyond `TypeError`).
- **"Plugin error: ..." message:** Uncaught render/handler/promise error (plugin continues; repeats only after another click/input/command).
- **"could not draw this screen":** Component threw (check preview).
- **Works in preview, fails in hexu-ui:** Porffor difference: bisect with small variants, rewrite.
- **Old UI after change:** Not recompiled.
- **`Plugin UI compiler is not installed`:** Install or update hexu-server, or set `HEXU_UI_PLUGIN_COMPILER`.
- **`Could not locate Porffor`:** `make porffor-compiler` not run in that checkout.

Test in Paseo too; report clients tested and features hexu-ui omits.
