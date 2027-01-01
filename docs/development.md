# Development

## Prerequisites

- Rust 1.98+ (CI pins `1.101.0`)
- `gust` for distributed/cached Rust compilation (optional; plain `cargo` works identically)
- Zig 0.17.1 for building `libghostty-vt` and portable glibc-2.28 Linux releases
- Bun 1.5+ for PGO, WebAssembly, and verification scripts

## Build and test

See [Testing](testing.md) for the backend compatibility suite.

Run the unit tests:

```sh
cargo test --locked
```

The iOS and Android apps are separate repositories, checked out beside this one as `../ios` and `../android`. After a change to `src/ios.rs` or to a file that the Android app compiles (see [Targets](architecture.md#targets)), build them too: the CI of this repository does not.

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
| `make check` | Run the locked tests |
| `make dist` | Stage `dist/hexu-ui-<host>` + `.sha256` |
| `make cross-windows` | Cross-compile `dist/hexu-ui-windows-x64.exe` on Linux via `cargo xwin` |

## Releases

1. Bump `version` in `Cargo.toml`.
2. Tag `hexu-ui-vX.Y.Z` (or `hexu-ui-vX.Y.Z-N`) and push.
3. The release workflow publishes Linux x64, Windows x64 and both macOS binaries with checksums. The [distribution repository](https://github.com/hexuai/hexu/tree/main/packaging) packages those binaries under the matching `hexu-packages-v` tag.

Linux retries check the exact revision first. Other builds can reuse a successful release tag's training profile when the toolchain, build rules, training workload and dependencies match. A point release keeps the Rust symbol identifiers recorded for the UI library and binary. Cargo still builds the current source with the current version. The linker verifies the grouping of startup code. If the profile is damaged, the optimized build fails or `.text.start` loses more than 1% of its reference size, the build trains again.

Run the release workflow on `main` with `refresh_pgo` enabled to train a replacement without publishing a release. Future tags can use that profile once the workflow succeeds. To check the cache and layout guards, run `bun test scripts/hexu-ui-pgo-cache.test.ts scripts/hexu-ui-link.test.ts`.
