# Development

## Prerequisites

- Rust 1.98+ (CI pins `1.101.0`)
- `gust` for distributed/cached Rust compilation (optional; plain `cargo` works identically)
- Zig 0.17.1 for building `libghostty-vt` and portable glibc-2.28 Linux releases
- Bun 1.5+ for PGO, WebAssembly, and verification scripts

## Build and test

See [Testing](testing.md) for the stock upstream Paseo compatibility suite.

Run desktop and mobile unit tests:

```sh
gust cargo test --locked -j 64
gust cargo test --manifest-path mobile/Cargo.toml --locked -j 64
```

Run the WebAssembly host tests and build the browser bundle:

```sh
make web-check
make web
```

## Make targets

| Target | Outcome |
| --- | --- |
| `make ghostty` | Fetch pinned Ghostty revision and build static `libghostty-vt` |
| `make release` | Build portable release binary (`HEXU_UI_PGO=1` enables 2-stage LLVM PGO + section ordering) |
| `make check` | Run desktop and mobile locked tests |
| `make dist` | Stage `dist/hexu-ui-<host>` + `.sha256` |
| `make appimage` | Build Linux x64 AppImage in `dist/` |
| `make flatpak` | Build Linux x64 Flatpak bundle in `dist/` |
| `make cross-windows` | Cross-compile `dist/hexu-ui-windows-x64.exe` on Linux via `cargo xwin` |
| `make dmg` | Build universal macOS DMG on macOS (`macos/cross-build.sh` + `macos/package-cross.sh` on Linux) |

## Releases

1. Bump `version` in `Cargo.toml`.
2. Tag `hexu-ui-vX.Y.Z` (or `hexu-ui-vX.Y.Z-N`) and push.
3. `.github/workflows/release.yml` builds Linux x64 PGO + AppImage on `sortie`, Flatpak on `ubuntu-24.04`, Windows x64 via `cargo xwin`, and optional universal macOS DMG, publishing verified `SHA256SUMS`.
