#![forbid(unsafe_code)]
#![deny(clippy::all, warnings)]
//! Wave 5 84-scalar Unicode, Trojan-Source BiDi, control-scalar, and multi-byte
//! UTF-8 boundary integration test suite for `hexu-ui`, exercising all 19 locked
//! `hexu-*` Core crates declared in `hexu-ui/Cargo.toml` through a live bound
//! `Catalog`/`Registry` and every diagnostic, redaction, and validation surface.
//!
//! Corpus (84 unique hostile scalars + paired Trojan-Source + multi-byte UTF-8):
//! - All 12 UAX #9 BiDi formatting scalars (`U+061C`, `U+200E`, `U+200F`,
//!   `U+202A..=U+202E`, `U+2066..=U+2069`),
//! - All 33 ASCII C0 (`U+0000..=U+001F`) + DEL (`U+007F`) scalars,
//! - All 32 Unicode C1 (`U+0080..=U+009F`) scalars,
//! - Unicode Line/Paragraph Separators (`U+2028` LS, `U+2029` PS),
//! - BOM (`U+FEFF`) and zero-width formatters (`U+200B..=U+200D`, `U+2060`),
//! - Paired and nested Trojan-Source override/isolate attack sequences,
//! - 2-, 3-, and 4-byte UTF-8 boundary offsets across byte-cap and parsing edges.
//!
//! Invariants asserted across all 19 crates:
//! - Fail-closed rejection/redaction across live bound services and validators,
//! - ZERO raw BiDi, C0/DEL, C1, LS/PS, BOM, or zero-width scalars surviving into
//!   `Display`, `Debug`, `{:#?}`, `fmt::Write`, or `Error::source()` chains
//!   (`\n` allowed only as structural indentation in `{:#?}` pretty-debug output),
//! - Bit-exact 2-pass 64-bit FNV-1a determinism across independent executions.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt::{self, Write as _};
use std::io;
use std::num::NonZeroU32;

use hexu_activity_api::{
    ACTIVITY_PRESENTATION, ActivityPresentationService, REDACTED_LABEL as ACTIVITY_REDACTED,
    RedactedToolStatus, ToolPhase, WaitProjection, WaitTimingInput,
    profiler::{
        ACTIVITY_PROFILER, ActivityProfiler, FlameNodeDiagnostic, MAX_SPAN_LABEL_BYTES,
        ProfilerTimeline, REDACTED_SPAN_LABEL, SanitizedSpanLabel, SpanDiagnostic, SpanKind,
        SpanLabelViolation, TimelineDiagnostic, TimelineInputDiagnostic, TimelineTimestampInput,
        TraceExportFormat, inspect_span_label, inspect_span_label_with_limit, sanitize_span_label,
        write_sanitized_span_label, write_sanitized_span_label_with_limit,
    },
    sanitize_tool_status, write_sanitized_tool_status, write_wait_diagnostic,
};
use hexu_activity_presentation_plugin::{
    ActivityPresentationPlugin, CompletedSpanRecord, LatencyHistogram, LatencySummary, SpanRing,
    derive_profile, export_trace, summarize_record_latencies, summarize_timeline_latencies,
};
use hexu_endpoint_api::{
    DirectAuth, DirectEndpoint, DirectEndpointError, ENDPOINT, Endpoint, EndpointDisposition,
    EndpointResolver, MobileDisposition, ParseError, REDACTED as ENDPOINT_REDACTED,
    RedactedDirectEndpoint, RedactedDirectError, RedactedDispositionDiagnostic, RedactedEndpoint,
    RedactedParseError, Relay,
};
use hexu_endpoint_plugin::{EndpointPlugin, normalize_direct_ws, ssrf_policy};
use hexu_files_api::{
    EntryClass, FILES_PRESENTATION, FilesPresentationService, MAX_ENTRY_LABEL_BYTES,
    MAX_RELATIVE_PATH_BYTES, PathHazards, PathViolation, REDACTED_LABEL as FILES_REDACTED,
    RedactedLabel, RedactedPath, has_bidi_control, has_nul_or_control, inspect_entry_label,
    inspect_entry_label_hazards, inspect_entry_label_with_limit, inspect_relative_path,
    inspect_relative_path_hazards, inspect_relative_path_with_limit, is_bidi_control,
    is_disallowed_control, sanitize_entry_label, sanitize_relative_path, write_sanitized_label,
    write_sanitized_path,
};
use hexu_files_presentation_plugin::{
    FilesPresentationPlugin, contains_path_separator, is_hidden_dotfile,
};
use hexu_plugin_api::{
    REDACTED as PLUGIN_REDACTED,
    adapters::ManifestError,
    host::{
        Catalog, Context, Contract, ContractDiagnostic, Exports, HostError, HostErrorDiagnostic,
        Plugin,
    },
    is_valid_name, lease_policy,
    lifecycle::Blocker,
    registry::{
        Deployment, Instance, LeaseError, LookupDisposition, Need, PlanError, Registry,
        ResolutionDiagnostic, StartError,
    },
};
use hexu_provider_api::{
    ChainHealthSnapshot, CircuitBreakerConfig, Execution, FailureClass, ProviderCircuitBreaker,
    Scope,
    account::{ACCOUNT, Account, ContextUsage, QuotaTone},
    composer::{COMPOSER, Composer},
    fallback::{FALLBACK, parse_retry_after_seconds_ms},
};
use hexu_provider_plugin::{
    AccountPlugin, ComposerPlugin, FallbackPlugin, MAX_SCOPE_ID_LEN,
    REDACTED_PLACEHOLDER as PROVIDER_REDACTED, format_chain_health_summary, has_control_chars,
    is_valid_scope, is_valid_scope_identifier, redact_io_error, redact_str,
};
use hexu_skills_api::{
    Frontmatter, FrontmatterView, REDACTED as SKILLS_REDACTED, RedactedBudgetedContextSummary,
    RedactedContextSummary, RedactedFrontmatterSummary, SKILLS_CATALOG, SkillContextBudget,
    SkillDocumentView, SkillsCatalogService, canonical_skill_name, is_release_skill,
};
use hexu_skills_catalog_plugin::{
    MAX_DESCRIPTION_BYTES, MAX_NAME_BYTES, MAX_VERSION_BYTES, SkillContextEntry,
    SkillsCatalogPlugin, parse_frontmatter_with_stats_into, rank_skill_context_entries,
    skill_context_stats, skill_context_stats_from_frontmatter, sum_skill_context_stats,
};
use hexu_updates_selection_api::{
    AssetLookupOutcome, PackageFeed, ReleaseCandidate, ReleaseChannel, ReleaseComponent,
    ReleaseSelectionSummary, TagInspection, TagRejectionReason, UPDATES_SELECTION,
    UpdatesSelectionService, inspect_candidate_for_component, inspect_tag_for_component,
    is_safe_tag, resolve_next_asset_action, select_component_release_with_summary,
    summarize_component_selection,
};
use hexu_updates_selection_plugin::UpdatesSelectionPlugin;
use url::Url;

#[cfg(not(target_arch = "wasm32"))]
use hexu_home_api::{
    ConflictProbe, HEXU_HOME, HexuHomeEnv, HexuHomeService, HomeEnvDiagnostic, HomeEnvError,
    HomePlatform, HomeProbe, HomeResolution, HomeResolutionDiagnostic, PASEO_HOME,
    PaseoHomeService, REDACTED_HOME_VALUE, SanitizedHomeEnv, contains_control_char,
    contains_nul_byte, resolve_home_env, sanitize_env_value, sanitize_optional_env_value,
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_paseo_home_plugin::{
    PaseoHomePlugin,
    paths::{DiskPresence, build_junction_reparse_buffer, resolve_with_service},
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_update_api::{
    BACKGROUND_UPDATES, BackgroundUpdates, REDACTED as UPDATE_REDACTED, RedactedUpdateSource,
    ReleaseChannel as UpdateReleaseChannel, ScheduleDisposition, UpdateDecision,
    UpdateEligibilitySummary, UpdateScheduleSummary,
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_update_policy_plugin::{
    ClockWindow, DeviceConditions, UpdateEligibilityRequest, UpdatePolicy, UpdateVersion,
    evaluate_eligibility, evaluate_environment, evaluate_schedule, parse_channel,
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_updates_replacement_api::{
    BackupCandidate, BackupSlot, ReplacementEvent, ReplacementState, SlotProbe,
    UPDATES_REPLACEMENT, UpdatesReplacementService,
    handover::{
        DurableCommitOutcome, DurableCommitReceipt, DurableOwnerRecord, DurableOwnerResolution,
        FencedHandoverState, HandoverEvent, HandoverPhase,
    },
};
#[cfg(not(target_arch = "wasm32"))]
use hexu_updates_replacement_plugin::{
    ReplacementDiagnostic, ReplacementPlatform, StagingPathError, UpdatesReplacementPlugin,
    classify_posix_errno, classify_rollback_disposition, parse_backup_slot_name,
    plan_posix_rename_fallback, safe_rollback_state, validate_staging_pair,
};

// ---------------------------------------------------------------------------
// 84-scalar Unicode / BiDi / control / separator / invisible corpus
// ---------------------------------------------------------------------------

const FNV1A_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV1A_PRIME: u64 = 0x0000_0100_0000_01b3;

/// All 12 UAX #9 bidirectional formatting scalars (Trojan-Source class).
const BIDI_SCALARS: [(&str, char); 12] = [
    ("ALM", '\u{061C}'),
    ("LRM", '\u{200E}'),
    ("RLM", '\u{200F}'),
    ("LRE", '\u{202A}'),
    ("RLE", '\u{202B}'),
    ("PDF", '\u{202C}'),
    ("LRO", '\u{202D}'),
    ("RLO", '\u{202E}'),
    ("LRI", '\u{2066}'),
    ("RLI", '\u{2067}'),
    ("FSI", '\u{2068}'),
    ("PDI", '\u{2069}'),
];

/// Unicode Line Separator (`U+2028`) and Paragraph Separator (`U+2029`).
const LINE_SEPARATORS: [(&str, char); 2] = [("LS", '\u{2028}'), ("PS", '\u{2029}')];

/// BOM (`U+FEFF`) and zero-width format/joiner scalars (`U+200B..=U+200D`, `U+2060`).
const BOM_AND_ZERO_WIDTH: [(&str, char); 5] = [
    ("BOM", '\u{FEFF}'),
    ("ZWSP", '\u{200B}'),
    ("ZWNJ", '\u{200C}'),
    ("ZWJ", '\u{200D}'),
    ("WJ", '\u{2060}'),
];

/// Paired and nested Trojan-Source override/isolate attack sequences.
const TROJAN_SOURCE_SEQUENCES: [(&str, &str); 14] = [
    ("rlo_pdf_ext_spoof", "report_\u{202E}txt.exe\u{202C}"),
    ("lri_pdi_access_spoof", "\u{2066}admin\u{2069}_guest"),
    (
        "rli_pdi_comment_spoof",
        "\u{2067}if_admin\u{2069}_//_\u{2066}begin\u{2069}",
    ),
    (
        "fsi_pdi_nested_lro_pdf",
        "\u{2068}tok_\u{202D}secret\u{202C}\u{2069}",
    ),
    ("lre_rle_pdf_nested", "\u{202A}out\u{202B}in\u{202C}\u{202C}"),
    ("bom_rlo_pdf_combo", "\u{FEFF}\u{202E}gpj.exe\u{202C}"),
    ("alm_rlm_lrm_zwj_combo", "\u{061C}\u{200F}\u{200E}\u{200D}pay"),
    ("unterminated_rlo", "safe\u{202E}gnp.sh"),
    ("unterminated_rli", "v1.0.0\u{2067}-rc1"),
    (
        "crlf_csi_rlo_smuggle",
        "ok\r\n\x1b[31m\u{009B}2J\u{202E}evil\u{202C}",
    ),
    (
        "nul_nel_ls_ps_bidi",
        "head\x00\u{0085}\u{2028}\u{2029}\u{2066}tail\u{2069}",
    ),
    (
        "zwsp_wj_zwnj_homoglyph",
        "hexu\u{200B}-\u{2060}ui\u{200C}-v1.0.0",
    ),
    (
        "multibyte_trojan_mix",
        "caf\u{00E9}\u{202E}\u{4E2D}\u{2066}\u{1F680}\u{2069}\u{202C}",
    ),
    (
        "c1_del_bom_rli_pdi",
        "\x7f\u{0080}\u{009F}\u{FEFF}\u{2067}x\u{2069}",
    ),
];

/// Representative 2-byte, 3-byte, and 4-byte UTF-8 boundary & confusable scalars.
const MULTIBYTE_BOUNDARY_SCALARS: [(&str, char, usize); 14] = [
    ("c1_nel_2b", '\u{0085}', 2),
    ("latin_e_acute_2b", '\u{00E9}', 2),
    ("cyrillic_a_homoglyph_2b", '\u{0430}', 2),
    ("bidi_alm_2b", '\u{061C}', 2),
    ("arabic_indic_digit_1_2b", '\u{0661}', 2),
    ("utf8_2b_max", '\u{07FF}', 2),
    ("utf8_3b_min", '\u{0800}', 3),
    ("zwsp_3b", '\u{200B}', 3),
    ("line_sep_3b", '\u{2028}', 3),
    ("bidi_rlo_3b", '\u{202E}', 3),
    ("cjk_zhong_3b", '\u{4E2D}', 3),
    ("fullwidth_digit_1_3b", '\u{FF11}', 3),
    ("math_bold_digit_1_4b", '\u{1D7CF}', 4),
    ("emoji_rocket_4b", '\u{1F680}', 4),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScalarClass {
    Bidi,
    AsciiC0Del,
    UnicodeC1,
    LineSeparator,
    BomOrZeroWidth,
}

#[derive(Clone, Copy, Debug)]
struct HostileScalar {
    ch: char,
    class: ScalarClass,
    label: &'static str,
}

fn all_84_hostile_scalars() -> Vec<HostileScalar> {
    let mut out = Vec::with_capacity(84);
    for &(label, ch) in &BIDI_SCALARS {
        out.push(HostileScalar {
            ch,
            class: ScalarClass::Bidi,
            label,
        });
    }
    for byte in 0x00u8..=0x1Fu8 {
        out.push(HostileScalar {
            ch: char::from(byte),
            class: ScalarClass::AsciiC0Del,
            label: "C0",
        });
    }
    out.push(HostileScalar {
        ch: '\x7F',
        class: ScalarClass::AsciiC0Del,
        label: "DEL",
    });
    for cp in 0x0080u32..=0x009Fu32 {
        out.push(HostileScalar {
            ch: char::from_u32(cp).expect("valid C1 scalar"),
            class: ScalarClass::UnicodeC1,
            label: "C1",
        });
    }
    for &(label, ch) in &LINE_SEPARATORS {
        out.push(HostileScalar {
            ch,
            class: ScalarClass::LineSeparator,
            label,
        });
    }
    for &(label, ch) in &BOM_AND_ZERO_WIDTH {
        out.push(HostileScalar {
            ch,
            class: ScalarClass::BomOrZeroWidth,
            label,
        });
    }
    out
}

#[inline]
fn is_forbidden_output_scalar(ch: char, allow_pretty_lf: bool) -> bool {
    if allow_pretty_lf && ch == '\n' {
        return false;
    }
    let cp = ch as u32;
    cp <= 0x001F
        || cp == 0x007F
        || (0x0080..=0x009F).contains(&cp)
        || matches!(
            cp,
            0x061C
                | 0x200B..=0x200F
                | 0x2028..=0x202E
                | 0x2060
                | 0x2066..=0x2069
                | 0xFEFF
        )
}

// ---------------------------------------------------------------------------
// Deterministic 64-bit FNV-1a hasher & output hygiene verification helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fnv1a64(u64);

impl Fnv1a64 {
    const fn new() -> Self {
        Self(FNV1A_OFFSET_BASIS)
    }

    #[inline]
    fn write_bytes(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(FNV1A_PRIME);
        }
        self.0 = h;
    }

    #[inline]
    fn write_u8(&mut self, v: u8) {
        self.write_bytes(&[v]);
    }

    #[inline]
    fn write_u32(&mut self, v: u32) {
        self.write_bytes(&v.to_le_bytes());
    }

    #[inline]
    fn write_usize(&mut self, v: usize) {
        self.write_bytes(&(v as u64).to_le_bytes());
    }

    #[inline]
    fn write_bool(&mut self, v: bool) {
        self.write_u8(u8::from(v));
    }

    #[inline]
    fn write_str(&mut self, s: &str) {
        self.write_usize(s.len());
        self.write_bytes(s.as_bytes());
    }

    const fn finish(self) -> u64 {
        self.0
    }
}

#[derive(Default)]
struct FmtCapture {
    buf: String,
}

impl fmt::Write for FmtCapture {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.buf.push_str(s);
        Ok(())
    }
}

fn assert_clean_and_hash(
    context: &str,
    rendered: &str,
    allow_pretty_lf: bool,
    hasher: &mut Fnv1a64,
) {
    if let Some(bad) = rendered
        .chars()
        .find(|&ch| is_forbidden_output_scalar(ch, allow_pretty_lf))
    {
        panic!(
            "{context}: forbidden raw scalar U+{:04X} survived in {rendered:?}",
            bad as u32
        );
    }
    hasher.write_str(rendered);
}

fn verify_display_debug_write<T: fmt::Display + fmt::Debug>(
    context: &str,
    value: &T,
    hasher: &mut Fnv1a64,
) {
    let disp = format!("{value}");
    let dbg = format!("{value:?}");
    let pretty = format!("{value:#?}");

    let mut w_disp = FmtCapture::default();
    write!(&mut w_disp, "{value}").expect("fmt::Write Display cannot fail");
    assert_eq!(w_disp.buf, disp, "{context}: fmt::Write Display mismatch");

    let mut w_dbg = FmtCapture::default();
    write!(&mut w_dbg, "{value:?}").expect("fmt::Write Debug cannot fail");
    assert_eq!(w_dbg.buf, dbg, "{context}: fmt::Write Debug mismatch");

    assert_clean_and_hash(&format!("{context}::Display"), &disp, false, hasher);
    assert_clean_and_hash(&format!("{context}::Debug"), &dbg, false, hasher);
    assert_clean_and_hash(&format!("{context}::PrettyDebug"), &pretty, true, hasher);
    assert_clean_and_hash(
        &format!("{context}::fmt::Write"),
        &w_disp.buf,
        false,
        hasher,
    );
}

fn verify_debug_write<T: fmt::Debug>(context: &str, value: &T, hasher: &mut Fnv1a64) {
    let dbg = format!("{value:?}");
    let pretty = format!("{value:#?}");

    let mut w_dbg = FmtCapture::default();
    write!(&mut w_dbg, "{value:?}").expect("fmt::Write Debug cannot fail");
    assert_eq!(w_dbg.buf, dbg, "{context}: fmt::Write Debug mismatch");

    assert_clean_and_hash(&format!("{context}::Debug"), &dbg, false, hasher);
    assert_clean_and_hash(&format!("{context}::PrettyDebug"), &pretty, true, hasher);
}

fn verify_error_chain(context: &str, err: &(dyn Error + 'static), hasher: &mut Fnv1a64) {
    let mut current: Option<&(dyn Error + 'static)> = Some(err);
    let mut depth = 0usize;
    while let Some(node) = current {
        let disp = format!("{node}");
        let dbg = format!("{node:?}");
        let pretty = format!("{node:#?}");

        let mut w_disp = FmtCapture::default();
        write!(&mut w_disp, "{node}").expect("fmt::Write Error Display cannot fail");
        assert_eq!(w_disp.buf, disp);

        assert_clean_and_hash(
            &format!("{context}[depth={depth}]::Display"),
            &disp,
            false,
            hasher,
        );
        assert_clean_and_hash(
            &format!("{context}[depth={depth}]::Debug"),
            &dbg,
            false,
            hasher,
        );
        assert_clean_and_hash(
            &format!("{context}[depth={depth}]::PrettyDebug"),
            &pretty,
            true,
            hasher,
        );

        current = node.source();
        depth += 1;
        assert!(depth <= 32, "unexpected Error::source cycle on {context}");
    }
    assert!(depth >= 1);
    hasher.write_usize(depth);
}

fn percent_encode_str(raw: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(raw.len() * 3);
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

fn relay_key_from_str(raw: &str) -> [u8; 32] {
    let mut key = [0u8; 32];
    let bytes = raw.as_bytes();
    for (idx, slot) in key.iter_mut().enumerate() {
        *slot = bytes[idx % bytes.len()];
    }
    key[0] |= 0x01;
    key
}

fn build_boundary_str(prefix_len: usize, ch: char, suffix: &str) -> String {
    let mut out = String::with_capacity(prefix_len + ch.len_utf8() + suffix.len());
    for _ in 0..prefix_len {
        out.push('a');
    }
    out.push(ch);
    out.push_str(suffix);
    out
}

// Helper error chain wrappers for testing nested `Error::source()` propagation.

#[derive(Debug)]
struct InnerHostileError {
    detail: String,
}

impl fmt::Display for InnerHostileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "inner: {}", self.detail)
    }
}

impl Error for InnerHostileError {}

#[derive(Debug)]
struct OuterHostileError {
    label: &'static str,
    source: InnerHostileError,
}

impl fmt::Display for OuterHostileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.label, self.source)
    }
}

impl Error for OuterHostileError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

#[derive(Debug)]
struct RedactedCompositeError {
    summary: String,
    source: Option<Box<dyn Error + 'static>>,
}

impl fmt::Display for RedactedCompositeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.summary)
    }
}

impl Error for RedactedCompositeError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source.as_deref()
    }
}

// ---------------------------------------------------------------------------
// Live Catalog / Registry binding ALL 19 locked hexu-* Core crates
// ---------------------------------------------------------------------------

struct Wave5UnicodeUiHost;

impl Plugin for Wave5UnicodeUiHost {
    fn id(&self) -> &'static str {
        "wave5-ui-unicode-bidi-host"
    }

    fn mount(&self, context: Context<'_>) -> io::Result<Exports> {
        context.require(SKILLS_CATALOG)?;
        context.require(FILES_PRESENTATION)?;
        context.require(ACTIVITY_PRESENTATION)?;
        context.require(ACTIVITY_PROFILER)?;
        context.require(ACCOUNT)?;
        context.require(COMPOSER)?;
        context.require(FALLBACK)?;
        context.require(UPDATES_SELECTION)?;
        context.require(ENDPOINT)?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            context.require(BACKGROUND_UPDATES)?;
            context.require(PASEO_HOME)?;
            context.require(HEXU_HOME)?;
            context.require(UPDATES_REPLACEMENT)?;
        }
        Ok(Exports::default())
    }
}

fn build_full_core_registry() -> Registry<Exports> {
    let v1 = NonZeroU32::new(1).expect("v1 non-zero");
    let mut catalog = Catalog::default();
    catalog.register(SkillsCatalogPlugin).unwrap();
    catalog.register(FilesPresentationPlugin).unwrap();
    catalog.register(ActivityPresentationPlugin).unwrap();
    catalog.register(AccountPlugin).unwrap();
    catalog.register(ComposerPlugin).unwrap();
    catalog.register(FallbackPlugin).unwrap();
    catalog.register(UpdatesSelectionPlugin).unwrap();
    catalog.register(EndpointPlugin).unwrap();
    #[cfg(not(target_arch = "wasm32"))]
    {
        catalog.register(UpdatePolicy).unwrap();
        catalog.register(PaseoHomePlugin).unwrap();
        catalog.register(UpdatesReplacementPlugin).unwrap();
    }
    catalog.register(Wave5UnicodeUiHost).unwrap();

    let mut instances = vec![
        Instance {
            id: "skills".into(),
            plugin: "skills-catalog".into(),
            provides: BTreeMap::from([("skills.catalog".into(), v1)]),
            needs: BTreeMap::new(),
        },
        Instance {
            id: "files".into(),
            plugin: "files-presentation".into(),
            provides: BTreeMap::from([("files.presentation".into(), v1)]),
            needs: BTreeMap::new(),
        },
        Instance {
            id: "activity".into(),
            plugin: "activity-presentation".into(),
            provides: BTreeMap::from([
                ("activity.presentation".into(), v1),
                ("activity.profiler".into(), v1),
            ]),
            needs: BTreeMap::new(),
        },
        Instance {
            id: "account".into(),
            plugin: "provider-account".into(),
            provides: BTreeMap::from([("provider.account".into(), v1)]),
            needs: BTreeMap::new(),
        },
        Instance {
            id: "composer".into(),
            plugin: "provider-composer".into(),
            provides: BTreeMap::from([("provider.composer".into(), v1)]),
            needs: BTreeMap::new(),
        },
        Instance {
            id: "fallback".into(),
            plugin: "provider-fallback".into(),
            provides: BTreeMap::from([("provider.fallback".into(), v1)]),
            needs: BTreeMap::new(),
        },
        Instance {
            id: "selection".into(),
            plugin: "updates-selection".into(),
            provides: BTreeMap::from([("updates.selection".into(), v1)]),
            needs: BTreeMap::new(),
        },
        Instance {
            id: "endpoint".into(),
            plugin: "endpoint".into(),
            provides: BTreeMap::from([("connectivity.endpoint".into(), v1)]),
            needs: BTreeMap::new(),
        },
    ];

    let mut ui_needs = BTreeMap::from([
        (
            "skills.catalog".into(),
            Need {
                version: v1,
                provider: Some("skills".into()),
                optional: false,
            },
        ),
        (
            "files.presentation".into(),
            Need {
                version: v1,
                provider: Some("files".into()),
                optional: false,
            },
        ),
        (
            "activity.presentation".into(),
            Need {
                version: v1,
                provider: Some("activity".into()),
                optional: false,
            },
        ),
        (
            "activity.profiler".into(),
            Need {
                version: v1,
                provider: Some("activity".into()),
                optional: false,
            },
        ),
        (
            "provider.account".into(),
            Need {
                version: v1,
                provider: Some("account".into()),
                optional: false,
            },
        ),
        (
            "provider.composer".into(),
            Need {
                version: v1,
                provider: Some("composer".into()),
                optional: false,
            },
        ),
        (
            "provider.fallback".into(),
            Need {
                version: v1,
                provider: Some("fallback".into()),
                optional: false,
            },
        ),
        (
            "updates.selection".into(),
            Need {
                version: v1,
                provider: Some("selection".into()),
                optional: false,
            },
        ),
        (
            "connectivity.endpoint".into(),
            Need {
                version: v1,
                provider: Some("endpoint".into()),
                optional: false,
            },
        ),
    ]);

    #[cfg(not(target_arch = "wasm32"))]
    {
        instances.push(Instance {
            id: "update-policy".into(),
            plugin: "update-policy".into(),
            provides: BTreeMap::from([("updates.background".into(), v1)]),
            needs: BTreeMap::new(),
        });
        instances.push(Instance {
            id: "paseo-home".into(),
            plugin: "paseo-home".into(),
            provides: BTreeMap::from([
                ("host.paseo-home".into(), v1),
                ("host.hexu-home".into(), v1),
            ]),
            needs: BTreeMap::new(),
        });
        instances.push(Instance {
            id: "replacement".into(),
            plugin: "updates-replacement".into(),
            provides: BTreeMap::from([("updates.replacement".into(), v1)]),
            needs: BTreeMap::new(),
        });
        ui_needs.insert(
            "updates.background".into(),
            Need {
                version: v1,
                provider: Some("update-policy".into()),
                optional: false,
            },
        );
        ui_needs.insert(
            "host.paseo-home".into(),
            Need {
                version: v1,
                provider: Some("paseo-home".into()),
                optional: false,
            },
        );
        ui_needs.insert(
            "host.hexu-home".into(),
            Need {
                version: v1,
                provider: Some("paseo-home".into()),
                optional: false,
            },
        );
        ui_needs.insert(
            "updates.replacement".into(),
            Need {
                version: v1,
                provider: Some("replacement".into()),
                optional: false,
            },
        );
    }

    instances.push(Instance {
        id: "ui".into(),
        plugin: "wave5-ui-unicode-bidi-host".into(),
        provides: BTreeMap::new(),
        needs: ui_needs,
    });

    catalog
        .start(Deployment {
            instances,
            pins: BTreeSet::from(["ui".into()]),
        })
        .expect("all locked hexu-* Core services must bind cleanly")
}

// ---------------------------------------------------------------------------
// Per-crate deterministic matrix runners (reused for 2-pass FNV-1a checks)
// ---------------------------------------------------------------------------

struct FailingHostilePlugin {
    id: &'static str,
    err_msg: String,
}

impl Plugin for FailingHostilePlugin {
    fn id(&self) -> &'static str {
        self.id
    }

    fn mount(&self, context: Context<'_>) -> io::Result<Exports> {
        let diag: ContractDiagnostic = context.diagnose_require(ENDPOINT);
        let mut scratch = Fnv1a64::new();
        verify_display_debug_write("plugin Context::diagnose_require", &diag, &mut scratch);
        if let Err(err) = context.require(ENDPOINT) {
            verify_error_chain("plugin Context::require(Err)", &err, &mut scratch);
        }
        Err(io::Error::other(self.err_msg.clone()))
    }
}

fn run_crate_01_plugin_api(registry: &mut Registry<Exports>, hasher: &mut Fnv1a64) {
    let v1 = NonZeroU32::new(1).unwrap();
    let corpus = all_84_hostile_scalars();

    let summary = registry.diagnostic();
    verify_display_debug_write("plugin RegistrySummary", &summary, hasher);

    // 1. Exhaustive 84-scalar sweep across is_valid_name, lease_policy, Registry diagnostics,
    //    PlanError, HostError, StartError, Blocker, and ManifestError.
    for scalar in &corpus {
        let ch = scalar.ch;
        hasher.write_u32(ch as u32);

        let raw_name = format!("svc_{ch}_node");
        let lead_name = format!("{ch}svc");
        let valid = is_valid_name(&raw_name);
        let lead_valid = is_valid_name(&lead_name);
        hasher.write_bool(valid);
        hasher.write_bool(lead_valid);

        match scalar.class {
            ScalarClass::AsciiC0Del => {
                assert!(!lease_policy::is_valid_name_byte(ch as u8));
                assert!(!valid, "C0/DEL U+{:04X} must fail is_valid_name", ch as u32);
                assert!(!lead_valid);
            }
            ScalarClass::UnicodeC1 => {
                assert!(!valid, "C1 U+{:04X} must fail is_valid_name", ch as u32);
                assert!(!lead_valid);
            }
            ScalarClass::LineSeparator => {
                assert!(
                    !lead_valid,
                    "leading LS/PS U+{:04X} must fail is_valid_name",
                    ch as u32
                );
            }
            ScalarClass::Bidi | ScalarClass::BomOrZeroWidth => {}
        }

        let lookup_diag: ContractDiagnostic = registry.diagnose_lookup(&raw_name, ENDPOINT);
        verify_display_debug_write("plugin diagnose_lookup", &lookup_diag, hasher);

        let svc_diag: LookupDisposition = registry.diagnose_service(&raw_name, &raw_name);
        verify_display_debug_write("plugin diagnose_service", &svc_diag, hasher);

        let missing_lease_err: LeaseError = registry
            .acquire(&raw_name, &raw_name)
            .expect_err("unknown hostile instance lease must fail");
        verify_error_chain("plugin LeaseError(missing)", &missing_lease_err, hasher);

        match registry.acquire("endpoint", &raw_name) {
            Ok(mut lease) => {
                verify_display_debug_write(
                    "plugin BlockerSummary(active)",
                    &registry.blocker_summary("endpoint"),
                    hasher,
                );
                registry.release(&mut lease).expect("release must succeed");
                let stale = registry
                    .release(&mut lease)
                    .expect_err("double release must fail as stale");
                verify_error_chain("plugin LeaseError(stale)", &stale, hasher);
            }
            Err(err) => {
                verify_error_chain("plugin LeaseError(invalid_resource)", &err, hasher);
            }
        }

        // PlanError::InvalidName (forced via leading NUL + hostile scalar) + ResolutionDiagnostic.
        let invalid_dep = Deployment {
            instances: vec![Instance {
                id: format!("\0{raw_name}"),
                plugin: raw_name.clone(),
                provides: BTreeMap::new(),
                needs: BTreeMap::new(),
            }],
            pins: BTreeSet::new(),
        };
        let plan_err: PlanError = invalid_dep.resolve().unwrap_err();
        verify_error_chain("plugin PlanError::InvalidName", &plan_err, hasher);
        assert!(format!("{plan_err}").contains(PLUGIN_REDACTED));
        let plan_diag: ResolutionDiagnostic = plan_err.diagnostic();
        verify_display_debug_write("plugin ResolutionDiagnostic", &plan_diag, hasher);

        // Blocker::Lease / RequiredBy redaction with raw hostile scalar.
        verify_display_debug_write("plugin Blocker::Lease", &Blocker::Lease(&raw_name), hasher);
        verify_display_debug_write(
            "plugin Blocker::RequiredBy",
            &Blocker::RequiredBy(&raw_name),
            hasher,
        );

        // ManifestError with traversal + hostile scalar.
        let bad_manifest = serde_json::json!({
            "wasm": {
                "abi": 1,
                "ui": format!("../{raw_name}.wasm"),
            }
        });
        let manifest_err: ManifestError =
            hexu_plugin_api::adapters::discover(&bad_manifest, &serde_json::json!({}), &[])
                .unwrap_err();
        verify_error_chain("plugin ManifestError", &manifest_err, hasher);
    }

    // 2. Paired Trojan-Source sequences across HostError, StartError, PlanError::Missing, and ManifestError.
    for &(seq_id, seq) in &TROJAN_SOURCE_SEQUENCES {
        hasher.write_str(seq_id);

        let mut bad_catalog = Catalog::default();
        bad_catalog.register(EndpointPlugin).unwrap();
        let host_err: HostError = bad_catalog
            .start(Deployment {
                instances: vec![Instance {
                    id: "alpha".into(),
                    plugin: format!("missing-{seq}"),
                    provides: BTreeMap::new(),
                    needs: BTreeMap::new(),
                }],
                pins: BTreeSet::new(),
            })
            .unwrap_err();
        verify_error_chain("plugin HostError(trojan)", &host_err, hasher);
        let host_diag: HostErrorDiagnostic = host_err.diagnostic();
        verify_display_debug_write("plugin HostErrorDiagnostic(trojan)", &host_diag, hasher);

        let mut fail_catalog = Catalog::default();
        fail_catalog
            .register(FailingHostilePlugin {
                id: "failing-trojan",
                err_msg: seq.to_owned(),
            })
            .unwrap();
        let mount_err = fail_catalog
            .start(Deployment {
                instances: vec![Instance {
                    id: "fail-inst".into(),
                    plugin: "failing-trojan".into(),
                    provides: BTreeMap::new(),
                    needs: BTreeMap::new(),
                }],
                pins: BTreeSet::new(),
            })
            .unwrap_err();
        verify_display_debug_write(
            "plugin HostErrorDiagnostic(mount_failed)",
            &mount_err.diagnostic(),
            hasher,
        );

        let plan = Deployment {
            instances: vec![Instance {
                id: "safe-inst".into(),
                plugin: "p".into(),
                provides: BTreeMap::new(),
                needs: BTreeMap::from([(
                    "missing.svc".into(),
                    Need {
                        version: v1,
                        provider: None,
                        optional: true,
                    },
                )]),
            }],
            pins: BTreeSet::new(),
        }
        .resolve()
        .expect("single optional-need plan resolves");
        let start_err: StartError<io::Error> = plan
            .start::<Exports, io::Error>(|_, _| Err(io::Error::other(PLUGIN_REDACTED)))
            .unwrap_err();
        verify_error_chain("plugin StartError(redacted)", &start_err, hasher);
    }

    // 3. Multi-byte UTF-8 boundary offsets across is_valid_name & ManifestError.
    for &(label, ch, width) in &MULTIBYTE_BOUNDARY_SCALARS {
        assert_eq!(ch.len_utf8(), width);
        for offset in [0usize, 1, 31, 63, 127] {
            let candidate = build_boundary_str(offset, ch, "_tail");
            hasher.write_str(label);
            hasher.write_bool(is_valid_name(&candidate));
            let diag = registry.diagnose_lookup(&candidate, ENDPOINT);
            verify_display_debug_write("plugin mb_diagnose_lookup", &diag, hasher);
        }
    }

    let _: Contract<dyn EndpointResolver> = ENDPOINT;
}

fn run_crates_02_03_skills(registry: &Registry<Exports>, hasher: &mut Fnv1a64) {
    let service: &dyn SkillsCatalogService = registry
        .lookup("ui", SKILLS_CATALOG)
        .expect("skills.catalog v1 bound");

    let budget = SkillContextBudget {
        max_catalog_metadata_bytes: Some(256),
        max_catalog_metadata_tokens: Some(64),
        max_total_bytes: Some(1024),
        max_total_tokens: Some(256),
    };

    let corpus = all_84_hostile_scalars();
    let mut fm_buf = Frontmatter::with_capacity(MAX_NAME_BYTES, 1024, MAX_VERSION_BYTES);
    let mut entries = Vec::with_capacity(corpus.len());

    // 1. Exhaustive 84-scalar sweep across frontmatter parsing, alias anti-spoofing,
    //    and all redacted summary / budget surfaces.
    for (idx, scalar) in corpus.iter().enumerate() {
        let ch = scalar.ch;
        hasher.write_u32(ch as u32);

        // Anti-spoofing: none of the 84 scalars may spoof legacy alias or release prefix.
        let spoof_lead = format!("{ch}paseo-tidy");
        let spoof_mid = format!("paseo-{ch}tidy");
        let spoof_trail = format!("paseo-tidy{ch}");
        assert_eq!(canonical_skill_name(&spoof_lead), spoof_lead);
        assert_eq!(canonical_skill_name(&spoof_mid), spoof_mid);
        assert_eq!(canonical_skill_name(&spoof_trail), spoof_trail);
        assert!(!is_release_skill(&spoof_lead));
        assert!(!is_release_skill(&format!("{ch}hexu-core")));

        let path_str = format!("/srv/hexu/skills/sk_{idx}_{ch}/SKILL.md");
        let raw_md = format!(
            "---\nname: sk_{ch}_name\ndescription: >-\n  desc_{ch}_body\nmetadata:\n  version: 1.0.{ch}\n---\n# Body {ch}\n"
        );

        let stats = parse_frontmatter_with_stats_into(service, &path_str, &raw_md, &mut fm_buf);
        let parsed = service.parse_frontmatter(&raw_md);
        assert_eq!(fm_buf, parsed);

        let direct_stats = skill_context_stats(&fm_buf.name, &fm_buf.description, &path_str, &raw_md);
        let fm_stats = skill_context_stats_from_frontmatter(&fm_buf, &path_str, &raw_md);
        assert_eq!(stats, direct_stats);
        assert_eq!(stats, fm_stats);

        let fm_red: RedactedFrontmatterSummary = fm_buf.redacted_summary();
        verify_display_debug_write("skills RedactedFrontmatterSummary", &fm_red, hasher);
        assert!(format!("{fm_red}").contains(SKILLS_REDACTED) || fm_red.name_bytes() > 0);

        let view = FrontmatterView {
            name: &fm_buf.name,
            description: &fm_buf.description,
            version: &fm_buf.version,
        };
        verify_display_debug_write("skills FrontmatterView", &view, hasher);
        verify_display_debug_write(
            "skills FrontmatterView::redacted",
            &view.redacted_summary(),
            hasher,
        );

        let doc_view = SkillDocumentView::from_frontmatter(&fm_buf, &path_str, &raw_md);
        let ctx_red: RedactedContextSummary = doc_view.redacted_summary();
        verify_display_debug_write("skills RedactedContextSummary", &ctx_red, hasher);

        let budgeted: RedactedBudgetedContextSummary = ctx_red.with_budget(budget);
        verify_display_debug_write("skills RedactedBudgetedContextSummary", &budgeted, hasher);

        let eval = stats.evaluate_budget(budget);
        verify_debug_write("skills SkillBudgetEvaluation", &eval, hasher);

        entries.push(SkillContextEntry {
            id: idx,
            stats,
        });
    }

    let summed = sum_skill_context_stats(entries.iter().map(|e| e.stats));
    verify_debug_write("skills sum_skill_context_stats", &summed, hasher);
    let ranked = rank_skill_context_entries(&entries);
    hasher.write_usize(ranked.len());

    // 2. Paired Trojan-Source sequences + Error::source() chain carrying redacted summaries.
    for &(seq_id, seq) in &TROJAN_SOURCE_SEQUENCES {
        let raw_md = format!("---\nname: {seq}\ndescription: {seq}\n---\n{seq}\n");
        let path_str = format!("/srv/hexu/skills/{seq}/SKILL.md");
        let parsed = service.parse_frontmatter(&raw_md);
        let fm_red = parsed.redacted_summary();
        let doc = SkillDocumentView::from_frontmatter(&parsed, &path_str, &raw_md);
        let budgeted = doc.redacted_summary().with_budget(budget);

        let err = RedactedCompositeError {
            summary: format!("{seq_id}: {budgeted}"),
            source: Some(Box::new(RedactedCompositeError {
                summary: format!("{fm_red}"),
                source: None,
            })),
        };
        verify_error_chain("skills trojan Error::source", &err, hasher);
    }

    // 3. Multi-byte UTF-8 boundary truncation around MAX_VERSION_BYTES & MAX_NAME_BYTES.
    for &(_label, ch, width) in &MULTIBYTE_BOUNDARY_SCALARS {
        for delta in 0..=width {
            let name_prefix = MAX_NAME_BYTES.saturating_sub(delta);
            let ver_prefix = MAX_VERSION_BYTES.saturating_sub(delta);
            let desc_prefix = MAX_DESCRIPTION_BYTES.min(512).saturating_sub(delta);
            let name_val = build_boundary_str(name_prefix, ch, "Z");
            let ver_val = build_boundary_str(ver_prefix, ch, "9");
            let desc_val = build_boundary_str(desc_prefix, ch, "D");
            let raw_md = format!(
                "---\nname: {name_val}\ndescription: {desc_val}\nmetadata:\n  version: {ver_val}\n---\nbody\n"
            );
            let parsed = service.parse_frontmatter(&raw_md);
            assert!(parsed.name.len() <= MAX_NAME_BYTES);
            assert!(parsed.version.len() <= MAX_VERSION_BYTES);
            assert!(parsed.description.len() <= MAX_DESCRIPTION_BYTES);
            let red = parsed.redacted_summary();
            verify_display_debug_write("skills utf8_cap RedactedFrontmatterSummary", &red, hasher);
        }
    }
}

fn run_crates_04_05_files(registry: &Registry<Exports>, hasher: &mut Fnv1a64) {
    let service: &dyn FilesPresentationService = registry
        .lookup("ui", FILES_PRESENTATION)
        .expect("files.presentation v1 bound");

    assert!(contains_path_separator("dir/file"));
    assert!(contains_path_separator("dir\\file"));
    assert!(is_hidden_dotfile(".hidden"));

    let corpus = all_84_hostile_scalars();

    // 1. Exhaustive 84-scalar classification and fail-closed redaction.
    for scalar in &corpus {
        let ch = scalar.ch;
        hasher.write_u32(ch as u32);

        let bidi = is_bidi_control(ch);
        let ctrl = is_disallowed_control(ch);
        hasher.write_bool(bidi);
        hasher.write_bool(ctrl);

        match scalar.class {
            ScalarClass::Bidi => {
                assert!(bidi, "U+{:04X} must be classified as BiDi", ch as u32);
                assert!(!ctrl);
            }
            ScalarClass::AsciiC0Del | ScalarClass::UnicodeC1 | ScalarClass::LineSeparator => {
                assert!(
                    ctrl,
                    "U+{:04X} must be classified as disallowed control",
                    ch as u32
                );
                assert!(!bidi);
            }
            ScalarClass::BomOrZeroWidth => {
                assert!(!bidi);
                assert!(!ctrl);
            }
        }

        let raw_label = format!("file_{ch}_name.rs");
        let raw_path = format!("src/dir_{ch}/mod.rs");
        assert_eq!(has_bidi_control(&raw_label), bidi);
        assert_eq!(has_nul_or_control(&raw_label), ctrl);

        let ord_cls = service.compare_classified(
            EntryClass::from_is_dir(false),
            &raw_label,
            EntryClass::from_is_dir(true),
            "alpha",
        );
        let ord_name = service.compare_names(&raw_label, "alpha");
        hasher.write_u8(ord_cls as i8 as u8);
        hasher.write_u8(ord_name as i8 as u8);

        // Hazards inspection on bare label & path.
        let lh: PathHazards = inspect_entry_label_hazards(&raw_label, MAX_ENTRY_LABEL_BYTES);
        let ph: PathHazards = inspect_relative_path_hazards(&raw_path, MAX_RELATIVE_PATH_BYTES);
        verify_debug_write("files PathHazards(label)", &lh, hasher);
        verify_debug_write("files PathHazards(path)", &ph, hasher);

        if bidi || ctrl {
            let l_viol: PathViolation = inspect_entry_label(&raw_label)
                .expect_err("BiDi/control label must fail closed");
            let p_viol: PathViolation = inspect_relative_path(&raw_path)
                .expect_err("BiDi/control relative path must fail closed");
            verify_error_chain("files PathViolation(label)", &l_viol, hasher);
            verify_error_chain("files PathViolation(path)", &p_viol, hasher);

            let red_l: RedactedLabel<'_> = sanitize_entry_label(&raw_label);
            let red_p: RedactedPath<'_> = sanitize_relative_path(&raw_path);
            assert!(red_l.is_redacted());
            assert!(red_p.is_redacted());
            assert_eq!(red_l.as_str(), FILES_REDACTED);
            assert_eq!(red_p.as_str(), FILES_REDACTED);
            verify_display_debug_write("files RedactedLabel", &red_l, hasher);
            verify_display_debug_write("files RedactedPath", &red_p, hasher);

            let mut out_l = String::new();
            write_sanitized_label(&raw_label, MAX_ENTRY_LABEL_BYTES, &mut out_l).unwrap();
            assert_eq!(out_l, FILES_REDACTED);
            assert_clean_and_hash("files write_sanitized_label", &out_l, false, hasher);

            let mut out_p = String::new();
            write_sanitized_path(&raw_path, MAX_RELATIVE_PATH_BYTES, &mut out_p).unwrap();
            assert_eq!(out_p, FILES_REDACTED);
            assert_clean_and_hash("files write_sanitized_path", &out_p, false, hasher);
        } else {
            // For BOM/ZW* scalars, combining with any hazard (traversal, UNC, DOS device, cap=0)
            // must also fail closed with zero leakage.
            let trav = format!("../{raw_label}");
            let viol = inspect_relative_path(&trav).expect_err("traversal must fail closed");
            verify_error_chain("files PathViolation(bom_zw_trav)", &viol, hasher);
            let red_trav = sanitize_relative_path(&trav);
            assert!(red_trav.is_redacted());
            verify_display_debug_write("files RedactedPath(bom_zw_trav)", &red_trav, hasher);

            let cap_viol = inspect_entry_label_with_limit(&raw_label, 4)
                .expect_err("over-cap label must fail closed");
            verify_error_chain("files PathViolation(bom_zw_cap)", &cap_viol, hasher);
            let red_cap = RedactedLabel::with_max_bytes(&raw_label, 4);
            assert!(red_cap.is_redacted());
            verify_display_debug_write("files RedactedLabel(bom_zw_cap)", &red_cap, hasher);
        }
    }

    // 2. Paired Trojan-Source sequences (all fail closed with BiDi/control or traversal wrapper).
    for &(seq_id, seq) in &TROJAN_SOURCE_SEQUENCES {
        let wrapped_label = format!("\u{202E}{seq}");
        let wrapped_path = format!("dir/{seq}/../x");
        let l_err = inspect_entry_label(&wrapped_label).unwrap_err();
        let p_err = inspect_relative_path(&wrapped_path).unwrap_err();
        verify_error_chain(&format!("files trojan label[{seq_id}]"), &l_err, hasher);
        verify_error_chain(&format!("files trojan path[{seq_id}]"), &p_err, hasher);
        verify_display_debug_write(
            "files RedactedLabel(trojan)",
            &sanitize_entry_label(&wrapped_label),
            hasher,
        );
        verify_display_debug_write(
            "files RedactedPath(trojan)",
            &sanitize_relative_path(&wrapped_path),
            hasher,
        );
    }

    // 3. Multi-byte UTF-8 boundary offsets around MAX_ENTRY_LABEL_BYTES & MAX_RELATIVE_PATH_BYTES.
    for &(_label, ch, width) in &MULTIBYTE_BOUNDARY_SCALARS {
        for cap in [16usize, MAX_ENTRY_LABEL_BYTES] {
            for delta in 0..=width {
                let candidate = build_boundary_str(cap.saturating_sub(delta), ch, "");
                let res = inspect_entry_label_with_limit(&candidate, cap);
                hasher.write_bool(res.is_ok());
                if candidate.len() > cap {
                    let err = res.expect_err("over-cap multi-byte label must fail closed");
                    verify_error_chain("files utf8_cap(label)", &err, hasher);
                    let red = RedactedLabel::with_max_bytes(&candidate, cap);
                    assert!(red.is_redacted());
                    verify_display_debug_write("files RedactedLabel(utf8_cap)", &red, hasher);
                }
            }
        }
        let over_path = build_boundary_str(MAX_RELATIVE_PATH_BYTES, ch, "");
        let p_err = inspect_relative_path_with_limit(&over_path, MAX_RELATIVE_PATH_BYTES)
            .expect_err("over-cap multi-byte path must fail closed");
        verify_error_chain("files utf8_cap(path)", &p_err, hasher);
    }
}

fn run_crates_06_07_activity(registry: &Registry<Exports>, hasher: &mut Fnv1a64) {
    let presentation: &dyn ActivityPresentationService = registry
        .lookup("ui", ACTIVITY_PRESENTATION)
        .expect("activity.presentation v1 bound");
    let profiler: &dyn ActivityProfiler = registry
        .lookup("ui", ACTIVITY_PROFILER)
        .expect("activity.profiler v1 bound");

    let wait_proj: WaitProjection = presentation.project_wait(WaitTimingInput {
        now_secs: 4_000,
        start_ms: Some(3_950_000),
        row_ts_secs: Some(3_940),
        last_update_ms: Some(3_960_000),
        live: true,
    });
    verify_display_debug_write("activity WaitProjection", &wait_proj, hasher);
    let mut wait_buf = String::new();
    write_wait_diagnostic(wait_proj, &mut wait_buf).unwrap();
    assert_clean_and_hash("activity write_wait_diagnostic", &wait_buf, false, hasher);

    let all_kinds = [
        SpanKind::Turn,
        SpanKind::TtftThinking,
        SpanKind::Streaming,
        SpanKind::ToolShell,
        SpanKind::ToolFile,
        SpanKind::ToolMcp,
        SpanKind::ToolOther,
        SpanKind::PermissionWait,
        SpanKind::SubagentWait,
        SpanKind::Compaction,
    ];

    let corpus = all_84_hostile_scalars();
    let mut raw_labels = Vec::with_capacity(corpus.len() + TROJAN_SOURCE_SEQUENCES.len());

    // 1. ALL 84 hostile scalars must fail closed in both tool status and span label surfaces.
    for scalar in &corpus {
        let ch = scalar.ch;
        hasher.write_u32(ch as u32);

        let raw_status = format!("running{ch}");
        let red_status: RedactedToolStatus = sanitize_tool_status(&raw_status);
        assert!(red_status.is_redacted());
        assert_eq!(red_status.as_str(), ACTIVITY_REDACTED);
        assert_eq!(
            presentation.classify_tool_phase(&raw_status),
            ToolPhase::Unknown
        );
        assert!(!presentation.is_active(&raw_status));
        verify_display_debug_write("activity RedactedToolStatus", &red_status, hasher);

        let mut status_out = String::new();
        write_sanitized_tool_status(&raw_status, &mut status_out).unwrap();
        assert_eq!(status_out, ACTIVITY_REDACTED);
        assert_clean_and_hash(
            "activity write_sanitized_tool_status",
            &status_out,
            false,
            hasher,
        );

        let raw_label = format!("tool_{ch}_call");
        let viol: SpanLabelViolation = inspect_span_label(&raw_label)
            .expect_err("all 84 hostile scalars must fail inspect_span_label");
        let viol_wide = inspect_span_label_with_limit(&raw_label, 512)
            .expect_err("all 84 hostile scalars must fail wide inspect_span_label");
        verify_display_debug_write("activity SpanLabelViolation", &viol, hasher);
        verify_display_debug_write("activity SpanLabelViolation(wide)", &viol_wide, hasher);

        let san: SanitizedSpanLabel<'_> = sanitize_span_label(&raw_label);
        assert!(san.is_redacted());
        assert_eq!(san.as_str(), REDACTED_SPAN_LABEL);
        verify_display_debug_write("activity SanitizedSpanLabel", &san, hasher);

        let mut span_out = String::new();
        write_sanitized_span_label(&raw_label, &mut span_out).unwrap();
        assert_eq!(span_out, REDACTED_SPAN_LABEL);
        assert_clean_and_hash("activity write_sanitized_span_label", &span_out, false, hasher);

        span_out.clear();
        write_sanitized_span_label_with_limit(&raw_label, MAX_SPAN_LABEL_BYTES * 4, &mut span_out)
            .unwrap();
        assert_eq!(span_out, REDACTED_SPAN_LABEL);
        assert_clean_and_hash(
            "activity write_sanitized_span_label_with_limit",
            &span_out,
            false,
            hasher,
        );

        raw_labels.push(raw_label);
    }

    // 2. Paired Trojan-Source sequences also fail closed.
    for &(_seq_id, seq) in &TROJAN_SOURCE_SEQUENCES {
        let viol = inspect_span_label(seq).expect_err("Trojan-Source span label must fail closed");
        verify_display_debug_write("activity SpanLabelViolation(trojan)", &viol, hasher);
        let san = sanitize_span_label(seq);
        assert!(san.is_redacted());
        verify_display_debug_write("activity SanitizedSpanLabel(trojan)", &san, hasher);
        raw_labels.push(seq.to_owned());
    }

    // 3. Multi-byte UTF-8 boundary offsets around MAX_SPAN_LABEL_BYTES (all non-ASCII fail closed).
    for &(_label, ch, width) in &MULTIBYTE_BOUNDARY_SCALARS {
        for delta in 0..=width {
            let candidate = build_boundary_str(MAX_SPAN_LABEL_BYTES.saturating_sub(delta), ch, "");
            let viol = inspect_span_label(&candidate)
                .expect_err("non-ASCII multi-byte span label must fail closed");
            verify_display_debug_write("activity SpanLabelViolation(mb)", &viol, hasher);
        }
    }

    // 4. Feed all hostile labels through bound ActivityProfiler::derive_profile,
    //    SpanRing, LatencyHistogram, LatencySummary, and ChromeTrace/Speedscope JSON exports.
    let now_ms = 90_000_i64;
    let raw_inputs: Vec<TimelineTimestampInput<'_>> = raw_labels
        .iter()
        .enumerate()
        .map(|(idx, lbl)| TimelineTimestampInput {
            id: (idx as u32) + 1,
            parent_id: if idx == 0 {
                None
            } else {
                Some(((idx - 1) / 4) as u32 + 1)
            },
            kind: all_kinds[idx % all_kinds.len()],
            label: lbl.as_str(),
            start_ms: 10_000 + (idx as i64) * 100,
            end_ms: if idx % 11 == 0 {
                None
            } else {
                Some(10_250 + (idx as i64) * 120)
            },
        })
        .collect();

    for rec in &raw_inputs {
        verify_debug_write("activity TimelineTimestampInput", rec, hasher);
        let inp_diag: TimelineInputDiagnostic<'_> = rec.diagnostic();
        verify_display_debug_write("activity TimelineInputDiagnostic", &inp_diag, hasher);
        assert!(rec.sanitized_label().is_redacted());
    }

    let raw_tl: ProfilerTimeline = profiler.derive_profile(42, now_ms, &raw_inputs);
    assert_eq!(raw_tl.span_count(), raw_inputs.len());
    verify_debug_write("activity ProfilerTimeline", &raw_tl, hasher);
    let tl_diag: TimelineDiagnostic = raw_tl.diagnostic();
    verify_display_debug_write("activity TimelineDiagnostic", &tl_diag, hasher);

    for span in &raw_tl.spans {
        verify_debug_write("activity ProfilerSpan", span, hasher);
        let sdiag: SpanDiagnostic<'_> = span.diagnostic();
        verify_display_debug_write("activity SpanDiagnostic", &sdiag, hasher);
        assert!(span.sanitized_label().is_redacted());
    }
    for node in &raw_tl.flame_nodes {
        verify_debug_write("activity FlameNode", node, hasher);
        let fdiag: FlameNodeDiagnostic<'_> = node.diagnostic();
        verify_display_debug_write("activity FlameNodeDiagnostic", &fdiag, hasher);
        assert!(node.sanitized_label().is_redacted());
    }

    let sum_tl: LatencySummary = summarize_timeline_latencies(&raw_tl);
    let sum_rec: LatencySummary = summarize_record_latencies(now_ms, &raw_inputs);
    verify_debug_write("activity LatencySummary(tl)", &sum_tl, hasher);
    verify_debug_write("activity LatencySummary(rec)", &sum_rec, hasher);

    let mut hist = LatencyHistogram::new();
    for rec in &raw_inputs {
        hist.record_span_timestamps(rec.start_ms, rec.end_ms, now_ms);
    }
    verify_debug_write("activity LatencyHistogram", &hist, hasher);

    let sanitized_inputs: Vec<TimelineTimestampInput<'_>> = raw_inputs
        .iter()
        .map(|rec| TimelineTimestampInput {
            label: rec.sanitized_label().as_str(),
            ..*rec
        })
        .collect();
    let sanitized_tl = derive_profile(43, now_ms, &sanitized_inputs);
    let mut ring: SpanRing<128> = SpanRing::new();
    for rec in &sanitized_inputs {
        ring.complete_input(*rec, now_ms);
    }
    verify_debug_write("activity SpanRing", &ring, hasher);
    for rec in ring.iter() {
        let completed: &CompletedSpanRecord = rec;
        assert_eq!(completed.label(), REDACTED_SPAN_LABEL);
        verify_debug_write("activity CompletedSpanRecord", completed, hasher);
    }
    let ring_tl = ring.derive_profile(44, now_ms);

    for tl in [&sanitized_tl, &ring_tl] {
        for fmt_kind in [
            TraceExportFormat::ChromeTraceJson,
            TraceExportFormat::SpeedscopeJson,
        ] {
            let exported = export_trace(tl, fmt_kind);
            assert_clean_and_hash("activity export_trace", &exported, false, hasher);
        }
    }

    let err = RedactedCompositeError {
        summary: format!("profiler: {tl_diag}"),
        source: Some(Box::new(RedactedCompositeError {
            summary: format!("wait: {wait_proj}"),
            source: None,
        })),
    };
    verify_error_chain("activity Error::source", &err, hasher);
}

fn run_crates_08_09_provider(registry: &Registry<Exports>, hasher: &mut Fnv1a64) {
    let account: &dyn Account = registry
        .lookup("ui", ACCOUNT)
        .expect("provider.account v1 bound");
    let _composer: &dyn Composer = registry
        .lookup("ui", COMPOSER)
        .expect("provider.composer v1 bound");
    let _fallback = registry
        .lookup("ui", FALLBACK)
        .expect("provider.fallback v1 bound");

    assert_eq!(account.quota_tone(92.5), Some(QuotaTone::Danger));
    let mut acct_buf = String::new();
    account.format_tokens(Some(64_000), &mut acct_buf).unwrap();
    account
        .format_context(
            ContextUsage {
                used_tokens: Some(32_000),
                capacity_tokens: Some(128_000),
            },
            &mut acct_buf,
        )
        .unwrap();
    assert_clean_and_hash("provider Account format", &acct_buf, false, hasher);

    let fallback_plugin = FallbackPlugin;
    let mut breaker = ProviderCircuitBreaker::new(3, CircuitBreakerConfig::new_default());
    let corpus = all_84_hostile_scalars();

    // 1. Exhaustive 84-scalar sweep across scope validation, control detection,
    //    redact_str, redact_io_error (flat + nested Error::source), FailureClass, and FallbackPlugin.
    for (idx, scalar) in corpus.iter().enumerate() {
        let ch = scalar.ch;
        hasher.write_u32(ch as u32);

        let raw_id = format!("acct_{ch}_id");
        // All 84 scalars fail strict ASCII scope-identifier validation.
        assert!(
            !is_valid_scope_identifier(&raw_id),
            "U+{:04X} must fail is_valid_scope_identifier",
            ch as u32
        );
        let bad_scope = Scope {
            account: &raw_id,
            provider: "openai",
            host: "api.example.invalid",
            model: "gpt",
            execution: Execution::Cloud,
        };
        assert!(!is_valid_scope(bad_scope));

        let ctrl_flagged = has_control_chars(&raw_id);
        hasher.write_bool(ctrl_flagged);
        if matches!(
            ch as u32,
            0x0000..=0x001F
                | 0x007F..=0x009F
                | 0x200B..=0x200D
                | 0x202A..=0x202E
                | 0x2066..=0x2069
                | 0xFEFF
        ) {
            assert!(
                ctrl_flagged,
                "has_control_chars must flag U+{:04X}",
                ch as u32
            );
            assert_eq!(redact_str(&raw_id), PROVIDER_REDACTED);
        }

        // redact_str on secret + hostile scalar always returns PROVIDER_REDACTED.
        let combined = format!("Bearer sk_live_W5606Token{ch}End");
        let redacted = redact_str(&combined);
        assert_eq!(redacted, PROVIDER_REDACTED);
        assert_clean_and_hash("provider redact_str", redacted, false, hasher);

        // redact_io_error flat and nested Error::source() chains drop raw messages and sources.
        let flat = redact_io_error(io::Error::new(io::ErrorKind::InvalidInput, raw_id.clone()));
        assert_eq!(flat.to_string(), PROVIDER_REDACTED);
        assert!(flat.source().is_none());
        verify_error_chain("provider redact_io_error(flat)", &flat, hasher);

        let nested = io::Error::new(
            io::ErrorKind::PermissionDenied,
            OuterHostileError {
                label: "upstream",
                source: InnerHostileError { detail: raw_id },
            },
        );
        let nested_red = redact_io_error(nested);
        assert_eq!(nested_red.to_string(), PROVIDER_REDACTED);
        assert!(nested_red.source().is_none());
        verify_error_chain("provider redact_io_error(nested)", &nested_red, hasher);

        // FailureClass, Retry-After, FallbackPlugin routing, and ChainHealthSnapshot summary.
        let wire = format!("rate_limit_exceeded:{ch}");
        let fc_wire = FailureClass::from_wire_code(&wire);
        let fc_http = FailureClass::from_http_or_wire_code(Some(429), Some(&wire));
        let retry = parse_retry_after_seconds_ms(&wire, 1_000, 60_000);
        verify_debug_write("provider FailureClass(wire)", &fc_wire, hasher);
        verify_debug_write("provider FailureClass(http)", &fc_http, hasher);
        verify_debug_write("provider retry_after", &retry, hasher);

        let ts = 1_000 + (idx as u64) * 25;
        let mut route = fallback_plugin.start_route(&mut breaker, 3, ts);
        let decision = fallback_plugin.route_wire_failure(
            &mut route,
            &mut breaker,
            Some(429),
            Some(&wire),
            Some(&wire),
            ts + 5,
        );
        verify_debug_write("provider RoutedDecision", &decision, hasher);

        let snap: ChainHealthSnapshot = fallback_plugin.health_snapshot(&breaker, ts + 10);
        verify_debug_write("provider ChainHealthSnapshot", &snap, hasher);
        let mut summary = String::new();
        format_chain_health_summary(&snap, &mut summary).unwrap();
        assert_clean_and_hash("provider format_chain_health_summary", &summary, false, hasher);
    }

    // 2. Paired Trojan-Source sequences + multi-byte UTF-8 boundary around MAX_SCOPE_ID_LEN.
    for &(_seq_id, seq) in &TROJAN_SOURCE_SEQUENCES {
        assert!(!is_valid_scope_identifier(seq));
        assert!(has_control_chars(seq));
        assert_eq!(redact_str(seq), PROVIDER_REDACTED);
    }
    for &(_label, ch, width) in &MULTIBYTE_BOUNDARY_SCALARS {
        for delta in 0..=width {
            let candidate = build_boundary_str(MAX_SCOPE_ID_LEN.saturating_sub(delta), ch, "");
            assert!(!is_valid_scope_identifier(&candidate));
        }
    }
}

fn run_crates_10_11_updates_selection(registry: &Registry<Exports>, hasher: &mut Fnv1a64) {
    let service: &dyn UpdatesSelectionService = registry
        .lookup("ui", UPDATES_SELECTION)
        .expect("updates.selection v1 bound");

    let components = [
        ReleaseComponent::Ui,
        ReleaseComponent::Server,
        ReleaseComponent::Cli,
        ReleaseComponent::Installer,
        ReleaseComponent::Packages,
        ReleaseComponent::Any,
    ];
    let corpus = all_84_hostile_scalars();

    // 1. ALL 84 hostile scalars must be rejected by is_safe_tag and fail closed across all components.
    for scalar in &corpus {
        let ch = scalar.ch;
        hasher.write_u32(ch as u32);

        let bad_tag_lead = format!("{ch}hexu-ui-v1.0.0");
        let bad_tag_mid = format!("hexu-ui-v1.{ch}0.0");
        let bad_tag_trail = format!("hexu-ui-v1.0.0{ch}");
        assert!(!is_safe_tag(&bad_tag_lead));
        assert!(!is_safe_tag(&bad_tag_mid));
        assert!(!is_safe_tag(&bad_tag_trail));

        let candidates = [
            ReleaseCandidate {
                tag: &bad_tag_lead,
                draft: false,
                prerelease: false,
                has_required_asset: true,
            },
            ReleaseCandidate {
                tag: &bad_tag_mid,
                draft: false,
                prerelease: false,
                has_required_asset: true,
            },
            ReleaseCandidate {
                tag: &bad_tag_trail,
                draft: false,
                prerelease: false,
                has_required_asset: true,
            },
            ReleaseCandidate {
                tag: "hexu-ui-v2.4.0",
                draft: false,
                prerelease: false,
                has_required_asset: true,
            },
        ];

        for comp in components {
            let (selected, summary): (Option<&str>, ReleaseSelectionSummary) =
                select_component_release_with_summary(&candidates, ReleaseChannel::Stable, comp);
            assert_eq!(
                service.select_release_for_component(&candidates, ReleaseChannel::Stable, comp),
                selected
            );
            assert!(summary.counts_consistent());
            verify_display_debug_write("updates_selection Summary", &summary, hasher);

            if let Some(tag) = selected {
                assert_eq!(tag, "hexu-ui-v2.4.0");
            }

            let pre_summary =
                summarize_component_selection(&candidates, ReleaseChannel::Prerelease, comp);
            verify_display_debug_write("updates_selection PreSummary", &pre_summary, hasher);

            for cand in &candidates[..3] {
                let reason: TagRejectionReason =
                    inspect_tag_for_component(cand.tag, comp).expect_err("hostile tag rejected");
                verify_display_debug_write("updates_selection TagRejectionReason", &reason, hasher);

                let cand_err = inspect_candidate_for_component(*cand, ReleaseChannel::Stable, comp)
                    .expect_err("hostile candidate rejected");
                verify_display_debug_write("updates_selection CandRejection", &cand_err, hasher);
            }
            if let Ok(insp) = inspect_tag_for_component("hexu-ui-v2.4.0", comp) {
                let insp: TagInspection = insp;
                verify_display_debug_write("updates_selection TagInspection", &insp, hasher);
            }
        }
    }

    // 2. Paired Trojan-Source sequences and multi-byte / confusable digits fail closed.
    for &(seq_id, seq) in &TROJAN_SOURCE_SEQUENCES {
        assert!(!is_safe_tag(seq));
        let reason = inspect_tag_for_component(seq, ReleaseComponent::Ui).unwrap_err();
        let err = RedactedCompositeError {
            summary: format!("{seq_id}: {reason}"),
            source: Some(Box::new(RedactedCompositeError {
                summary: format!("reject={reason}"),
                source: None,
            })),
        };
        verify_error_chain("updates_selection trojan Error::source", &err, hasher);
    }
    for &(_label, ch, _width) in &MULTIBYTE_BOUNDARY_SCALARS {
        let mb_tag = format!("hexu-ui-v1.{ch}.0");
        assert!(!is_safe_tag(&mb_tag));
        let reason = inspect_tag_for_component(&mb_tag, ReleaseComponent::Ui).unwrap_err();
        verify_display_debug_write("updates_selection mb TagRejectionReason", &reason, hasher);
    }

    let next_action =
        resolve_next_asset_action(PackageFeed::PackagesRepo, AssetLookupOutcome::NotFound);
    verify_debug_write("updates_selection NextAssetAction", &next_action, hasher);
}

fn verify_direct_endpoint_result(
    ctx: &str,
    res: Result<DirectEndpoint, DirectEndpointError>,
    hasher: &mut Fnv1a64,
) {
    match res {
        Ok(ep) => {
            hasher.write_u8(1);
            let red: RedactedDirectEndpoint = ep.redacted_summary();
            verify_display_debug_write(&format!("{ctx}::RedactedDirectEndpoint"), &red, hasher);
            verify_debug_write(&format!("{ctx}::DirectEndpoint"), &ep, hasher);
        }
        Err(err) => {
            hasher.write_u8(0);
            verify_error_chain(&format!("{ctx}::DirectEndpointError"), &err, hasher);
            let red: RedactedDirectError = err.redacted_summary();
            verify_display_debug_write(&format!("{ctx}::RedactedDirectError"), &red, hasher);
        }
    }
}

fn run_crates_12_13_endpoint(registry: &Registry<Exports>, hasher: &mut Fnv1a64) {
    let resolver: &dyn EndpointResolver = registry
        .lookup("ui", ENDPOINT)
        .expect("connectivity.endpoint v1 bound");

    let corpus = all_84_hostile_scalars();

    // 1. Exhaustive 84-scalar sweep across ssrf_policy, normalize_direct_ws, EndpointResolver::parse,
    //    Endpoint/Relay/DirectAuth redaction, and MobileDisposition diagnostics.
    for scalar in &corpus {
        let ch = scalar.ch;
        hasher.write_u32(ch as u32);

        let ssrf_forbidden = ssrf_policy::is_forbidden_control_scalar(ch as u32);
        hasher.write_bool(ssrf_forbidden);
        match scalar.class {
            ScalarClass::AsciiC0Del | ScalarClass::UnicodeC1 | ScalarClass::LineSeparator => {
                assert!(
                    ssrf_forbidden,
                    "ssrf_policy must reject U+{:04X}",
                    ch as u32
                );
            }
            ScalarClass::Bidi | ScalarClass::BomOrZeroWidth => {
                assert!(!ssrf_forbidden);
            }
        }

        let pct = percent_encode_str(&ch.to_string());

        if ssrf_forbidden {
            // Raw and percent-encoded userinfo MUST fail closed.
            for case in [
                format!("wss://host{ch}.example.invalid:8443/ws"),
                format!("wss://example.invalid:8443/ws/{ch}x"),
                format!("wss://u{ch}:pass@example.invalid:8443/ws"),
                format!("wss://user{pct}:pass@example.invalid:8443/ws"),
                format!("wss://user:pass{pct}@example.invalid:8443/ws"),
            ] {
                let res = resolver.normalize_direct_ws(&case);
                assert_eq!(res, normalize_direct_ws(&case));
                assert!(
                    res.is_err(),
                    "normalize_direct_ws must fail closed on U+{:04X}: {case:?}",
                    ch as u32
                );
                verify_direct_endpoint_result("endpoint ssrf_forbidden", res, hasher);
            }
        } else {
            // BiDi / BOM / ZW* in fragment, backslash, or double-@ MUST fail closed;
            // in path/query/userinfo they must still produce completely clean redacted outputs.
            for bad in [
                format!("wss://example.invalid/ws#offer={ch}"),
                format!("wss://good.invalid\\{ch}@evil.invalid/ws"),
                format!("wss://a@{ch}@example.invalid/ws"),
            ] {
                let err = resolver
                    .normalize_direct_ws(&bad)
                    .expect_err("smuggling with BiDi/invisible must fail closed");
                verify_direct_endpoint_result("endpoint bidi_bad", Err(err), hasher);
                if let Err(pe) = resolver.parse(&bad) {
                    let pe: ParseError = pe;
                    verify_error_chain("endpoint ParseError", &pe, hasher);
                    let red_pe: RedactedParseError = pe.redacted_summary();
                    verify_display_debug_write("endpoint RedactedParseError", &red_pe, hasher);
                }
            }

            let direct_with_auth = format!(
                "wss://u_{pct}:p_{pct}@relay.example.invalid:8443/ws?token={pct}"
            );
            let res = resolver.normalize_direct_ws(&direct_with_auth);
            assert_eq!(res, normalize_direct_ws(&direct_with_auth));
            verify_direct_endpoint_result("endpoint bidi_auth", res, hasher);
        }

        // Full Endpoint carrying hostile Relay password & KeylessRelay server_id.
        let secret_url = Url::parse(&format!(
            "wss://u_{pct}:p_{pct}@relay.example.invalid:443/ws?api_key={pct}#offer={pct}"
        ))
        .expect("percent-encoded URL must parse");
        let raw_payload = format!("srv_{ch}_tok");
        let endpoint = Endpoint {
            url: secret_url,
            relay: Some(Relay {
                key: relay_key_from_str(&raw_payload),
                password: Some(raw_payload.clone()),
            }),
            disposition: EndpointDisposition::KeylessRelay {
                server_id: raw_payload.clone(),
            },
        };
        let red_ep: RedactedEndpoint = endpoint.redacted_summary();
        assert!(red_ep.requires_secret_redaction());
        verify_display_debug_write("endpoint RedactedEndpoint", &red_ep, hasher);
        assert!(format!("{red_ep}").contains(ENDPOINT_REDACTED));

        let mob_disp: MobileDisposition = resolver.mobile_disposition(&endpoint);
        let red_diag: RedactedDispositionDiagnostic = mob_disp.redacted_diagnostic_for(&endpoint);
        verify_display_debug_write("endpoint RedactedDispositionDiagnostic", &red_diag, hasher);

        if let Some(d_err) = mob_disp.dial_error() {
            verify_error_chain("endpoint dial_error", &d_err, hasher);
        }
        if let Some(s_err) = mob_disp.save_error() {
            verify_error_chain("endpoint save_error", &s_err, hasher);
        }

        let auth = DirectAuth {
            username: Some(raw_payload.clone()),
            password: Some(raw_payload),
        };
        verify_debug_write("endpoint DirectAuth", &auth, hasher);
    }

    // 2. Paired Trojan-Source sequences + multi-byte UTF-8 boundary offsets.
    for &(_seq_id, seq) in &TROJAN_SOURCE_SEQUENCES {
        let bad = format!("wss://relay.example.invalid/ws#offer={seq}");
        let err = resolver.normalize_direct_ws(&bad).unwrap_err();
        verify_direct_endpoint_result("endpoint trojan_frag", Err(err), hasher);
    }
    for &(_label, ch, _width) in &MULTIBYTE_BOUNDARY_SCALARS {
        let pct = percent_encode_str(&ch.to_string());
        let url_str = format!("wss://relay.example.invalid:8443/ws/{pct}?k={pct}");
        let res = resolver.normalize_direct_ws(&url_str);
        verify_direct_endpoint_result("endpoint mb_ws", res, hasher);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn run_crates_14_15_update_policy(registry: &Registry<Exports>, hasher: &mut Fnv1a64) {
    let bg_updates: &dyn BackgroundUpdates = registry
        .lookup("ui", BACKGROUND_UPDATES)
        .expect("updates.background v1 bound");
    assert!(bg_updates.enabled(false, false));
    assert!(!bg_updates.enabled(true, false));

    let policy = UpdatePolicy;
    let corpus = all_84_hostile_scalars();

    // 1. ALL 84 hostile scalars must fail closed in parse_channel and UpdateVersion::parse,
    //    and produce completely clean RedactedUpdateSource / Eligibility / Schedule diagnostics.
    for scalar in &corpus {
        let ch = scalar.ch;
        hasher.write_u32(ch as u32);

        let bad_chan = format!("stable{ch}");
        let bad_ver = format!("1.2.3{ch}");
        let lead_ver = format!("{ch}1.2.3");
        assert_eq!(parse_channel(&bad_chan), None);
        assert_eq!(parse_channel(&format!("{ch}stable")), None);
        assert_eq!(UpdateVersion::parse(&bad_ver), None);
        assert_eq!(UpdateVersion::parse(&lead_ver), None);
        assert_eq!(
            parse_channel("stable"),
            Some(UpdateReleaseChannel::Stable.policy_code())
        );

        let feed_url = format!("https://updates.example.invalid/feed/{ch}?t={ch}");
        let source = RedactedUpdateSource::new(&bad_chan, Some(&feed_url), Some(&bad_ver));
        verify_display_debug_write("update RedactedUpdateSource", &source, hasher);
        assert!(format!("{source}").contains(UPDATE_REDACTED));

        let elig_sum = UpdateEligibilitySummary::evaluate_with_source(
            false, false, true, source, true, 100, 200,
        );
        verify_display_debug_write("update UpdateEligibilitySummary", &elig_sum, hasher);

        let sched_sum = UpdateScheduleSummary::evaluate_with_source(
            50_000,
            Some(49_000),
            Some(50_010),
            300,
            600,
            2,
            source,
        );
        verify_display_debug_write("update UpdateScheduleSummary", &sched_sum, hasher);

        let req = UpdateEligibilityRequest {
            startup_benchmark: false,
            scripted: false,
            user_enabled: true,
            channel: &bad_chan,
            opt_in_prerelease: false,
            current_version: &bad_ver,
            available_version: &lead_ver,
            device: DeviceConditions {
                offline: false,
                metered_network: true,
                allow_metered: false,
                on_battery: true,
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
                consecutive_failures: 1,
            },
        };
        let res_method = policy.evaluate_eligibility(&req);
        let res_fn = evaluate_eligibility(&req);
        assert_eq!(res_method, res_fn);
        verify_debug_write("update UpdateEligibility", &res_fn, hasher);
        verify_debug_write(
            "update evaluate_environment",
            &evaluate_environment(req.device),
            hasher,
        );
        verify_debug_write(
            "update evaluate_schedule",
            &evaluate_schedule(req.clock),
            hasher,
        );
        verify_display_debug_write("update UpdateDecision", &elig_sum.decision(), hasher);
        verify_display_debug_write(
            "update ScheduleDisposition",
            &sched_sum.disposition(),
            hasher,
        );
    }

    // 2. Paired Trojan-Source sequences + non-ASCII digit/homoglyph confusables fail closed.
    for &(seq_id, seq) in &TROJAN_SOURCE_SEQUENCES {
        assert_eq!(parse_channel(seq), None);
        assert_eq!(UpdateVersion::parse(seq), None);
        let source = RedactedUpdateSource::new(seq, Some(seq), Some(seq));
        let elig = UpdateEligibilitySummary::evaluate_with_source(
            false, false, true, source, true, 10, 20,
        );
        let err = RedactedCompositeError {
            summary: format!("{seq_id}: {elig}"),
            source: Some(Box::new(RedactedCompositeError {
                summary: format!("source={source}"),
                source: None,
            })),
        };
        verify_error_chain("update trojan Error::source", &err, hasher);
    }
    for &(_label, ch, _width) in &MULTIBYTE_BOUNDARY_SCALARS {
        assert_eq!(UpdateVersion::parse(&format!("{ch}.0.0")), None);
        assert_eq!(parse_channel(&format!("st{ch}ble")), None);
    }

    verify_display_debug_write(
        "update Decision(fail_closed)",
        &UpdateDecision::from_policy_code_fail_closed(255),
        hasher,
    );
    verify_display_debug_write(
        "update Schedule(fail_closed)",
        &ScheduleDisposition::from_policy_code_fail_closed(255),
        hasher,
    );
}

#[cfg(not(target_arch = "wasm32"))]
fn run_crates_16_17_home(registry: &Registry<Exports>, hasher: &mut Fnv1a64) {
    let paseo_home_svc: &dyn PaseoHomeService = registry
        .lookup("ui", PASEO_HOME)
        .expect("host.paseo-home v1 bound");
    let hexu_home_svc: &dyn HexuHomeService = registry
        .lookup("ui", HEXU_HOME)
        .expect("host.hexu-home v1 bound");

    let probes = [
        (HomeProbe::default(), ConflictProbe::default()),
        (
            HomeProbe {
                has_override: true,
                server_paseo_present: true,
                legacy_paseo_present: false,
                upstream_present: true,
            },
            ConflictProbe {
                needs_alias_link: true,
                ..ConflictProbe::default()
            },
        ),
        (
            HomeProbe {
                legacy_paseo_present: true,
                ..HomeProbe::default()
            },
            ConflictProbe {
                conflicting_writer_lock: true,
                broken_link: true,
                split_homes: true,
                identity_mismatch: true,
                needs_alias_link: false,
            },
        ),
    ];

    let corpus = all_84_hostile_scalars();

    // 1. Exhaustive 84-scalar sweep across env sanitization, precedence, diagnostics,
    //    bound PaseoHomeService/HexuHomeService, and junction reparse rejection.
    for scalar in &corpus {
        let ch = scalar.ch;
        hasher.write_u32(ch as u32);

        let unix_val = format!("/srv/hexu/u_{ch}");
        let win_val = format!("D:\\hexu\\u_{ch}\\.hexu");
        let is_nul = ch == '\0';
        let is_ctrl = matches!(
            scalar.class,
            ScalarClass::AsciiC0Del | ScalarClass::UnicodeC1
        );

        assert_eq!(contains_nul_byte(&unix_val), is_nul);
        assert_eq!(contains_control_char(&unix_val), is_ctrl);

        if is_ctrl {
            let err_kind = sanitize_env_value(&unix_val)
                .expect_err("C0/DEL/C1 must fail closed in sanitize_env_value");
            verify_display_debug_write("home HomeEnvErrorKind", &err_kind, hasher);
            let opt_err = sanitize_optional_env_value(Some(&win_val))
                .expect_err("C0/DEL/C1 must fail closed in sanitize_optional_env_value");
            verify_display_debug_write("home HomeEnvErrorKind(opt)", &opt_err, hasher);
            // Poisoned higher-precedence HEXU_HOME must fail closed rather than downgrade to HOME.
            let prec_err = resolve_home_env(Some(&unix_val), None, Some("/srv/hexu/clean"))
                .expect_err("poisoned HEXU_HOME must fail closed without downgrade");
            verify_error_chain("home resolve_home_env(Err)", &prec_err, hasher);
            assert!(prec_err.to_string().contains(REDACTED_HOME_VALUE));
        } else {
            let san = resolve_home_env(Some(&unix_val), None, Some("/srv/hexu/clean"))
                .expect("non-control scalar env resolves to redacted summary");
            let san: SanitizedHomeEnv<'_> = san;
            verify_display_debug_write("home SanitizedHomeEnv", &san, hasher);
            assert!(san.to_string().contains(REDACTED_HOME_VALUE));
        }

        let env = HexuHomeEnv {
            platform: HomePlatform::Unix,
            user_home: &unix_val,
            cwd: "/var/work/app",
            cli_home: Some(&unix_val),
            hexu_home: Some(&unix_val),
            paseo_home: Some("/srv/hexu/fallback"),
        };
        let env_diag: HomeEnvDiagnostic = env.diagnose_env();
        verify_display_debug_write("home HomeEnvDiagnostic", &env_diag, hasher);
        if let Some(err) = env_diag.error() {
            let err: HomeEnvError = err;
            verify_error_chain("home HomeEnvError(diag)", &err, hasher);
        }
        match env.sanitize() {
            Ok(san) => verify_display_debug_write("home HexuHomeEnv::sanitize(Ok)", &san, hasher),
            Err(err) => verify_error_chain("home HexuHomeEnv::sanitize(Err)", &err, hasher),
        }
        match env.resolve_env_precedence() {
            Ok(san) => verify_display_debug_write("home precedence(Ok)", &san, hasher),
            Err(err) => verify_error_chain("home precedence(Err)", &err, hasher),
        }

        for &(probe, conflict) in &probes {
            let res: HomeResolution = paseo_home_svc.evaluate(probe, conflict);
            verify_display_debug_write("home HomeResolution", &res, hasher);
            let res_diag: HomeResolutionDiagnostic = env.diagnose_resolution(probe, conflict);
            verify_display_debug_write("home HomeResolutionDiagnostic", &res_diag, hasher);
        }

        let src = hexu_home_svc.resolve_source(Some(&unix_val), None);
        verify_display_debug_write("home HexuHomeSource", &src, hasher);

        // Adversarial junction target (traversal + hostile scalar) must fail closed cleanly.
        let bad_junc = format!("D:\\hexu\\{ch}\\..\\paseo");
        let junc_err = build_junction_reparse_buffer(&bad_junc)
            .expect_err("traversal junction target must fail closed");
        verify_error_chain("paseo-home junction(Err)", &junc_err, hasher);
    }

    // 2. Paired Trojan-Source sequences + multi-byte UTF-8 boundary junction targets.
    for &(_seq_id, seq) in &TROJAN_SOURCE_SEQUENCES {
        let bad_junc = format!("D:\\hexu\\{seq}\0\\paseo");
        let junc_err = build_junction_reparse_buffer(&bad_junc).unwrap_err();
        verify_error_chain("paseo-home junction(trojan)", &junc_err, hasher);
    }
    for &(_label, ch, _width) in &MULTIBYTE_BOUNDARY_SCALARS {
        let oversized = format!("D:\\hexu\\{}{}", "x".repeat(8_500), ch);
        let junc_err = build_junction_reparse_buffer(&oversized)
            .expect_err("oversized multi-byte junction target must fail closed");
        verify_error_chain("paseo-home junction(mb_oversized)", &junc_err, hasher);
    }

    let clean_env = HexuHomeEnv::new(HomePlatform::Unix, "/srv/hexu/acct", "/srv/hexu/work");
    let (sel, chosen) = resolve_with_service(
        paseo_home_svc,
        &clean_env,
        DiskPresence {
            server_paseo_present: true,
            legacy_paseo_present: false,
            legacy_target: None,
            upstream_present: false,
            upstream_same_as_server: true,
        },
    );
    assert_clean_and_hash("paseo-home resolve_with_service(sel)", sel.as_str(), false, hasher);
    assert_clean_and_hash("paseo-home resolve_with_service(chosen)", &chosen, false, hasher);
}

#[cfg(not(target_arch = "wasm32"))]
fn run_crates_18_19_updates_replacement(registry: &Registry<Exports>, hasher: &mut Fnv1a64) {
    let service: &dyn UpdatesReplacementService = registry
        .lookup("ui", UPDATES_REPLACEMENT)
        .expect("updates.replacement v1 bound");

    // 1. FencedHandoverState & recovery surfaces.
    let mut handover = FencedHandoverState::new(10, 11, 77, 3);
    assert_eq!(handover.prepare_standby(), HandoverPhase::StandbyPrepared);
    assert_eq!(handover.begin_quiesce(), HandoverPhase::QuiescingOld);
    let receipt = DurableCommitReceipt {
        epoch: 11,
        candidate_id: 77,
        cas_version: 4,
    };
    let committed =
        handover.commit_owner_swap(true, false, DurableCommitOutcome::Confirmed(receipt));
    verify_display_debug_write("replacement HandoverPhase", &committed, hasher);
    assert_clean_and_hash(
        "replacement HandoverEvent",
        HandoverEvent::PrepareStandby.as_str(),
        false,
        hasher,
    );

    let mut ambig = FencedHandoverState::new(20, 21, 88, 5);
    let _ = ambig.prepare_standby();
    let _ = ambig.begin_quiesce();
    let _ = ambig.commit_owner_swap(true, false, DurableCommitOutcome::Ambiguous);
    let res: DurableOwnerResolution = ambig.resolve_ack_loss(DurableOwnerRecord {
        epoch: 21,
        owner_candidate_id: 88,
        cas_version: 6,
    });
    verify_display_debug_write("replacement DurableOwnerResolution", &res, hasher);

    let corpus = all_84_hostile_scalars();

    // 2. Exhaustive 84-scalar sweep across staging pair validation (anchor, parent spoof,
    //    Windows .exe extension spoof, split .exe spoof) and backup slot parsing.
    for scalar in &corpus {
        let ch = scalar.ch;
        hasher.write_u32(ch as u32);

        let attack_pairs = [
            (
                format!("{ch}/opt/hexu/bin"),
                "/opt/hexu/bin.staged".to_owned(),
                ReplacementPlatform::Posix,
            ),
            (
                "/opt/hexu/bin".to_owned(),
                format!("/opt/hexu{ch}/bin.staged"),
                ReplacementPlatform::Posix,
            ),
            (
                format!("{ch}C:\\hexu\\app.exe"),
                "C:\\hexu\\app.exe.staged".to_owned(),
                ReplacementPlatform::WindowsExe,
            ),
            (
                format!("C:\\hexu\\app.exe{ch}"),
                "C:\\hexu\\app.exe.staged".to_owned(),
                ReplacementPlatform::WindowsExe,
            ),
            (
                format!("C:\\hexu\\app.e{ch}xe"),
                "C:\\hexu\\app.exe.staged".to_owned(),
                ReplacementPlatform::WindowsExe,
            ),
            (
                "C:\\hexu\\app.exe".to_owned(),
                format!("C:\\hexu{ch}\\app.exe.staged"),
                ReplacementPlatform::WindowsExe,
            ),
        ];

        for (target, staged, platform) in &attack_pairs {
            let err: StagingPathError = validate_staging_pair(target, staged, *platform)
                .expect_err("hostile staging pair must fail closed");
            verify_display_debug_write("replacement StagingPathError", &err, hasher);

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
            verify_display_debug_write("replacement ReplacementDiagnostic", &diag, hasher);
        }

        // Backup slot parser must fail closed on hostile index or suffix spoofing.
        assert_eq!(
            parse_backup_slot_name("hexu", &format!(".hexu.{ch}1.old"), ReplacementPlatform::Posix),
            None
        );
        assert_eq!(
            parse_backup_slot_name(
                "app.exe",
                &format!("app.exe.old{ch}"),
                ReplacementPlatform::WindowsExe
            ),
            None
        );
    }

    // 3. Paired Trojan-Source sequences + multi-byte / confusable digits fail closed.
    for &(seq_id, seq) in &TROJAN_SOURCE_SEQUENCES {
        let spoof_target = format!("C:\\hexu\\{seq}");
        let err = validate_staging_pair(
            &spoof_target,
            "C:\\hexu\\app.exe.staged",
            ReplacementPlatform::WindowsExe,
        )
        .expect_err("Trojan-Source Windows target must fail closed");
        let comp_err = RedactedCompositeError {
            summary: format!("{seq_id}: {err}"),
            source: Some(Box::new(RedactedCompositeError {
                summary: format!("staging_error={err}"),
                source: None,
            })),
        };
        verify_error_chain("replacement trojan Error::source", &comp_err, hasher);
    }
    for &(_label, ch, _width) in &MULTIBYTE_BOUNDARY_SCALARS {
        assert_eq!(
            parse_backup_slot_name("hexu", &format!(".hexu.{ch}.old"), ReplacementPlatform::Posix),
            None
        );
        let err = validate_staging_pair(
            &format!("C:\\hexu\\app.exe{ch}"),
            "C:\\hexu\\app.exe.staged",
            ReplacementPlatform::WindowsExe,
        )
        .expect_err("multi-byte suffix spoof must fail closed");
        verify_display_debug_write("replacement mb StagingPathError", &err, hasher);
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
    verify_debug_write(
        "replacement RollbackDisposition",
        &classify_rollback_disposition(false, true, true, false),
        hasher,
    );
    verify_display_debug_write(
        "replacement safe_rollback_state",
        &safe_rollback_state(ReplacementState::RestoreOriginal, true),
        hasher,
    );
}

// ---------------------------------------------------------------------------
// Integration tests
// ---------------------------------------------------------------------------

#[test]
fn wave5_unicode_84_scalar_corpus_integrity() {
    let corpus = all_84_hostile_scalars();
    assert_eq!(
        corpus.len(),
        84,
        "corpus must contain exactly 12 BiDi + 33 C0/DEL + 32 C1 + 2 LS/PS + 5 BOM/ZW = 84 scalars"
    );

    let unique: BTreeSet<u32> = corpus.iter().map(|s| s.ch as u32).collect();
    assert_eq!(unique.len(), 84, "all 84 hostile scalars must be unique");

    let mut bidi_count = 0usize;
    let mut c0_del_count = 0usize;
    let mut c1_count = 0usize;
    let mut sep_count = 0usize;
    let mut zw_count = 0usize;
    for s in &corpus {
        assert!(!s.label.is_empty());
        assert!(
            is_forbidden_output_scalar(s.ch, false),
            "output hygiene filter must cover U+{:04X}",
            s.ch as u32
        );
        match s.class {
            ScalarClass::Bidi => bidi_count += 1,
            ScalarClass::AsciiC0Del => c0_del_count += 1,
            ScalarClass::UnicodeC1 => c1_count += 1,
            ScalarClass::LineSeparator => sep_count += 1,
            ScalarClass::BomOrZeroWidth => zw_count += 1,
        }
    }
    assert_eq!(bidi_count, 12);
    assert_eq!(c0_del_count, 33);
    assert_eq!(c1_count, 32);
    assert_eq!(sep_count, 2);
    assert_eq!(zw_count, 5);

    assert_eq!(TROJAN_SOURCE_SEQUENCES.len(), 14);
    for &(id, seq) in &TROJAN_SOURCE_SEQUENCES {
        assert!(!id.is_empty());
        assert!(
            seq.chars().any(|c| is_forbidden_output_scalar(c, false)),
            "Trojan-Source sequence {id} must contain at least one hostile scalar"
        );
    }

    for &(name, ch, width) in &MULTIBYTE_BOUNDARY_SCALARS {
        assert_eq!(
            ch.len_utf8(),
            width,
            "UTF-8 width mismatch for {name} (U+{:04X})",
            ch as u32
        );
    }
}

#[test]
fn wave5_crate_01_plugin_api_unicode_bidi_matrix() {
    let mut r1 = build_full_core_registry();
    let mut h1 = Fnv1a64::new();
    run_crate_01_plugin_api(&mut r1, &mut h1);

    let mut r2 = build_full_core_registry();
    let mut h2 = Fnv1a64::new();
    run_crate_01_plugin_api(&mut r2, &mut h2);

    assert_eq!(h1.finish(), h2.finish());
    assert_ne!(h1.finish(), FNV1A_OFFSET_BASIS);
}

#[test]
fn wave5_crates_02_03_skills_unicode_bidi_matrix() {
    let r1 = build_full_core_registry();
    let mut h1 = Fnv1a64::new();
    run_crates_02_03_skills(&r1, &mut h1);

    let r2 = build_full_core_registry();
    let mut h2 = Fnv1a64::new();
    run_crates_02_03_skills(&r2, &mut h2);

    assert_eq!(h1.finish(), h2.finish());
    assert_ne!(h1.finish(), FNV1A_OFFSET_BASIS);
}

#[test]
fn wave5_crates_04_05_files_unicode_bidi_matrix() {
    let r1 = build_full_core_registry();
    let mut h1 = Fnv1a64::new();
    run_crates_04_05_files(&r1, &mut h1);

    let r2 = build_full_core_registry();
    let mut h2 = Fnv1a64::new();
    run_crates_04_05_files(&r2, &mut h2);

    assert_eq!(h1.finish(), h2.finish());
    assert_ne!(h1.finish(), FNV1A_OFFSET_BASIS);
}

#[test]
fn wave5_crates_06_07_activity_unicode_bidi_matrix() {
    let r1 = build_full_core_registry();
    let mut h1 = Fnv1a64::new();
    run_crates_06_07_activity(&r1, &mut h1);

    let r2 = build_full_core_registry();
    let mut h2 = Fnv1a64::new();
    run_crates_06_07_activity(&r2, &mut h2);

    assert_eq!(h1.finish(), h2.finish());
    assert_ne!(h1.finish(), FNV1A_OFFSET_BASIS);
}

#[test]
fn wave5_crates_08_09_provider_unicode_bidi_matrix() {
    let r1 = build_full_core_registry();
    let mut h1 = Fnv1a64::new();
    run_crates_08_09_provider(&r1, &mut h1);

    let r2 = build_full_core_registry();
    let mut h2 = Fnv1a64::new();
    run_crates_08_09_provider(&r2, &mut h2);

    assert_eq!(h1.finish(), h2.finish());
    assert_ne!(h1.finish(), FNV1A_OFFSET_BASIS);
}

#[test]
fn wave5_crates_10_11_updates_selection_unicode_bidi_matrix() {
    let r1 = build_full_core_registry();
    let mut h1 = Fnv1a64::new();
    run_crates_10_11_updates_selection(&r1, &mut h1);

    let r2 = build_full_core_registry();
    let mut h2 = Fnv1a64::new();
    run_crates_10_11_updates_selection(&r2, &mut h2);

    assert_eq!(h1.finish(), h2.finish());
    assert_ne!(h1.finish(), FNV1A_OFFSET_BASIS);
}

#[test]
fn wave5_crates_12_13_endpoint_unicode_bidi_matrix() {
    let r1 = build_full_core_registry();
    let mut h1 = Fnv1a64::new();
    run_crates_12_13_endpoint(&r1, &mut h1);

    let r2 = build_full_core_registry();
    let mut h2 = Fnv1a64::new();
    run_crates_12_13_endpoint(&r2, &mut h2);

    assert_eq!(h1.finish(), h2.finish());
    assert_ne!(h1.finish(), FNV1A_OFFSET_BASIS);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn wave5_crates_14_15_update_policy_unicode_bidi_matrix() {
    let r1 = build_full_core_registry();
    let mut h1 = Fnv1a64::new();
    run_crates_14_15_update_policy(&r1, &mut h1);

    let r2 = build_full_core_registry();
    let mut h2 = Fnv1a64::new();
    run_crates_14_15_update_policy(&r2, &mut h2);

    assert_eq!(h1.finish(), h2.finish());
    assert_ne!(h1.finish(), FNV1A_OFFSET_BASIS);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn wave5_crates_16_17_home_unicode_bidi_matrix() {
    let r1 = build_full_core_registry();
    let mut h1 = Fnv1a64::new();
    run_crates_16_17_home(&r1, &mut h1);

    let r2 = build_full_core_registry();
    let mut h2 = Fnv1a64::new();
    run_crates_16_17_home(&r2, &mut h2);

    assert_eq!(h1.finish(), h2.finish());
    assert_ne!(h1.finish(), FNV1A_OFFSET_BASIS);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn wave5_crates_18_19_updates_replacement_unicode_bidi_matrix() {
    let r1 = build_full_core_registry();
    let mut h1 = Fnv1a64::new();
    run_crates_18_19_updates_replacement(&r1, &mut h1);

    let r2 = build_full_core_registry();
    let mut h2 = Fnv1a64::new();
    run_crates_18_19_updates_replacement(&r2, &mut h2);

    assert_eq!(h1.finish(), h2.finish());
    assert_ne!(h1.finish(), FNV1A_OFFSET_BASIS);
}

#[test]
fn wave5_full_19_crate_two_pass_fnv1a_determinism() {
    let run_pass = || {
        let mut reg = build_full_core_registry();
        let mut hasher = Fnv1a64::new();
        run_crate_01_plugin_api(&mut reg, &mut hasher);
        run_crates_02_03_skills(&reg, &mut hasher);
        run_crates_04_05_files(&reg, &mut hasher);
        run_crates_06_07_activity(&reg, &mut hasher);
        run_crates_08_09_provider(&reg, &mut hasher);
        run_crates_10_11_updates_selection(&reg, &mut hasher);
        run_crates_12_13_endpoint(&reg, &mut hasher);
        #[cfg(not(target_arch = "wasm32"))]
        {
            run_crates_14_15_update_policy(&reg, &mut hasher);
            run_crates_16_17_home(&reg, &mut hasher);
            run_crates_18_19_updates_replacement(&reg, &mut hasher);
        }
        hasher.finish()
    };

    let pass1 = run_pass();
    let pass2 = run_pass();
    assert_ne!(pass1, FNV1A_OFFSET_BASIS);
    assert_eq!(
        pass1, pass2,
        "2-pass 64-bit FNV-1a digest must be bit-exact across all 19 locked hexu-* Core crates"
    );
}
