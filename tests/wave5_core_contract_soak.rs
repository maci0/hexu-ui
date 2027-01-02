#![forbid(unsafe_code)]
#![deny(clippy::all, warnings)]
//! Wave 5 `hexu-ui` Core contract integration and 128-seed SplitMix64 adversarial
//! & secret-canary deterministic simulation test (DST) suite.
//!
//! Exercises every locked `hexu-*` Core crate reachable from `hexu-ui/Cargo.toml`
//! (without requiring any GPU or display windowing), verifying:
//! - Every reachable Anneal scalar policy module and cross-crate API/plugin parity,
//! - Zero secret-canary leakage across every `Display` and `Debug` diagnostic surface,
//! - Bit-exact 64-bit FNV-1a replay determinism across two independent 128-seed passes.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::io;
use std::num::NonZeroU32;

use hexu_activity_api::{
    ACTIVITY_PRESENTATION, ActivityPresentationService, REDACTED_LABEL as ACTIVITY_REDACTED,
    RedactedToolStatus, ToolPhase, WaitTimingInput, policy as activity_api_policy,
    profiler::{
        self as activity_profiler, SpanKind, TimelineTimestampInput, TraceExportFormat,
        inspect_span_label, sanitize_span_label, write_sanitized_span_label,
    },
    profiler_policy as activity_profiler_policy, sanitize_tool_status, write_sanitized_tool_status,
    write_wait_diagnostic,
};
use hexu_activity_presentation_plugin::{
    ActivityPresentationPlugin,
    histogram::{LatencyHistogram, SpanRing, summarize_timeline_latencies},
    histogram_policy as activity_histogram_policy,
    profiler::{derive_profile, export_trace},
};
use hexu_endpoint_api::{
    ConnectionSignal, ConnectionStatus, DirectAuth, DirectEndpointError, ENDPOINT, Endpoint,
    EndpointDisposition, EndpointResolver, MobileDisposition, ParseError, Relay,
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
    is_valid_name, lease_policy as plugin_lease_policy,
    lifecycle::Blocker,
    policy as plugin_policy,
    registry::{Deployment, Instance, Need, Registry},
};
use hexu_provider_api::{
    Execution, Scope,
    account::{ACCOUNT, Account, ContextUsage, QuotaTone},
    circuit_policy as provider_circuit_policy,
    fallback::{
        CircuitBreakerConfig, FailureClass, ProviderCircuitBreaker, parse_retry_after_seconds_ms,
    },
    fallback_policy as provider_fallback_policy,
};
use hexu_provider_plugin::{
    AccountPlugin, FallbackPlugin, REDACTED_PLACEHOLDER as PROVIDER_REDACTED, contains_secret,
    format_chain_health_summary, has_control_chars, is_valid_scope, is_valid_scope_identifier,
    redact_io_error, redact_str, redaction_policy as provider_redaction_policy,
};
use hexu_skills_api::{
    Frontmatter, MAX_UTILIZATION_BPS, REDACTED as SKILLS_REDACTED, SKILLS_CATALOG,
    SkillContextBudget, SkillDocumentView, SkillsCatalogService,
    budget_policy as skills_budget_policy, canonical_skill_name, is_release_skill,
    policy as skills_api_policy,
};
use hexu_skills_catalog_plugin::{
    MAX_DESCRIPTION_BYTES, MAX_FRONTMATTER_BYTES, MAX_FRONTMATTER_LINES, MAX_NAME_BYTES,
    SkillContextEntry, SkillsCatalogPlugin, frontmatter_policy as skills_frontmatter_policy,
    parse_frontmatter_with_stats_into, policy as skills_plugin_policy, rank_skill_context_entries,
    sum_skill_context_stats,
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
use hexu_home_api::{
    ConflictProbe, HexuHomeEnv, HomePlatform, HomeProbe, PASEO_HOME, PaseoHomeService,
    env_policy as home_env_policy, policy as home_api_policy, sanitize_env_value,
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_paseo_home_plugin::{
    PaseoHomePlugin,
    paths::{
        DiskPresence, build_junction_reparse_buffer, merge_windows_path, resolve_layout,
        resolve_with_service,
    },
    paths_policy as paseo_home_paths_policy, policy as paseo_home_plugin_policy,
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_update_api::{
    RedactedUpdateSource, ReleaseChannel as UpdateReleaseChannel, ScheduleDisposition,
    UpdateDecision, UpdateEligibilitySummary, UpdateScheduleSummary,
    default_background_updates_enabled, policy as update_api_policy,
    schedule_policy as update_api_schedule_policy,
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_update_policy_plugin::{
    ClockWindow, DeviceConditions, UpdateEligibilityRequest, UpdatePolicy, UpdateVersion,
    compute_backoff_secs, evaluate_eligibility, evaluate_environment, evaluate_schedule,
    parse_channel, schedule_policy as update_plugin_schedule_policy,
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_updates_replacement_api::{
    BackupCandidate, BackupSlot, ReplacementEvent, ReplacementState, SlotProbe,
    UPDATES_REPLACEMENT, UpdatesReplacementService,
    handover::{
        self as replacement_handover, DurableCommitOutcome, DurableCommitReceipt,
        DurableOwnerRecord, DurableOwnerResolution, FencedHandoverState, HandoverEvent,
        HandoverPhase,
    },
    policy as replacement_api_policy,
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_updates_replacement_plugin::{
    UpdatesReplacementPlugin, policy as replacement_plugin_policy,
    staging::{
        ReplacementDiagnostic, ReplacementPlatform, classify_posix_errno,
        classify_rollback_disposition, is_valid_numbered_backup_slot, parse_backup_slot_name,
        plan_posix_rename_fallback, safe_rollback_state, validate_staging_pair,
    },
    staging_policy as replacement_staging_policy,
};

const SEED_COUNT: u64 = 128;
const POLICY_SAMPLES_PER_SEED: usize = 16;

const FNV1A_64_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_64_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Exact 64-bit FNV-1a streaming hasher for bit-exact replay verification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fnv1a64(u64);

impl Fnv1a64 {
    const fn new() -> Self {
        Self(FNV1A_64_OFFSET_BASIS)
    }

    #[inline]
    fn update_bytes(&mut self, bytes: &[u8]) {
        let mut hash = self.0;
        for &byte in bytes {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(FNV1A_64_PRIME);
        }
        self.0 = hash;
    }

    #[inline]
    fn update_u8(&mut self, v: u8) {
        self.update_bytes(&[v]);
    }

    #[inline]
    fn update_i8(&mut self, v: i8) {
        self.update_bytes(&v.to_le_bytes());
    }

    #[inline]
    fn update_u16(&mut self, v: u16) {
        self.update_bytes(&v.to_le_bytes());
    }

    #[inline]
    fn update_u64(&mut self, v: u64) {
        self.update_bytes(&v.to_le_bytes());
    }

    #[inline]
    fn update_bool(&mut self, v: bool) {
        self.update_u8(u8::from(v));
    }

    #[inline]
    fn update_str(&mut self, s: &str) {
        self.update_u64(s.len() as u64);
        self.update_bytes(s.as_bytes());
    }

    #[inline]
    fn update_ord(&mut self, ord: Ordering) {
        let tag = match ord {
            Ordering::Less => 0u8,
            Ordering::Equal => 1u8,
            Ordering::Greater => 2u8,
        };
        self.update_u8(tag);
    }

    const fn finish(self) -> u64 {
        self.0
    }
}

/// Deterministic SplitMix64 PRNG (zero external dependencies, cross-platform bit-exact).
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9E37_79B9_7F4A_7C15),
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    fn next_u16(&mut self) -> u16 {
        (self.next_u64() >> 48) as u16
    }

    fn next_u8(&mut self) -> u8 {
        (self.next_u64() & 0xFF) as u8
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u64() & 1) != 0
    }

    fn next_i64(&mut self) -> i64 {
        self.next_u64() as i64
    }

    fn next_range(&mut self, upper: usize) -> usize {
        if upper == 0 {
            0
        } else {
            (self.next_u64() as usize) % upper
        }
    }
}

/// Per-seed high-entropy secret canaries injected across every adversarial input.
struct SeedCanaries {
    api_key: String,
    gh_token: String,
    bearer_secret: String,
    relay_pw: String,
    path_secret: String,
    env_secret: String,
    relay_key: [u8; 32],
    relay_key_hex: String,
}

impl SeedCanaries {
    fn from_rng(seed: u64, rng: &mut SplitMix64) -> Self {
        let a = rng.next_u64();
        let b = rng.next_u64();
        let c = rng.next_u64();
        let d = rng.next_u64();
        let mut relay_key = [0u8; 32];
        for chunk in relay_key.as_chunks_mut::<8>().0 {
            *chunk = rng.next_u64().to_le_bytes();
        }
        if relay_key.iter().all(|&byte| byte == 0) {
            relay_key[0] = 0x5A;
        }
        let mut relay_key_hex = String::with_capacity(64);
        for byte in relay_key {
            let _ = write!(&mut relay_key_hex, "{byte:02x}");
        }

        Self {
            api_key: format!("sk-live-canary-{seed:03}-{a:016x}"),
            gh_token: format!("ghp_canary{seed:03}{b:016x}ABCD"),
            bearer_secret: format!("bearerCanaryTok{seed:03}_{c:016x}"),
            relay_pw: format!("rpwCanary{seed:03}_{d:016x}"),
            path_secret: format!("vaultPathCanary{seed:03}_{a:08x}"),
            env_secret: format!("envHomeCanary{seed:03}_{b:08x}"),
            relay_key,
            relay_key_hex,
        }
    }

    fn as_slices(&self) -> [&str; 7] {
        [
            self.api_key.as_str(),
            self.gh_token.as_str(),
            self.bearer_secret.as_str(),
            self.relay_pw.as_str(),
            self.path_secret.as_str(),
            self.env_secret.as_str(),
            self.relay_key_hex.as_str(),
        ]
    }
}

fn assert_no_canary_leak(context: &str, rendered: &str, canaries: &[&str]) {
    let lower = rendered.to_ascii_lowercase();
    for &canary in canaries {
        assert!(!canary.is_empty(), "empty canary in {context}");
        assert!(
            !rendered.contains(canary),
            "secret canary `{canary}` leaked in {context}: {rendered}"
        );
        let canary_lower = canary.to_ascii_lowercase();
        assert!(
            !lower.contains(&canary_lower),
            "case-folded secret canary `{canary}` leaked in {context}: {rendered}"
        );
    }
}

fn check_display_and_debug<T: fmt::Display + fmt::Debug>(
    context: &str,
    value: &T,
    canaries: &[&str],
    hasher: &mut Fnv1a64,
) {
    let displayed = format!("{value}");
    let debugged = format!("{value:?}");
    assert_no_canary_leak(&format!("{context} (Display)"), &displayed, canaries);
    assert_no_canary_leak(&format!("{context} (Debug)"), &debugged, canaries);
    hasher.update_str(&displayed);
    hasher.update_str(&debugged);
}

fn check_debug_only<T: fmt::Debug>(
    context: &str,
    value: &T,
    canaries: &[&str],
    hasher: &mut Fnv1a64,
) {
    let debugged = format!("{value:?}");
    assert_no_canary_leak(&format!("{context} (Debug)"), &debugged, canaries);
    hasher.update_str(&debugged);
}

// ---------------------------------------------------------------------------
// Live host plugin mirroring `hexu-ui/src/core_services.rs`
// ---------------------------------------------------------------------------

struct TestUiHost;

impl Plugin for TestUiHost {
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
        context.require(PASEO_HOME)?;
        Ok(Exports::default())
    }
}

#[cfg(not(target_arch = "wasm32"))]
const CORE_TEST_PROFILE: &str = r#"{
  "pins": ["ui"],
  "instances": [
    { "id": "skills", "plugin": "skills-catalog", "provides": { "skills.catalog": 1 } },
    { "id": "files", "plugin": "files-presentation", "provides": { "files.presentation": 1 } },
    { "id": "activity", "plugin": "activity-presentation", "provides": { "activity.presentation": 1 } },
    { "id": "account", "plugin": "provider-account", "provides": { "provider.account": 1 } },
    { "id": "selection", "plugin": "updates-selection", "provides": { "updates.selection": 1 } },
    { "id": "replacement", "plugin": "updates-replacement", "provides": { "updates.replacement": 1 } },
    { "id": "endpoint", "plugin": "endpoint", "provides": { "connectivity.endpoint": 1 } },
    { "id": "paseo-home", "plugin": "paseo-home", "provides": { "host.paseo-home": 1 } },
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
        "host.paseo-home": { "version": 1 }
      }
    }
  ]
}"#;

#[cfg(target_arch = "wasm32")]
const CORE_TEST_PROFILE: &str = r#"{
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
        serde_json::from_str(CORE_TEST_PROFILE).expect("valid embedded profile");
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
    catalog.register(TestUiHost).unwrap();
    catalog
        .start(profile)
        .expect("core plugin registry must bind cleanly")
}

// ---------------------------------------------------------------------------
// Domain 1: hexu-plugin-api (policy, lease_policy, Deployment/Registry/Host)
// ---------------------------------------------------------------------------

fn soak_plugin_api(rng: &mut SplitMix64, canaries: &SeedCanaries, hasher: &mut Fnv1a64) {
    let slices = canaries.as_slices();
    for _ in 0..POLICY_SAMPLES_PER_SEED {
        let prov = rng.next_u32();
        let req = rng.next_u32();
        let vm = plugin_policy::version_matches(prov, req);
        assert_eq!(vm, prov == req);
        hasher.update_bool(vm);

        let has_explicit = rng.next_bool();
        let explicit_matched = rng.next_bool();
        let candidates = rng.next_u8() % 4;
        let optional = rng.next_bool();
        let sel = plugin_policy::select_provider_disposition(
            has_explicit,
            explicit_matched,
            candidates,
            optional,
        );
        assert!(sel <= plugin_policy::SELECT_AMBIGUOUS);
        hasher.update_u8(sel);

        let active = rng.next_bool();
        let draining = rng.next_bool();
        let pinned = rng.next_bool();
        let has_deps = rng.next_bool();
        let has_leases = rng.next_bool();

        let avail = plugin_policy::slot_available(active, draining);
        if draining || !active {
            assert!(!avail);
        }
        let drain_ok = plugin_policy::can_begin_drain(active, pinned, has_deps);
        let unload_ok = plugin_policy::can_unload(active, pinned, has_deps, has_leases);
        let mask = plugin_policy::unload_blocker_mask(active, pinned, has_deps, has_leases);
        assert_eq!(unload_ok, mask == 0);
        if pinned || has_deps || has_leases || !active {
            assert!(!unload_ok);
        }
        hasher.update_bool(avail);
        hasher.update_bool(drain_ok);
        hasher.update_bool(unload_ok);
        hasher.update_u8(mask);

        let wasm_disp = plugin_policy::wasm_discovery_disposition(
            rng.next_bool(),
            rng.next_bool(),
            rng.next_u64() % 4,
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );
        assert!(wasm_disp <= plugin_policy::WASM_ACCEPT);
        hasher.update_u8(wasm_disp);

        let b = rng.next_u8();
        let valid_byte = plugin_lease_policy::is_valid_name_byte(b);
        let valid_ver = plugin_lease_policy::is_valid_contract_version(prov);
        assert_eq!(valid_ver, prov != 0);
        let lease_disp = plugin_lease_policy::lease_release_disposition(
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );
        assert!(lease_disp <= plugin_lease_policy::LEASE_RELEASE_STALE);

        let dep_count = usize::from(has_deps);
        let lease_count = usize::from(has_leases);
        let slot_unload = plugin_lease_policy::can_unload_slot(pinned, dep_count, lease_count);
        assert_eq!(
            slot_unload,
            plugin_policy::can_unload(true, pinned, has_deps, has_leases)
        );
        hasher.update_bool(valid_byte);
        hasher.update_bool(valid_ver);
        hasher.update_u8(lease_disp);
        hasher.update_bool(slot_unload);
    }

    // Secret-canary tainted Deployment errors must never leak raw names/secrets.
    let bad_name = format!("bad\0{} name", canaries.api_key);
    assert!(!is_valid_name(&bad_name));
    let invalid_dep = Deployment {
        instances: vec![Instance {
            id: bad_name.clone(),
            plugin: canaries.gh_token.clone(),
            provides: BTreeMap::new(),
            needs: BTreeMap::new(),
        }],
        pins: BTreeSet::new(),
    };
    let plan_err = invalid_dep.resolve().unwrap_err();
    check_display_and_debug("plugin PlanError::InvalidName", &plan_err, &slices, hasher);
    let plan_diag = plan_err.diagnostic();
    check_display_and_debug(
        "plugin ResolutionDiagnostic::InvalidName",
        &plan_diag,
        &slices,
        hasher,
    );
    assert!(format!("{plan_err}").contains(PLUGIN_REDACTED));

    // Missing provider with canary-tainted consumer/service/provider.
    let missing_dep = Deployment {
        instances: vec![Instance {
            id: format!("c-{}", canaries.bearer_secret.to_ascii_lowercase()),
            plugin: "p".to_string(),
            provides: BTreeMap::new(),
            needs: BTreeMap::from([(
                format!("svc.{}", canaries.env_secret.to_ascii_lowercase()),
                Need {
                    version: NonZeroU32::new(1).unwrap(),
                    provider: Some(format!("prov-{}", canaries.relay_pw.to_ascii_lowercase())),
                    optional: false,
                },
            )]),
        }],
        pins: BTreeSet::new(),
    };
    let missing_err = missing_dep.resolve().unwrap_err();
    check_display_and_debug("plugin PlanError::Missing", &missing_err, &slices, hasher);
    check_display_and_debug(
        "plugin ResolutionDiagnostic::Missing",
        &missing_err.diagnostic(),
        &slices,
        hasher,
    );

    // Unknown pin with canary-tainted pin name.
    let pin_dep = Deployment {
        instances: vec![Instance {
            id: "alpha".to_string(),
            plugin: "alpha-p".to_string(),
            provides: BTreeMap::new(),
            needs: BTreeMap::new(),
        }],
        pins: BTreeSet::from([format!("pin-{}", canaries.path_secret.to_ascii_lowercase())]),
    };
    let pin_err = pin_dep.resolve().unwrap_err();
    check_display_and_debug("plugin PlanError::UnknownPin", &pin_err, &slices, hasher);
}

// ---------------------------------------------------------------------------
// Domain 2: hexu-skills-api + hexu-skills-catalog-plugin
// ---------------------------------------------------------------------------

fn soak_skills(
    service: &dyn SkillsCatalogService,
    rng: &mut SplitMix64,
    canaries: &SeedCanaries,
    hasher: &mut Fnv1a64,
) {
    let slices = canaries.as_slices();
    for _ in 0..POLICY_SAMPLES_PER_SEED {
        let a_bytes = rng.next_u64() % 1_000_000;
        let b_bytes = rng.next_u64() % 1_000_000;
        let a_tok = skills_api_policy::estimate_tokens_from_bytes(a_bytes);
        let b_tok = skills_api_policy::estimate_tokens_from_bytes(b_bytes);
        let sum_a = skills_api_policy::saturating_add_u64(a_bytes, b_bytes);
        let sum_b = skills_budget_policy::saturating_add_bytes(a_bytes, b_bytes);
        assert_eq!(sum_a, sum_b);

        let ord_ab = skills_api_policy::cmp_context_desc_order(a_tok, a_bytes, b_tok, b_bytes);
        let ord_ba = skills_api_policy::cmp_context_desc_order(b_tok, b_bytes, a_tok, a_bytes);
        assert_eq!(ord_ab, -ord_ba);

        let empty = skills_api_policy::stats_is_empty(a_bytes, a_tok, b_bytes, b_tok);
        assert_eq!(
            empty,
            a_bytes == 0 && a_tok == 0 && b_bytes == 0 && b_tok == 0
        );

        let limit = rng.next_u64() % 500_000;
        let util = skills_budget_policy::utilization_bps(a_bytes, limit);
        assert!(util <= MAX_UTILIZATION_BPS);
        let fits = skills_budget_policy::budget_fits(a_bytes, limit, b_bytes % 32, 16);
        let sat = skills_budget_policy::is_counter_saturated(if rng.next_bool() {
            u64::MAX
        } else {
            a_bytes
        });

        let tr = skills_plugin_policy::frontmatter_transition(
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );
        let clamped = skills_frontmatter_policy::clamp_scan_bytes(
            (a_bytes as usize) % (MAX_FRONTMATTER_BYTES * 2),
            MAX_FRONTMATTER_BYTES,
        );
        assert!(clamped <= MAX_FRONTMATTER_BYTES);
        let line_idx = (b_bytes as usize) % (MAX_FRONTMATTER_LINES + 16);
        let hit_nul = rng.next_bool();
        let can_scan =
            skills_frontmatter_policy::can_scan_next_line(line_idx, MAX_FRONTMATTER_LINES, hit_nul);
        if hit_nul || line_idx >= MAX_FRONTMATTER_LINES {
            assert!(!can_scan);
        }
        let cur_len = (a_bytes as usize) % (MAX_NAME_BYTES + 32);
        let inc_len = (b_bytes as usize) % 256;
        let app_len =
            skills_frontmatter_policy::bounded_append_len(cur_len, inc_len, MAX_NAME_BYTES);
        assert!(cur_len.min(MAX_NAME_BYTES) + app_len <= MAX_NAME_BYTES);
        let nul_flag = skills_frontmatter_policy::is_nul_byte(rng.next_u8());

        hasher.update_u64(a_tok);
        hasher.update_u64(sum_a);
        hasher.update_i8(ord_ab);
        hasher.update_u16(util);
        hasher.update_bool(fits);
        hasher.update_bool(sat);
        hasher.update_u8(tr);
        hasher.update_u64(clamped as u64);
        hasher.update_bool(can_scan);
        hasher.update_u64(app_len as u64);
        hasher.update_bool(nul_flag);
    }

    // Secret-canary tainted frontmatter and document views.
    let raw_md = format!(
        "---\nname: \"{}\"\ndescription: >-\n  secret {} and {}\nmetadata:\n  version: \"{}\"\n---\n# Instructions\nBearer {}\n",
        if rng.next_bool() {
            "paseo-tidy"
        } else {
            canaries.api_key.as_str()
        },
        canaries.gh_token,
        canaries.bearer_secret,
        canaries.relay_pw,
        canaries.env_secret
    );
    let mut fm = Frontmatter::with_capacity(MAX_NAME_BYTES, MAX_DESCRIPTION_BYTES.min(512), 64);
    let path_str = format!("/home/{}/skills/SKILL.md", canaries.path_secret);
    let stats = parse_frontmatter_with_stats_into(service, &path_str, &raw_md, &mut fm);
    let svc_fm = service.parse_frontmatter(&raw_md);
    assert_eq!(fm, svc_fm);
    assert_eq!(canonical_skill_name("paseo-tidy"), "hexu-tidy");
    hasher.update_bool(is_release_skill(fm.canonical_name()));

    let fm_redacted = fm.redacted_summary();
    check_display_and_debug(
        "skills RedactedFrontmatterSummary",
        &fm_redacted,
        &slices,
        hasher,
    );
    assert!(format!("{fm_redacted}").contains(SKILLS_REDACTED) || fm_redacted.name_bytes() > 0);

    let doc_view = SkillDocumentView::from_frontmatter(&fm, &path_str, &raw_md);
    let ctx_redacted = doc_view.redacted_summary();
    check_display_and_debug(
        "skills RedactedContextSummary",
        &ctx_redacted,
        &slices,
        hasher,
    );

    let budget = SkillContextBudget {
        max_catalog_metadata_bytes: Some(512),
        max_catalog_metadata_tokens: Some(128),
        max_total_bytes: Some(2048),
        max_total_tokens: Some(512),
    };
    let budgeted = ctx_redacted.with_budget(budget);
    check_display_and_debug(
        "skills RedactedBudgetedContextSummary",
        &budgeted,
        &slices,
        hasher,
    );

    let mut entries = [
        SkillContextEntry::from_frontmatter(&fm, &path_str, &raw_md),
        SkillContextEntry::from_slices("hexu-release", "desc", "/a/SKILL.md", "body"),
    ];
    rank_skill_context_entries(&mut entries);
    let summed = sum_skill_context_stats([stats, entries[1].stats]);
    hasher.update_u64(summed.total_bytes());
    hasher.update_u64(summed.total_tokens());
    hasher.update_bool(summed.fits_budget(budget));
}

// ---------------------------------------------------------------------------
// Domain 3: hexu-files-api + hexu-files-presentation-plugin
// ---------------------------------------------------------------------------

fn soak_files(
    service: &dyn FilesPresentationService,
    rng: &mut SplitMix64,
    canaries: &SeedCanaries,
    hasher: &mut Fnv1a64,
) {
    let slices = canaries.as_slices();
    for _ in 0..POLICY_SAMPLES_PER_SEED {
        let a_dir = rng.next_bool();
        let b_dir = rng.next_bool();
        let r_a = files_api_policy::entry_class_rank(a_dir);
        let r_b = files_api_policy::entry_class_rank(b_dir);
        assert_eq!(files_api_policy::entry_class_is_dir(r_a), a_dir);
        assert_eq!(files_api_policy::entry_class_is_file(r_a), !a_dir);

        let cmp_api = files_api_policy::compare_entry_class(a_dir, b_dir);
        let cmp_rank = files_api_policy::compare_entry_class_rank(r_a, r_b);
        let cmp_plug = files_plugin_policy::compare_entry_class(a_dir, b_dir);
        assert_eq!(cmp_api, cmp_rank);
        assert_eq!(cmp_api, cmp_plug);
        assert_eq!(
            cmp_api,
            -files_api_policy::compare_entry_class(b_dir, a_dir)
        );

        let ba = rng.next_u8();
        let bb = rng.next_u8();
        let fb = files_plugin_policy::compare_folded_byte(ba, bb);
        assert_eq!(fb, -files_plugin_policy::compare_folded_byte(bb, ba));

        let is_sep = files_label_policy::is_path_separator_byte(ba);
        assert_eq!(is_sep, ba == b'/' || ba == b'\\');
        let starts_dot = rng.next_bool();
        let is_dot = rng.next_bool();
        let is_dotdot = rng.next_bool();
        let hidden = files_label_policy::is_hidden_dotfile_flags(starts_dot, is_dot, is_dotdot);
        if is_dot || is_dotdot {
            assert!(!hidden);
        }
        let rank_cmp = files_label_policy::compare_entry_rank(a_dir, b_dir, fb, fb);

        let cp = match rng.next_range(5) {
            0 => 0x0000,
            1 => 0x202E, // RLO bidi override
            2 => 0x2066, // LRI bidi isolate
            3 => 0x001F,
            _ => u32::from(ba),
        };
        let bidi = files_path_policy::is_bidi_control_scalar(cp);
        let ctrl = files_path_policy::is_nul_or_control_scalar(cp);
        let within =
            files_path_policy::is_within_length_cap(usize::from(ba) * 2, MAX_ENTRY_LABEL_BYTES);
        let haz = files_path_policy::primary_hazard_code(
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );
        assert!(haz <= files_path_policy::HAZARD_RESERVED_DOS);

        hasher.update_i8(cmp_api);
        hasher.update_i8(fb);
        hasher.update_i8(rank_cmp);
        hasher.update_bool(is_sep);
        hasher.update_bool(hidden);
        hasher.update_bool(bidi);
        hasher.update_bool(ctrl);
        hasher.update_bool(within);
        hasher.update_u8(haz);
    }

    // Live FilesPresentationService ordering invariants.
    let ord_dir_file = service.compare_classified(
        EntryClass::from_is_dir(true),
        "zeta",
        EntryClass::from_is_dir(false),
        "alpha",
    );
    assert_eq!(ord_dir_file, Ordering::Less);
    let ord_names = service.compare_names("Alpha", "alpha");
    hasher.update_ord(ord_dir_file);
    hasher.update_ord(ord_names);
    assert!(contains_path_separator("a/b"));
    assert!(is_hidden_dotfile(".env"));
    assert!(!is_hidden_dotfile(".."));

    // Hazardous canary-tainted labels and paths must redact cleanly without leaking canaries.
    let bad_labels = [
        format!("\0{}", canaries.api_key),
        format!("{}\u{202E}txt", canaries.gh_token),
        format!("../{}", canaries.path_secret),
        format!("\\\\?\\{}", canaries.env_secret),
        format!("CON.{}", canaries.bearer_secret),
        format!(
            "{}{}",
            "x".repeat(MAX_ENTRY_LABEL_BYTES + 1),
            canaries.relay_pw
        ),
    ];
    for label in &bad_labels {
        assert!(inspect_entry_label(label).is_err());
        let hazards = inspect_entry_label_hazards(label, MAX_ENTRY_LABEL_BYTES);
        assert!(!hazards.is_clean());
        let red = sanitize_entry_label(label);
        assert!(red.is_redacted());
        assert_eq!(red.as_str(), FILES_REDACTED);
        check_display_and_debug("files RedactedLabel", &red, &slices, hasher);
        check_debug_only("files PathHazards", &hazards, &slices, hasher);
        if let Some(viol) = hazards.primary_violation() {
            check_display_and_debug("files PathViolation", &viol, &slices, hasher);
        }
        let mut streamed = String::new();
        write_sanitized_label(label, MAX_ENTRY_LABEL_BYTES, &mut streamed).unwrap();
        assert_no_canary_leak("files write_sanitized_label", &streamed, &slices);
        hasher.update_str(&streamed);
    }

    let bad_paths = [
        format!("a/../{}", canaries.path_secret),
        format!("/abs/{}", canaries.api_key),
        format!("\\\\server\\share\\{}", canaries.gh_token),
        format!("dir/{}\x07/file", canaries.bearer_secret),
        format!("dir/\u{2066}{}/file", canaries.env_secret),
        format!("dir/NUL/{}", canaries.relay_pw),
        format!("a/{}", "y".repeat(MAX_RELATIVE_PATH_BYTES + 8)),
    ];
    for path in &bad_paths {
        assert!(inspect_relative_path(path).is_err());
        let hazards = inspect_relative_path_hazards(path, MAX_RELATIVE_PATH_BYTES);
        assert!(!hazards.is_clean());
        let red: RedactedPath<'_> = sanitize_relative_path(path);
        assert!(red.is_redacted());
        assert_eq!(red.as_str(), FILES_REDACTED);
        check_display_and_debug("files RedactedPath", &red, &slices, hasher);
        let mut streamed = String::new();
        write_sanitized_path(path, MAX_RELATIVE_PATH_BYTES, &mut streamed).unwrap();
        assert_no_canary_leak("files write_sanitized_path", &streamed, &slices);
        hasher.update_str(&streamed);
    }

    // Explicit redacted constructors also checked.
    let explicit_red = RedactedLabel::new(&bad_labels[0]);
    assert!(explicit_red.is_redacted());
    assert!(PathHazards::NONE.is_clean());
}

// ---------------------------------------------------------------------------
// Domain 4: hexu-activity-api + hexu-activity-presentation-plugin
// ---------------------------------------------------------------------------

fn soak_activity(
    service: &dyn ActivityPresentationService,
    rng: &mut SplitMix64,
    canaries: &SeedCanaries,
    hasher: &mut Fnv1a64,
) {
    let slices = canaries.as_slices();
    let mut hist = LatencyHistogram::new();

    for _ in 0..POLICY_SAMPLES_PER_SEED {
        let disp = activity_api_policy::compute_disposition(
            rng.next_bool(),
            rng.next_u64() % 16,
            rng.next_u64() % 16,
            rng.next_bool(),
        );
        assert!(disp <= activity_api_policy::DISPOSITION_RECOMPUTE_FROM_TIMELINE);

        let start_ms = rng.next_i64() % 1_000_000;
        let end_ms = start_ms.saturating_add((rng.next_i64() % 500_000) - 50_000);
        let now_ms = start_ms.saturating_add((rng.next_i64() % 500_000) - 50_000);
        let dur_us =
            activity_api_policy::span_duration_us(start_ms, rng.next_bool(), end_ms, now_ms);
        let child_start = start_ms.saturating_add((rng.next_i64() % 200_000) - 25_000);
        let child_end = child_start.saturating_add((rng.next_i64() % 200_000).abs());
        let overlap =
            activity_api_policy::clamped_child_overlap_us(start_ms, end_ms, child_start, child_end);
        let self_us = activity_api_policy::self_time_us(dur_us, overlap);
        assert!(self_us <= dur_us);

        let phase = rng.next_u8() % 8;
        let p_rank = activity_api_policy::tool_phase_rank(phase);
        let p_active = activity_api_policy::tool_phase_is_active(phase);
        let p_term = activity_api_policy::tool_phase_is_terminal(phase);
        assert!(!(p_active && p_term));

        let ts_us = rng.next_u64();
        let base_us = rng.next_u64();
        let off_us = activity_profiler_policy::saturating_offset_us(ts_us, base_us);
        let add_us = activity_profiler_policy::saturating_add_duration_us(dur_us, overlap);
        let p_ov = activity_profiler_policy::clamped_child_overlap_us(
            100,
            10_000,
            ts_us % 15_000,
            (ts_us % 15_000).saturating_add(base_us % 5_000),
        );
        let forb = activity_profiler_policy::is_forbidden_span_label_byte(rng.next_u8());

        // Histogram Anneal scalar policy invariants.
        let sample_us = rng.next_u64() % 10_000_000_000;
        let b_idx = activity_histogram_policy::bucket_index(sample_us);
        assert!(b_idx < activity_histogram_policy::NUM_BUCKETS);
        let lo = activity_histogram_policy::bucket_lower_bound(b_idx);
        let hi = activity_histogram_policy::bucket_upper_bound(b_idx);
        assert!(lo <= sample_us && sample_us <= hi);
        hist.record(sample_us);

        let rank = activity_histogram_policy::percentile_rank(
            (rng.next_u64() % 10_000).max(1),
            rng.next_u16() % 1_050,
        );

        hasher.update_u8(disp);
        hasher.update_u64(dur_us);
        hasher.update_u64(overlap);
        hasher.update_u64(self_us);
        hasher.update_u8(p_rank);
        hasher.update_u64(off_us);
        hasher.update_u64(add_us);
        hasher.update_u64(p_ov);
        hasher.update_bool(forb);
        hasher.update_u64(b_idx as u64);
        hasher.update_u64(rank);
    }

    let hist_summary = hist.summary();
    check_debug_only("activity LatencySummary", &hist_summary, &slices, hasher);

    // Live ActivityPresentationService wait projection + canary-tainted raw tool statuses.
    let wait_input = WaitTimingInput {
        now_secs: rng.next_i64() % 1_000_000,
        start_ms: Some(rng.next_i64() % 1_000_000_000),
        row_ts_secs: Some(rng.next_i64() % 1_000_000),
        last_update_ms: Some(rng.next_i64() % 1_000_000_000),
        live: rng.next_bool(),
    };
    let wait_proj = service.project_wait(wait_input);
    let mut wait_diag = String::new();
    write_wait_diagnostic(wait_proj, &mut wait_diag).unwrap();
    assert_no_canary_leak("activity write_wait_diagnostic", &wait_diag, &slices);
    hasher.update_str(&wait_diag);

    let secret_status = format!(
        "running?token={}&key={}",
        canaries.api_key, canaries.gh_token
    );
    let red_status: RedactedToolStatus = sanitize_tool_status(&secret_status);
    assert!(red_status.is_redacted());
    assert_eq!(red_status.as_str(), ACTIVITY_REDACTED);
    assert_eq!(
        service.classify_tool_phase(&secret_status),
        ToolPhase::Unknown
    );
    check_display_and_debug("activity RedactedToolStatus", &red_status, &slices, hasher);
    let mut streamed_status = String::new();
    write_sanitized_tool_status(&secret_status, &mut streamed_status).unwrap();
    assert_no_canary_leak(
        "activity write_sanitized_tool_status",
        &streamed_status,
        &slices,
    );

    // Hazardous span labels (control char, NUL, bidi, oversized) must redact cleanly.
    let bad_span_labels = [
        format!("shell\0{}", canaries.api_key),
        format!("mcp\n{}", canaries.gh_token),
        format!("tool\u{202E}{}", canaries.bearer_secret),
        format!(
            "{}{}",
            "z".repeat(activity_profiler::MAX_SPAN_LABEL_BYTES + 4),
            canaries.env_secret
        ),
    ];
    for raw_label in &bad_span_labels {
        assert!(inspect_span_label(raw_label).is_err());
        let san = sanitize_span_label(raw_label);
        assert!(san.is_redacted());
        assert_eq!(san.as_str(), ACTIVITY_REDACTED);
        check_display_and_debug("activity SanitizedSpanLabel", &san, &slices, hasher);
        let mut buf = String::new();
        write_sanitized_span_label(raw_label, &mut buf).unwrap();
        assert_no_canary_leak("activity write_sanitized_span_label", &buf, &slices);
        hasher.update_str(&buf);
    }

    // Derive full profile + trace export + SpanRing with hazardous labels.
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
    for input in &raw_inputs {
        check_debug_only(
            "activity TimelineInputDiagnostic",
            &input.diagnostic(),
            &slices,
            hasher,
        );
    }
    let timeline = derive_profile(42, 2_000, &raw_inputs);
    check_debug_only(
        "activity TimelineDiagnostic",
        &timeline.diagnostic(),
        &slices,
        hasher,
    );
    for span in &timeline.spans {
        check_debug_only(
            "activity SpanDiagnostic",
            &span.diagnostic(),
            &slices,
            hasher,
        );
    }
    let _ = summarize_timeline_latencies(&timeline);
    let speedscope = export_trace(&timeline, TraceExportFormat::SpeedscopeJson);
    let chrome = export_trace(&timeline, TraceExportFormat::ChromeTraceJson);
    hasher.update_u64(speedscope.len() as u64);
    hasher.update_u64(chrome.len() as u64);

    let mut ring: SpanRing<8> = SpanRing::new();
    let _ = ring.complete_span(
        1,
        None,
        SpanKind::ToolMcp,
        "safe-tool",
        1_000,
        Some(1_250),
        1_250,
    );
    hasher.update_u64(ring.len() as u64);
}

// ---------------------------------------------------------------------------
// Domain 5: hexu-provider-api + hexu-provider-plugin
// ---------------------------------------------------------------------------

fn soak_provider(
    account: &dyn Account,
    rng: &mut SplitMix64,
    canaries: &SeedCanaries,
    hasher: &mut Fnv1a64,
) {
    let slices = canaries.as_slices();
    for _ in 0..POLICY_SAMPLES_PER_SEED {
        let req_ms = rng.next_u64() % 1_000_000;
        let min_ms = rng.next_u64() % 1_000;
        let max_ms = min_ms.saturating_add(rng.next_u64() % 60_000);
        let hard_cap = 300_000u64;
        let clamped =
            provider_circuit_policy::clamp_retry_after_ms(req_ms, min_ms, max_ms, hard_cap);
        assert!(clamped <= hard_cap);

        let can_probe = provider_circuit_policy::can_acquire_half_open_probe(
            rng.next_u32() % 5,
            2,
            rng.next_u32() % 6,
            4,
            rng.next_u32() % 10,
            8,
        );
        let now_ms = rng.next_u64() % 10_000_000;
        let deadline = provider_circuit_policy::cooldown_deadline_ms(now_ms, clamped);
        let elapsed = provider_circuit_policy::is_cooldown_elapsed(
            now_ms.saturating_add(rng.next_u64() % 100_000),
            deadline,
        );

        let stream_started = rng.next_bool();
        let failure_class = rng.next_u8() % 8;
        let has_next = rng.next_bool();
        let remaining = rng.next_u16() % 4;
        let action = provider_fallback_policy::fallback_transition(
            stream_started,
            failure_class,
            has_next,
            remaining,
        );
        if stream_started {
            assert_eq!(action, provider_fallback_policy::ACTION_FAIL_TERMINAL);
        }
        let next_idx = provider_fallback_policy::next_provider_index(rng.next_u16() % 4, 4, action);

        let cp = if rng.next_bool() {
            0x202E
        } else {
            u32::from(rng.next_u8())
        };
        let forb_cp = provider_redaction_policy::is_forbidden_control_or_bidi_scalar(cp);
        let valid_scope_b = provider_redaction_policy::is_valid_scope_id_byte(rng.next_u8());
        let should_red =
            provider_redaction_policy::should_redact_field(rng.next_bool(), rng.next_bool());
        let scope_ok = provider_redaction_policy::scope_identifier_permitted(
            rng.next_range(300),
            256,
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );

        hasher.update_u64(clamped);
        hasher.update_bool(can_probe);
        hasher.update_u64(deadline);
        hasher.update_bool(elapsed);
        hasher.update_u8(action);
        hasher.update_u16(next_idx);
        hasher.update_bool(forb_cp);
        hasher.update_bool(valid_scope_b);
        hasher.update_bool(should_red);
        hasher.update_bool(scope_ok);
    }

    // Live ProviderCircuitBreaker + FallbackPlugin routing & health snapshot summary.
    let plugin = FallbackPlugin;
    let mut breaker = ProviderCircuitBreaker::new(3, CircuitBreakerConfig::new_default());
    let mut route = plugin.start_route(&mut breaker, 3, 1_000);
    let wire_err = format!("rate_limit_exceeded: {}", canaries.api_key);
    let _decision = plugin.route_wire_failure(
        &mut route,
        &mut breaker,
        Some(429),
        Some(&wire_err),
        Some("15"),
        1_100,
    );
    let parsed_retry = parse_retry_after_seconds_ms("120", 1_000, 60_000);
    assert!(parsed_retry.is_some());
    let snap = plugin.health_snapshot(&breaker, 1_200);
    let mut summary_buf = String::new();
    format_chain_health_summary(&snap, &mut summary_buf).unwrap();
    assert_no_canary_leak(
        "provider ChainHealthSnapshot summary",
        &summary_buf,
        &slices,
    );
    check_debug_only("provider ChainHealthSnapshot", &snap, &slices, hasher);
    hasher.update_str(&summary_buf);

    // Live AccountPlugin quota_tone + format_tokens + format_context.
    let tone = account.quota_tone(match rng.next_range(4) {
        0 => 15.0,
        1 => 75.0,
        2 => 95.0,
        _ => f64::NAN,
    });
    let tone_tag = match tone {
        None => 0u8,
        Some(QuotaTone::Normal) => 1u8,
        Some(QuotaTone::Warning) => 2u8,
        Some(QuotaTone::Danger) => 3u8,
    };
    hasher.update_u8(tone_tag);
    let mut tok_buf = String::new();
    account
        .format_tokens(Some(rng.next_u64() % 2_000_000), &mut tok_buf)
        .unwrap();
    account
        .format_context(
            ContextUsage {
                used_tokens: Some(42_000),
                capacity_tokens: Some(200_000),
            },
            &mut tok_buf,
        )
        .unwrap();
    hasher.update_str(&tok_buf);

    // Zero secret-canary leakage on provider redaction surfaces.
    let secret_payloads = [
        canaries.api_key.clone(),
        canaries.gh_token.clone(),
        format!("Authorization: Bearer {}", canaries.bearer_secret),
        format!("password={}", canaries.relay_pw),
        format!("api_key: {}", canaries.env_secret),
        format!("bad\u{202E}{}", canaries.path_secret),
    ];
    for payload in &secret_payloads {
        assert!(contains_secret(payload) || has_control_chars(payload));
        let redacted = redact_str(payload);
        assert_eq!(redacted, PROVIDER_REDACTED);
        assert_no_canary_leak("provider redact_str", redacted, &slices);

        let err = redact_io_error(io::Error::other(payload.clone()));
        check_display_and_debug("provider redact_io_error", &err, &slices, hasher);
        assert!(!is_valid_scope_identifier(payload));
        let scope = Scope {
            account: payload,
            provider: "openai",
            host: "api.example.com",
            model: "gpt",
            execution: Execution::Cloud,
        };
        assert!(!is_valid_scope(scope));
    }

    // Exercise FailureClass classification codes.
    assert_eq!(
        FailureClass::from_http_status(429, false),
        Some(FailureClass::RateLimit429)
    );
}

// ---------------------------------------------------------------------------
// Domain 6: hexu-updates-selection-api + hexu-updates-selection-plugin
// ---------------------------------------------------------------------------

fn soak_updates_selection(
    service: &dyn UpdatesSelectionService,
    rng: &mut SplitMix64,
    canaries: &SeedCanaries,
    hasher: &mut Fnv1a64,
) {
    let slices = canaries.as_slices();
    for _ in 0..POLICY_SAMPLES_PER_SEED {
        let b = rng.next_u8();
        let safe_a = updates_sel_api_policy::is_safe_tag_byte(b);
        let safe_b = updates_sel_diag_policy::is_safe_tag_byte(b);
        assert_eq!(safe_a, safe_b);

        let draft = rng.next_bool();
        let prerelease = rng.next_bool();
        let has_asset = rng.next_bool();
        let ch = rng.next_u8() % 3;
        let elig = updates_sel_api_policy::candidate_eligible(draft, prerelease, has_asset, ch);
        let rej = updates_sel_diag_policy::classify_candidate_rejection(
            draft,
            has_asset,
            prerelease,
            ch == updates_sel_api_policy::CHANNEL_PRERELEASE,
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );
        assert!(rej <= updates_sel_diag_policy::REJECT_INVALID_VERSION);

        let feed = rng.next_u8() % 2;
        let outcome = rng.next_u8() % 4;
        let act_api = updates_sel_api_policy::next_asset_action_code(feed, outcome);
        let act_plug = updates_sel_plugin_policy::next_asset_source(feed, outcome);
        assert_eq!(act_api, act_plug);

        let comp_code = rng.next_u8() % 8;
        let prio = updates_sel_api_policy::component_priority_rank(comp_code);
        let can_cmp =
            updates_sel_api_policy::compare_canonical_flag(rng.next_bool(), rng.next_bool());

        let a_can = rng.next_bool();
        let b_can = rng.next_bool();
        let a_maj = rng.next_u64() % 10;
        let a_min = rng.next_u64() % 10;
        let a_pat = rng.next_u64() % 10;
        let b_maj = rng.next_u64() % 10;
        let b_min = rng.next_u64() % 10;
        let b_pat = rng.next_u64() % 10;
        let r_ab = updates_sel_plugin_policy::compare_release_rank(
            a_can, a_maj, a_min, a_pat, b_can, b_maj, b_min, b_pat,
        );
        let r_ba = updates_sel_plugin_policy::compare_release_rank(
            b_can, b_maj, b_min, b_pat, a_can, a_maj, a_min, a_pat,
        );
        assert_eq!(r_ab, -r_ba);

        let tie = updates_sel_plugin_policy::compare_equal_rank_tags(b, rng.next_u8());
        let pkg_feed = updates_sel_plugin_policy::package_feed(rng.next_bool());
        let track_match = updates_sel_component_policy::component_matches_track(
            rng.next_u8() % 9,
            rng.next_u8() % 9,
        );
        let build_ok =
            updates_sel_component_policy::is_valid_build_suffix_digit_start(b, rng.next_range(24));
        let track_elig = updates_sel_component_policy::candidate_eligible_for_track(
            draft,
            has_asset,
            prerelease,
            rng.next_bool(),
            track_match,
            rng.next_bool(),
        );
        let consistent = updates_sel_diag_policy::summary_counts_consistent(10, 4, 6);
        assert!(consistent);

        hasher.update_bool(safe_a);
        hasher.update_bool(elig);
        hasher.update_u8(rej);
        hasher.update_u8(act_api);
        hasher.update_u8(prio);
        hasher.update_i8(can_cmp);
        hasher.update_i8(r_ab);
        hasher.update_i8(tie);
        hasher.update_u8(pkg_feed);
        hasher.update_bool(track_match);
        hasher.update_bool(build_ok);
        hasher.update_bool(track_elig);
    }

    // Canary-tainted adversarial release tags must never leak in diagnostics.
    let bad_tag = format!("hexu-ui-v1.0.0\0/{}", canaries.api_key);
    assert!(!is_safe_tag(&bad_tag));
    let bad_tag_2 = format!("hexu-ui-v?token={}", canaries.gh_token);
    let candidates = [
        ReleaseCandidate {
            tag: &bad_tag,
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
    let (selected, summary) = select_component_release_with_summary(
        &candidates,
        ReleaseChannel::Stable,
        ReleaseComponent::Ui,
    );
    assert_eq!(selected, Some("hexu-ui-v2.1.0"));
    assert_eq!(
        service.select_release_for_component(
            &candidates,
            ReleaseChannel::Stable,
            ReleaseComponent::Ui
        ),
        selected
    );
    assert!(summary.counts_consistent());
    check_display_and_debug(
        "updates_selection ReleaseSelectionSummary",
        &summary,
        &slices,
        hasher,
    );

    for cand in &candidates {
        match inspect_candidate_for_component(*cand, ReleaseChannel::Stable, ReleaseComponent::Ui) {
            Ok(insp) => {
                check_display_and_debug("updates_selection TagInspection", &insp, &slices, hasher)
            }
            Err(reason) => {
                check_display_and_debug(
                    "updates_selection TagRejectionReason",
                    &reason,
                    &slices,
                    hasher,
                );
            }
        }
        match inspect_tag_for_component(cand.tag, ReleaseComponent::Ui) {
            Ok(insp) => hasher.update_u64(insp.tag_len as u64),
            Err(reason) => {
                check_display_and_debug("updates_selection tag err", &reason, &slices, hasher)
            }
        }
    }
    let next_action =
        resolve_next_asset_action(PackageFeed::PackagesRepo, AssetLookupOutcome::NotFound);
    check_debug_only(
        "updates_selection NextAssetAction",
        &next_action,
        &slices,
        hasher,
    );
    if let Some(ord) = compare_release_rank("hexu-ui-v2.1.0", "v2.0.0") {
        hasher.update_ord(ord);
    }
}

// ---------------------------------------------------------------------------
// Domain 7: hexu-endpoint-api + hexu-endpoint-plugin
// ---------------------------------------------------------------------------

fn soak_endpoint(
    resolver: &dyn EndpointResolver,
    rng: &mut SplitMix64,
    canaries: &SeedCanaries,
    hasher: &mut Fnv1a64,
) {
    let slices = canaries.as_slices();
    for _ in 0..POLICY_SAMPLES_PER_SEED {
        let scheme = rng.next_u8() % 7;
        let def_port = endpoint_api_policy::default_port_for_scheme(scheme);
        let port = if rng.next_bool() { 0 } else { rng.next_u16() };
        let valid_p = endpoint_api_policy::is_valid_port(port);
        assert_eq!(valid_p, port != 0);
        let sec = endpoint_api_policy::is_secure_scheme(scheme);

        let dir_err = endpoint_api_policy::classify_direct_error(
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            valid_p,
            rng.next_bool(),
            rng.next_bool(),
        );
        let mob_disp = endpoint_api_policy::classify_mobile_disposition(
            valid_p,
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );
        let can_dial = endpoint_api_policy::mobile_can_dial(mob_disp);
        let can_save = endpoint_api_policy::mobile_can_save(mob_disp);
        if can_save {
            assert!(can_dial, "mobile_can_save implies mobile_can_dial");
        }

        let should_red = endpoint_diag_policy::should_redact_endpoint_secret(
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );
        let valid_disp = endpoint_diag_policy::is_valid_disposition_code(mob_disp);
        assert!(valid_disp);
        let err_cat = endpoint_diag_policy::endpoint_error_category(
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );
        let dial_err_code = endpoint_diag_policy::disposition_dial_error_code(mob_disp);
        let save_err_code = endpoint_diag_policy::disposition_save_error_code(mob_disp);

        let transport = endpoint_direct_policy::direct_scheme(scheme);
        let defaults = endpoint_direct_policy::direct_defaults(
            rng.next_bool(),
            sec,
            rng.next_bool(),
            !valid_p,
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );

        let cp = if rng.next_bool() {
            0x000A
        } else {
            u32::from(rng.next_u8())
        };
        let forb_ctrl = endpoint_ssrf_policy::is_forbidden_control_scalar(cp);
        let valid_tcp = endpoint_ssrf_policy::is_valid_tcp_port(u32::from(port), rng.next_bool());
        let f0 = rng.next_bool();
        let f1 = rng.next_bool();
        let f2 = rng.next_bool();
        let f3 = rng.next_bool();
        let f4 = rng.next_bool();
        let f5 = rng.next_bool();
        let auth_disp = endpoint_ssrf_policy::direct_authority_disposition(f0, f1, f2, f3, f4, f5);
        assert_eq!(
            auth_disp == endpoint_ssrf_policy::AUTHORITY_ACCEPT,
            !(f0 || f1 || f2 || f3 || f4 || f5)
        );

        hasher.update_u16(def_port);
        hasher.update_bool(valid_p);
        hasher.update_bool(sec);
        hasher.update_u8(dir_err);
        hasher.update_u8(mob_disp);
        hasher.update_bool(should_red);
        hasher.update_u8(err_cat);
        hasher.update_u8(dial_err_code);
        hasher.update_u8(save_err_code);
        hasher.update_u8(transport);
        hasher.update_u8(defaults);
        hasher.update_bool(forb_ctrl);
        hasher.update_bool(valid_tcp);
        hasher.update_u8(auth_disp);
    }

    // Secret-canary tainted direct WS URL with userinfo + query + credentials.
    let direct_input = format!(
        "wss://user_{}:{}@relay.example.com:8443/ws?token={}&key={}",
        canaries.env_secret, canaries.relay_pw, canaries.bearer_secret, canaries.api_key
    );
    let direct_res = resolver.normalize_direct_ws(&direct_input);
    assert_eq!(direct_res, normalize_direct_ws(&direct_input));
    match direct_res {
        Ok(ep) => {
            let red = ep.redacted_summary();
            assert!(red.requires_secret_redaction());
            check_display_and_debug("endpoint RedactedDirectEndpoint", &red, &slices, hasher);
            check_debug_only("endpoint DirectEndpoint", &ep, &slices, hasher);
        }
        Err(err) => {
            check_display_and_debug("endpoint DirectEndpointError", &err, &slices, hasher);
            check_display_and_debug(
                "endpoint RedactedDirectError",
                &err.redacted_summary(),
                &slices,
                hasher,
            );
        }
    }

    // Adversarial SSRF/fragment/backslash/control inputs with canaries.
    let bad_inputs = [
        format!("wss://host.example/ws#frag={}", canaries.api_key),
        format!("ws://host.example\\evil/{}", canaries.gh_token),
        format!("ws://a@{}@host.example/ws", canaries.relay_pw),
        format!("ws://host.example:0/ws?k={}", canaries.bearer_secret),
        format!("ftp://host.example/{}", canaries.env_secret),
        format!("ws://host\x07.example/{}", canaries.path_secret),
    ];
    for bad in &bad_inputs {
        let err: DirectEndpointError = resolver.normalize_direct_ws(bad).unwrap_err();
        check_display_and_debug("endpoint bad DirectEndpointError", &err, &slices, hasher);
        check_display_and_debug(
            "endpoint bad RedactedDirectError",
            &err.redacted_summary(),
            &slices,
            hasher,
        );
        if let Err(pe) = resolver.parse(bad) {
            let parse_err: ParseError = pe;
            check_display_and_debug("endpoint ParseError", &parse_err, &slices, hasher);
            check_display_and_debug(
                "endpoint RedactedParseError",
                &parse_err.redacted_summary(),
                &slices,
                hasher,
            );
        }
    }

    // Construct a full Endpoint carrying secret relay key + password + URL credentials.
    let secret_url = Url::parse(&format!(
        "wss://u_{}:{}@relay.example.com:443/ws?api_key={}",
        canaries.env_secret, canaries.relay_pw, canaries.api_key
    ))
    .unwrap();
    let endpoint = Endpoint {
        url: secret_url,
        relay: Some(Relay {
            key: canaries.relay_key,
            password: Some(canaries.gh_token.clone()),
        }),
        disposition: EndpointDisposition::KeylessRelay {
            server_id: canaries.path_secret.clone(),
        },
    };
    let mob_disp: MobileDisposition = resolver.mobile_disposition(&endpoint);
    let red_ep = endpoint.redacted_summary();
    assert!(red_ep.requires_secret_redaction());
    check_display_and_debug("endpoint RedactedEndpoint", &red_ep, &slices, hasher);
    let red_diag = mob_disp.redacted_diagnostic_for(&endpoint);
    check_display_and_debug(
        "endpoint RedactedDispositionDiagnostic",
        &red_diag,
        &slices,
        hasher,
    );
    if let Some(d_err) = mob_disp.dial_error() {
        check_display_and_debug("endpoint dial_error", &d_err, &slices, hasher);
    }
    if let Some(s_err) = mob_disp.save_error() {
        check_display_and_debug("endpoint save_error", &s_err, &slices, hasher);
    }
    // Check DirectAuth redaction on Debug.
    let auth = DirectAuth {
        username: Some(canaries.env_secret.clone()),
        password: Some(canaries.relay_pw.clone()),
    };
    check_debug_only("endpoint DirectAuth", &auth, &slices, hasher);

    // Lifecycle transitions.
    let next_st = resolver.transition(
        ConnectionStatus::Connecting,
        ConnectionSignal::Authenticated,
    );
    assert_eq!(next_st, ConnectionStatus::Connected);
    let can_c = resolver.can_cancel(7, 7, ConnectionStatus::Connecting);
    hasher.update_bool(can_c);
}

// ---------------------------------------------------------------------------
// Domain 8: hexu-update-api + hexu-update-policy-plugin (non-wasm32)
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
fn soak_update_policy(rng: &mut SplitMix64, canaries: &SeedCanaries, hasher: &mut Fnv1a64) {
    let slices = canaries.as_slices();
    for _ in 0..POLICY_SAMPLES_PER_SEED {
        let bench = rng.next_bool();
        let scripted = rng.next_bool();
        let user_en = rng.next_bool();
        let ch = rng.next_u8() % 5;
        let opt_in = rng.next_bool();

        let bg_a = update_api_policy::background_updates_enabled(bench, scripted);
        let bg_b = default_background_updates_enabled(bench, scripted);
        assert_eq!(bg_a, bg_b);

        let known_a = update_api_policy::is_known_channel(ch);
        let known_b = update_api_schedule_policy::is_valid_channel_code(ch);
        assert_eq!(known_a, known_b);

        let ch_allow = update_api_policy::channel_allows_auto_update(ch, opt_in);
        let dec_code =
            update_api_policy::evaluate_update_decision(bench, scripted, user_en, ch, opt_in);
        assert!(update_api_schedule_policy::is_valid_decision_code(dec_code));

        let cur_v = rng.next_u64() % 1000;
        let avail_v = rng.next_u64() % 1000;
        let avail = update_api_policy::is_update_available(cur_v, avail_v, ch_allow);

        let env_code = update_plugin_schedule_policy::environment_disposition(
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );
        let now_s = rng.next_u64() % 1_000_000;
        let last_s = rng.next_u64() % 1_000_000;
        let cooldown = rng.next_u64() % 3_600;
        let sched_code =
            update_plugin_schedule_policy::schedule_window_disposition(now_s, last_s, cooldown);
        assert!(update_api_schedule_policy::is_valid_schedule_code(
            sched_code
        ));

        let base_s = (rng.next_u64() % 300).max(1);
        let max_s = base_s.saturating_add(rng.next_u64() % 86_400);
        let failures = rng.next_u32() % 40;
        let bo_a = update_plugin_schedule_policy::compute_backoff_secs(base_s, max_s, failures);
        let bo_b = compute_backoff_secs(base_s, max_s, failures);
        assert_eq!(bo_a, bo_b);
        assert!(bo_a <= max_s);

        let allow = update_api_schedule_policy::should_allow_update(known_a, dec_code, sched_code);
        hasher.update_bool(bg_a);
        hasher.update_bool(ch_allow);
        hasher.update_u8(dec_code);
        hasher.update_bool(avail);
        hasher.update_u8(env_code);
        hasher.update_u8(sched_code);
        hasher.update_u64(bo_a);
        hasher.update_bool(allow);
    }

    // Canary-tainted RedactedUpdateSource + UpdateEligibilitySummary + UpdateScheduleSummary.
    let feed_url = format!(
        "https://updates.example.com/feed?token={}",
        canaries.api_key
    );
    let raw_ch = if rng.next_bool() {
        "stable"
    } else {
        canaries.gh_token.as_str()
    };
    let source = RedactedUpdateSource::new(raw_ch, Some(&feed_url), Some(&canaries.bearer_secret));
    check_display_and_debug("update RedactedUpdateSource", &source, &slices, hasher);

    let elig_sum = UpdateEligibilitySummary::evaluate_with_source(
        false,
        false,
        true,
        source,
        rng.next_bool(),
        100,
        200,
    );
    check_display_and_debug(
        "update UpdateEligibilitySummary",
        &elig_sum,
        &slices,
        hasher,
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
    check_display_and_debug("update UpdateScheduleSummary", &sched_sum, &slices, hasher);

    let policy = UpdatePolicy;
    let req = UpdateEligibilityRequest {
        startup_benchmark: false,
        scripted: false,
        user_enabled: true,
        channel: raw_ch,
        opt_in_prerelease: false,
        current_version: "1.1.17",
        available_version: "1.2.0",
        device: DeviceConditions {
            offline: false,
            metered_network: rng.next_bool(),
            allow_metered: rng.next_bool(),
            on_battery: rng.next_bool(),
            low_battery: rng.next_bool(),
            allow_on_battery: rng.next_bool(),
        },
        clock: ClockWindow {
            now_secs: 100_000,
            last_attempt_secs: Some(90_000),
            reference_secs: Some(100_005),
            max_clock_skew_secs: 300,
            base_interval_secs: 3_600,
            max_backoff_secs: 86_400,
            consecutive_failures: 1,
        },
    };
    let res_a = policy.evaluate_eligibility(&req);
    let res_b = evaluate_eligibility(&req);
    assert_eq!(res_a, res_b);
    let env_res = evaluate_environment(req.device);
    let clk_res = evaluate_schedule(req.clock);
    check_debug_only("update UpdateEligibility", &res_a, &slices, hasher);
    check_debug_only("update env eligibility", &env_res, &slices, hasher);
    check_debug_only("update clock eligibility", &clk_res, &slices, hasher);
    assert!(UpdateVersion::parse("1.2.0").is_some());
    assert_eq!(
        parse_channel("stable"),
        Some(UpdateReleaseChannel::Stable.policy_code())
    );
    check_display_and_debug(
        "update UpdateDecision",
        &elig_sum.decision(),
        &slices,
        hasher,
    );
    check_display_and_debug(
        "update ScheduleDisposition",
        &sched_sum.disposition(),
        &slices,
        hasher,
    );
    let _ = UpdateDecision::from_policy_code_fail_closed(255);
    let _ = ScheduleDisposition::from_policy_code_fail_closed(255);
}

// ---------------------------------------------------------------------------
// Domain 9: hexu-home-api + hexu-paseo-home-plugin (non-wasm32)
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
fn soak_home(
    service: &dyn PaseoHomeService,
    rng: &mut SplitMix64,
    canaries: &SeedCanaries,
    hasher: &mut Fnv1a64,
) {
    let slices = canaries.as_slices();
    for _ in 0..POLICY_SAMPLES_PER_SEED {
        let has_ovr = rng.next_bool();
        let srv_p = rng.next_bool();
        let leg_p = rng.next_bool();
        let up_p = rng.next_bool();

        let sel_api = home_api_policy::resolve_home_selection(has_ovr, srv_p, leg_p, up_p);
        let sel_plug = paseo_home_plugin_policy::select_paseo_home(has_ovr, srv_p, leg_p, up_p);
        assert_eq!(sel_api, sel_plug);

        let lock = rng.next_bool();
        let broken = rng.next_bool();
        let split = rng.next_bool();
        let id_mis = rng.next_bool();
        let need_link = rng.next_bool();
        let pre_api = home_api_policy::evaluate_preflight(lock, broken, split, id_mis, need_link);
        let pre_plug =
            paseo_home_plugin_policy::preflight_conflict(lock, broken, split, id_mis, need_link);
        assert_eq!(pre_api, pre_plug);

        let is_existing = home_api_policy::selection_is_existing_or_override(sel_api);
        let pre_block = home_api_policy::preflight_is_blocking(pre_api);
        let pre_write = home_api_policy::preflight_allows_write(pre_api);
        assert_ne!(pre_block, pre_write);

        let res_block = home_api_policy::resolution_is_blocking(sel_api, pre_api);
        let res_write = home_api_policy::resolution_allows_write(sel_api, pre_api);
        assert_ne!(res_block, res_write);

        let expl = paseo_home_plugin_policy::is_explicit_override(
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );

        let cp = if rng.next_bool() {
            0x0000
        } else {
            u32::from(rng.next_u8())
        };
        let forb = home_env_policy::is_forbidden_env_scalar(cp);
        let env_disp = home_env_policy::env_value_disposition(
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );
        let src_code = home_env_policy::select_home_source_code(
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );

        let v_env =
            paseo_home_paths_policy::is_valid_env_value_flags(rng.next_bool(), rng.next_bool());
        let v_win = paseo_home_paths_policy::is_valid_windows_path_entry_flags(
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );
        let v_junc = paseo_home_paths_policy::is_valid_junction_target_flags(
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );
        let v_drv = paseo_home_paths_policy::is_windows_drive_letter_byte(rng.next_u8());

        hasher.update_u8(sel_api);
        hasher.update_u8(pre_api);
        hasher.update_bool(is_existing);
        hasher.update_bool(res_write);
        hasher.update_bool(expl);
        hasher.update_bool(forb);
        hasher.update_u8(env_disp);
        hasher.update_u8(src_code);
        hasher.update_bool(v_env);
        hasher.update_bool(v_win);
        hasher.update_bool(v_junc);
        hasher.update_bool(v_drv);
    }

    // Secret-canary tainted HexuHomeEnv diagnostics must never leak paths/secrets.
    let bad_hexu = format!("/var/secrets/{}\0/home", canaries.env_secret);
    let user_home = format!("/home/{}", canaries.path_secret);
    let cwd = format!("/work/{}", canaries.api_key);
    let paseo_env = format!("/alt/{}\n{}", canaries.gh_token, canaries.relay_pw);

    let env = HexuHomeEnv {
        platform: HomePlatform::Unix,
        user_home: &user_home,
        cwd: &cwd,
        cli_home: None,
        hexu_home: Some(&bad_hexu),
        paseo_home: Some(&paseo_env),
    };
    let env_diag = env.diagnose_env();
    assert!(!env_diag.is_ok());
    check_display_and_debug("home HomeEnvDiagnostic", &env_diag, &slices, hasher);
    if let Some(err) = env_diag.error() {
        check_display_and_debug("home HomeEnvError", &err, &slices, hasher);
    }

    let probe = HomeProbe {
        has_override: false,
        server_paseo_present: rng.next_bool(),
        legacy_paseo_present: rng.next_bool(),
        upstream_present: rng.next_bool(),
    };
    let conflict = ConflictProbe {
        conflicting_writer_lock: rng.next_bool(),
        broken_link: rng.next_bool(),
        split_homes: rng.next_bool(),
        identity_mismatch: rng.next_bool(),
        needs_alias_link: rng.next_bool(),
    };
    let resolution = service.evaluate(probe, conflict);
    check_display_and_debug("home HomeResolution", &resolution, &slices, hasher);
    let res_diag = env.diagnose_resolution(probe, conflict);
    check_display_and_debug("home HomeResolutionDiagnostic", &res_diag, &slices, hasher);

    assert!(sanitize_env_value(&bad_hexu).is_err());

    // Live paseo-home paths resolution and Windows helpers.
    let clean_env = HexuHomeEnv::new(HomePlatform::Unix, "/home/tester", "/work/app");
    let layout = resolve_layout(&clean_env);
    let (sel, chosen) = resolve_with_service(
        service,
        &clean_env,
        DiskPresence {
            server_paseo_present: true,
            legacy_paseo_present: false,
            legacy_target: None,
            upstream_present: false,
            upstream_same_as_server: true,
        },
    );
    hasher.update_str(&layout.hexu_home);
    hasher.update_str(sel.as_str());
    hasher.update_str(&chosen);

    let merged = merge_windows_path("C:\\Windows\\System32", "C:\\Users\\demo\\.hexu\\bin");
    hasher.update_bool(merged.is_some());
    let junc = build_junction_reparse_buffer("C:\\Users\\demo\\.hexu\\server\\paseo");
    assert!(junc.is_ok());
    let bad_junc = build_junction_reparse_buffer("\\\\evil\\share");
    assert!(bad_junc.is_err());
}

// ---------------------------------------------------------------------------
// Domain 10: hexu-updates-replacement-api + hexu-updates-replacement-plugin
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
fn soak_updates_replacement(
    service: &dyn UpdatesReplacementService,
    rng: &mut SplitMix64,
    canaries: &SeedCanaries,
    hasher: &mut Fnv1a64,
) {
    let slices = canaries.as_slices();
    for _ in 0..POLICY_SAMPLES_PER_SEED {
        let st = rng.next_u8() % 14;
        let ev = rng.next_u8() % 12;
        let st_valid = replacement_api_policy::state_code_valid(st);
        let st_term = replacement_api_policy::state_is_terminal(st);
        let ev_valid = replacement_api_policy::event_code_valid(ev);
        let next_st = replacement_plugin_policy::replacement_transition(st, ev);
        let rb_st = replacement_api_policy::rollback_outcome_state(st, rng.next_bool());

        let is_legacy = rng.next_bool();
        let reclaimable = rng.next_bool();
        let alloc = replacement_api_policy::backup_slot_allocatable(is_legacy, reclaimable);
        if is_legacy {
            assert!(!alloc, "legacy backup slot must never be allocated");
        }
        let cmp_slot = replacement_api_policy::compare_backup_slot(
            is_legacy,
            rng.next_u32() % 12,
            rng.next_bool(),
            rng.next_u32() % 12,
        );

        let win_err = match rng.next_range(5) {
            0 => replacement_api_policy::WIN_ERROR_ACCESS_DENIED,
            1 => replacement_api_policy::WIN_ERROR_SHARING_VIOLATION,
            2 => replacement_api_policy::WIN_ERROR_LOCK_VIOLATION,
            3 => 2,
            _ => rng.next_u32(),
        };
        let elapsed_ms = rng.next_u64() % 7_500;
        let retry_code = replacement_api_policy::retry_decision_code(win_err, elapsed_ms);
        let should_retry = replacement_plugin_policy::should_retry_rename(win_err, elapsed_ms);
        assert_eq!(
            should_retry,
            retry_code == replacement_api_policy::RETRY_DECISION_RETRY
        );
        assert_eq!(
            service.should_retry_rename(win_err, elapsed_ms),
            should_retry
        );

        // Staging policy functions.
        let errno_cls = rng.next_u8() % 5;
        let fb_code = replacement_staging_policy::plan_posix_fallback_code(
            errno_cls,
            rng.next_bool(),
            rng.next_bool(),
        );
        let rb_code = replacement_staging_policy::rollback_disposition_code(
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
            rng.next_bool(),
        );
        let slot_ok = replacement_staging_policy::is_valid_backup_slot_index(
            rng.next_u32() % 16,
            replacement_api_policy::DEFAULT_NUMBERED_SLOT_COUNT,
        );

        // Handover Anneal scalar policy functions.
        let h_phase = rng.next_u8() % 9;
        let h_ev = rng.next_u8() % 10;
        let p_valid = replacement_handover::phase_code_valid(h_phase);
        let e_valid = replacement_handover::event_code_valid(h_ev);
        let p_post = replacement_handover::phase_is_post_commit(h_phase);
        let p_term = replacement_handover::phase_is_terminal(h_phase);
        let old_ep = rng.next_u64() % 100;
        let std_ep = rng.next_u64() % 100;
        let newer = replacement_handover::is_epoch_strictly_newer(old_ep, std_ep);
        assert_eq!(newer, std_ep > old_ep);

        let committed = rng.next_bool();
        let rebuilt = rng.next_bool();
        let can_act = replacement_handover::can_activate_standby(h_phase, committed, rebuilt);
        let can_fx =
            replacement_handover::can_standby_run_side_effects(h_phase, committed, rebuilt);
        let receipt_ok = replacement_handover::durable_commit_receipt_valid(
            old_ep, std_ep, 7, 10, std_ep, 7, 11,
        );
        let can_commit =
            replacement_handover::can_commit_owner_swap(rng.next_bool(), rng.next_bool(), newer);
        let can_commit_r = replacement_handover::can_commit_owner_swap_with_receipt(
            true, false, old_ep, std_ep, 7, 10, std_ep, 7, 11,
        );
        let ambig = rng.next_bool();
        let fenced = rng.next_bool();
        let can_react = replacement_handover::can_reactivate_old_owner(committed, ambig, fenced);
        if committed || ambig || !fenced {
            assert!(
                !can_react,
                "split-brain prevented: old owner cannot reactivate"
            );
        }
        let can_rb_f = replacement_handover::can_report_rollback_fenced(
            committed,
            ambig,
            fenced,
            rng.next_bool(),
            rng.next_bool(),
        );
        let can_rb =
            replacement_handover::can_report_rollback(committed, rng.next_bool(), rng.next_bool());
        let obs_code = replacement_handover::resolve_durable_owner_record_code(
            10,
            11,
            42,
            5,
            10 + (rng.next_u64() % 3),
            42,
            5 + (rng.next_u64() % 3),
        );
        assert!(replacement_handover::owner_resolution_code_valid(obs_code));
        let amb_code = replacement_handover::resolve_ambiguous_owner_record_code(
            10,
            11,
            42,
            5,
            10 + (rng.next_u64() % 3),
            42,
            5 + (rng.next_u64() % 3),
        );
        assert!(replacement_handover::owner_resolution_code_valid(amb_code));
        let next_h = replacement_handover::handover_next_phase(h_phase, h_ev);

        hasher.update_bool(st_valid);
        hasher.update_bool(st_term);
        hasher.update_bool(ev_valid);
        hasher.update_u8(next_st);
        hasher.update_u8(rb_st);
        hasher.update_u8(cmp_slot);
        hasher.update_u8(retry_code);
        hasher.update_u8(fb_code);
        hasher.update_u8(rb_code);
        hasher.update_bool(slot_ok);
        hasher.update_bool(p_valid);
        hasher.update_bool(e_valid);
        hasher.update_bool(p_post);
        hasher.update_bool(p_term);
        hasher.update_bool(can_act);
        hasher.update_bool(can_fx);
        hasher.update_bool(receipt_ok);
        hasher.update_bool(can_commit);
        hasher.update_bool(can_commit_r);
        hasher.update_bool(can_rb_f);
        hasher.update_bool(can_rb);
        hasher.update_u8(obs_code);
        hasher.update_u8(amb_code);
        hasher.update_u8(next_h);
    }

    // Live FencedHandoverState machine: commit + ambiguity + resolution.
    let mut handover = FencedHandoverState::new(10, 11, 77, 3);
    assert_eq!(handover.prepare_standby(), HandoverPhase::StandbyPrepared);
    assert_eq!(handover.begin_quiesce(), HandoverPhase::QuiescingOld);
    if rng.next_bool() {
        let receipt = DurableCommitReceipt {
            epoch: 11,
            candidate_id: 77,
            cas_version: 4,
        };
        let ph = handover.commit_owner_swap(true, false, DurableCommitOutcome::Confirmed(receipt));
        assert_eq!(ph, HandoverPhase::OwnerSwapCommitted);
        assert!(!handover.can_reactivate_old_owner());
        assert!(handover.mark_pending_rebuilt_after_flush());
        let act = handover.activate_standby();
        assert_eq!(act, HandoverPhase::StandbyActive);
        assert!(handover.can_standby_run_side_effects());
        check_display_and_debug("replacement HandoverPhase", &act, &slices, hasher);
    } else {
        let _ = handover.commit_owner_swap(true, false, DurableCommitOutcome::Ambiguous);
        assert!(!handover.can_reactivate_old_owner());
        let res = handover.resolve_ack_loss(DurableOwnerRecord {
            epoch: 11,
            owner_candidate_id: 77,
            cas_version: 4,
        });
        assert_eq!(res, DurableOwnerResolution::StandbyWins);
        check_display_and_debug("replacement DurableOwnerResolution", &res, &slices, hasher);
    }
    let _ = HandoverEvent::PrepareStandby.as_str();

    // Canary-tainted adversarial staging paths must reject without leaking canaries.
    let bad_pairs = [
        (
            format!("/opt/{}/bin/hexu", canaries.path_secret),
            format!("/opt/{}/bin/../hexu.new", canaries.api_key),
            ReplacementPlatform::Posix,
        ),
        (
            format!("\\\\server\\share\\{}\\hexu.exe", canaries.gh_token),
            format!("\\\\server\\share\\{}\\hexu.new", canaries.bearer_secret),
            ReplacementPlatform::WindowsExe,
        ),
        (
            format!("C:\\Users\\{}\\CON.exe", canaries.env_secret),
            format!("C:\\Users\\{}\\hexu.new", canaries.relay_pw),
            ReplacementPlatform::WindowsExe,
        ),
        (
            format!("/bin/hexu\0{}", canaries.api_key),
            "/bin/hexu.new".to_string(),
            ReplacementPlatform::Posix,
        ),
    ];
    for (target, staged, platform) in &bad_pairs {
        let err = validate_staging_pair(target, staged, *platform).unwrap_err();
        check_display_and_debug("replacement StagingPathError", &err, &slices, hasher);

        let diag = ReplacementDiagnostic {
            platform: *platform,
            state: service.transition(ReplacementState::Start, ReplacementEvent::SlotAllocated),
            effect: service.effect(ReplacementState::TryHardLink),
            allocated_slot: service.select_backup_slot(&[
                SlotProbe {
                    slot: BackupSlot::Legacy,
                    reclaimable: true,
                },
                SlotProbe {
                    slot: BackupSlot::Numbered(0),
                    reclaimable: true,
                },
            ]),
            retry_decision: Some(service.retry_decision(32, 200)),
            staging_error: Some(err),
            posix_fallback: Some(plan_posix_rename_fallback(
                classify_posix_errno(18),
                true,
                true,
                100,
            )),
        };
        assert_eq!(diag.allocated_slot, Some(BackupSlot::Numbered(0)));
        check_display_and_debug("replacement ReplacementDiagnostic", &diag, &slices, hasher);
    }

    let rec = service.select_recovery_backup(&[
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
    ]);
    assert_eq!(rec, Some(BackupSlot::Numbered(1)));
    assert_eq!(
        parse_backup_slot_name("hexu", ".hexu.1.old", ReplacementPlatform::Posix),
        Some(BackupSlot::Numbered(1))
    );
    assert!(!is_valid_numbered_backup_slot(BackupSlot::Numbered(0), 10));
    assert!(is_valid_numbered_backup_slot(BackupSlot::Numbered(1), 10));
    let rb_disp = classify_rollback_disposition(false, true, true, false);
    check_debug_only("replacement RollbackDisposition", &rb_disp, &slices, hasher);
    let safe_rb = safe_rollback_state(ReplacementState::RestoreOriginal, true);
    check_display_and_debug("replacement safe_rollback_state", &safe_rb, &slices, hasher);
}

// ---------------------------------------------------------------------------
// Full 128-seed soak runner
// ---------------------------------------------------------------------------

struct BoundTestServices<'a> {
    skills: &'a dyn SkillsCatalogService,
    files: &'a dyn FilesPresentationService,
    activity: &'a dyn ActivityPresentationService,
    account: &'a dyn Account,
    updates_selection: &'a dyn UpdatesSelectionService,
    endpoint: &'a dyn EndpointResolver,
    #[cfg(not(target_arch = "wasm32"))]
    paseo_home: &'a dyn PaseoHomeService,
    #[cfg(not(target_arch = "wasm32"))]
    updates_replacement: &'a dyn UpdatesReplacementService,
}

fn bind_services(registry: &Registry<Exports>) -> BoundTestServices<'_> {
    BoundTestServices {
        skills: registry
            .lookup("ui", SKILLS_CATALOG)
            .expect("skills.catalog v1 bound"),
        files: registry
            .lookup("ui", FILES_PRESENTATION)
            .expect("files.presentation v1 bound"),
        activity: registry
            .lookup("ui", ACTIVITY_PRESENTATION)
            .expect("activity.presentation v1 bound"),
        account: registry
            .lookup("ui", ACCOUNT)
            .expect("provider.account v1 bound"),
        updates_selection: registry
            .lookup("ui", UPDATES_SELECTION)
            .expect("updates.selection v1 bound"),
        endpoint: registry
            .lookup("ui", ENDPOINT)
            .expect("connectivity.endpoint v1 bound"),
        #[cfg(not(target_arch = "wasm32"))]
        paseo_home: registry
            .lookup("ui", PASEO_HOME)
            .expect("host.paseo-home v1 bound"),
        #[cfg(not(target_arch = "wasm32"))]
        updates_replacement: registry
            .lookup("ui", UPDATES_REPLACEMENT)
            .expect("updates.replacement v1 bound"),
    }
}

fn run_single_seed(seed: u64, services: &BoundTestServices<'_>) -> u64 {
    let mut rng = SplitMix64::new(seed);
    let canaries = SeedCanaries::from_rng(seed, &mut rng);
    let mut hasher = Fnv1a64::new();
    hasher.update_u64(seed);

    soak_plugin_api(&mut rng, &canaries, &mut hasher);
    soak_skills(services.skills, &mut rng, &canaries, &mut hasher);
    soak_files(services.files, &mut rng, &canaries, &mut hasher);
    soak_activity(services.activity, &mut rng, &canaries, &mut hasher);
    soak_provider(services.account, &mut rng, &canaries, &mut hasher);
    soak_updates_selection(services.updates_selection, &mut rng, &canaries, &mut hasher);
    soak_endpoint(services.endpoint, &mut rng, &canaries, &mut hasher);
    #[cfg(not(target_arch = "wasm32"))]
    {
        soak_update_policy(&mut rng, &canaries, &mut hasher);
        soak_home(services.paseo_home, &mut rng, &canaries, &mut hasher);
        soak_updates_replacement(
            services.updates_replacement,
            &mut rng,
            &canaries,
            &mut hasher,
        );
    }

    hasher.finish()
}

fn run_full_128_seed_pass() -> (Vec<u64>, u64) {
    let registry = start_core_registry();
    let services = bind_services(&registry);
    let mut per_seed = Vec::with_capacity(SEED_COUNT as usize);
    let mut aggregate = Fnv1a64::new();
    for seed in 0..SEED_COUNT {
        let digest = run_single_seed(seed, &services);
        per_seed.push(digest);
        aggregate.update_u64(digest);
    }
    (per_seed, aggregate.finish())
}

// ---------------------------------------------------------------------------
// Integration tests
// ---------------------------------------------------------------------------

#[test]
fn wave5_128_seed_core_contract_soak_and_fnv1a_replay_determinism() {
    let (pass1_seeds, pass1_aggregate) = run_full_128_seed_pass();
    let (pass2_seeds, pass2_aggregate) = run_full_128_seed_pass();

    assert_eq!(pass1_seeds.len(), SEED_COUNT as usize);
    assert_eq!(
        pass1_seeds, pass2_seeds,
        "per-seed 64-bit FNV-1a replay mismatch"
    );
    assert_eq!(
        pass1_aggregate, pass2_aggregate,
        "aggregate 64-bit FNV-1a replay mismatch"
    );
    assert_ne!(
        pass1_aggregate, FNV1A_64_OFFSET_BASIS,
        "aggregate FNV-1a digest must not be degenerate"
    );

    let unique: BTreeSet<u64> = pass1_seeds.iter().copied().collect();
    assert_eq!(
        unique.len(),
        SEED_COUNT as usize,
        "all 128 seeds must yield distinct 64-bit FNV-1a digests"
    );
}

#[test]
fn wave5_live_registry_full_core_service_binding_and_lifecycle() {
    let mut registry = start_core_registry();
    let mut hasher = Fnv1a64::new();
    let secret_resource = "sk-FIXTURE86163";
    let canaries = [secret_resource];

    // Summary and lookup diagnostics must stay secret-free.
    let reg_summary = registry.diagnostic();
    check_display_and_debug(
        "registry RegistrySummary",
        &reg_summary,
        &canaries,
        &mut hasher,
    );
    let lookup_diag = registry.diagnose_lookup("ui", ENDPOINT);
    check_display_and_debug(
        "registry ContractDiagnostic",
        &lookup_diag,
        &canaries,
        &mut hasher,
    );
    assert!(lookup_diag.is_matched());

    let missing_lookup = registry.diagnose_service(secret_resource, "connectivity.endpoint");
    check_display_and_debug(
        "registry LookupDisposition",
        &missing_lookup,
        &canaries,
        &mut hasher,
    );

    // Unload protection and lease lifecycle on a bound provider.
    assert!(!registry.unload("ui"));
    assert_eq!(registry.blockers("endpoint"), [Blocker::RequiredBy("ui")]);
    assert!(!registry.unload("endpoint"));

    let mut lease = registry
        .acquire("endpoint", secret_resource)
        .expect("lease acquisition on active endpoint provider");
    assert!(registry.is_lease_live(&lease));
    assert!(!registry.can_unload("endpoint"));
    registry
        .release(&mut lease)
        .expect("first release succeeds");
    assert!(!registry.is_lease_live(&lease));
    let stale_err = registry
        .release(&mut lease)
        .expect_err("second release must fail as stale");
    check_display_and_debug("registry LeaseError", &stale_err, &canaries, &mut hasher);

    // HostError diagnostic must not leak canary plugin/instance names.
    let mut bad_catalog = Catalog::default();
    bad_catalog.register(EndpointPlugin).unwrap();
    let missing_plugin_dep = Deployment {
        instances: vec![Instance {
            id: "alpha".to_string(),
            plugin: format!("missing-{}", secret_resource),
            provides: BTreeMap::new(),
            needs: BTreeMap::new(),
        }],
        pins: BTreeSet::new(),
    };
    let host_err = bad_catalog.start(missing_plugin_dep).unwrap_err();
    check_display_and_debug("host HostError", &host_err, &canaries, &mut hasher);
    check_display_and_debug(
        "host HostErrorDiagnostic",
        &host_err.diagnostic(),
        &canaries,
        &mut hasher,
    );
}

#[test]
fn wave5_cross_crate_anneal_policy_parity_exhaustive_edges() {
    // Files: exhaustive class-comparison parity between API and plugin policies.
    for a in [false, true] {
        for b in [false, true] {
            assert_eq!(
                files_api_policy::compare_entry_class(a, b),
                files_plugin_policy::compare_entry_class(a, b)
            );
        }
    }

    // Skills: saturation & zero-limit boundary behavior.
    assert_eq!(skills_budget_policy::utilization_bps(0, 0), 0);
    assert_eq!(
        skills_budget_policy::utilization_bps(u64::MAX, 1),
        MAX_UTILIZATION_BPS
    );
    assert!(skills_budget_policy::is_counter_saturated(u64::MAX));
    assert_eq!(
        skills_api_policy::saturating_add_u64(u64::MAX, 1),
        skills_budget_policy::saturating_add_bytes(u64::MAX, 1)
    );

    // Activity: extreme i64 clock skew never panics and saturates cleanly.
    let skew_dur = activity_api_policy::span_duration_us(i64::MAX, true, i64::MIN, i64::MIN);
    assert_eq!(skew_dur, 0);
    let max_dur = activity_api_policy::span_duration_us(i64::MIN, true, i64::MAX, i64::MAX);
    assert_eq!(max_dur, u64::MAX);
    assert_eq!(activity_api_policy::self_time_us(100, u64::MAX), 0);
    assert!(
        activity_histogram_policy::bucket_index(u64::MAX) < activity_histogram_policy::NUM_BUCKETS
    );

    // Updates selection: exhaustive feed x outcome parity.
    for feed in 0..=3u8 {
        for outcome in 0..=5u8 {
            assert_eq!(
                updates_sel_api_policy::next_asset_action_code(feed, outcome),
                updates_sel_plugin_policy::next_asset_source(feed, outcome)
            );
        }
    }

    // Endpoint: exhaustive mobile disposition dial/save monotonicity.
    for pv in [false, true] {
        for ur in [false, true] {
            for kl in [false, true] {
                for rm in [false, true] {
                    let disp = endpoint_api_policy::classify_mobile_disposition(pv, ur, kl, rm);
                    assert!(endpoint_diag_policy::is_valid_disposition_code(disp));
                    if endpoint_api_policy::mobile_can_save(disp) {
                        assert!(endpoint_api_policy::mobile_can_dial(disp));
                    }
                }
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        // Home: exhaustive 4-bit selection & 5-bit preflight parity between API and plugin.
        for mask in 0..16u8 {
            let a = (mask & 1) != 0;
            let b = (mask & 2) != 0;
            let c = (mask & 4) != 0;
            let d = (mask & 8) != 0;
            assert_eq!(
                home_api_policy::resolve_home_selection(a, b, c, d),
                paseo_home_plugin_policy::select_paseo_home(a, b, c, d)
            );
        }
        for mask in 0..32u8 {
            let a = (mask & 1) != 0;
            let b = (mask & 2) != 0;
            let c = (mask & 4) != 0;
            let d = (mask & 8) != 0;
            let e = (mask & 16) != 0;
            let pre = home_api_policy::evaluate_preflight(a, b, c, d, e);
            assert_eq!(
                pre,
                paseo_home_plugin_policy::preflight_conflict(a, b, c, d, e)
            );
            assert_ne!(
                home_api_policy::preflight_is_blocking(pre),
                home_api_policy::preflight_allows_write(pre)
            );
        }

        // Updates replacement: deadline boundary & legacy-slot non-allocatability.
        for err in [5u32, 32, 33, 2, 0] {
            for ms in [0u64, 4_999, 5_000, u64::MAX] {
                let code = replacement_api_policy::retry_decision_code(err, ms);
                assert_eq!(
                    replacement_plugin_policy::should_retry_rename(err, ms),
                    code == replacement_api_policy::RETRY_DECISION_RETRY
                );
            }
        }
        assert!(!replacement_api_policy::backup_slot_allocatable(true, true));
        assert!(!replacement_api_policy::backup_slot_allocatable(
            true, false
        ));

        // Update policy: backoff clamp under huge failure counts.
        assert_eq!(
            update_plugin_schedule_policy::compute_backoff_secs(60, 3_600, u32::MAX),
            3_600
        );
    }
}
