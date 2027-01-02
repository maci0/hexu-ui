#![deny(clippy::all, warnings)]
//! Wave 5 `hexu-ui` release zero-allocation gate integration test suite.
//!
//! Verifies exact **0 calls / 0 B** Rust heap allocations in `--release` across
//! the hot scalar policy kernels, borrowed/redacted diagnostic formatters,
//! pre-reserved reusable buffers, and bound live plugin service paths of all
//! 19 locked `hexu-*` Core crates in `hexu-ui/Cargo.toml` on both valid/allow
//! and adversarial/secret-canary inputs:
//!
//! Always-on (13 crates):
//! 1. `hexu-plugin-api`
//! 2. `hexu-skills-api`
//! 3. `hexu-skills-catalog-plugin`
//! 4. `hexu-files-api`
//! 5. `hexu-files-presentation-plugin`
//! 6. `hexu-activity-api`
//! 7. `hexu-activity-presentation-plugin`
//! 8. `hexu-provider-api`
//! 9. `hexu-provider-plugin`
//! 10. `hexu-updates-selection-api`
//! 11. `hexu-updates-selection-plugin`
//! 12. `hexu-endpoint-api`
//! 13. `hexu-endpoint-plugin`
//!
//! Non-wasm32 (6 crates):
//! 14. `hexu-update-api`
//! 15. `hexu-update-policy-plugin`
//! 16. `hexu-home-api`
//! 17. `hexu-paseo-home-plugin`
//! 18. `hexu-updates-replacement-api`
//! 19. `hexu-updates-replacement-plugin`

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    fmt::{self, Write as _},
    hint::black_box,
    io,
    num::NonZeroU32,
};

use hexu_activity_api::{
    ACTIVITY_PRESENTATION, ActivityPresentationService, REDACTED_LABEL as ACTIVITY_REDACTED,
    ToolPhase, WaitTimingInput, policy as activity_api_policy,
    profiler::{
        self as activity_profiler, ActivityProfiler, SpanKind, TimelineTimestampInput,
        inspect_span_label, sanitize_span_label, write_sanitized_span_label,
    },
    profiler_policy as activity_profiler_policy, sanitize_tool_status, write_sanitized_tool_status,
    write_wait_diagnostic,
};
use hexu_activity_presentation_plugin::{
    ActivityPresentationPlugin,
    histogram::{LatencyHistogram, SpanRing, summarize_timeline_latencies},
    histogram_policy as activity_histogram_policy,
};
use hexu_endpoint_api::{
    ConnectionSignal, ConnectionStatus, DEFAULT_BARE_PORT, DEFAULT_WS_PORT, DEFAULT_WSS_PORT,
    DirectAuth, DirectEndpoint, DirectEndpointError, ENDPOINT, Endpoint, EndpointDisposition,
    EndpointResolver, MobileDisposition, ParseError, REDACTED as ENDPOINT_REDACTED, Relay,
    diagnostic_policy as endpoint_diag_policy, policy as endpoint_api_policy,
};
use hexu_endpoint_plugin::{
    EndpointPlugin, direct_policy as endpoint_direct_policy, normalize_direct_ws,
    ssrf_policy as endpoint_ssrf_policy,
};
use hexu_files_api::{
    EntryClass, FILES_PRESENTATION, FilesPresentationService, MAX_ENTRY_LABEL_BYTES,
    MAX_RELATIVE_PATH_BYTES, PathHazards, REDACTED_LABEL as FILES_REDACTED, RedactedLabel,
    RedactedPath, inspect_entry_label, inspect_entry_label_hazards, inspect_relative_path,
    inspect_relative_path_hazards, path_policy as files_path_policy, policy as files_api_policy,
    sanitize_entry_label, sanitize_relative_path, write_sanitized_label, write_sanitized_path,
};
use hexu_files_presentation_plugin::{
    FilesPresentationPlugin, contains_path_separator, is_hidden_dotfile,
    label_policy as files_label_policy, policy as files_plugin_policy,
};
use hexu_plugin_api::{
    REDACTED as PLUGIN_REDACTED,
    host::{Catalog, Context, Exports, Plugin},
    is_valid_name, lease_policy as plugin_lease_policy, policy as plugin_policy,
    registry::{Deployment, Instance, Need, Registry},
};
use hexu_provider_api::{
    Execution, FailureClass, FallbackAction, Revision, Scope, UpdatePolicy as ProviderUpdatePolicy,
    account::{
        ACCOUNT, Account, AccountSnapshot, AccountStatus, ContextMeter, ContextUsage, CostEstimate,
        Direction, Freshness, Meter, MeterScope, Period, QuotaTone, Reading, Window,
    },
    circuit_policy as provider_circuit_policy,
    fallback::parse_retry_after_seconds_ms,
    fallback_policy as provider_fallback_policy,
};
use hexu_provider_plugin::{
    AccountPlugin, ContextPlugin, FallbackPlugin, MAX_SCOPE_ID_LEN,
    REDACTED_PLACEHOLDER as PROVIDER_REDACTED, chain_health_snapshot, contains_secret,
    format_chain_health_summary, has_control_chars, is_valid_scope, is_valid_scope_identifier,
    redact_str, redaction_policy as provider_redaction_policy, route_wire_failure_with_policy,
};
use hexu_skills_api::{
    Frontmatter, FrontmatterView, MAX_UTILIZATION_BPS, REDACTED as SKILLS_REDACTED,
    RedactedContextSummary, SKILLS_CATALOG, SkillContextBudget, SkillContextStats,
    SkillDocumentView, SkillsCatalogService, budget_policy as skills_budget_policy,
    canonical_skill_name, is_release_skill, policy as skills_api_policy,
};
use hexu_skills_catalog_plugin::{
    MAX_DESCRIPTION_BYTES, MAX_FRONTMATTER_BYTES, MAX_FRONTMATTER_LINES, MAX_NAME_BYTES,
    MAX_VERSION_BYTES, SkillContextEntry, SkillsCatalogPlugin,
    frontmatter_policy as skills_frontmatter_policy, parse_frontmatter_with_stats_into,
    policy as skills_plugin_policy, rank_skill_context_entries,
    skill_context_stats_from_frontmatter, sum_skill_context_stats,
};
use hexu_updates_selection_api::{
    AssetLookupOutcome, PackageFeed, ReleaseCandidate, ReleaseChannel, ReleaseComponent,
    UPDATES_SELECTION, UpdatesSelectionService, compare_release_rank,
    diagnostic_policy as updates_sel_diag_policy, inspect_candidate_for_component,
    inspect_tag_for_component, is_safe_tag, policy as updates_sel_api_policy,
    resolve_next_asset_action, select_component_release_with_summary,
};
use hexu_updates_selection_plugin::{
    UpdatesSelectionPlugin, component_policy as updates_sel_component_policy,
    policy as updates_sel_plugin_policy,
};
use url::Url;

#[cfg(not(target_arch = "wasm32"))]
use std::borrow::Cow;

#[cfg(not(target_arch = "wasm32"))]
use hexu_home_api::{
    ConflictProbe, HEXU_HOME, HexuHomeEnv, HexuHomeSource, HomeEnvDiagnostic, HomeEnvError,
    HomeEnvErrorKind, HomeEnvSource, HomeEnvVar, HomePlatform, HomeProbe, HomeResolutionDiagnostic,
    PASEO_HOME, PaseoHomeService, REDACTED_HOME_VALUE, contains_control_char, contains_nul_byte,
    env_policy as home_env_policy, policy as home_api_policy, resolve_home_env, sanitize_env_value,
    sanitize_optional_env_value,
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_paseo_home_plugin::{
    PaseoHomePlugin,
    paths::{is_windows_drive_root, non_blank, same_windows_path, strip_verbatim_prefix},
    paths_policy as paseo_home_paths_policy, policy as paseo_home_plugin_policy,
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_update_api::{
    REDACTED as UPDATE_REDACTED, RedactedUpdateSource, ReleaseChannel as UpdateReleaseChannel,
    ScheduleDisposition, UpdateDecision, UpdateEligibilitySummary, UpdateScheduleSummary,
    default_background_updates_enabled, policy as update_api_policy,
    schedule_policy as update_api_schedule_policy,
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_update_policy_plugin::{
    ClockWindow, DeviceConditions, UpdateEligibility, UpdateEligibilityRequest, UpdatePolicy,
    UpdateVersion, compute_backoff_secs, evaluate_eligibility, evaluate_environment,
    evaluate_schedule, parse_channel, schedule_policy as update_plugin_schedule_policy,
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_updates_replacement_api::{
    BackupCandidate, BackupSlot, DEFAULT_NUMBERED_SLOT_COUNT, RETRY_DEADLINE_MS, ReplacementEvent,
    ReplacementState, SlotProbe, UPDATES_REPLACEMENT, UpdatesReplacementService,
    WIN_ERROR_ACCESS_DENIED, WIN_ERROR_LOCK_VIOLATION, WIN_ERROR_SHARING_VIOLATION,
    handover::{
        self as replacement_handover, DurableCommitOutcome, DurableCommitReceipt,
        DurableOwnerRecord, DurableOwnerResolution, FencedHandoverState, HandoverEvent,
        HandoverPhase,
    },
    policy as replacement_api_policy,
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_updates_replacement_plugin::{
    ReplacementDiagnostic, ReplacementPlatform, RollbackDisposition, UpdatesReplacementPlugin,
    policy as replacement_plugin_policy,
    staging::{
        classify_posix_errno, classify_rollback_disposition, is_valid_numbered_backup_slot,
        parse_backup_slot_name, plan_posix_rename_fallback, safe_rollback_state,
        validate_staging_pair,
    },
    staging_policy as replacement_staging_policy,
};

// ---------------------------------------------------------------------------
// Counting GlobalAlloc harness + StackFmtBuf + positive control
// ---------------------------------------------------------------------------

struct StackFmtBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackFmtBuf<N> {
    const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).unwrap()
    }
}

impl<const N: usize> fmt::Write for StackFmtBuf<N> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let end = self.len.checked_add(bytes.len()).ok_or(fmt::Error)?;
        if end > N {
            return Err(fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(bytes);
        self.len = end;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Allocations {
    calls: usize,
    bytes: usize,
}

thread_local! {
    static COUNTS: Cell<Option<Allocations>> = const { Cell::new(None) };
}

fn record(bytes: usize) {
    let _ = COUNTS.try_with(|counts| {
        if let Some(mut sample) = counts.get() {
            sample.calls += 1;
            sample.bytes += bytes;
            counts.set(Some(sample));
        }
    });
}

fn measure(operation: impl FnOnce()) -> Allocations {
    struct StopCounting;
    impl Drop for StopCounting {
        fn drop(&mut self) {
            COUNTS.set(None);
        }
    }

    assert!(COUNTS.get().is_none());
    COUNTS.set(Some(Allocations::default()));
    let _stop = StopCounting;
    operation();
    COUNTS.get().unwrap()
}

struct Counting;

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

const REPLAYS: usize = 512;
const HOT_REPLAYS: usize = 2_048;

const SECRET_CANARIES: [&str; 7] = [
    "sk-FIXTURE94F8E",
    "ghp_FIXTURE2D4",
    "CANARY_BEARER_UI_5580_TOK",
    "CANARY_RELAY_PW_5580",
    "CANARY_VAULT_PATH_5580",
    "CANARY_ENV_HOME_5580",
    "CANARY_SERVER_ID_5580",
];

fn assert_allocator_counts_requests() {
    let activity = measure(|| drop(black_box(Box::new(black_box(42_u64)))));
    assert_eq!(activity, Allocations { calls: 1, bytes: 8 });
}

fn assert_allocation_free(path: &str, replays: usize, mut replay: impl FnMut()) {
    replay();
    let sample = measure(|| {
        for _ in 0..replays {
            replay();
        }
    });
    assert_eq!(sample, Allocations::default(), "{path}");
    println!(
        "{replays} {path} replays: {} Rust allocation calls, {} requested bytes",
        sample.calls, sample.bytes,
    );
}

fn assert_no_canary(rendered: &str, context: &str) {
    for &canary in &SECRET_CANARIES {
        assert!(
            !rendered.contains(canary),
            "secret canary `{canary}` leaked in {context}: {rendered:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Live Core Registry fixture mirroring `hexu-ui` core services
// ---------------------------------------------------------------------------

struct GateUiHost;

impl Plugin for GateUiHost {
    fn id(&self) -> &'static str {
        "ui-host"
    }

    fn mount(&self, context: Context<'_>) -> io::Result<Exports> {
        context.require(SKILLS_CATALOG)?;
        context.require(FILES_PRESENTATION)?;
        context.require(ACTIVITY_PRESENTATION)?;
        context.require(ACCOUNT)?;
        context.require(UPDATES_SELECTION)?;
        #[cfg(not(target_arch = "wasm32"))]
        context.require(UPDATES_REPLACEMENT)?;
        context.require(ENDPOINT)?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            context.require(PASEO_HOME)?;
            context.require(HEXU_HOME)?;
        }
        Ok(Exports::default())
    }
}

#[cfg(not(target_arch = "wasm32"))]
const GATE_CORE_PROFILE: &str = r#"{
  "pins": ["ui"],
  "instances": [
    { "id": "skills", "plugin": "skills-catalog", "provides": { "skills.catalog": 1 } },
    { "id": "files", "plugin": "files-presentation", "provides": { "files.presentation": 1 } },
    { "id": "activity", "plugin": "activity-presentation", "provides": { "activity.presentation": 1 } },
    { "id": "account", "plugin": "provider-account", "provides": { "provider.account": 1 } },
    { "id": "selection", "plugin": "updates-selection", "provides": { "updates.selection": 1 } },
    { "id": "replacement", "plugin": "updates-replacement", "provides": { "updates.replacement": 1 } },
    { "id": "endpoint", "plugin": "endpoint", "provides": { "connectivity.endpoint": 1 } },
    { "id": "paseo-home", "plugin": "paseo-home", "provides": { "host.paseo-home": 1, "host.hexu-home": 1 } },
    {
      "id": "ui",
      "plugin": "ui-host",
      "needs": {
        "skills.catalog": { "version": 1 },
        "files.presentation": { "version": 1 },
        "activity.presentation": { "version": 1 },
        "provider.account": { "version": 1 },
        "updates.selection": { "version": 1 },
        "updates.replacement": { "version": 1 },
        "connectivity.endpoint": { "version": 1 },
        "host.paseo-home": { "version": 1 },
        "host.hexu-home": { "version": 1 }
      }
    }
  ]
}"#;

#[cfg(target_arch = "wasm32")]
const GATE_CORE_PROFILE: &str = r#"{
  "pins": ["ui"],
  "instances": [
    { "id": "skills", "plugin": "skills-catalog", "provides": { "skills.catalog": 1 } },
    { "id": "files", "plugin": "files-presentation", "provides": { "files.presentation": 1 } },
    { "id": "activity", "plugin": "activity-presentation", "provides": { "activity.presentation": 1 } },
    { "id": "account", "plugin": "provider-account", "provides": { "provider.account": 1 } },
    { "id": "selection", "plugin": "updates-selection", "provides": { "updates.selection": 1 } },
    { "id": "endpoint", "plugin": "endpoint", "provides": { "connectivity.endpoint": 1 } },
    {
      "id": "ui",
      "plugin": "ui-host",
      "needs": {
        "skills.catalog": { "version": 1 },
        "files.presentation": { "version": 1 },
        "activity.presentation": { "version": 1 },
        "provider.account": { "version": 1 },
        "updates.selection": { "version": 1 },
        "connectivity.endpoint": { "version": 1 }
      }
    }
  ]
}"#;

fn start_core_registry() -> Registry<Exports> {
    let profile: Deployment =
        serde_json::from_str(GATE_CORE_PROFILE).expect("valid embedded profile");
    let mut catalog = Catalog::default();
    catalog.register(SkillsCatalogPlugin).unwrap();
    catalog.register(FilesPresentationPlugin).unwrap();
    catalog.register(ActivityPresentationPlugin).unwrap();
    catalog.register(AccountPlugin).unwrap();
    catalog.register(UpdatesSelectionPlugin).unwrap();
    #[cfg(not(target_arch = "wasm32"))]
    catalog.register(UpdatesReplacementPlugin).unwrap();
    catalog.register(EndpointPlugin).unwrap();
    #[cfg(not(target_arch = "wasm32"))]
    catalog.register(PaseoHomePlugin).unwrap();
    catalog.register(GateUiHost).unwrap();
    catalog
        .start(profile)
        .expect("core plugin registry must start cleanly")
}

// ---------------------------------------------------------------------------
// Crate 1/19: hexu-plugin-api
// ---------------------------------------------------------------------------

#[test]
fn wave5_gate_01_plugin_api_allocates_zero_bytes() {
    assert_allocator_counts_requests();

    let mut registry = start_core_registry();
    let mut lease = registry
        .acquire("endpoint", SECRET_CANARIES[0])
        .expect("lease acquisition on active endpoint provider");
    registry.release(&mut lease).expect("first release");
    let stale_lease_err = registry
        .release(&mut lease)
        .expect_err("second release must fail as stale");

    // Pre-build secret-canary tainted PlanError and HostError fixtures outside measurement.
    let invalid_name_err = Deployment {
        instances: vec![Instance {
            id: format!("bad\0{}", SECRET_CANARIES[0]),
            plugin: SECRET_CANARIES[1].to_owned(),
            provides: BTreeMap::new(),
            needs: BTreeMap::new(),
        }],
        pins: BTreeSet::new(),
    }
    .resolve()
    .unwrap_err();

    let missing_provider_err = Deployment {
        instances: vec![Instance {
            id: format!("c-{}", SECRET_CANARIES[2]),
            plugin: "p".to_owned(),
            provides: BTreeMap::new(),
            needs: BTreeMap::from([(
                format!("svc.{}", SECRET_CANARIES[5]),
                Need {
                    version: NonZeroU32::new(1).unwrap(),
                    provider: Some(format!("prov-{}", SECRET_CANARIES[3])),
                    optional: false,
                },
            )]),
        }],
        pins: BTreeSet::new(),
    }
    .resolve()
    .unwrap_err();

    let unknown_pin_err = Deployment {
        instances: vec![Instance {
            id: "alpha".to_owned(),
            plugin: "alpha-p".to_owned(),
            provides: BTreeMap::new(),
            needs: BTreeMap::new(),
        }],
        pins: BTreeSet::from([format!("pin-{}", SECRET_CANARIES[4])]),
    }
    .resolve()
    .unwrap_err();

    let mut bad_catalog = Catalog::default();
    bad_catalog.register(EndpointPlugin).unwrap();
    let host_err = bad_catalog
        .start(Deployment {
            instances: vec![Instance {
                id: "alpha".to_owned(),
                plugin: format!("missing-{}", SECRET_CANARIES[0]),
                provides: BTreeMap::new(),
                needs: BTreeMap::new(),
            }],
            pins: BTreeSet::new(),
        })
        .unwrap_err();

    let bad_name_canary = format!("bad\n{}", SECRET_CANARIES[0]);
    let mut stack_buf = StackFmtBuf::<2048>::new();
    let mut reused_str = String::with_capacity(2048);
    let reused_cap = reused_str.capacity();

    assert_allocation_free(
        "hexu-plugin-api scalar policies, bound registry lookups, and redacted diagnostics",
        REPLAYS,
        || {
            let mut valid_bytes = 0usize;
            for b in 0u8..=u8::MAX {
                if black_box(plugin_lease_policy::is_valid_name_byte(black_box(b))) {
                    valid_bytes += 1;
                }
            }
            assert_eq!(black_box(valid_bytes), 222);
            assert!(!black_box(plugin_lease_policy::is_valid_contract_version(
                black_box(0)
            )));
            assert!(black_box(plugin_lease_policy::is_valid_contract_version(
                black_box(1)
            )));

            for mask in 0u8..32 {
                let active = (mask & 1) != 0;
                let draining = (mask & 2) != 0;
                let pinned = (mask & 4) != 0;
                let has_deps = (mask & 8) != 0;
                let has_leases = (mask & 16) != 0;

                let avail = plugin_policy::slot_available(black_box(active), black_box(draining));
                assert_eq!(avail, active && !draining);
                let _ = black_box(plugin_policy::can_begin_drain(
                    black_box(active),
                    black_box(pinned),
                    black_box(has_deps),
                ));
                let can_u = plugin_policy::can_unload(
                    black_box(active),
                    black_box(pinned),
                    black_box(has_deps),
                    black_box(has_leases),
                );
                let bmask = plugin_policy::unload_blocker_mask(
                    black_box(active),
                    black_box(pinned),
                    black_box(has_deps),
                    black_box(has_leases),
                );
                assert_eq!(can_u, bmask == 0);
                assert_eq!(
                    plugin_lease_policy::can_unload_slot(
                        black_box(pinned),
                        usize::from(has_deps),
                        usize::from(has_leases),
                    ),
                    !pinned && !has_deps && !has_leases
                );
            }

            assert!(black_box(plugin_policy::version_matches(
                black_box(1),
                black_box(1)
            )));
            assert!(!black_box(plugin_policy::version_matches(
                black_box(1),
                black_box(2)
            )));
            assert_eq!(
                plugin_policy::select_provider_disposition(
                    black_box(true),
                    black_box(true),
                    black_box(1),
                    black_box(false),
                ),
                plugin_policy::SELECT_BIND
            );
            assert!(
                plugin_policy::wasm_discovery_disposition(
                    black_box(true),
                    black_box(true),
                    black_box(1),
                    black_box(true),
                    black_box(false),
                    black_box(false),
                    black_box(false),
                ) <= plugin_policy::WASM_ACCEPT
            );
            assert_eq!(
                plugin_lease_policy::lease_release_disposition(
                    black_box(true),
                    black_box(true),
                    black_box(true),
                    black_box(true),
                ),
                plugin_lease_policy::LEASE_RELEASE_OK
            );

            // Valid and adversarial borrowed name checks + bound registry queries.
            assert!(black_box(is_valid_name(black_box("connectivity.endpoint"))));
            assert!(!black_box(is_valid_name(black_box(
                bad_name_canary.as_str()
            ))));
            assert!(black_box(registry.lookup("ui", ENDPOINT)).is_some());
            assert!(!black_box(registry.can_unload("endpoint")));
            let ep_blockers = black_box(registry.blocker_summary("endpoint"));
            assert!(ep_blockers.has_dependents());
            assert!(!ep_blockers.can_unload());
            assert!(!black_box(registry.is_lease_live(&lease)));

            let reg_diag = black_box(registry.diagnostic());
            let ok_lookup = black_box(registry.diagnose_lookup("ui", ENDPOINT));
            assert!(ok_lookup.is_matched());
            let bad_lookup =
                black_box(registry.diagnose_service(SECRET_CANARIES[0], "connectivity.endpoint"));
            let inv_diag = black_box(invalid_name_err.diagnostic());
            let mis_diag = black_box(missing_provider_err.diagnostic());
            let pin_diag = black_box(unknown_pin_err.diagnostic());
            let host_diag = black_box(host_err.diagnostic());

            stack_buf.clear();
            write!(
                &mut stack_buf,
                "{reg_diag}|{ok_lookup}|{bad_lookup}|{stale_lease_err}|{invalid_name_err}|{inv_diag:?}|{missing_provider_err}|{mis_diag:?}|{unknown_pin_err}|{pin_diag:?}|{host_err}|{host_diag:?}"
            )
            .unwrap();
            let rendered = stack_buf.as_str();
            assert!(rendered.contains(PLUGIN_REDACTED));
            assert_no_canary(rendered, "hexu-plugin-api StackFmtBuf");

            reused_str.clear();
            write!(
                &mut reused_str,
                "{reg_diag}|{ok_lookup}|{bad_lookup}|{stale_lease_err}|{invalid_name_err}|{inv_diag:?}|{missing_provider_err}|{mis_diag:?}|{unknown_pin_err}|{pin_diag:?}|{host_err}|{host_diag:?}"
            )
            .unwrap();
            assert_eq!(reused_str.as_str(), rendered);
            assert_eq!(reused_str.capacity(), reused_cap);
        },
    );
}

// ---------------------------------------------------------------------------
// Crates 2 & 3 / 19: hexu-skills-api + hexu-skills-catalog-plugin
// ---------------------------------------------------------------------------

#[test]
fn wave5_gate_02_skills_api_and_catalog_plugin_allocate_zero_bytes() {
    assert_allocator_counts_requests();

    let registry = start_core_registry();
    let service: &dyn SkillsCatalogService = registry
        .lookup("ui", SKILLS_CATALOG)
        .expect("skills.catalog v1 bound");

    let valid_doc = "\u{feff}---\nname: \"paseo-tidy\"\ndescription: >-\n  Keep workspace tidy.\nmetadata:\n  version: \"1.0.0\"\n---\n# Instructions\n";
    let nul_canary_doc = format!(
        "---\nname: safe-skill\0{}\ndescription: {}\nversion: {}\n---\n",
        SECRET_CANARIES[0], SECRET_CANARIES[1], SECRET_CANARIES[2]
    );
    let body_canary_doc = format!(
        "---\nname: hexu-release\ndescription: Clean description.\nversion: 2.0.0\n---\nBearer {}\n",
        SECRET_CANARIES[2]
    );
    let mut oversized_doc = String::with_capacity(MAX_FRONTMATTER_BYTES + 256);
    oversized_doc.push_str("---\nname: hexu-big\ndescription: ");
    while oversized_doc.len() < MAX_FRONTMATTER_BYTES + 64 {
        oversized_doc.push_str("abcd");
    }
    let _ = writeln!(&mut oversized_doc, "\nversion: {}\n---", SECRET_CANARIES[0]);

    let docs = [
        ("/skills/paseo-tidy/SKILL.md", valid_doc),
        ("/skills/nul/SKILL.md", nul_canary_doc.as_str()),
        ("/skills/body/SKILL.md", body_canary_doc.as_str()),
        ("/skills/oversized/SKILL.md", oversized_doc.as_str()),
    ];

    let mut frontmatters = [
        Frontmatter::with_capacity(MAX_NAME_BYTES, MAX_DESCRIPTION_BYTES, MAX_VERSION_BYTES),
        Frontmatter::with_capacity(MAX_NAME_BYTES, MAX_DESCRIPTION_BYTES, MAX_VERSION_BYTES),
        Frontmatter::with_capacity(MAX_NAME_BYTES, MAX_DESCRIPTION_BYTES, MAX_VERSION_BYTES),
        Frontmatter::with_capacity(MAX_NAME_BYTES, MAX_DESCRIPTION_BYTES, MAX_VERSION_BYTES),
    ];

    let mut stack_buf = StackFmtBuf::<2048>::new();
    let mut reused_str = String::with_capacity(2048);
    let reused_cap = reused_str.capacity();

    assert_allocation_free(
        "hexu-skills-api + hexu-skills-catalog-plugin kernels, pre-reserved parsing, and redacted views",
        REPLAYS,
        || {
            // Scalar policy kernels across API and plugin.
            let mut nul_count = 0usize;
            for b in 0u8..=u8::MAX {
                if black_box(skills_frontmatter_policy::is_nul_byte(black_box(b))) {
                    nul_count += 1;
                }
            }
            assert_eq!(black_box(nul_count), 1);

            for mask in 0u16..1_024 {
                let packed = black_box(skills_plugin_policy::frontmatter_transition(
                    black_box((mask & 1) != 0),
                    black_box((mask & 2) != 0),
                    black_box((mask & 4) != 0),
                    black_box((mask & 8) != 0),
                    black_box((mask & 16) != 0),
                    black_box((mask & 32) != 0),
                    black_box((mask & 64) != 0),
                    black_box((mask & 128) != 0),
                    black_box((mask & 256) != 0),
                    black_box((mask & 512) != 0),
                ));
                assert!((packed >> 4) <= skills_plugin_policy::ACTION_SET_NESTED_VERSION);
            }

            assert!(
                skills_frontmatter_policy::clamp_scan_bytes(
                    black_box(usize::MAX),
                    black_box(MAX_FRONTMATTER_BYTES),
                ) <= MAX_FRONTMATTER_BYTES
            );
            assert!(!skills_frontmatter_policy::can_scan_next_line(
                black_box(MAX_FRONTMATTER_LINES),
                black_box(MAX_FRONTMATTER_LINES),
                black_box(false),
            ));
            assert_eq!(
                skills_frontmatter_policy::bounded_append_len(
                    black_box(MAX_NAME_BYTES),
                    black_box(16),
                    black_box(MAX_NAME_BYTES),
                ),
                0
            );
            for &v in &[0u64, 1, 1024, u64::MAX] {
                let _ = black_box(skills_api_policy::estimate_tokens_from_bytes(black_box(v)));
                assert_eq!(
                    skills_api_policy::saturating_add_u64(black_box(v), black_box(1)),
                    skills_budget_policy::saturating_add_bytes(black_box(v), black_box(1))
                );
                assert!(
                    skills_budget_policy::utilization_bps(black_box(v), black_box(1024))
                        <= MAX_UTILIZATION_BPS
                );
                assert_eq!(
                    skills_budget_policy::is_counter_saturated(black_box(v)),
                    v == u64::MAX
                );
            }
            assert!(skills_budget_policy::budget_fits(
                black_box(100),
                black_box(200),
                black_box(1),
                black_box(4),
            ));
            assert_eq!(
                skills_api_policy::cmp_context_desc_order(
                    black_box(10),
                    black_box(40),
                    black_box(5),
                    black_box(20),
                ),
                -1
            );
            assert!(skills_api_policy::stats_is_empty(0, 0, 0, 0));

            // Pre-reserved frontmatter parsing, ranking, and canary checks.
            let mut stats = [SkillContextStats::default(); 4];
            for ((&(path, md), fm), dst) in docs
                .iter()
                .zip(frontmatters.iter_mut())
                .zip(stats.iter_mut())
            {
                let computed =
                    parse_frontmatter_with_stats_into(service, black_box(path), black_box(md), fm);
                assert_eq!(
                    computed,
                    skill_context_stats_from_frontmatter(fm, black_box(path), black_box(md))
                );
                assert_no_canary(&fm.name, "Frontmatter.name");
                assert_no_canary(&fm.description, "Frontmatter.description");
                assert_no_canary(&fm.version, "Frontmatter.version");
                *dst = black_box(computed);
            }
            assert_eq!(canonical_skill_name(&frontmatters[0].name), "hexu-tidy");
            assert!(is_release_skill(frontmatters[0].canonical_name()));
            assert_eq!(frontmatters[1].name, "safe-skill");

            let mut entries = [
                SkillContextEntry::from_frontmatter(&frontmatters[0], docs[0].0, docs[0].1),
                SkillContextEntry::from_frontmatter(&frontmatters[1], docs[1].0, docs[1].1),
                SkillContextEntry::from_frontmatter(&frontmatters[2], docs[2].0, docs[2].1),
                SkillContextEntry::from_frontmatter(&frontmatters[3], docs[3].0, docs[3].1),
            ];
            rank_skill_context_entries(black_box(&mut entries));
            let summed = black_box(sum_skill_context_stats(stats));
            assert!(summed.total_bytes() > 0);

            // Redacted borrowed views formatted into StackFmtBuf + pre-reserved String.
            let secret_view = FrontmatterView {
                name: SECRET_CANARIES[0],
                description: SECRET_CANARIES[1],
                version: SECRET_CANARIES[2],
            };
            let fm_sum = black_box(secret_view.redacted_summary());
            let doc_view = SkillDocumentView {
                name: SECRET_CANARIES[0],
                description: SECRET_CANARIES[1],
                path: "/skills/CANARY_VAULT_PATH_5580/SKILL.md",
                raw_markdown: "Authorization: sk-FIXTURE94F8E",
            };
            let ctx_sum = black_box(doc_view.redacted_summary());
            assert_eq!(
                ctx_sum,
                RedactedContextSummary::from_slices(
                    doc_view.name,
                    doc_view.description,
                    doc_view.path,
                    doc_view.raw_markdown,
                )
            );
            let budget = SkillContextBudget::tokens_only(512, 4_096);
            let budgeted = black_box(ctx_sum.with_budget(budget));

            stack_buf.clear();
            write!(
                &mut stack_buf,
                "{secret_view}|{fm_sum:?}|{doc_view}|{ctx_sum}|{budgeted}|{budgeted:?}"
            )
            .unwrap();
            let rendered = stack_buf.as_str();
            assert!(rendered.contains(SKILLS_REDACTED));
            assert_no_canary(rendered, "hexu-skills StackFmtBuf");

            reused_str.clear();
            write!(
                &mut reused_str,
                "{secret_view}|{fm_sum:?}|{doc_view}|{ctx_sum}|{budgeted}|{budgeted:?}"
            )
            .unwrap();
            assert_eq!(reused_str.as_str(), rendered);
            assert_eq!(reused_str.capacity(), reused_cap);
        },
    );
}

// ---------------------------------------------------------------------------
// Crates 4 & 5 / 19: hexu-files-api + hexu-files-presentation-plugin
// ---------------------------------------------------------------------------

#[test]
fn wave5_gate_03_files_api_and_presentation_plugin_allocate_zero_bytes() {
    assert_allocator_counts_requests();

    let registry = start_core_registry();
    let service: &dyn FilesPresentationService = registry
        .lookup("ui", FILES_PRESENTATION)
        .expect("files.presentation v1 bound");

    let bad_labels = [
        format!("\0{}", SECRET_CANARIES[0]),
        format!("{}\u{202E}txt", SECRET_CANARIES[1]),
        format!("../{}", SECRET_CANARIES[4]),
        format!("\\\\?\\{}", SECRET_CANARIES[5]),
        format!("CON.{}", SECRET_CANARIES[2]),
        format!(
            "{}{}",
            "x".repeat(MAX_ENTRY_LABEL_BYTES + 1),
            SECRET_CANARIES[3]
        ),
    ];
    let bad_paths = [
        format!("a/../{}", SECRET_CANARIES[4]),
        format!("/abs/{}", SECRET_CANARIES[0]),
        format!("\\\\server\\share\\{}", SECRET_CANARIES[1]),
        format!("dir/{}\x07/file", SECRET_CANARIES[2]),
        format!("dir/\u{2066}{}/file", SECRET_CANARIES[5]),
        format!("dir/NUL/{}", SECRET_CANARIES[3]),
        format!("a/{}", "y".repeat(MAX_RELATIVE_PATH_BYTES + 8)),
    ];

    let mut stack_buf = StackFmtBuf::<1024>::new();
    let mut reused_str = String::with_capacity(1024);
    let reused_cap = reused_str.capacity();

    assert_allocation_free(
        "hexu-files-api + hexu-files-presentation-plugin kernels, sorting, and redacted formatters",
        REPLAYS,
        || {
            // Scalar policy kernels & API/plugin parity.
            let mut seps = 0usize;
            for b in 0u8..=u8::MAX {
                if black_box(files_label_policy::is_path_separator_byte(black_box(b))) {
                    seps += 1;
                }
            }
            assert_eq!(black_box(seps), 2);
            for a_dir in [false, true] {
                for b_dir in [false, true] {
                    let api_cmp =
                        files_api_policy::compare_entry_class(black_box(a_dir), black_box(b_dir));
                    let plug_cmp = files_plugin_policy::compare_entry_class(
                        black_box(a_dir),
                        black_box(b_dir),
                    );
                    assert_eq!(api_cmp, plug_cmp);
                    let ra = files_api_policy::entry_class_rank(black_box(a_dir));
                    let rb = files_api_policy::entry_class_rank(black_box(b_dir));
                    assert_eq!(files_api_policy::entry_class_is_dir(ra), a_dir);
                    assert_eq!(files_api_policy::entry_class_is_file(ra), !a_dir);
                    assert_eq!(files_api_policy::compare_entry_class_rank(ra, rb), api_cmp);
                    let _ = black_box(files_label_policy::compare_entry_rank(
                        black_box(a_dir),
                        black_box(b_dir),
                        black_box(0),
                        black_box(0),
                    ));
                }
            }
            assert_eq!(
                files_plugin_policy::compare_folded_byte(black_box(b'A'), black_box(b'a')),
                0
            );
            assert!(files_label_policy::is_hidden_dotfile_flags(
                black_box(true),
                black_box(false),
                black_box(false),
            ));
            assert!(files_path_policy::is_bidi_control_scalar(black_box(0x202E)));
            assert!(files_path_policy::is_nul_or_control_scalar(black_box(0)));
            assert!(files_path_policy::is_within_length_cap(
                black_box(MAX_ENTRY_LABEL_BYTES),
                black_box(MAX_ENTRY_LABEL_BYTES),
            ));
            for mask in 0u8..64 {
                let code = files_path_policy::primary_hazard_code(
                    black_box((mask & 1) != 0),
                    black_box((mask & 2) != 0),
                    black_box((mask & 4) != 0),
                    black_box((mask & 8) != 0),
                    black_box((mask & 16) != 0),
                    black_box((mask & 32) != 0),
                );
                assert!(code <= files_path_policy::HAZARD_RESERVED_DOS);
            }

            // Live service + valid paths.
            assert_eq!(
                service.compare_classified(
                    EntryClass::from_is_dir(true),
                    "zeta",
                    EntryClass::from_is_dir(false),
                    "alpha",
                ),
                Ordering::Less
            );
            let _ = black_box(service.compare_names("Alpha", "alpha"));
            assert!(black_box(contains_path_separator(black_box("src/main.rs"))));
            assert!(black_box(is_hidden_dotfile(black_box(".env"))));
            assert!(!black_box(is_hidden_dotfile(black_box(".."))));
            assert!(inspect_entry_label(black_box("Cargo.toml")).is_ok());
            assert!(inspect_relative_path(black_box("src/lib.rs")).is_ok());
            assert!(PathHazards::NONE.is_clean());

            let ok_lbl = sanitize_entry_label(black_box("Cargo.toml"));
            let ok_path = sanitize_relative_path(black_box("src/lib.rs"));
            assert!(!ok_lbl.is_redacted());
            assert!(!ok_path.is_redacted());

            // Adversarial secret-canary labels & paths into StackFmtBuf + reused String.
            for label in &bad_labels {
                assert!(inspect_entry_label(black_box(label)).is_err());
                let haz = inspect_entry_label_hazards(black_box(label), MAX_ENTRY_LABEL_BYTES);
                assert!(!haz.is_clean());
                let red = sanitize_entry_label(black_box(label));
                let red_ctor = RedactedLabel::new(black_box(label));
                assert!(red.is_redacted() && red_ctor.is_redacted());
                assert_eq!(red.as_str(), FILES_REDACTED);

                stack_buf.clear();
                write_sanitized_label(label, MAX_ENTRY_LABEL_BYTES, &mut stack_buf).unwrap();
                write!(&mut stack_buf, "|{red}|{red:?}|{haz:?}").unwrap();
                if let Some(viol) = haz.primary_violation() {
                    write!(&mut stack_buf, "|{viol}|{viol:?}").unwrap();
                }
                assert!(stack_buf.as_str().contains(FILES_REDACTED));
                assert_no_canary(stack_buf.as_str(), "hexu-files label StackFmtBuf");

                reused_str.clear();
                write_sanitized_label(label, MAX_ENTRY_LABEL_BYTES, &mut reused_str).unwrap();
                write!(&mut reused_str, "|{red}|{red:?}|{haz:?}").unwrap();
                if let Some(viol) = haz.primary_violation() {
                    write!(&mut reused_str, "|{viol}|{viol:?}").unwrap();
                }
                assert_eq!(reused_str.as_str(), stack_buf.as_str());
                assert_eq!(reused_str.capacity(), reused_cap);
            }

            for path in &bad_paths {
                assert!(inspect_relative_path(black_box(path)).is_err());
                let haz = inspect_relative_path_hazards(black_box(path), MAX_RELATIVE_PATH_BYTES);
                assert!(!haz.is_clean());
                let red: RedactedPath<'_> = sanitize_relative_path(black_box(path));
                assert!(red.is_redacted());
                assert_eq!(red.as_str(), FILES_REDACTED);

                stack_buf.clear();
                write_sanitized_path(path, MAX_RELATIVE_PATH_BYTES, &mut stack_buf).unwrap();
                write!(&mut stack_buf, "|{red}|{red:?}|{haz:?}").unwrap();
                assert!(stack_buf.as_str().contains(FILES_REDACTED));
                assert_no_canary(stack_buf.as_str(), "hexu-files path StackFmtBuf");

                reused_str.clear();
                write_sanitized_path(path, MAX_RELATIVE_PATH_BYTES, &mut reused_str).unwrap();
                write!(&mut reused_str, "|{red}|{red:?}|{haz:?}").unwrap();
                assert_eq!(reused_str.as_str(), stack_buf.as_str());
                assert_eq!(reused_str.capacity(), reused_cap);
            }
        },
    );
}

// ---------------------------------------------------------------------------
// Crates 6 & 7 / 19: hexu-activity-api + hexu-activity-presentation-plugin
// ---------------------------------------------------------------------------

#[test]
fn wave5_gate_04_activity_api_and_presentation_plugin_allocate_zero_bytes() {
    assert_allocator_counts_requests();

    let registry = start_core_registry();
    let service: &dyn ActivityPresentationService = registry
        .lookup("ui", ACTIVITY_PRESENTATION)
        .expect("activity.presentation v1 bound");

    let secret_status = format!(
        "running?token={}&key={}",
        SECRET_CANARIES[0], SECRET_CANARIES[1]
    );
    let bad_span_labels = [
        format!("shell\0{}", SECRET_CANARIES[0]),
        format!("mcp\n{}", SECRET_CANARIES[1]),
        format!("tool\u{202E}{}", SECRET_CANARIES[2]),
        format!(
            "{}{}",
            "z".repeat(activity_profiler::MAX_SPAN_LABEL_BYTES + 4),
            SECRET_CANARIES[5]
        ),
    ];

    let raw_inputs = [
        TimelineTimestampInput {
            id: 1,
            parent_id: None,
            kind: SpanKind::Turn,
            label: &bad_span_labels[0],
            start_ms: 1_000,
            end_ms: Some(1_500),
        },
        TimelineTimestampInput {
            id: 2,
            parent_id: Some(1),
            kind: SpanKind::ToolShell,
            label: &bad_span_labels[1],
            start_ms: 1_100,
            end_ms: Some(1_400),
        },
    ];
    let plugin = ActivityPresentationPlugin;
    let derived = plugin.derive_profile(42, 2_000, &raw_inputs);

    let mut hist = LatencyHistogram::new();
    let mut ring: SpanRing<16> = SpanRing::new();
    let mut stack_buf = StackFmtBuf::<4096>::new();
    let mut reused_str = String::with_capacity(4096);
    let reused_cap = reused_str.capacity();

    assert_allocation_free(
        "hexu-activity-api + hexu-activity-presentation-plugin kernels, histogram, ring, and redacted formatters",
        REPLAYS,
        || {
            // Scalar policy kernels across API, profiler, and histogram.
            assert!(
                activity_api_policy::compute_disposition(
                    black_box(true),
                    black_box(1),
                    black_box(2),
                    black_box(false),
                ) <= activity_api_policy::DISPOSITION_RECOMPUTE_FROM_TIMELINE
            );
            let dur = activity_api_policy::span_duration_us(
                black_box(1_000),
                black_box(true),
                black_box(1_250),
                black_box(1_300),
            );
            let ov = activity_api_policy::clamped_child_overlap_us(
                black_box(1_000),
                black_box(1_250),
                black_box(1_050),
                black_box(1_150),
            );
            assert!(activity_api_policy::self_time_us(dur, ov) <= dur);
            for phase in 0u8..8 {
                let _ = black_box(activity_api_policy::tool_phase_rank(black_box(phase)));
                assert!(
                    !(activity_api_policy::tool_phase_is_active(phase)
                        && activity_api_policy::tool_phase_is_terminal(phase))
                );
            }
            let _ = black_box(activity_profiler_policy::saturating_offset_us(
                black_box(5_000),
                black_box(1_000),
            ));
            let _ = black_box(activity_profiler_policy::saturating_add_duration_us(
                black_box(dur),
                black_box(ov),
            ));
            let _ = black_box(activity_profiler_policy::clamped_child_overlap_us(
                black_box(100),
                black_box(500),
                black_box(200),
                black_box(600),
            ));
            for b in 0u8..=u8::MAX {
                let _ = black_box(activity_profiler_policy::is_forbidden_span_label_byte(
                    black_box(b),
                ));
            }
            for &sample_us in &[0u64, 15, 1_000, 1_000_000, u64::MAX] {
                let idx = activity_histogram_policy::bucket_index(black_box(sample_us));
                assert!(idx < activity_histogram_policy::NUM_BUCKETS);
                let lo = activity_histogram_policy::bucket_lower_bound(idx);
                let hi = activity_histogram_policy::bucket_upper_bound(idx);
                assert!(lo <= sample_us && sample_us <= hi);
            }
            assert_eq!(
                activity_histogram_policy::percentile_rank(black_box(1_000), black_box(990)),
                990
            );

            // Live histogram, SpanRing, and bound ActivityPresentationService hot paths.
            hist.reset();
            hist.record(black_box(250));
            hist.record(black_box(12_500));
            let h_sum = black_box(hist.summary());
            let _ = black_box(summarize_timeline_latencies(&derived));

            ring.clear();
            let _ = ring.complete_span(
                1,
                None,
                SpanKind::ToolMcp,
                "safe-tool",
                1_000,
                Some(1_250),
                1_250,
            );
            assert_eq!(ring.len(), 1);

            let wait_proj = service.project_wait(WaitTimingInput {
                now_secs: 500,
                start_ms: Some(490_000),
                row_ts_secs: Some(495),
                last_update_ms: Some(499_000),
                live: true,
            });
            assert_eq!(
                service.classify_tool_phase(black_box("running")),
                ToolPhase::Active
            );
            assert_eq!(
                service.classify_tool_phase(black_box(&secret_status)),
                ToolPhase::Unknown
            );
            assert!(inspect_span_label(black_box("tool.exec")).is_ok());

            // Valid & adversarial secret-canary formatting into StackFmtBuf + pre-reserved String.
            let red_status = sanitize_tool_status(black_box(&secret_status));
            assert!(red_status.is_redacted());
            assert_eq!(red_status.as_str(), ACTIVITY_REDACTED);

            stack_buf.clear();
            write_wait_diagnostic(wait_proj, &mut stack_buf).unwrap();
            write_sanitized_tool_status(&secret_status, &mut stack_buf).unwrap();
            write!(
                &mut stack_buf,
                "|{red_status}|{red_status:?}|{h_sum:?}|{:?}|{:?}",
                derived.diagnostic(),
                raw_inputs[0].diagnostic(),
            )
            .unwrap();
            for raw in &bad_span_labels {
                assert!(inspect_span_label(black_box(raw)).is_err());
                let san = sanitize_span_label(black_box(raw));
                assert!(san.is_redacted());
                write_sanitized_span_label(raw, &mut stack_buf).unwrap();
                write!(&mut stack_buf, "|{san}|{san:?}").unwrap();
            }
            for span in &derived.spans {
                write!(&mut stack_buf, "|{:?}", span.diagnostic()).unwrap();
            }
            let rendered = stack_buf.as_str();
            assert!(rendered.contains(ACTIVITY_REDACTED));
            assert_no_canary(rendered, "hexu-activity StackFmtBuf");

            reused_str.clear();
            write_wait_diagnostic(wait_proj, &mut reused_str).unwrap();
            write_sanitized_tool_status(&secret_status, &mut reused_str).unwrap();
            write!(
                &mut reused_str,
                "|{red_status}|{red_status:?}|{h_sum:?}|{:?}|{:?}",
                derived.diagnostic(),
                raw_inputs[0].diagnostic(),
            )
            .unwrap();
            for raw in &bad_span_labels {
                let san = sanitize_span_label(black_box(raw));
                write_sanitized_span_label(raw, &mut reused_str).unwrap();
                write!(&mut reused_str, "|{san}|{san:?}").unwrap();
            }
            for span in &derived.spans {
                write!(&mut reused_str, "|{:?}", span.diagnostic()).unwrap();
            }
            assert_eq!(reused_str.as_str(), rendered);
            assert_eq!(reused_str.capacity(), reused_cap);
        },
    );
}

// ---------------------------------------------------------------------------
// Crates 8 & 9 / 19: hexu-provider-api + hexu-provider-plugin
// ---------------------------------------------------------------------------

#[test]
fn wave5_gate_05_provider_api_and_plugin_allocate_zero_bytes() {
    assert_allocator_counts_requests();

    let registry = start_core_registry();
    let account: &dyn Account = registry
        .lookup("ui", ACCOUNT)
        .expect("provider.account v1 bound");

    let max_valid_id = "m".repeat(MAX_SCOPE_ID_LEN);
    let oversized_id = "m".repeat(MAX_SCOPE_ID_LEN + 1);
    let valid_scope = Scope {
        account: "acct-alpha",
        provider: "openai",
        host: "api.example.com",
        model: "gpt",
        execution: Execution::Cloud,
    };
    let secret_payloads = [
        SECRET_CANARIES[0].to_owned(),
        SECRET_CANARIES[1].to_owned(),
        format!("Authorization: Bearer {}", SECRET_CANARIES[2]),
        format!("password={}", SECRET_CANARIES[3]),
        format!("api_key={}", SECRET_CANARIES[5]),
        format!("bad\u{202E}{}", SECRET_CANARIES[4]),
    ];

    let now = 10_000_i64;
    let clean_windows = [Window {
        id: "daily",
        label: "Daily quota",
        meter: Meter::Quota,
        period: Some(Period::Daily),
        scope: MeterScope::Account,
        reading: Reading::Percent {
            direction: Direction::Used,
            value: 75.0,
        },
        resets_at: Some(now + 3_600),
        duration_seconds: Some(86_400),
        summary: true,
        ceiling_percent: Some(95.0),
    }];
    let adv_windows = [Window {
        id: "secret-win",
        label: SECRET_CANARIES[0],
        meter: Meter::Quota,
        period: Some(Period::Weekly),
        scope: MeterScope::Pool("main"),
        reading: Reading::Percent {
            direction: Direction::Used,
            value: 92.0,
        },
        resets_at: Some(now + 120),
        duration_seconds: Some(604_800),
        summary: true,
        ceiling_percent: None,
    }];
    let clean_snapshot = AccountSnapshot {
        status: AccountStatus::Ready,
        plan: Some("prolite"),
        freshness: Freshness::Current,
        observed_at: Some(now),
        windows: &clean_windows,
    };
    let adv_snapshot = AccountSnapshot {
        status: AccountStatus::Other(&secret_payloads[2]),
        plan: Some(SECRET_CANARIES[1]),
        freshness: Freshness::Current,
        observed_at: Some(now),
        windows: &adv_windows,
    };
    let adv_estimate = CostEstimate {
        revision: "rev-2".into(),
        currency: SECRET_CANARIES[0].into(),
        token_cost_nanos: 125_000_000,
        uncached_cost_nanos: 125_000_000,
    };
    let context_usage = ContextUsage {
        used_tokens: Some(42_000),
        capacity_tokens: Some(200_000),
    };
    let active_rev = Revision {
        scope: valid_scope,
        request: 5,
    };

    let mut stack_buf = StackFmtBuf::<512>::new();
    let mut reused_str = String::with_capacity(512);
    let reused_cap = reused_str.capacity();

    assert_allocation_free(
        "hexu-provider-api + hexu-provider-plugin kernels, circuit breaker, redaction, and formatters",
        REPLAYS,
        || {
            // Scalar policy kernels across circuit, fallback, and redaction.
            let clamped = provider_circuit_policy::clamp_retry_after_ms(
                black_box(120_000),
                black_box(1_000),
                black_box(60_000),
                black_box(300_000),
            );
            assert_eq!(clamped, 60_000);
            assert!(provider_circuit_policy::can_acquire_half_open_probe(
                black_box(0),
                black_box(2),
                black_box(0),
                black_box(4),
                black_box(0),
                black_box(8),
            ));
            let deadline =
                provider_circuit_policy::cooldown_deadline_ms(black_box(1_000), black_box(clamped));
            assert!(provider_circuit_policy::is_cooldown_elapsed(
                black_box(deadline),
                black_box(deadline),
            ));
            let action = provider_fallback_policy::fallback_transition(
                black_box(false),
                black_box(1),
                black_box(true),
                black_box(2),
            );
            let _ = black_box(provider_fallback_policy::next_provider_index(
                black_box(0),
                black_box(3),
                black_box(action),
            ));
            assert!(
                provider_redaction_policy::is_forbidden_control_or_bidi_scalar(black_box(0x202E))
            );
            let mut scope_bytes = 0usize;
            for b in 0u8..=u8::MAX {
                if black_box(provider_redaction_policy::is_valid_scope_id_byte(
                    black_box(b),
                )) {
                    scope_bytes += 1;
                }
            }
            assert_eq!(black_box(scope_bytes), 92);
            assert!(provider_redaction_policy::should_redact_field(
                black_box(true),
                black_box(false),
            ));
            assert!(provider_redaction_policy::scope_identifier_permitted(
                black_box(12),
                black_box(MAX_SCOPE_ID_LEN),
                black_box(false),
                black_box(false),
                black_box(false),
            ));

            // Borrowed validators + secret-canary redaction.
            assert!(is_valid_scope_identifier(black_box(max_valid_id.as_str())));
            assert!(!is_valid_scope_identifier(black_box(oversized_id.as_str())));
            assert!(is_valid_scope(black_box(valid_scope)));
            assert!(AccountPlugin.accept_update(black_box(active_rev), black_box(active_rev)));
            assert_eq!(
                ContextPlugin.bounded(black_box(context_usage)),
                Some((42_000, 200_000))
            );
            assert_eq!(
                FailureClass::from_http_status(black_box(429), black_box(false)),
                Some(FailureClass::RateLimit429)
            );
            assert!(parse_retry_after_seconds_ms(black_box("120"), 1_000, 60_000).is_some());

            for payload in &secret_payloads {
                assert!(
                    contains_secret(black_box(payload)) || has_control_chars(black_box(payload))
                );
                let red = redact_str(black_box(payload));
                assert_eq!(red, PROVIDER_REDACTED);
                assert_no_canary(red, "hexu-provider redact_str");
                assert!(!is_valid_scope_identifier(black_box(payload)));
            }

            // Live Account projection & FallbackPlugin circuit breaker + health summary.
            let _ = account.quota_tone(black_box(75.0));
            let _ = account.quota_tone(black_box(f64::NAN));
            let proj_ok = AccountPlugin.project(black_box(clean_snapshot), now, &mut |row| {
                assert_eq!(row.utilization.unwrap().tone, Some(QuotaTone::Warning));
            });
            assert_eq!(proj_ok.plan, Some("Pro Lite"));
            let proj_bad = AccountPlugin.project(black_box(adv_snapshot), now, &mut |row| {
                assert_no_canary(row.label, "hexu-provider projected row");
            });
            assert_eq!(proj_bad.plan, Some(PROVIDER_REDACTED));
            assert_eq!(proj_bad.status_label, Some(PROVIDER_REDACTED));

            let mut breaker = FallbackPlugin.default_circuit_breaker(black_box(3));
            let mut route =
                FallbackPlugin.start_route(&mut breaker, black_box(3), black_box(1_000));
            let d0 = route_wire_failure_with_policy(
                &FallbackPlugin,
                &mut route,
                &mut breaker,
                black_box(Some(429)),
                black_box(Some(&secret_payloads[0])),
                black_box(Some("15")),
                black_box(1_100),
            );
            assert_eq!(d0.action, FallbackAction::AdvanceNext);
            let snap = chain_health_snapshot(&breaker, black_box(1_200));

            stack_buf.clear();
            account.format_tokens(Some(42_000), &mut stack_buf).unwrap();
            stack_buf.write_str("|").unwrap();
            account
                .format_context(context_usage, &mut stack_buf)
                .unwrap();
            stack_buf.write_str("|").unwrap();
            AccountPlugin
                .format_cost(Some(&adv_estimate), &mut stack_buf)
                .unwrap();
            stack_buf.write_str("|").unwrap();
            format_chain_health_summary(&snap, &mut stack_buf).unwrap();
            let rendered = stack_buf.as_str();
            assert!(rendered.contains(PROVIDER_REDACTED));
            assert_no_canary(rendered, "hexu-provider StackFmtBuf");

            reused_str.clear();
            account
                .format_tokens(Some(42_000), &mut reused_str)
                .unwrap();
            reused_str.push('|');
            account
                .format_context(context_usage, &mut reused_str)
                .unwrap();
            reused_str.push('|');
            AccountPlugin
                .format_cost(Some(&adv_estimate), &mut reused_str)
                .unwrap();
            reused_str.push('|');
            format_chain_health_summary(&snap, &mut reused_str).unwrap();
            assert_eq!(reused_str.as_str(), rendered);
            assert_eq!(reused_str.capacity(), reused_cap);
        },
    );
}

// ---------------------------------------------------------------------------
// Crates 10 & 11 / 19: hexu-updates-selection-api + hexu-updates-selection-plugin
// ---------------------------------------------------------------------------

#[test]
fn wave5_gate_06_updates_selection_api_and_plugin_allocate_zero_bytes() {
    assert_allocator_counts_requests();

    let registry = start_core_registry();
    let service: &dyn UpdatesSelectionService = registry
        .lookup("ui", UPDATES_SELECTION)
        .expect("updates.selection v1 bound");

    let bad_tag_1 = format!("hexu-ui-v1.0.0\0/{}", SECRET_CANARIES[0]);
    let bad_tag_2 = format!("hexu-ui-v?token={}", SECRET_CANARIES[1]);
    let candidates = [
        ReleaseCandidate {
            tag: &bad_tag_1,
            draft: false,
            prerelease: false,
            has_required_asset: true,
        },
        ReleaseCandidate {
            tag: &bad_tag_2,
            draft: false,
            prerelease: false,
            has_required_asset: true,
        },
        ReleaseCandidate {
            tag: "hexu-ui-v2.1.0",
            draft: false,
            prerelease: false,
            has_required_asset: true,
        },
        ReleaseCandidate {
            tag: "v2.0.0",
            draft: false,
            prerelease: false,
            has_required_asset: true,
        },
    ];

    let mut stack_buf = StackFmtBuf::<1024>::new();
    let mut reused_str = String::with_capacity(1024);
    let reused_cap = reused_str.capacity();

    assert_allocation_free(
        "hexu-updates-selection-api + hexu-updates-selection-plugin kernels, selection, and redacted summaries",
        REPLAYS,
        || {
            // Scalar policy kernels & API/plugin parity.
            for b in 0u8..=u8::MAX {
                assert_eq!(
                    updates_sel_api_policy::is_safe_tag_byte(black_box(b)),
                    updates_sel_diag_policy::is_safe_tag_byte(black_box(b))
                );
            }
            for feed in 0u8..=2 {
                for outcome in 0u8..=4 {
                    assert_eq!(
                        updates_sel_api_policy::next_asset_action_code(
                            black_box(feed),
                            black_box(outcome),
                        ),
                        updates_sel_plugin_policy::next_asset_source(
                            black_box(feed),
                            black_box(outcome),
                        )
                    );
                }
            }
            assert!(updates_sel_api_policy::candidate_eligible(
                black_box(false),
                black_box(false),
                black_box(true),
                black_box(updates_sel_api_policy::CHANNEL_STABLE),
            ));
            let _ = black_box(updates_sel_api_policy::component_priority_rank(black_box(
                2,
            )));
            let _ = black_box(updates_sel_api_policy::compare_canonical_flag(
                black_box(true),
                black_box(false),
            ));
            assert!(
                updates_sel_diag_policy::classify_candidate_rejection(
                    black_box(false),
                    black_box(true),
                    black_box(false),
                    black_box(false),
                    black_box(false),
                    black_box(true),
                    black_box(false),
                ) <= updates_sel_diag_policy::REJECT_INVALID_VERSION
            );
            assert!(updates_sel_diag_policy::summary_counts_consistent(4, 2, 2));
            assert_eq!(
                updates_sel_plugin_policy::compare_release_rank(true, 2, 1, 0, false, 2, 0, 0),
                1
            );
            let _ = black_box(updates_sel_plugin_policy::compare_equal_rank_tags(
                black_box(b'a'),
                black_box(b'b'),
            ));
            let _ = black_box(updates_sel_plugin_policy::package_feed(black_box(true)));
            assert!(updates_sel_component_policy::component_matches_track(
                black_box(updates_sel_component_policy::TRACK_UI),
                black_box(updates_sel_component_policy::TRACK_LEGACY),
            ));
            assert!(
                updates_sel_component_policy::is_valid_build_suffix_digit_start(
                    black_box(b'1'),
                    black_box(4),
                )
            );
            assert!(updates_sel_component_policy::candidate_eligible_for_track(
                black_box(false),
                black_box(true),
                black_box(false),
                black_box(false),
                black_box(true),
                black_box(true),
            ));

            // Bound service + selection/inspection + secret-canary redacted formatting.
            assert!(is_safe_tag(black_box("hexu-ui-v2.1.0")));
            assert!(!is_safe_tag(black_box(bad_tag_1.as_str())));
            assert_eq!(
                compare_release_rank(black_box("hexu-ui-v2.1.0"), black_box("v2.0.0")),
                Some(Ordering::Greater)
            );

            let (selected, summary) = select_component_release_with_summary(
                black_box(&candidates),
                ReleaseChannel::Stable,
                ReleaseComponent::Ui,
            );
            assert_eq!(selected, Some("hexu-ui-v2.1.0"));
            assert_eq!(
                service.select_release_for_component(
                    black_box(&candidates),
                    ReleaseChannel::Stable,
                    ReleaseComponent::Ui,
                ),
                selected
            );
            assert!(summary.counts_consistent());

            let next_act =
                resolve_next_asset_action(PackageFeed::PackagesRepo, AssetLookupOutcome::NotFound);

            stack_buf.clear();
            write!(&mut stack_buf, "{summary}|{summary:?}|{next_act:?}").unwrap();
            for cand in &candidates {
                match inspect_candidate_for_component(
                    *cand,
                    ReleaseChannel::Stable,
                    ReleaseComponent::Ui,
                ) {
                    Ok(insp) => write!(&mut stack_buf, "|{insp}|{insp:?}").unwrap(),
                    Err(reason) => write!(&mut stack_buf, "|{reason}|{reason:?}").unwrap(),
                }
                let _ = black_box(inspect_tag_for_component(cand.tag, ReleaseComponent::Ui));
            }
            let rendered = stack_buf.as_str();
            assert_no_canary(rendered, "hexu-updates-selection StackFmtBuf");

            reused_str.clear();
            write!(&mut reused_str, "{summary}|{summary:?}|{next_act:?}").unwrap();
            for cand in &candidates {
                match inspect_candidate_for_component(
                    *cand,
                    ReleaseChannel::Stable,
                    ReleaseComponent::Ui,
                ) {
                    Ok(insp) => write!(&mut reused_str, "|{insp}|{insp:?}").unwrap(),
                    Err(reason) => write!(&mut reused_str, "|{reason}|{reason:?}").unwrap(),
                }
            }
            assert_eq!(reused_str.as_str(), rendered);
            assert_eq!(reused_str.capacity(), reused_cap);
        },
    );
}

// ---------------------------------------------------------------------------
// Crates 12 & 13 / 19: hexu-endpoint-api + hexu-endpoint-plugin
// ---------------------------------------------------------------------------

#[test]
fn wave5_gate_07_endpoint_api_and_plugin_allocate_zero_bytes() {
    assert_allocator_counts_requests();

    let registry = start_core_registry();
    let resolver: &dyn EndpointResolver = registry
        .lookup("ui", ENDPOINT)
        .expect("connectivity.endpoint v1 bound");

    // Pre-Url::parse fail-closed SSRF and direct_policy rejections with secret canaries.
    let adversarial_rejections: [(String, DirectEndpointError); 10] = [
        (String::new(), DirectEndpointError::Empty),
        (
            format!("ftp://u:{}@host.example/ws", SECRET_CANARIES[3]),
            DirectEndpointError::UnsupportedScheme,
        ),
        (
            format!("wss://host.example/ws#frag={}", SECRET_CANARIES[0]),
            DirectEndpointError::FragmentNotAllowed,
        ),
        (
            format!("ws://u:{}@/ws", SECRET_CANARIES[3]),
            DirectEndpointError::MissingHost,
        ),
        (
            format!("ws://evil.example\\@host.example/{}", SECRET_CANARIES[1]),
            DirectEndpointError::InvalidUrl,
        ),
        (
            format!("ws://a@{}@host.example/ws", SECRET_CANARIES[2]),
            DirectEndpointError::InvalidUrl,
        ),
        (
            "ws://[::1%25eth0]:6767/ws".to_owned(),
            DirectEndpointError::InvalidUrl,
        ),
        (
            format!("ws://host.example:0/ws?k={}", SECRET_CANARIES[0]),
            DirectEndpointError::InvalidPort,
        ),
        (
            "ws://host.example:080/ws".to_owned(),
            DirectEndpointError::InvalidPort,
        ),
        (
            format!("ws://host.example/ws?t={}\x00", SECRET_CANARIES[5]),
            DirectEndpointError::InvalidUrl,
        ),
    ];

    // Pre-parsed Endpoint and DirectEndpoint fixtures carrying secret canaries.
    let direct_secret = DirectEndpoint {
        url: Url::parse(&format!(
            "wss://daemon.example:{DEFAULT_WSS_PORT}/ws?token={}",
            SECRET_CANARIES[2]
        ))
        .unwrap(),
        port: DEFAULT_WSS_PORT,
        auth: Some(DirectAuth {
            username: Some(SECRET_CANARIES[5].to_owned()),
            password: Some(SECRET_CANARIES[3].to_owned()),
        }),
    };
    let ep_ok = Endpoint {
        url: Url::parse(&format!("wss://daemon.example:{DEFAULT_BARE_PORT}/ws")).unwrap(),
        relay: None,
        disposition: EndpointDisposition::Rememberable,
    };
    let ep_keyless = Endpoint {
        url: Url::parse(&format!(
            "ws://relay.example:{DEFAULT_WS_PORT}/ws?token={}",
            SECRET_CANARIES[0]
        ))
        .unwrap(),
        relay: None,
        disposition: EndpointDisposition::KeylessRelay {
            server_id: SECRET_CANARIES[6].to_owned(),
        },
    };
    let ep_paired = Endpoint {
        url: Url::parse(&format!(
            "wss://u:{}@relay.example:443/ws?api_key={}",
            SECRET_CANARIES[3], SECRET_CANARIES[0]
        ))
        .unwrap(),
        relay: Some(Relay {
            key: [0xA5; 32],
            password: Some(SECRET_CANARIES[1].to_owned()),
        }),
        disposition: EndpointDisposition::Rememberable,
    };

    let mut stack_buf = StackFmtBuf::<2048>::new();
    let mut reused_str = String::with_capacity(2048);
    let reused_cap = reused_str.capacity();

    assert_allocation_free(
        "hexu-endpoint-api + hexu-endpoint-plugin kernels, SSRF rejections, and redacted formatters",
        REPLAYS,
        || {
            // Scalar policy kernels across API, diagnostic, direct, and SSRF modules.
            for scheme in 0u8..=6 {
                let def_p = endpoint_api_policy::default_port_for_scheme(black_box(scheme));
                let _ = black_box(endpoint_api_policy::is_valid_port(black_box(def_p)));
                let _ = black_box(endpoint_api_policy::is_secure_scheme(black_box(scheme)));
                let _ = black_box(endpoint_direct_policy::direct_scheme(black_box(scheme)));
            }
            for bits in 0u8..64 {
                let disp = endpoint_ssrf_policy::direct_authority_disposition(
                    black_box((bits & 1) != 0),
                    black_box((bits & 2) != 0),
                    black_box((bits & 4) != 0),
                    black_box((bits & 8) != 0),
                    black_box((bits & 16) != 0),
                    black_box((bits & 32) != 0),
                );
                assert_eq!(disp == endpoint_ssrf_policy::AUTHORITY_ACCEPT, bits == 0);
            }
            assert!(endpoint_ssrf_policy::is_forbidden_control_scalar(
                black_box(0x000A)
            ));
            assert!(endpoint_ssrf_policy::is_valid_tcp_port(
                black_box(443),
                black_box(false),
            ));
            assert!(!endpoint_ssrf_policy::is_valid_tcp_port(
                black_box(443),
                black_box(true),
            ));
            let _ = black_box(endpoint_direct_policy::direct_defaults(
                true, true, false, false, true, false, true,
            ));
            let _ = black_box(endpoint_api_policy::classify_direct_error(
                false, false, false, false, true, false, false,
            ));
            let mob = endpoint_api_policy::classify_mobile_disposition(true, false, false, true);
            assert!(endpoint_diag_policy::is_valid_disposition_code(mob));
            assert!(endpoint_api_policy::mobile_can_dial(mob));
            assert!(endpoint_api_policy::mobile_can_save(mob));
            assert!(endpoint_diag_policy::should_redact_endpoint_secret(
                true, false, false,
            ));
            let _ = black_box(endpoint_diag_policy::endpoint_error_category(
                false, true, false, false, false,
            ));
            let _ = black_box(endpoint_diag_policy::disposition_dial_error_code(mob));
            let _ = black_box(endpoint_diag_policy::disposition_save_error_code(mob));

            // Fail-closed pre-Url::parse rejections via both free fn and bound EndpointResolver.
            for (input, expected) in &adversarial_rejections {
                let free_err = normalize_direct_ws(black_box(input.as_str())).unwrap_err();
                let bound_err = resolver
                    .normalize_direct_ws(black_box(input.as_str()))
                    .unwrap_err();
                assert_eq!(free_err, *expected);
                assert_eq!(bound_err, *expected);
            }

            // Mobile disposition, lifecycle transitions, and secret-canary redacted formatting.
            assert_eq!(
                resolver.mobile_disposition(black_box(&ep_ok)),
                MobileDisposition::Rememberable
            );
            assert_eq!(
                resolver.mobile_disposition(black_box(&ep_keyless)),
                MobileDisposition::MissingRelayKey
            );
            assert_eq!(
                resolver.mobile_disposition(black_box(&ep_paired)),
                MobileDisposition::Rememberable
            );
            assert_eq!(
                resolver.transition(
                    ConnectionStatus::Connecting,
                    ConnectionSignal::Authenticated,
                ),
                ConnectionStatus::Connected
            );
            assert!(resolver.can_cancel(7, 7, ConnectionStatus::Connecting));

            let direct_red = direct_secret.redacted_summary();
            let paired_red = ep_paired.redacted_summary();
            assert!(direct_red.requires_secret_redaction());
            assert!(paired_red.requires_secret_redaction());
            let keyless_diag = resolver
                .mobile_disposition(&ep_keyless)
                .redacted_diagnostic_for(&ep_keyless);
            let dir_err_red = DirectEndpointError::InvalidAuth.redacted_summary();
            let parse_err_red = ParseError::InvalidPairingLink.redacted_summary();

            stack_buf.clear();
            write!(
                &mut stack_buf,
                "{direct_secret}|{direct_red:?}|{ep_paired}|{paired_red:?}|{ep_keyless:?}|{keyless_diag}|{dir_err_red}|{parse_err_red}"
            )
            .unwrap();
            let rendered = stack_buf.as_str();
            assert!(rendered.contains(ENDPOINT_REDACTED));
            assert_no_canary(rendered, "hexu-endpoint StackFmtBuf");

            reused_str.clear();
            write!(
                &mut reused_str,
                "{direct_secret}|{direct_red:?}|{ep_paired}|{paired_red:?}|{ep_keyless:?}|{keyless_diag}|{dir_err_red}|{parse_err_red}"
            )
            .unwrap();
            assert_eq!(reused_str.as_str(), rendered);
            assert_eq!(reused_str.capacity(), reused_cap);
        },
    );
}

// ---------------------------------------------------------------------------
// Crates 14 & 15 / 19: hexu-update-api + hexu-update-policy-plugin (non-wasm32)
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn wave5_gate_08_update_api_and_policy_plugin_allocate_zero_bytes() {
    assert_allocator_counts_requests();

    let feed_url = format!(
        "https://updates.example.com/feed?token={}",
        SECRET_CANARIES[0]
    );
    let policy = UpdatePolicy;

    let mut stack_buf = StackFmtBuf::<2048>::new();
    let mut reused_str = String::with_capacity(2048);
    let reused_cap = reused_str.capacity();

    assert_allocation_free(
        "hexu-update-api + hexu-update-policy-plugin kernels, eligibility, and redacted sources",
        HOT_REPLAYS,
        || {
            // Exhaustive 64-state environment_disposition + schedule & API parity.
            for mask in 0u8..64 {
                let offline = (mask & 1) != 0;
                let low_battery = (mask & 2) != 0;
                let on_battery = (mask & 4) != 0;
                let allow_on_battery = (mask & 8) != 0;
                let metered = (mask & 16) != 0;
                let allow_metered = (mask & 32) != 0;
                let env_code = update_plugin_schedule_policy::environment_disposition(
                    black_box(offline),
                    black_box(low_battery),
                    black_box(on_battery),
                    black_box(allow_on_battery),
                    black_box(metered),
                    black_box(allow_metered),
                );
                let env_elig = evaluate_environment(DeviceConditions {
                    offline,
                    metered_network: metered,
                    allow_metered,
                    on_battery,
                    low_battery,
                    allow_on_battery,
                });
                assert_eq!(
                    env_elig == UpdateEligibility::Allow,
                    env_code == update_plugin_schedule_policy::ENV_ALLOW
                );
            }

            assert_eq!(
                update_api_policy::background_updates_enabled(false, false),
                default_background_updates_enabled(false, false)
            );
            for ch in [0u8, 1, 2, 3, u8::MAX] {
                let known = update_api_policy::is_known_channel(black_box(ch));
                assert_eq!(
                    known,
                    update_api_schedule_policy::is_valid_channel_code(black_box(ch))
                );
                let dec =
                    update_api_policy::evaluate_update_decision(false, false, true, ch, false);
                assert!(update_api_schedule_policy::is_valid_decision_code(dec));
                let ch_allow = update_api_policy::channel_allows_auto_update(ch, false);
                let _ = black_box(update_api_policy::is_update_available(100, 200, ch_allow));
                let sched =
                    update_plugin_schedule_policy::schedule_window_disposition(10_060, 10_000, 60);
                assert!(update_api_schedule_policy::is_valid_schedule_code(sched));
                let _ = black_box(update_api_schedule_policy::should_allow_update(
                    known, dec, sched,
                ));
            }
            assert_eq!(
                update_plugin_schedule_policy::compute_backoff_secs(60, 3_600, u32::MAX),
                compute_backoff_secs(60, 3_600, u32::MAX)
            );

            // Valid & adversarial eligibility requests + secret-canary redacted summaries.
            let valid_req = UpdateEligibilityRequest {
                startup_benchmark: false,
                scripted: false,
                user_enabled: true,
                channel: "stable",
                opt_in_prerelease: false,
                current_version: "1.1.17",
                available_version: "1.2.0",
                device: DeviceConditions {
                    offline: false,
                    metered_network: false,
                    allow_metered: true,
                    on_battery: false,
                    low_battery: false,
                    allow_on_battery: true,
                },
                clock: ClockWindow {
                    now_secs: 100_000,
                    last_attempt_secs: Some(90_000),
                    reference_secs: Some(100_005),
                    max_clock_skew_secs: 300,
                    base_interval_secs: 3_600,
                    max_backoff_secs: 86_400,
                    consecutive_failures: 0,
                },
            };
            assert_eq!(
                policy.evaluate_eligibility(black_box(&valid_req)),
                UpdateEligibility::Allow
            );
            assert_eq!(
                evaluate_eligibility(black_box(&valid_req)),
                UpdateEligibility::Allow
            );
            assert!(evaluate_schedule(valid_req.clock).is_allowed());
            assert!(UpdateVersion::parse(black_box("1.2.0")).is_some());
            assert_eq!(
                parse_channel(black_box("stable")),
                Some(UpdateReleaseChannel::Stable.policy_code())
            );

            let adv_req = UpdateEligibilityRequest {
                channel: SECRET_CANARIES[1],
                ..valid_req
            };
            assert!(
                !policy
                    .evaluate_eligibility(black_box(&adv_req))
                    .is_allowed()
            );

            let source = RedactedUpdateSource::new(
                SECRET_CANARIES[1],
                Some(feed_url.as_str()),
                Some(SECRET_CANARIES[2]),
            );
            let elig_sum = UpdateEligibilitySummary::evaluate_with_source(
                false, false, true, source, false, 100, 200,
            );
            let sched_sum = UpdateScheduleSummary::evaluate_with_source(
                50_000,
                Some(49_000),
                Some(50_010),
                300,
                600,
                2,
                source,
            );
            let fail_dec = UpdateDecision::from_policy_code_fail_closed(255);
            let fail_sched = ScheduleDisposition::from_policy_code_fail_closed(255);

            stack_buf.clear();
            write!(
                &mut stack_buf,
                "{source}|{source:?}|{elig_sum}|{elig_sum:?}|{sched_sum}|{sched_sum:?}|{fail_dec}|{fail_sched}"
            )
            .unwrap();
            let rendered = stack_buf.as_str();
            assert!(rendered.contains(UPDATE_REDACTED));
            assert_no_canary(rendered, "hexu-update StackFmtBuf");

            reused_str.clear();
            write!(
                &mut reused_str,
                "{source}|{source:?}|{elig_sum}|{elig_sum:?}|{sched_sum}|{sched_sum:?}|{fail_dec}|{fail_sched}"
            )
            .unwrap();
            assert_eq!(reused_str.as_str(), rendered);
            assert_eq!(reused_str.capacity(), reused_cap);
        },
    );
}

// ---------------------------------------------------------------------------
// Crates 16 & 17 / 19: hexu-home-api + hexu-paseo-home-plugin (non-wasm32)
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn wave5_gate_09_home_api_and_paseo_home_plugin_allocate_zero_bytes() {
    assert_allocator_counts_requests();

    let registry = start_core_registry();
    let paseo_svc: &dyn PaseoHomeService = registry
        .lookup("ui", PASEO_HOME)
        .expect("host.paseo-home v1 bound");
    let hexu_svc = registry
        .lookup("ui", HEXU_HOME)
        .expect("host.hexu-home v1 bound");

    let nul_canary = format!("/srv/hexu\0/{}", SECRET_CANARIES[5]);
    let ctrl_canary = format!("/srv/hexu\u{0085}/{}", SECRET_CANARIES[4]);
    let valid_canary_home = format!("/srv/users/{}", SECRET_CANARIES[0]);
    let valid_canary_cli = format!("  /srv/cli/{}  ", SECRET_CANARIES[2]);
    let valid_canary_hexu = format!("/srv/hexu/{}", SECRET_CANARIES[1]);

    let mut stack_buf = StackFmtBuf::<1024>::new();
    let mut reused_str = String::with_capacity(1024);
    let reused_cap = reused_str.capacity();

    assert_allocation_free(
        "hexu-home-api + hexu-paseo-home-plugin kernels, bound services, and redacted diagnostics",
        REPLAYS,
        || {
            // Exhaustive 16-state selection & 32-state preflight API/plugin parity.
            for mask in 0u8..16 {
                let a = (mask & 1) != 0;
                let b = (mask & 2) != 0;
                let c = (mask & 4) != 0;
                let d = (mask & 8) != 0;
                let s_api = home_api_policy::resolve_home_selection(a, b, c, d);
                let s_plug = paseo_home_plugin_policy::select_paseo_home(a, b, c, d);
                assert_eq!(s_api, s_plug);
                let _ = black_box(home_api_policy::selection_is_existing_or_override(s_api));
                let _ = black_box(paseo_home_plugin_policy::is_explicit_override(a, b, c, d));
            }
            for mask in 0u8..32 {
                let a = (mask & 1) != 0;
                let b = (mask & 2) != 0;
                let c = (mask & 4) != 0;
                let d = (mask & 8) != 0;
                let e = (mask & 16) != 0;
                let p_api = home_api_policy::evaluate_preflight(a, b, c, d, e);
                let p_plug = paseo_home_plugin_policy::preflight_conflict(a, b, c, d, e);
                assert_eq!(p_api, p_plug);
                assert_ne!(
                    home_api_policy::preflight_is_blocking(p_api),
                    home_api_policy::preflight_allows_write(p_api)
                );
                assert_ne!(
                    home_api_policy::resolution_is_blocking(
                        home_api_policy::SELECTION_SERVER_PASEO,
                        p_api,
                    ),
                    home_api_policy::resolution_allows_write(
                        home_api_policy::SELECTION_SERVER_PASEO,
                        p_api,
                    )
                );
            }
            assert!(home_env_policy::is_forbidden_env_scalar(black_box(0)));
            let _ = black_box(home_env_policy::env_value_disposition(false, true, false));
            let _ = black_box(home_env_policy::select_home_source_code(true, false, false));
            assert!(paseo_home_paths_policy::is_valid_env_value_flags(
                true, false
            ));
            assert!(paseo_home_paths_policy::is_valid_windows_path_entry_flags(
                true, false, false
            ));
            assert!(paseo_home_paths_policy::is_valid_junction_target_flags(
                false, false, false, true
            ));
            let mut drive_letters = 0usize;
            for b in 0u8..=u8::MAX {
                if black_box(paseo_home_paths_policy::is_windows_drive_letter_byte(
                    black_box(b),
                )) {
                    drive_letters += 1;
                }
            }
            assert_eq!(black_box(drive_letters), 52);

            // Borrowed path predicates (0 B).
            assert!(same_windows_path(
                black_box(r"\\?\C:\Users\Demo\.paseo\"),
                black_box("c:/users/demo/.paseo"),
            ));
            assert!(is_windows_drive_root(black_box(r"C:\")));
            assert!(!is_windows_drive_root(black_box(SECRET_CANARIES[0])));
            assert!(matches!(
                strip_verbatim_prefix(black_box(r"\\?\C:\Users\Demo\.paseo")),
                Cow::Borrowed(_)
            ));
            assert_eq!(non_blank(black_box(Some(nul_canary.as_str()))), None);

            // Bound PASEO_HOME & HEXU_HOME service checks.
            let probe = HomeProbe {
                has_override: false,
                server_paseo_present: true,
                legacy_paseo_present: false,
                upstream_present: false,
            };
            let conflict = ConflictProbe::default();
            assert_eq!(
                paseo_svc.evaluate(probe, conflict),
                hexu_svc.evaluate_paseo_home(probe, conflict)
            );
            assert_eq!(
                hexu_svc.resolve_source(Some(nul_canary.as_str()), Some("/srv/hexu")),
                HexuHomeSource::HexuHomeEnv
            );

            // Valid-with-canary and adversarial NUL/control env diagnostics into StackFmtBuf + reused String.
            let valid_env = HexuHomeEnv {
                platform: HomePlatform::Unix,
                user_home: &valid_canary_home,
                cwd: "/work/app",
                cli_home: Some(&valid_canary_cli),
                hexu_home: Some(&valid_canary_hexu),
                paseo_home: None,
            };
            let resolved = valid_env.resolve_env_precedence().unwrap();
            assert_eq!(resolved.source(), HomeEnvSource::HexuHome);
            let env_diag = valid_env.diagnose_env();
            assert!(env_diag.is_ok());
            let res_diag = valid_env.diagnose_resolution(probe, conflict);
            assert!(res_diag.allows_write());

            assert!(contains_nul_byte(black_box(nul_canary.as_str())));
            assert!(contains_control_char(black_box(ctrl_canary.as_str())));
            assert_eq!(
                sanitize_env_value(black_box(nul_canary.as_str())),
                Err(HomeEnvErrorKind::ContainsNul)
            );
            assert_eq!(sanitize_optional_env_value(black_box(Some("  "))), Ok(None));
            let nul_err =
                resolve_home_env(Some(&nul_canary), Some("/srv/paseo"), Some("/home/tester"))
                    .unwrap_err();
            assert_eq!(
                nul_err,
                HomeEnvError::new(HomeEnvVar::HexuHome, HomeEnvErrorKind::ContainsNul)
            );
            let ctrl_diag = HomeEnvDiagnostic::evaluate(None, Some(&ctrl_canary), Some("/home/t"));
            let blocked = HomeResolutionDiagnostic::evaluate_env(
                HomePlatform::Windows,
                Some(&nul_canary),
                Some(&ctrl_canary),
                Some(&valid_canary_home),
                HomeProbe::default(),
                ConflictProbe {
                    conflicting_writer_lock: true,
                    ..ConflictProbe::default()
                },
            );
            assert!(blocked.is_blocking());

            stack_buf.clear();
            write!(
                &mut stack_buf,
                "{resolved}|{resolved:?}|{env_diag}|{res_diag}|{nul_err}|{ctrl_diag}|{blocked}|{blocked:?}"
            )
            .unwrap();
            let rendered = stack_buf.as_str();
            assert!(rendered.contains(REDACTED_HOME_VALUE));
            assert_no_canary(rendered, "hexu-home StackFmtBuf");

            reused_str.clear();
            write!(
                &mut reused_str,
                "{resolved}|{resolved:?}|{env_diag}|{res_diag}|{nul_err}|{ctrl_diag}|{blocked}|{blocked:?}"
            )
            .unwrap();
            assert_eq!(reused_str.as_str(), rendered);
            assert_eq!(reused_str.capacity(), reused_cap);
        },
    );
}

// ---------------------------------------------------------------------------
// Crates 18 & 19 / 19: hexu-updates-replacement-api + plugin (non-wasm32)
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn wave5_gate_10_updates_replacement_api_and_plugin_allocate_zero_bytes() {
    assert_allocator_counts_requests();

    let registry = start_core_registry();
    let service: &dyn UpdatesReplacementService = registry
        .lookup("ui", UPDATES_REPLACEMENT)
        .expect("updates.replacement v1 bound");

    let bad_pairs = [
        (
            format!("/opt/{}/bin/hexu", SECRET_CANARIES[4]),
            format!("/opt/{}/bin/../hexu.new", SECRET_CANARIES[0]),
            ReplacementPlatform::Posix,
        ),
        (
            format!("\\\\server\\share\\{}\\hexu.exe", SECRET_CANARIES[1]),
            format!("\\\\server\\share\\{}\\hexu.new", SECRET_CANARIES[2]),
            ReplacementPlatform::WindowsExe,
        ),
        (
            format!("C:\\Users\\{}\\CON.exe", SECRET_CANARIES[5]),
            format!("C:\\Users\\{}\\hexu.new", SECRET_CANARIES[3]),
            ReplacementPlatform::WindowsExe,
        ),
        (
            format!("/bin/hexu\0{}", SECRET_CANARIES[0]),
            "/bin/hexu.new".to_owned(),
            ReplacementPlatform::Posix,
        ),
    ];
    let probes = [
        SlotProbe {
            slot: BackupSlot::Legacy,
            reclaimable: true,
        },
        SlotProbe {
            slot: BackupSlot::Numbered(0),
            reclaimable: true,
        },
    ];
    let candidates = [
        BackupCandidate {
            slot: BackupSlot::Legacy,
            readable: true,
            modified_at: 100,
        },
        BackupCandidate {
            slot: BackupSlot::Numbered(1),
            readable: true,
            modified_at: 200,
        },
    ];

    let mut stack_buf = StackFmtBuf::<2048>::new();
    let mut reused_str = String::with_capacity(2048);
    let reused_cap = reused_str.capacity();

    assert_allocation_free(
        "hexu-updates-replacement-api + plugin kernels, handover, staging, and redacted diagnostics",
        REPLAYS,
        || {
            // Scalar policy kernels across replacement API, plugin, staging, and handover.
            assert!(replacement_api_policy::state_code_valid(0));
            assert!(!replacement_api_policy::state_is_terminal(0));
            assert!(replacement_api_policy::event_code_valid(0));
            let _ = black_box(replacement_plugin_policy::replacement_transition(0, 0));
            let _ = black_box(replacement_api_policy::rollback_outcome_state(6, true));
            assert!(!replacement_api_policy::backup_slot_allocatable(true, true));
            let _ = black_box(replacement_api_policy::compare_backup_slot(
                false, 0, true, 0,
            ));

            for &win_err in &[
                WIN_ERROR_ACCESS_DENIED,
                WIN_ERROR_SHARING_VIOLATION,
                WIN_ERROR_LOCK_VIOLATION,
                2_u32,
            ] {
                for &ms in &[0_u64, RETRY_DEADLINE_MS - 1, RETRY_DEADLINE_MS] {
                    let code = replacement_api_policy::retry_decision_code(win_err, ms);
                    let plug = replacement_plugin_policy::should_retry_rename(win_err, ms);
                    assert_eq!(plug, code == replacement_api_policy::RETRY_DECISION_RETRY);
                    assert_eq!(service.should_retry_rename(win_err, ms), plug);
                }
            }

            assert_eq!(
                replacement_staging_policy::plan_posix_fallback_code(
                    replacement_staging_policy::ERRNO_CLASS_CROSS_DEVICE,
                    false,
                    true,
                ),
                replacement_staging_policy::FALLBACK_RESTAGE_IN_TARGET_DIR
            );
            assert_eq!(
                replacement_staging_policy::rollback_disposition_code(false, true, true, false),
                classify_rollback_disposition(false, true, true, false) as u8
            );
            assert!(replacement_staging_policy::is_valid_backup_slot_index(
                1,
                DEFAULT_NUMBERED_SLOT_COUNT,
            ));

            // Handover scalar policy kernels (split-brain prevention).
            assert!(replacement_handover::phase_code_valid(0));
            assert!(replacement_handover::event_code_valid(0));
            assert!(!replacement_handover::phase_is_post_commit(0));
            assert!(!replacement_handover::phase_is_terminal(0));
            assert!(replacement_handover::is_epoch_strictly_newer(10, 11));
            assert!(replacement_handover::durable_commit_receipt_valid(
                10, 11, 7, 10, 11, 7, 11,
            ));
            assert!(replacement_handover::can_commit_owner_swap(
                true, false, true
            ));
            assert!(replacement_handover::can_commit_owner_swap_with_receipt(
                true, false, 10, 11, 7, 10, 11, 7, 11,
            ));
            assert!(!replacement_handover::can_reactivate_old_owner(
                true, false, true,
            ));
            assert!(!replacement_handover::can_reactivate_old_owner(
                false, true, true,
            ));
            assert!(!replacement_handover::can_report_rollback_fenced(
                true, false, true, true, true,
            ));
            assert!(!replacement_handover::can_report_rollback(true, true, true));
            let obs =
                replacement_handover::resolve_durable_owner_record_code(10, 11, 42, 5, 11, 42, 6);
            let amb =
                replacement_handover::resolve_ambiguous_owner_record_code(10, 11, 42, 5, 11, 42, 6);
            assert!(replacement_handover::owner_resolution_code_valid(obs));
            assert!(replacement_handover::owner_resolution_code_valid(amb));
            let _ = black_box(replacement_handover::handover_next_phase(0, 0));
            let _ = black_box(replacement_handover::can_activate_standby(3, true, true));
            let _ = black_box(replacement_handover::can_standby_run_side_effects(
                4, true, true,
            ));

            // Live FencedHandoverState (confirmed + ambiguous ack-loss resolution).
            let mut confirmed = FencedHandoverState::new(10, 11, 77, 3);
            assert_eq!(confirmed.prepare_standby(), HandoverPhase::StandbyPrepared);
            assert_eq!(confirmed.begin_quiesce(), HandoverPhase::QuiescingOld);
            assert_eq!(
                confirmed.commit_owner_swap(
                    true,
                    false,
                    DurableCommitOutcome::Confirmed(DurableCommitReceipt {
                        epoch: 11,
                        candidate_id: 77,
                        cas_version: 4,
                    }),
                ),
                HandoverPhase::OwnerSwapCommitted
            );
            assert!(confirmed.mark_pending_rebuilt_after_flush());
            let act_phase = confirmed.activate_standby();
            assert_eq!(act_phase, HandoverPhase::StandbyActive);

            let mut ambiguous = FencedHandoverState::new(10, 11, 77, 3);
            let _ = ambiguous.prepare_standby();
            let _ = ambiguous.begin_quiesce();
            let _ = ambiguous.commit_owner_swap(true, false, DurableCommitOutcome::Ambiguous);
            assert!(!ambiguous.can_reactivate_old_owner());
            let amb_res = ambiguous.resolve_ack_loss(DurableOwnerRecord {
                epoch: 11,
                owner_candidate_id: 77,
                cas_version: 4,
            });
            assert_eq!(amb_res, DurableOwnerResolution::StandbyWins);
            assert!(!HandoverEvent::PrepareStandby.as_str().is_empty());

            // Valid & adversarial staging validation + bound service + redacted diagnostics.
            assert!(
                validate_staging_pair(
                    black_box("/opt/hexu/bin/hexu"),
                    black_box("/opt/hexu/bin/hexu.new"),
                    ReplacementPlatform::Posix,
                )
                .is_ok()
            );
            assert_eq!(
                service.select_backup_slot(&probes),
                Some(BackupSlot::Numbered(0))
            );
            assert_eq!(
                service.select_recovery_backup(&candidates),
                Some(BackupSlot::Numbered(1))
            );
            assert_eq!(
                parse_backup_slot_name("hexu", ".hexu.1.old", ReplacementPlatform::Posix),
                Some(BackupSlot::Numbered(1))
            );
            assert!(is_valid_numbered_backup_slot(BackupSlot::Numbered(1), 10));
            let rb_disp: RollbackDisposition =
                classify_rollback_disposition(false, true, true, false);
            let safe_rb = safe_rollback_state(ReplacementState::RestoreOriginal, true);

            stack_buf.clear();
            write!(
                &mut stack_buf,
                "{act_phase}|{amb_res}|{rb_disp:?}|{safe_rb}"
            )
            .unwrap();
            for (target, staged, platform) in &bad_pairs {
                let err = validate_staging_pair(
                    black_box(target.as_str()),
                    black_box(staged.as_str()),
                    *platform,
                )
                .unwrap_err();
                let diag = ReplacementDiagnostic {
                    platform: *platform,
                    state: service
                        .transition(ReplacementState::Start, ReplacementEvent::SlotAllocated),
                    effect: service.effect(ReplacementState::TryHardLink),
                    allocated_slot: service.select_backup_slot(&probes),
                    retry_decision: Some(service.retry_decision(WIN_ERROR_SHARING_VIOLATION, 200)),
                    staging_error: Some(err),
                    posix_fallback: Some(plan_posix_rename_fallback(
                        classify_posix_errno(18),
                        true,
                        true,
                        100,
                    )),
                };
                write!(&mut stack_buf, "|{err}|{err:?}|{diag}|{diag:?}").unwrap();
            }
            let rendered = stack_buf.as_str();
            assert_no_canary(rendered, "hexu-updates-replacement StackFmtBuf");

            reused_str.clear();
            write!(
                &mut reused_str,
                "{act_phase}|{amb_res}|{rb_disp:?}|{safe_rb}"
            )
            .unwrap();
            for (target, staged, platform) in &bad_pairs {
                let err = validate_staging_pair(
                    black_box(target.as_str()),
                    black_box(staged.as_str()),
                    *platform,
                )
                .unwrap_err();
                let diag = ReplacementDiagnostic {
                    platform: *platform,
                    state: service
                        .transition(ReplacementState::Start, ReplacementEvent::SlotAllocated),
                    effect: service.effect(ReplacementState::TryHardLink),
                    allocated_slot: service.select_backup_slot(&probes),
                    retry_decision: Some(service.retry_decision(WIN_ERROR_SHARING_VIOLATION, 200)),
                    staging_error: Some(err),
                    posix_fallback: Some(plan_posix_rename_fallback(
                        classify_posix_errno(18),
                        true,
                        true,
                        100,
                    )),
                };
                write!(&mut reused_str, "|{err}|{err:?}|{diag}|{diag:?}").unwrap();
            }
            assert_eq!(reused_str.as_str(), rendered);
            assert_eq!(reused_str.capacity(), reused_cap);
        },
    );
}
