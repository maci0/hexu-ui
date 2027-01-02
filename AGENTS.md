# Repository rules (`hexu-ui`)

## Shipped LLM Prompts

Every prompt, skill, system instruction, and tool/schema description shipped to an LLM MUST use the absolute fewest words possible without degrading meaning, accuracy, constraints, or edge-case safety.

## GitHub Issues

- When you find a bug, missing feature, or mismatch in another `hexuai/*` component, open a GitHub issue in that repository (`gh issue create -R hexuai/<repo>`) with repro steps and expected vs actual behavior (check existing open issues first to avoid duplicates).
- Regularly check this repository's open GitHub issues (`gh issue list`) and fix issues in scope.

## Tooling, performance, and safety

- Build and test `--locked` (`gust cargo test --locked -j 64`). After editing `src/protocol.rs` or `src/turbopaseo.rs`, also run `cargo test --locked` in `mobile/`.
- Keep shared policies behind versioned plugin services. Before changing the background update policy pin, run its Anneal proof and deterministic simulation at the pinned hexu-core revision. Follow `docs/testing.md` there and run `cargo test --locked --lib background_updates` here.
- Only `Cargo.lock` pins `fastframe-*`; update deliberately in a dedicated commit.
- UI code reaches a backend only via `UiCommand`/`DaemonEvent`; keep wire messages in `src/client/`.
- Whole-frame UI-thread budget is 1 ms p50/p95. Lists must scale with visible rows, never total length.
- Cross-frame caches MUST key every input read, bound size, and prove hits with a test.
- Prefer `src/ui/widgets.rs`; use `Palette` colors rather than literals (except art, brand marks, charts).
- A new control needs an entry in `src/manager/surfaces.json`: its Manager action, or why it stays with the user. See [Manager coverage](docs/testing.md#manager-coverage).
- Confirm destructive actions via `loss.rs`, `confirm_removal`, or `confirm_dialog`.
- Under `cfg!(test)`, disable or isolate settings/state/cache writes and sound. Never stop/restart port 6767.
- Pin workflow actions by commit SHA; macOS jobs MUST set `continue-on-error: true` and `publish` MUST NOT depend on them.

## Documentation Standards

- Keep root `README.md` concise and scannable (~60-90 lines): clear Hexu-first identity, quickstart/run commands, component/command table, and links into `docs/`.
- Maintain a structured, single-source-of-truth `docs/` hierarchy (`docs/README.md` index, `docs/architecture.md` with ownership tables, `docs/development.md`, focused guides/reference); cross-link instead of duplicating.
- Frame hexu as the primary platform and Paseo (`hexu-paseo`) strictly as one supported backend (keep Paseo only at genuine protocol, interop, or migration boundaries).
- Every doc uses concrete runnable commands, verified internal links, zero em dashes, and zero AI attribution.

## Release Notes & Changelog Standards

- Curate release notes manually; never ship raw auto-generated commit dumps (`--generate-notes` alone).
- Group user-facing changes under `### New Features`, `### Improvements`, `### Bug Fixes`, and `### Migration & Chores`, include distinct **Windows Vista Aero** and **macOS Liquid Glass** sections, plus verified checksums and a `Full Changelog:` link.
- Write each bullet as concrete, user-observable behavior in plain active sentences with explicit upgrade/migration steps wherever behavior changes.
- Zero `paseo` or `turbopaseo` release asset filenames, zero em dashes, zero AI attribution; verify SHA-256 digests against every uploaded release asset.
