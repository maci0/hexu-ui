---
name: hexu-ui-plugin
description: Author, port, compile, preview, and debug UI plugins that work cleanly in hexu-ui (native index.hexu.tsx, Porffor AOT, WASM UI ABI v1) and upstream Paseo clients (index.client.tsx on desktop, mobile, and web), with high-quality manifest metadata and security hygiene.
---

Always write the product name `hexu` in lowercase, even in headings and at the start of sentences.

`hexu-server` and upstream Paseo daemons run `index.server.ts` identically from `paseo-plugin.json`. For UI, `hexu-ui` picks the first matching client entry (`src/plugin_aot.rs` `find_client_entry`):

1. `wasm` in `paseo-plugin.json` (`abi: 1`, `wasm.ui` local `.wasm` guest; a `wasm` block takes precedence and a server-only `wasm` block suppresses script UI fallback).
2. `index.hexu.tsx` / `index.hexu.ts` (`hexu/plugin`, compiled via Porffor AOT).
3. `index.client.tsx` / `.ts` / `.jsx` / `.js` (`@getpaseo/plugin/client` + React Native adapter, compiled via Porffor AOT).
4. Headless Manager bridge (`index.server.ts` + visible `managerActions` entry with `"rpc": true`).

Upstream Paseo clients (desktop, iOS, Android, web) load `index.client.tsx` and safely ignore `index.hexu.tsx`, `wasm`, `managerActions`, and `managerSummary`. For server hooks, lifecycle, and publishing, also read the `hexu-plugin` or `paseo-plugin` skill.

## Requirements

- **Linux only** for Porffor AOT builds. `hexu`-installed Linux x64 releases ship precompiled client libs; `hexu-ui` verifies files, ABI, platform, and checksum on load, falling back to a cached or fresh local build when missing or incompatible.
- Plugin installed on a (usually local) daemon with the plugin directory locally readable.
- Local AOT builds need `node` and a C compiler. Installed `hexu-server` ships `plugin-runtime/build-porffor-plugin-so.mjs`, `esbuild`, and `porf`. From a `hexu-server` checkout instead: run `make porffor-compiler` once, keep `HEXU_PASEO_DIR` / `../hexu-paseo` `node_modules` for `esbuild`, and set `HEXU_UI_PLUGIN_COMPILER` to its `scripts/build-porffor-plugin-so.mjs`.

`build-porffor-plugin-so.mjs` is authoritative for Porffor AOT shims: search `export function NAME` / `export const NAME`, `createPluginContext` (`client`), and `__createPaseoApi` (`usePaseo()`).

## Choose a client pattern

### Dual-client pattern (recommended for hexu + Paseo)

Ship both `index.hexu.tsx` and `index.client.tsx` sharing one `index.server.ts` and `shared/contracts.ts` (`defineRpc`, `defineSubscription`, `defineSettings`, plain interfaces):

```text
my-plugin/
  paseo-plugin.json
  shared/contracts.ts   # Zod RPC/subscription/settings contracts + plain types
  index.server.ts       # Daemon handlers, hooks, validation, secrets
  index.hexu.tsx        # Native hexu-ui client (hexu/plugin, ui.page / ui.action)
  index.client.tsx      # Upstream Paseo client (@getpaseo/plugin/client + React Native)
  client/web.ts         # Optional web-only DOM helpers gated on Platform.OS === "web"
```

- `hexu-ui` prefers `index.hexu.tsx`, giving native widgets (`Column`, `Row`, `Text`, `Button`, `TextField`, `ui.page`, `ui.action`) without React Native shim limits.
- Upstream Paseo desktop, mobile, and web clients load `index.client.tsx`.
- Both share the exact same RPC names, schemas, and server state (see `examples/plugins/dual-client-bookmarks/`).

### Single-entry Paseo client (`index.client.tsx`)

One React Native client works on Paseo desktop, mobile, and web and compiles via Porffor AOT for `hexu-ui` if you follow the compatibility rules below.

### WASM UI ABI v1 (`wasm.ui`)

For deterministic, import-free native screens in `hexu-ui`, declare `"wasm": { "abi": 1, "ui": "ui.wasm" }` in `paseo-plugin.json`:

- Module exports: `memory`, `hexu_input_v1: () -> i32`, `hexu_eval_v1: (i32) -> i64`; zero host imports; no WASM start function.
- Host limits (`src/plugin_wasm.rs`): module `<= 512 KiB`, linear memory `<= 64` pages (4 MiB), request/response `<= 16 KiB`, `200,000` fuel per call, widget tree depth `<= 8` and `<= 128` nodes.
- Pure screen projection only (no implicit access to agents, workspaces, or other plugins). Preview standalone with `hexu-ui --wasm-plugin FILE_OR_DIR`.
- Do not combine `wasm` with `build` commands in the manifest. Remember a `wasm` declaration suppresses `index.hexu.tsx` and `index.client.tsx` fallback in `hexu-ui`.

## What hexu-ui shows (Porffor AOT)

- `addScreen` / `addWorkspacePanel`: Page; 1 sidebar row per plugin under **Tools** (first screen title); in-page buttons switch screens; command palette lists all.
- `addSettingsScreen`: Page behind the plugin page gear icon.
- `addSidebarFooterIcon`: Sidebar-footer button + badge (`openPopover` works; clipped if no room).
- `addSidebarHeaderItem` / `addSidebarFooterItem`: Only icon/count on the plugin sidebar row (`onPress` ignored; no row without a screen).
- `addComposerItem` / `addComposerPillItem`: Lone `Select` / `Combobox` in composer; else above it (text wraps 1 char/line unless inside `ComposerPill` / `Pressable`). `openPopover` works. For native `hexu-ui` slot placement, use ID `hexu.slot.v1.<slot>.<key>` (`message`, `new_session`, `model_selector`) on `addComposerPillItem`; older or Paseo clients treat it as a normal composer pill.
- `addChatFooterItem`: Above composer (not inline in chat), same wrap limit.
- `addCommandCenterItem` / `addAction`: Command palette entry (no hotkeys); actions need `run`, listed alone only if unreferenced by a Command Center item.
- `addSlashCommand` / `addTheme`: Slash command / theme.
- **No-op** (accepted, nothing shown or run): `addWorkspaceRowBadgeItem` / `addAttachmentSource` / `addFilePanel` / `addHeaderButton` / `addComposerPill` / `addKeybinding` / `addTimelineTransformer` / `addTimelineRenderer`.
- **Missing** (aborts `contribute` -> "Plugin error" page): `addAgentPanel` / `addSidebarView` / `addMarkdownMatcher` / `addCodeBlockRenderer` / `addNewWorkspaceItem` / `onNotificationOpen` / `workspaceLayout` / `sidebarView` / `playAudio` / `i18n`.

If all requested features are in the last two bullets, tell the user `hexu-ui` cannot show them before coding.

## Single-entry `index.client.tsx` portability (hexu + Paseo)

**Imports (feature-guard missing exports):** These named imports are missing in `hexu-ui` and fail compilation (`No matching export`):
- `/client`: `useAgents` / `useWorkspaces` / `useProject` / `useProjects` / `useTerminal` / `useTerminals` / `useComposers` / `useNewWorkspace` / `useTabState` / `useTranslation` / `useFileBytes`
- `/client/ui`: `AgentChat` / `ExternalLink` / `Loading` / `ProjectIcon` / `SettingsGroup` / `Shortcut` / `SidebarSeparator` / `StreamedText`
- `react`: `Suspense` / `lazy` / `use` / `createRef` / `StrictMode`
- `react-native`: `Alert` / `Appearance` / `AppState` / `SectionList` / `RefreshControl` / `KeyboardAvoidingView` / `useColorScheme`

Use a namespace import + feature check (warns only, works on both clients):

```tsx
import * as ui from "@getpaseo/plugin/client/ui";
const chat = typeof ui.AgentChat === "function" ? <ui.AgentChat agentId={id} /> : <Text>{title}</Text>;
```

**Registrations:** Register `hexu-ui`-supported surfaces first, and guard optional Paseo APIs:

```tsx
client.addScreen({ id: "main", title: "Reviews", icon: "ListChecks", Component: Main });
if (typeof client.addAgentPanel === "function") client.addAgentPanel(panel);
```

**Compact and phone layouts:** Read `layout.compact` (true on phones and narrow windows) to switch to stacked columns and tighter padding (`padding: layout.compact ? 16 : 24`). Popovers receive a raw bounded canvas with no host padding or scroll wrapper: supply your own padding and wrap scrollable bodies in `<ScrollView>` or `<FlatList>` from `@getpaseo/plugin/client/ui` so desktop popovers and mobile bottom sheets both work.

**Dark and light themes:** Take every color from `theme.colors` (`surface0` to `surface2`, `foreground`, `foregroundMuted`, `foregroundExtraMuted`, `accent`, `accentForeground`, `border`, `statusSuccess`, `statusWarning`, `statusDanger`). Never leave `<Text>` uncolored (it renders black on dark themes). Scale font sizes from `theme.fontSize` with numeric fallbacks (`theme.fontSize?.base ?? 14`), and treat `theme.appearance` as optional.

**Browser DOM isolation:** Build UI with React Native primitives (`View`, `Text`, `Pressable`, `ScrollView`, `TextInput`). Never use HTML elements, `className`, CSS strings, `onClick`, or DOM globals in `client/`, and never add `"DOM"` to `tsconfig.json` or `/// <reference lib="dom" />`. Keep any browser-only code strictly inside `client/web.ts`, gated on `Platform.OS === "web"`, with a native fallback or no-op. Audit `client/` before shipping (any match outside `client/web.ts` is a bug):

```bash
rg -n "document\.|window\.|localStorage|navigator\.|<(div|span|p|a|button|input|textarea|select|option|form|label|img|svg|path|canvas|video|audio|ul|ol|li|h[1-6]|table|thead|tbody|tr|td|th|section|article|header|footer|main|nav|aside|pre|code|strong|em|br|hr)[ />]|</[a-z]+>|className=|onClick=" client/
```

**Navigation:** Commands get `args`, `agent`, `workspace`, `paseo`, `rpc`, `openScreen`, `toast` (no `workspaceLayout` in `hexu-ui`; fallback `openScreen({ screenId })` accepts workspace-panel and settings IDs; `params` dropped). Components lack `navigation` and `tab` in `hexu-ui`, so guard `navigation?.openAgent` and `openScreen` before calling.

**Paseo calls:** `usePaseo()` in `hexu-ui` exposes `agents.list`, `agents.ref(id).{reload,archive,send(text)}`, `workspaces.{list,archive}`, and `projects.list`. `providers.snapshot` is empty; `setMetadata` rejects; missing methods (e.g. `agents.ref(id).cancel`) must go through a server RPC.

**Server data:** `useRpc`, `useQuery`, `useMutation`, `useSettings`, `useSubscription`, and `client.subscribe` work. Without daemon `pluginSubscriptions`, subscriptions stay `connecting` (fall back to `refetchInterval` polling). No binary events; `fetch` rejects in `hexu-ui` client code.

**IDs:** Without an active workspace or agent, `hexu-ui` passes fallback `ws_1` / `ag_1` (`useWorkspace` / `useAgent` returns `undefined`).

**Zod:** Porffor AOT uses a no-op Zod stub (`safeParse` always passes, `transform` skipped, no `z.coerce`). Always validate untrusted inputs on the server.

**Input:** `hexu-ui` delivers `onPress` (no event arg; `event.stopPropagation()` throws), `onChangeText`, `onValueChange`, `onSelect`, `onOpenChange`, and `onLayout` (width); no hover, focus, long-press, submit-key, or drag. `SettingsInput` resets to `initialValue` each render; pass the current draft.

**Look and icons:** Use numeric sizes (`%` works only on `width` / `left`); supported styles live in `mergeStyleInto` (`scripts/plugin-host/elements.js`; `minWidth`, `maxHeight`, `transform`, and shadows are ignored). Use Lucide icon names supported in `resolve_icon` (`src/plugin_aot.rs`; unknown names render as blocks). `Image` is blank, `Markdown` is plain text, and `Animated` is static in `hexu-ui`.

**State:** Closed pages drop component state; `localStorage` and module variables last until exit or recompile; persist durable data in `useSettings` or server storage.

## Manifest and metadata quality checklist

Prefer **`paseo-plugin.json`** for two-way hexu + Paseo compatibility. If you also ship `hexu-plugin.json`, keep both files strictly identical (conflicting manifests are rejected).

```json
{
  "id": "my-plugin",
  "name": "My Plugin",
  "description": "Concise one-line description of what this plugin does.",
  "requirements": {
    "paseo": ">=0.23.0"
  },
  "media": ["media/overview.png"],
  "managerSummary": {
    "id": "my-plugin",
    "description": "Compact status of my-plugin resources."
  },
  "managerActions": {
    "items.list": {
      "title": "List items",
      "description": "List saved items without modifying state.",
      "effect": "read",
      "input": { "type": "object", "properties": {}, "additionalProperties": false }
    },
    "items.create": {
      "title": "Create item",
      "description": "Create a new item.",
      "effect": "change",
      "input": {
        "type": "object",
        "properties": { "title": { "type": "string", "minLength": 1, "maxLength": 120 } },
        "required": ["title"],
        "additionalProperties": false
      }
    },
    "auth.token": { "hidden": true }
  }
}
```

Verify every item before shipping:

- **`id`:** Matches `[a-z][a-z0-9-]*`, max 128 bytes, not `paseo`, and never collides with built-in IDs (`subscriptions`, `alias`, `cleanup`, `yolo`, `nested-workspaces`) or `hexu-ui` renders its built-in page instead.
- **`name` and `description`:** Clear, accurate human-facing title and one-sentence summary (no stale boilerplate or placeholder text).
- **`requirements.paseo` (and `requirements.app`):** Keep `requirements.paseo` accurate from `paseo --version` or the API reference (never guess; missing `requirements.paseo` means `<0.8.0`). Add `requirements.app` when relying on newer app-only features.
- **`media` screenshots:** Relative paths to real image files (`.png`, `.jpg`, `.jpeg`, `.webp`, `.gif`); no symlinks, no `..`, no URLs; non-empty and `<= 12 MiB`; valid decoded pixels `1x1` to `8192x8192`; PNG files must end with a valid `IEND` chunk.
- **`managerSummary`:** Set `id` equal to the plugin `id` and a short `description` (`<= 240` chars). Pair it with a read-only `manager.summary` RPC (input `{}`) returning `{ version: 1, id, description, status: "ok" | "unavailable", dataAt, summary?, warnings?, reason? }`. Keep payloads `< 8 KiB`, redact sensitive strings, and return `"unavailable"` with `reason` when unreadable instead of fabricating `0`.
- **`managerActions`:** Explicitly mark every action `effect: "read"` or `effect: "change"` (never label mutations as `"read"`; unannotated RPCs require confirmation). Supply strict object-shaped JSON Schema `input` (`type: "object"`, explicit `properties`/`required`, `additionalProperties: false`). Set `"hidden": true` on internal, auth, image-returning, or secret-bearing RPCs (hides from Manager only; client UI still calls them). For server-only plugins with no client entry, opt in with `"rpc": true` per action.
- **`wasm` (when using WASM ABI v1):** Set `{ "abi": 1, "ui": "ui.wasm" }` and/or `"server": "server.wasm"` with safe local `.wasm` filenames (`<= 512 KiB`, no `..`, no symlinks) and omit `build`.

## Security hygiene

- **Zero secrets in client bundles:** Keep API keys, tokens, credentials, local file access, shell commands, and vendor network calls strictly in `index.server.ts` / `server/`. Never bundle secrets into `index.client.tsx` or `index.hexu.tsx`, never log credentials, hide secret-returning RPCs from Manager with `hidden: true`, and return compact sanitized payloads from `manager.summary`.
- **Explicit `permissions` on every RPC and subscription:** Always set `permissions` on `defineRpc` and `defineSubscription` (e.g. `["workspace.read"]`, `["workspace.write"]`). Omitting `permissions` defaults to Owner-only `["daemon.manage"]`, denying Collaborators even though they can open the UI (`daemon.read`).
- **`context.paseo` vs `server.paseo`:** Inside RPC and subscription handlers, call `context.paseo` so operations enforce the caller's live permissions and account identity. Reserve `server.paseo` (the Owner-level `plugin:<id>` service account) strictly for background timers, webhooks, or explicitly privileged tasks.
- **Boundary and input discipline:** Validate all untrusted inputs server-side (remember Porffor AOT stubs Zod on the client). Keep `shared/` strictly to contracts and plain data; never import `server/` or `node:` from client code, never import `client/`, React, or React Native from server code, and return a cleanup callback from `contribute` to release timers, watchers, sockets, and subscriptions.

## Preview without a window

`scripts/preview.ts` (`bun` + `node`; locates the compiler the same way `hexu-ui` does) bundles the client, prints the text UI, and runs interaction steps (~1s, skips Porffor; executes in Bun, so use on trusted code only):

```bash
bun scripts/preview.ts /path/to/plugin
bun scripts/preview.ts /path/to/plugin '[{"type":"Grace"},{"press":"Greet"},{"answer":{"message":"Hello"},"to":"greeting.create"}]'
```

`->` lines show requests (RPCs, toasts, opened pages); `--help` lists available steps. Fix every relevant `No matching export`, `Plugin error`, `NOT SHOWN`, or `Plugin action error`.

For a WASM UI ABI v1 module, preview directly with `hexu-ui --wasm-plugin /path/to/plugin` (or path to `.wasm`).

## Show it in hexu-ui

1. Typecheck (`bun run typecheck` or `npm run typecheck`), audit `client/` for DOM leaks, and install or reload (`paseo plugin install /path/to/plugin` or `paseo plugin reload ID`; verify `running` in `paseo plugin ls` and clean `paseo plugin logs ID`).
2. Ask the user to enable **Settings -> Experimental -> Compiled plugins** in `hexu-ui`, open the plugin in **Settings -> Plugins**, and choose **Compile** (**Recompile** after client edits; `paseo plugin reload` reloads only the server).

Direct native Porffor compile (~10s):

```bash
node scripts/build-porffor-plugin-so.mjs /path/to/plugin/index.client.tsx /path/to/output.so
```

Troubleshooting:

- **No sidebar row:** **Tools** collapsed, no screen registered, compiled plugins disabled, uncompiled, or built-in ID collision.
- **"Plugin error" page:** `contribute` threw (usually an unguarded missing API; prior registrations still load; `scripts/preview.ts` shows the full error beyond `TypeError`).
- **"Plugin error: ..." message:** Uncaught render, handler, or promise error (plugin continues; repeats only after another click, input, or command).
- **"could not draw this screen":** Component threw during render (check `scripts/preview.ts`).
- **Works in preview, fails in `hexu-ui`:** Porffor AOT difference; bisect with small variants and rewrite.
- **Old UI after change:** Client was not recompiled.
- **`Plugin UI compiler is not installed`:** Install or update `hexu-server`, or set `HEXU_UI_PLUGIN_COMPILER`.
- **`Could not locate Porffor`:** `make porffor-compiler` was not run in that `hexu-server` checkout.

Always verify in both `hexu-ui` and upstream Paseo (wide and compact layouts, dark and light themes), confirm manifest metadata (`id`, `requirements`, `media`, `managerSummary`, `managerActions`), and report which clients were tested plus any features `hexu-ui` omits.
