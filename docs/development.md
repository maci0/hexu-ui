# Development

## Prerequisites

- Rust 1.98+ (CI pins `1.101.0`)
- `gust` for distributed/cached Rust compilation (optional; plain `cargo` works identically)
- Zig 0.17.1 for building `libghostty-vt` and portable glibc-2.28 Linux releases
- Bun 1.5+ for PGO, WebAssembly, and verification scripts

## Build and test

See [Testing](testing.md) for the backend compatibility suite.

Run the unit tests and documentation checks:

```sh
cargo test --locked
python3 scripts/check-docs.py
```

Follow the canonical [Hexu documentation standard](https://github.com/hexuai/hexu/blob/main/docs/documentation-standard.md) when editing Markdown files.

The iOS and Android apps are separate repositories, checked out beside this one as `../ios` and `../android`. After a change to `src/ios.rs` or to a file that the Android app compiles (see [Targets](architecture.md#targets)), build them too: the CI of this repository does not.

Run the WebAssembly host tests and build the browser bundle:

```sh
make web-check
make web
```

## Fast desktop previews

`make quick` builds the desktop app with the pinned Ghostty library. Run
`builds/hexu-ui-target/debug/hexu-ui` to preview a change. To reuse dependencies
from a plain Cargo build, run `make quick HEXU_UI_TARGET="$PWD/target"`.

This uses incremental development builds, omits debug information for the UI
crate and strips dependency debug information from the executable. On Linux
the preview also drops the symbol table to reduce output size. Use a plain
`cargo build --locked` for debugging with symbols. Debug assertions remain
enabled in previews. Use `make release` for distribution and performance
measurements. The release build still optimizes across crates with ThinLTO.

On Linux with LLD, measure both paths in the same checkout with Bun:

```sh
make link-times LINK_PROFILE=release
make link-times
```

Each run forces a fresh binary link. If dependencies or the UI library rebuild,
the script excludes that run and measures again. `warmBinaryBuildMs` covers
Cargo startup, the small binary crate, optimization and linking. The
`nativeLinkMs` portion comes from LLD's own trace. Editing the UI library
requires extra compilation. Keep the machine load and job count comparable
when testing. These commands use the native host toolchain and skip packaging.

## Make targets

| Target | Outcome |
| --- | --- |
| `make ghostty` | Fetch pinned Ghostty revision and build static `libghostty-vt` |
| `make quick` | Build an incremental desktop preview |
| `make link-times` | Report warm binary and native link timings on Linux with LLD |
| `make release` | Build portable release binary (`HEXU_UI_PGO=1` enables 2-stage LLVM PGO + section ordering) |
| `make check` | Run the locked tests |
| `make dist` | Stage `dist/hexu-ui-<host>` + `.sha256` |
| `make cross-windows` | Cross-compile `dist/hexu-ui-windows-x64.exe` on Linux via `cargo xwin` |

## Releases

1. Bump `version` in `Cargo.toml`.
2. Tag `hexu-ui-vX.Y.Z` (or `hexu-ui-vX.Y.Z-N`) and push.
3. The release workflow publishes Linux x64, Windows x64, and both macOS binaries with checksums. The [umbrella repository](https://github.com/hexuai/hexu/tree/main/packaging) publishes unified desktop packages (Linux static musl GUI installer, Windows GUI installer, AppImage, Flatpak, and universal macOS DMG) under the matching `hexu-packages-v*` tag. Follow the [Hexu release notes standard](https://github.com/hexuai/hexu/blob/main/docs/release-notes-standard.md) for release notes.

Linux retries check the exact revision first. Other builds can reuse a successful release tag's training profile when the toolchain, build rules, training workload and dependencies match. A point release keeps the Rust symbol identifiers recorded for the UI library and binary. Cargo still builds the current source with the current version. The linker verifies the grouping of startup code. If the profile is damaged, the optimized build fails or `.text.start` loses more than 1% of its reference size, the build trains again.

Run the release workflow on `main` with `refresh_pgo` enabled to train a replacement without publishing a release. Future tags can use that profile once the workflow succeeds. To check the cache and layout guards, run `bun test scripts/hexu-ui-pgo-cache.test.ts scripts/hexu-ui-link.test.ts`.
