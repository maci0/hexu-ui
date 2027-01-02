# hexu-ui

A blazingly fast native UI for all your coding agents, built in Rust with `fastframe` and `egui`.

No Electron or WebView. `hexu-ui` targets a sub-1 ms whole-frame UI budget across Linux, Windows, and macOS, compiles to WebAssembly for browser previews, and shares its transport core with mobile (`mobile/`).

Website: [https://hexu.ai](https://hexu.ai)

## Install

### Prebuilt releases

Download [raw binaries](https://github.com/hexuai/hexu-ui/releases) or [AppImage, Flatpak and universal DMG packages](https://github.com/hexuai/hexu/releases), or install via `hexu`:

```sh
curl -fsSL https://hexu.ai/install.sh | sh
```

### Run from source

Build and test from a checkout using `gust` (or plain `cargo`):

```sh
git clone https://github.com/hexuai/hexu-ui.git
cd hexu-ui
gust cargo test --locked -j 64
gust cargo run --release --locked --bin hexu-ui -j 64
```

To enable native embedded terminals, build `libghostty-vt` once before compiling:

```sh
make ghostty
```

## Adaptive Sync

In **Settings → Performance** (Expert), turn on **Adaptive Sync** to request VRR-compatible presentation on Windows with wgpu's DirectX 12 backend. Enable VRR for windowed apps in your display, driver, and system settings as applicable. If Hexu selects a different graphics backend, launch it from PowerShell with:

```powershell
$env:WGPU_BACKEND = 'dx12'
hexu-ui
```

Manager can change the same saved setting with `manager_set_setting` using `{"scope":"hexu-ui","key":"adaptiveSync","value":true}`. The setting defaults to off. Unsupported surfaces follow the VSync setting. On Wayland, the compositor controls display VRR.

## Components

| Path | Role |
| --- | --- |
| `src/` | Native desktop UI, retained panes, themes, terminals, CUA Desktop tab, and client adapters |
| `mobile/` | Shared transport and FFI crate (`hexu-ui-mobile`) |
| `web/` | WebAssembly browser build entrypoint and interactive demo |
| `deps/ghostty/` | `libghostty-vt` C bridge for native terminals |
| `assets/`, `linux/`, `macos/`, `windows/` | Icons, fonts, audio, Linux dependencies, macOS app support, and Windows resource packaging |
| `skills/` | Self-contained bundled UI skills (`hexu-ui`, `hexu-tidy`, `hexu-ui-tabbar`, `hexu-ui-plugin`, bug triage/fix) |
| `bundled-plugins/manager/` | Bundled Manager plugin snapshot for standalone offline builds |
| `vendor/` | Vendored `egui` / `eframe` / `wgpu-core` patches |

## Plugin install links

`hexu://plugin/install/<owner>/<slug>` (alias `hexu://plugins/<owner>/<slug>`) opens Settings > Plugins and asks before installing. The dialog shows the [registry](https://github.com/hexuai/hexu-plugins) entry, its pinned commit, permissions and review status, and **Install** pins the connected host to that commit. `?registry=<https-url>` names another registry.

## Server connection

Hexu 1.0 connects the UI to the standalone `hexu-server` Tokio gateway. See the [client and backend boundary](docs/architecture.md#client-and-backend-boundary) for the connection path and upstream Paseo interoperability.

## Documentation

- [Documentation index](docs/README.md)
- [Architecture](docs/architecture.md)
- [Development guide](docs/development.md)
- [Agent guidelines](AGENTS.md)

## Related repositories

- [hexuai/hexu](https://github.com/hexuai/hexu): umbrella documentation, plugins, and examples
- [hexuai/hexu-cli](https://github.com/hexuai/hexu-cli): CLI manager and installers
- [hexuai/hexu-server](https://github.com/hexuai/hexu-server): Tokio gateway and self-extracting server bundle
- [hexuai/hexu-paseo](https://github.com/hexuai/hexu-paseo): Paseo backend runtime
