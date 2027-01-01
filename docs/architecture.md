# Architecture

`hexu-ui` is a pure-Rust native client built on `egui`, `eframe`, and `fastframe` with a 1 ms p50/p95 whole-frame UI-thread budget.

## Client and backend boundary

UI views send typed `UiCommand` requests and receive `DaemonEvent` updates through [`src/client/`](../src/client/). Client adapters own sockets, wire encodings, and protocol negotiation.

On the default Hexu 1.0 TCP path, the UI connects to `hexu-server` on `127.0.0.1:6767`. The Tokio gateway transparently forwards traffic to its active `Backend`. `PaseoBackend` supervises the sibling `hexu-paseo-daemon`, and the gateway forwards traffic to the worker's private loopback endpoint.

```mermaid
flowchart LR
    UI["hexu-ui"] <-->|"UiCommand and DaemonEvent"| Client["Client adapter"]
    Client <-->|"Client protocol"| Gateway["hexu-server Tokio gateway"]
    Gateway <-->|"Private local endpoint"| Backend["Active Backend"]
    Backend --> Paseo["PaseoBackend: sibling hexu-paseo"]
    Backend -.-> Future["Future backends"]
```

The Paseo backend continues to handle wire protocol, authentication, and pairing in 1.0. The UI's Paseo adapter uses JSON over WebSocket and supports negotiated binary framing on native clients. It can also connect directly to upstream Paseo for interoperability.

After a failed attempt or a dropped connection the client waits 250 ms and doubles the wait with each further failure, up to 5 s for a daemon on this machine and 30 s for another host. Each wait is up to a quarter shorter at random. Only a completed sign-in, a system wake, or Reconnect starts again at 250 ms. Focusing the window tries at once.

Future backends can use the same UI and gateway endpoint by implementing the server's `Backend` trait and honoring the client protocol. See the [server architecture](https://github.com/hexuai/hexu-server/blob/main/docs/architecture.md) for the gateway and backend contract and the [Hexu roadmap](https://github.com/hexuai/hexu/blob/main/docs/roadmap.md) for planned changes.

## Rendering and hot paths

- Panels and rows remain retained (`src/pane.rs`) and repaint only on backend events, input, worker completions, or explicit deadlines.
- Cross-frame caches key every input read (theme, scale, font size, width, clip, atlas, revision) and bound memory size.
- Hot UI crates (`egui`, `epaint`, `egui-wgpu`, `egui_glow`, `fastframe-*`, `zlib-rs`, `memchr`) compile at `opt-level = 3`, while cold dependencies compile at `opt-level = "z"`.

## Targets

| Target | Entrypoint | Notes |
| --- | --- | --- |
| Linux / Windows / macOS | `src/main.rs` | Native wgpu/glow desktop app with optional `libghostty-vt` C bridge in `deps/ghostty/` |
| WebAssembly | `web/bridge.rs` (`hexu_ui_web`) | [Browser build](../web/README.md) targeting `wasm32-unknown-unknown` (WebGL2/WebGPU) |
| iOS | `src/ios.rs` (`hexu_ui::ios`) | The separate iOS repository implements `ios::Host` and links this crate into its app |
| Android | None | The separate Android repository compiles `src/protocol.rs`, `src/turbopaseo.rs`, `src/connection.rs` and `src/relay.rs` into its own JNI crate |

Both mobile repositories expect this one beside them, as `../hexu-ui`.

[`skills/`](../skills/) contains the self-contained UI skills. Desktop packages publish under `hexu-ui-v*` on the [UI release track](https://github.com/hexuai/hexu-ui/releases), independently of the CLI and the server's `hexu-server-v1.0.0` release.

## Updates on Windows

| Installed by | Location | Updated by |
| --- | --- | --- |
| Nothing (the downloaded program) | Anywhere | `src/releases.rs` |
| The Windows installer or `hexu install` | `%USERPROFILE%\.local\opt\hexu\<release>\hexu-ui.exe` | `hexu.exe update --only hexu-ui`, which the app starts |

Windows neither overwrites nor deletes a running program. `swap` in `src/releases.rs` gives it a second, hidden name (`.hexu-ui.exe.0.old`) and then renames the new program over the first, so the path always names a complete program. The app then restarts through `src/update.rs`, and the new process waits for the old one to end. It deletes the old programs, including those of `hexu`, soon after its start. If the new program ends before it shows a window, `src/known_good.rs` brings the earlier version back.

`src/releases/windows_tests.rs` covers this. CI builds the tests on Linux and runs them on Windows.

## Crash records and bug reports

`src/crash.rs` reads two folders and keeps the record's file name as the Bug ID:

| Folder | Written by | Components |
| --- | --- | --- |
| `<hexu home>/ui/crashes/` | `hexu-ui`, `hexu`, and the reader of older `daemon.log` files | `hexu-ui`, `hexu-cli`, `hexu-paseo` |
| `<hexu home>/crashes/` | `hexu-server` ([record fields](https://github.com/hexuai/hexu-server/blob/main/docs/architecture.md)) | `hexu-server`, `hexu-paseo`, `plugin` |

Records without a `component` field get one from their `kind`. A daemon crash that `hexu-server` recorded is left out of what `daemon.log` says.

With the default repository setting, issues and pull requests go to the repository of the component:

| Component | Also covers | Repository |
| --- | --- | --- |
| `hexu-ui` | | `hexuai/hexu-ui` |
| `hexu-cli` | | `hexuai/hexu-cli` |
| `hexu-server` | `hexu-parquet`, `hexu-agent-freeze` | `hexuai/hexu-server` |
| `hexu-paseo` | Terminal and speech workers | `hexuai/hexu-paseo` |
| `plugin` | Plugin compiler | `hexuai/hexu`, or `maci0/paseo-<id>` for `alias`, `subscriptions`, `cleanup`, `daybreak`, and `yolo` |

Any other repository in the settings receives all reports. Reports that an agent works on keep their repository. `src/redact.rs` removes personal data before a report reaches an agent or GitHub.

## Compile-time assets (`build.rs`)

- Compresses JetBrains Mono NL fonts, model pricing data, Win2k SVG icons, Rice-encoded PCM audio, and the Manager plugin snapshot (`bundled-plugins/manager/`, overridable via `HEXU_PLUGINS_DIR`) into `OUT_DIR`.
- Links `deps/ghostty/hexu-ui.c` against `builds/ghostty-vt` (or `HEXU_UI_GHOSTTY_PREFIX`) when present.
- Embeds Windows icons, `VS_VERSION_INFO`, and manifest via `windows/resource.rs`.
