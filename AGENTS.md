# Repository rules (`hexu-ui`)

## Shipped LLM Prompts

Every prompt, skill, system instruction, and tool/schema description shipped to an LLM MUST use the absolute fewest words possible without degrading meaning, accuracy, constraints, or edge-case safety.

## GitHub Issues

- When you find a bug, missing feature, or mismatch in another `hexuai/*` component, open a GitHub issue in that repository (`gh issue create -R hexuai/<repo>`) with repro steps and expected vs actual behavior (check existing open issues first to avoid duplicates).
- Regularly check this repository's open GitHub issues (`gh issue list`) and fix issues in scope.

## Tooling, performance, and safety

- Build and test `--locked` (`cargo test --locked`). The Android app compiles `src/protocol.rs`, `src/turbopaseo.rs`, `src/connection.rs` and `src/relay.rs`: after editing them, also run `cargo test --locked` in `../android/rust` if it is checked out. The iOS app uses `src/ios.rs`.
- Only `Cargo.lock` pins `fastframe-*`; update deliberately in a dedicated commit.
- UI code reaches a backend only via `UiCommand`/`DaemonEvent`; keep wire messages in `src/client/`.
- Whole-frame UI-thread budget is 1 ms p50/p95. Lists must scale with visible rows, never total length.
- Cross-frame caches MUST key every input read, bound size, and prove hits with a test.
- Prefer `src/ui/widgets.rs`; use `Palette` colors rather than literals (except art, brand marks, charts).
- A new control needs an entry in `src/manager/surfaces.json`: its Manager action, or why it stays with the user. See [Manager coverage](docs/testing.md#manager-coverage).
- Confirm destructive actions via `loss.rs`, `confirm_removal`, or `confirm_dialog`.
- Under `cfg!(test)`, disable or isolate settings/state/cache writes and sound. Never stop/restart port 6767.
- Pin workflow actions by commit SHA; macOS jobs MUST set `continue-on-error: true` and `publish` MUST NOT depend on them.

## Plugin services and verification

- Expose shared behavior as versioned plugin services. Declare required
  dependencies in the host profile and bind the selected provider once per host
  or session. Fail the dependent component's startup on a missing or
  incompatible requirement. Test those errors and unload protection. Keep
  native resource ownership and effect execution in the host.
- Verify every new or changed deterministic policy with Anneal against the
  production Rust function. Keep the proof, specification and request with the
  plugin. Require strict kernel replay without admitted proofs. Record the
  verified roots, input domain and assumptions. Run deterministic simulations
  of production transitions and failure orderings against an independent model
  and retain replayable schedules or seeds. Exercise real network, OS and
  device effects in host integration tests. Report those results separately
  from the proof and simulation.

## Optimization and code reduction

- Audit hot paths and the boundaries between UI, plugins, transports and
  platform hosts before editing. Rank candidates by measured cost, frequency,
  scaling, risk and maintenance. Preserve existing work, use small reversible
  changes, and compare each candidate with the original working baseline and
  the last accepted revision. Record related lockfiles and host revisions.
- Measure affected functions and the full interaction or workflow with matching
  optimized builds, fixed fixtures and validated output. Cover cold and warm
  starts, common and worst-case inputs, feature variants and concurrency.
  Alternate repeated runs on a quiet target, establish thresholds from baseline
  noise, and keep instrumentation separate from acceptance timing. Report frame
  and input latency, throughput, CPU, memory, allocations and I/O as applicable.
- Remove repeated scans, layout, formatting, copies and redraws before tuning
  instructions. Profile user and worker threads with native tools and use scoped
  Linux eBPF where permitted. Keep caching and scratch storage bounded. Preserve
  event order, scroll and selection behavior, backpressure and cancellation.
  Document new algorithm invariants, complexity and measured crossover sizes.
- Keep steady-state policy calls allocation-free. Reuse the bound service and
  any parsed inputs already available to the caller. Confirm zero allocations
  for that path with a counter and measure p50 and p95 latency through the real
  consumer. Measure allocations and latency from host effects separately.
- For meaningful scaling sweeps, retain all powers of ten from 1 to 100B and
  state units and resource caps. Vary total rows, visible rows, working set and
  event count independently as applicable. Label values `M` for direct
  measurements, `P` for validated projections with uncertainty, or `N/A`
  with the reason. Use direct measurements for acceptance.
- Address idle wakeups and sleep blockers before tuning active work. Use
  event-driven updates and stop unused rendering, timers and media streams
  when the view is static or hidden. Preserve frame pacing, reconnect and
  resume behavior. Measure cold launch, foreground idle, hidden or locked idle,
  interaction, sustained work and sleep or resume as applicable. Record the
  stopped-app idle baseline, thermal and power settings and power domain.
  Keep applicable duty sweep rows at 0, 0.01, 0.1, 1, 10, 100 and 1000 Hz plus
  saturation. Label `M` for hardware readings, `E` for named estimates, or
  `N/A` with the reason. Use wakeups and software estimates for diagnosis.
  Require direct power data for energy claims and compare joules per completed
  task alongside elapsed time. Label host and simulator evidence.
- Use a fixed language-aware counter, formatter and exclusions to count net
  handwritten production lines, including scripts, headers and generators
  with production logic. Exclude blanks, comments, generated and vendored code,
  tests, fixtures, benchmarks and docs. Report excluded categories separately.
  Include moves and additions in the formatted full-tree count. Check native
  and WASM registration, feature gates and platform callbacks before removing
  code. Credit only genuine net reductions with readable control flow and
  equivalent behavior and performance. Exclude line packing and moving logic
  into dependencies, macros, generated files or configuration from the score.
- Exercise equivalent inputs, outputs, visible state, error paths, resource
  cleanup and lifecycle transitions. Keep plugin APIs and wire compatibility.
  Run affected locked suites and consumer checks, including the
  [UI integration checks](docs/testing.md).
- Save reproduction commands, fixtures and machine-readable samples with a
  command to regenerate standalone graphs. Distinguish measured data, models
  and gaps. Record before and after values with units, variability and sample
  counts, available profiles, net lines and percent removed, and rejected
  experiments. Distinguish builds, tests and unverified targets. Retain only
  repeatable improvements that pass the applicable gates.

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
