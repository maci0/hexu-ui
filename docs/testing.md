# Testing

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
