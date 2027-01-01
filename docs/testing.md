# Testing

## Context meters

Run `cargo test --locked --lib connection::tests::` from this checkout. The tests
check the required `provider.context` v1 binding and verify that the UI
adapter projects bounded fractions and percentages while retaining reported
counts for diagnostics.

The Overview, agent tabs, timeline task card and detail meter, split view,
Spydr and Agent Graph share this adapter.
For view checks, include 1 of 8 tokens displayed as 12%, a known zero, an
over-capacity reading capped at 100%, and missing counts or zero capacity
with no percentage.

## Manager coverage

`src/manager/coverage.rs` fails when a control of the app is out of reach of the
Manager. It reads views, Explorer tabs, settings pages, daemon requests and menu
actions from the source and looks each one up in `src/manager/surfaces.json`:

- `reachable`: the Manager action that does the same, with the controls it covers.
- `USER_ONLY_SURFACES`: controls that stay with the user, each with the reason.
- `PAGE_CONTROLS`: enums of a single page that are not listed one by one. Their
  daemon requests are checked as `UiCommand` and `Ask`.
- `WIDGET_CONTROLS` maps the terminal accessory render functions by
  `file::function`. The strip gets its controls from the Core terminal keys
  service. Its `manager_action` names the route for sending terminal input.
  Each entry records why the remaining behavior stays with the user in
  `user_only`. The widget test checks that the functions and route still exist.

Views, tabs and settings pages need no entry if the Manager can open them by
name. A settings page also needs an entry in the plugin's `settings-guide.ts`.
The general coverage check discovers enums and settings fields. Add a targeted
check for widget functions whose controls have no UI action enum.

```sh
gust cargo test --locked --lib manager::coverage
```

`bundled-plugins/manager` is a copy of `plugins/manager` in
[hexuai/hexu](https://github.com/hexuai/hexu). Change it there, run
`bun scripts/sync-manager.ts` in that checkout, and open both pull requests from
branches of the same name, so that each is checked against the other. Merge both
together. The `hexu` workflow also compares them once a day.

## Stock upstream Paseo compatibility

On Linux, install the development tools in [Development](development.md), plus
Git, Node.js 22.16 or newer with npm, Xvfb, and a Mesa OpenGL software renderer.
Run from the checkout root:

```sh
bun scripts/test-upstream-paseo.ts
```

The first run fetches upstream Paseo, installs its lockfile dependencies, and
builds the server dependencies and desktop. Subsequent runs reuse the checkout
and dependencies by upstream commit ID under
`${XDG_CACHE_HOME:-$HOME/.cache}/hexu-ui/upstream-paseo`. Set
`UPSTREAM_PASEO_CACHE` to use another directory outside the checkout. To test an
upgrade, choose an upstream tag, branch, or full commit SHA:

```sh
UPSTREAM_PASEO_REF=v0.23.2 bun scripts/test-upstream-paseo.ts
```

Each run starts the unmodified upstream supervisor on loopback port `0`. The
suite waits for its ready record before connecting to the assigned port. It
enables upstream's built-in mock provider with `PASEO_NODE_ENV=development`,
so prompts, permission requests, and cancellation require no API keys. Each
run creates a fresh Git project and disposable homes for the daemon and UI.
It stops the daemon, workers, desktop, and Xvfb and removes the run directory
on exit.

- The Rust test uses the production client and state event dispatcher. It checks
  JSON WebSocket negotiation and obsolete protocol rejection, workspace and
  agent lifecycles, live and historical timeline data, permission replies,
  Git and file reads, PTY input, output and geometry, plugin discovery, and
  directory resync after reconnect.
- The desktop smoke test drives the real binary with its existing benchmark
  script support. It checks the loaded conversation, Overview, terminal, and
  plugin-dependent views under Xvfb, takes a screenshot of each checkpoint,
  and verifies exit.
- Stock Paseo 0.23.2 does not ship Workspace Board. The suite verifies unavailable
  Board operations and the desktop's Board fallback. Successful posts and pins
  require a daemon with the Workspace Board plugin.

The runner reports the exact upstream commit at startup. It prints diagnostics
on failure and exits nonzero. Run the normal locked tests separately with
`gust cargo test --locked -j 64`.
