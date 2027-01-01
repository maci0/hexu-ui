# hexu-ui Web (Experimental)

> [!WARNING]
> **Experimental:** hexu-ui Web is available as a separate WebAssembly build.

The `hexu_ui_web` example compiles the desktop interface for `wasm32-unknown-unknown` and renders it on an HTML canvas using WebGL2 by default. To use it with a live workspace, connect over WebSocket to the [Hexu server gateway](../docs/architecture.md#client-and-backend-boundary). The in-page demo uses sample data.

## Prerequisites

- Rust 1.98 or newer with the `wasm32-unknown-unknown` target installed (`rustup target add wasm32-unknown-unknown` when using rustup).
- `wasm-bindgen` CLI matching the `wasm-bindgen` version in [../Cargo.lock](../Cargo.lock).
- `bun` to run [build.ts](build.ts).
- Optional: `wasm-opt` (from Binaryen) to shrink the release `.wasm` bundle.

## Build and run locally

From the repository root, build the release bundle into `builds/hexu-ui-web/`:

```sh
make web
```

Or build and serve locally with a same-origin `/ws` proxy to the running Hexu server:

```sh
bun web/build.ts --serve --daemon http://127.0.0.1:6767
```

Open `http://127.0.0.1:4173/` in a browser. The default WebSocket URL comes from `window.location` (`ws://<host>/ws` on `http:`, `wss://<host>/ws` on `https:`).

Query parameters:

- `?url=wss://host:port/ws` overrides the initial daemon WebSocket URL. For a direct cross-origin connection, allow the app's HTTP origin in the daemon configuration.
- Paste a protected relay pairing link in Connection settings, or paste its `#offer=…` fragment after the app URL. An encoded `relay://` address also works as `?url=`. The browser clears pairing material from the address bar after reading it and keeps it in memory for the tab.
- `?renderer=webgpu` prefers WebGPU and falls back to WebGL2 if initialization fails.
- `?renderer=webgl2` prefers WebGL2 and falls back to WebGPU if initialization fails.
- `?renderer=auto` uses the default order, WebGL2 then WebGPU. The canvas reports the active backend in its `data-renderer` attribute.
- `?theme=<name>` sets the initial theme using any desktop theme name (`light`, `dark`, `midnight`, `liquid-glass`, `vista-aero`, `win2k`, `winxp`, `macos9`, etc.; defaults to Light).
- `?demo` starts the [demo](#demo) and ignores `?url`.

## Demo

`?demo` runs the UI with local sample data for workspaces, agents, conversations, pending permission prompts, Explorer files and diffs, and Workspace Board posts. The [demo adapter](../src/web/demo.rs) drives `AppState` through `UiCommand` and `DaemonEvent`. Reloading the page resets the demo.

## Same-origin deployment

Configure your reverse proxy to serve `builds/hexu-ui-web/` (`index.html`, `hexu_ui_web.js`, `hexu_ui_web_bg.wasm`) with `application/wasm` for `.wasm` files. Proxy WebSocket upgrades on the same origin's `/ws` path to `hexu-server`.

If the static file handler omits the `application/wasm` MIME type, the generated JavaScript loader falls back to `ArrayBuffer` instantiation.

## Wasm plugins

Copy the client component of a locally available ABI 1 plugin into the browser
bundle by passing its directory. The matching server plugin must be enabled
on the connected daemon.

```sh
bun web/build.ts --serve --daemon http://127.0.0.1:6767 --wasm-plugin ../alias
```

For Alias, try `/alias add webcheck Hello from the browser` in a workspace,
then run `/webcheck` in an agent conversation. The browser uses the packaged
client Wasm while the daemon reads and saves the alias settings. Use
`--wasm-plugin` again to make another local client component available.
The browser does not compile clients from daemon file paths.

## Verification

Run host unit tests for the browser module (`url_util`, demo backend):

```sh
make web-check
```

Or directly:

```sh
cargo test --locked web::
```

Build the bundle with `make web` before running the smoke test. The test uses
Chromium on Linux with a virtual display and Mesa Vulkan. It checks startup
recovery, both renderers, fallback, and WebSocket connections.

```sh
npm install --no-save --no-package-lock playwright@1.60.0 @getpaseo/relay@0.23.3
npx playwright install --with-deps --no-shell chromium
PLAYWRIGHT_MODULE="$PWD/node_modules/playwright/index.mjs" \
HEXU_RELAY_MODULE="$PWD/node_modules/@getpaseo/relay/dist/e2ee.js" xvfb-run -a bun web/smoke.ts
```

## Current limitations

- The browser uses the Paseo adapter's JSON WebSocket protocol through the gateway. Protected relay connections carry the same JSON protocol inside encrypted WebSocket frames.
- Desktop OS subsystems (local SQLite caches, PTY/Ghostty terminals, embedded Chromium CDP browser, local MicroVMs, native dictation/audio, compiled AOT plugins, and self-updates) are stubbed in the browser build.
- Daemon passwords entered in the browser stay in memory for the current tab only and are never persisted or logged.
