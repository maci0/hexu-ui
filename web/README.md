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

- `?url=wss://host:port/ws` overrides the initial Hexu server WebSocket URL.
- `?renderer=webgpu` requires WebGPU without falling back to WebGL2.
- `?renderer=webgl2` skips WebGPU fallback and runs on WebGL2 only.
- `?theme=<name>` sets the initial theme using any desktop theme name (`light`, `dark`, `auto`, `midnight`, `liquid-glass`, `vista-aero`, `win2k`, `winxp`, `macos9`, etc.; defaults to Light).
- `?demo` starts the [demo](#demo) and ignores `?url`.

## Demo

`?demo` runs the UI with local sample data for workspaces, agents, conversations, pending permission prompts, Explorer files and diffs, and Workspace Board posts. The [demo adapter](../src/web/demo.rs) drives `AppState` through `UiCommand` and `DaemonEvent`. Reloading the page resets the demo.

## Same-origin deployment

Configure your reverse proxy to serve `builds/hexu-ui-web/` (`index.html`, `hexu_ui_web.js`, `hexu_ui_web_bg.wasm`) with `application/wasm` for `.wasm` files. Proxy WebSocket upgrades on the same origin's `/ws` path to `hexu-server`.

If the static file handler omits the `application/wasm` MIME type, the generated JavaScript loader falls back to `ArrayBuffer` instantiation.

## Verification

Run host unit tests for the browser module (`url_util`, `transport`, demo backend):

```sh
make web-check
```

Or directly:

```sh
cargo test --locked web::
```

## Current limitations

- The browser uses the Paseo adapter's JSON WebSocket protocol through the gateway. Negotiated binary framing and relay tunnels are native-only.
- Desktop OS subsystems (local SQLite caches, PTY/Ghostty terminals, embedded Chromium CDP browser, local MicroVMs, native dictation/audio, compiled AOT plugins, and self-updates) are stubbed in the browser build.
- Server passwords entered in the browser stay in memory for the current tab only and are never persisted or logged.
