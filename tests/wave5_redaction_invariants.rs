#![forbid(unsafe_code)]
#![deny(clippy::all, warnings)]
//! Wave 5 32-pattern secret-canary redaction invariant integration test suite
//! for `hexu-ui`, exercising all 19 locked `hexu-*` Core crates declared in
//! `hexu-ui/Cargo.toml` through bound `Catalog`/`Registry` services and every
//! diagnostic, redacted summary, and `Error::source()` surface.
//!
//! Asserts across every surface:
//! - ZERO exact-case or lowercase secret-canary substring leakage across
//!   `Display`, `Debug`, `{:#?}`, `fmt::Write`, and `std::error::Error::source()`
//!   chains,
//! - ZERO raw C0 (`U+0000..=U+001F`), DEL (`U+007F`), C1 (`U+0080..=U+009F`),
//!   or BiDi (`U+061C`, `U+200E`, `U+200F`, `U+202A..=U+202E`, `U+2066..=U+2069`)
//!   control characters surviving into rendered diagnostics (`\n` allowed only
//!   as structural indentation in `{:#?}` pretty-debug output).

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
    DirectAuth, DirectEndpointError, ENDPOINT, Endpoint, EndpointDisposition, EndpointResolver,
    MobileDisposition, ParseError, REDACTED as ENDPOINT_REDACTED, RedactedDirectEndpoint,
    RedactedDirectError, RedactedDispositionDiagnostic, RedactedEndpoint, RedactedParseError,
    Relay,
};
use hexu_endpoint_plugin::{EndpointPlugin, normalize_direct_ws};
use hexu_files_api::{
    EntryClass, FILES_PRESENTATION, FilesPresentationService, MAX_ENTRY_LABEL_BYTES,
    MAX_RELATIVE_PATH_BYTES, PathHazards, PathViolation, REDACTED_LABEL as FILES_REDACTED,
    RedactedLabel, RedactedPath, inspect_entry_label, inspect_entry_label_hazards,
    inspect_entry_label_with_limit, inspect_relative_path, inspect_relative_path_hazards,
    inspect_relative_path_with_limit, sanitize_entry_label, sanitize_relative_path,
    write_sanitized_label, write_sanitized_path,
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
    is_valid_name,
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
    AccountPlugin, ComposerPlugin, FallbackPlugin, REDACTED_PLACEHOLDER as PROVIDER_REDACTED,
    contains_secret, format_chain_health_summary, has_control_chars, is_valid_scope,
    is_valid_scope_identifier, redact_io_error, redact_str,
};
use hexu_skills_api::{
    Frontmatter, FrontmatterView, REDACTED as SKILLS_REDACTED, RedactedBudgetedContextSummary,
    RedactedContextSummary, RedactedFrontmatterSummary, SKILLS_CATALOG, SkillContextBudget,
    SkillDocumentView, SkillsCatalogService,
};
use hexu_skills_catalog_plugin::{
    MAX_DESCRIPTION_BYTES, MAX_NAME_BYTES, SkillsCatalogPlugin, parse_frontmatter_with_stats_into,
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
    PaseoHomeService, REDACTED_HOME_VALUE, SanitizedHomeEnv, resolve_home_env, sanitize_env_value,
    sanitize_optional_env_value,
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
// 32-pattern synthetic secret-canary corpus
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct SecretCanary {
    id: &'static str,
    raw: &'static str,
    needles: &'static [&'static str],
    has_control_or_bidi: bool,
}

/// 32-pattern synthetic secret-canary corpus covering:
/// AWS AKIA/ASIA, GitHub ghp_/github_pat_/gho_, GitLab glpat-, Slack xoxb-/xoxp-,
/// Stripe sk_live_/rk_live_, OpenAI/Anthropic/legacy sk-, JWT eyJ,
/// Bearer/Authorization/Basic, URL user:pass@host, ?token=/?api_key=, #offer=,
/// PEM PKCS#8/OpenSSH private keys, Cookie/Set-Cookie, 32-char hex/base64,
/// plus BiDi/CRLF/C0/DEL/C1-wrapped variants.
const SECRET_CANARIES: [SecretCanary; 32] = [
    SecretCanary {
        id: "aws_akia",
        raw: "AKIAFIXTUREC1272",
        needles: &["AKIAFIXTUREC1272", "W586CANARYKEY001"],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "aws_asia",
        raw: "ASIAFIXTURE11B1B",
        needles: &["ASIAFIXTURE11B1B", "W586CANARYTMP002"],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "github_ghp",
        raw: "ghp_FIXTURE6E5",
        needles: &[
            "ghp_FIXTURE6E5",
            "W586CanaryGhClassic003AbCdEf99",
        ],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "github_pat",
        raw: "github_pat_FIXTURE688",
        needles: &[
            "github_pat_FIXTURE688",
            "11W586CANARY04_FineGrainedSecret004XyZ",
        ],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "github_gho",
        raw: "gho_FIXTURE6E2",
        needles: &[
            "gho_FIXTURE6E2",
            "W586CanaryGhOauth005QrStUv88",
        ],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "gitlab_glpat",
        raw: "glpat-FIXTURE16D6",
        needles: &[
            "glpat-FIXTURE16D6",
            "W586CanaryGitLab006MnOpQr77",
        ],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "slack_xoxb",
        raw: "xoxb-FIXTURE99F",
        needles: &["W586CanarySlackBot007", "586000700001-586000700002"],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "slack_xoxp",
        raw: "xoxp-FIXTUREA46",
        needles: &["W586CanarySlackUsr008", "586000800001-586000800002"],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "stripe_sk_live",
        raw: "sk_live_FIXTURE1D3",
        needles: &[
            "sk_live_FIXTURE1D3",
            "51W586CanaryStripeLive009AbCd",
        ],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "stripe_rk_live",
        raw: "rk_live_FIXTUREA2A",
        needles: &[
            "rk_live_FIXTUREA2A",
            "51W586CanaryStripeRstr010EfGh",
        ],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "openai_sk",
        raw: "sk-proj-FIXTUREC035B",
        needles: &[
            "sk-proj-FIXTUREC035B",
            "W586CanaryOpenAiKey011IjKlMn",
        ],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "anthropic_sk",
        raw: "sk-FIXTURE262AF",
        needles: &[
            "sk-FIXTURE262AF",
            "W586CanaryAnthr012OpQrSt",
        ],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "legacy_sk",
        raw: "sk-FIXTURE533F6",
        needles: &[
            "sk-FIXTURE533F6",
            "W586CanaryLegacyKey013UvWxYzAbCd",
        ],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "jwt_eyj",
        raw: "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiJXNTg2Q2FuYXJ5Snd0MDE0In0.W586CanaryJwtSig014MnOpQr",
        needles: &[
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
            "W586CanaryJwtSig014MnOpQr",
        ],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "bearer_token",
        raw: "Bearer W586CanaryBearerTok015StUvWx",
        needles: &["W586CanaryBearerTok015StUvWx", "Bearer W586CanaryBearerTok"],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "authorization_header",
        raw: "Authorization: Bearer W586CanaryAuthHdr016AbCdEf",
        needles: &["W586CanaryAuthHdr016AbCdEf", "Authorization: Bearer W586"],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "basic_auth",
        raw: "Basic VzU4NkNhbmFyeUJhc2ljMDE3OnBhc3N3b3Jk",
        needles: &[
            "VzU4NkNhbmFyeUJhc2ljMDE3OnBhc3N3b3Jk",
            "Basic VzU4NkNhbmFyeUJhc2lj",
        ],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "url_user_pass",
        raw: "https://svc_w586:W586CanaryUrlPass018@relay.example.invalid:8443/ws",
        needles: &["W586CanaryUrlPass018", "svc_w586:W586CanaryUrlPass018"],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "query_token",
        raw: "https://api.example.invalid/v1/stream?token=W586CanaryQueryTok019&v=1",
        needles: &["W586CanaryQueryTok019", "?token=W586CanaryQueryTok019"],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "query_api_key",
        raw: "https://api.example.invalid/v1/fetch?api_key=W586CanaryApiKey020&m=2",
        needles: &["W586CanaryApiKey020", "?api_key=W586CanaryApiKey020"],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "fragment_offer",
        raw: "https://pair.example.invalid/join#offer=rt_W586CanaryOffer021&token=W586CanaryOfferTok021",
        needles: &[
            "W586CanaryOffer021",
            "W586CanaryOfferTok021",
            "#offer=rt_W586CanaryOffer021",
        ],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "pem_pkcs8_private_key",
        raw: "-----BEGIN PRIVATE KEY-----\nsynthetic redaction fixture\n-----END PRIVATE KEY-----",
        needles: &["MIIEvW586CanaryPkcs8Body022AbCdEf", "BEGIN PRIVATE KEY"],
        has_control_or_bidi: true,
    },
    SecretCanary {
        id: "pem_openssh_private_key",
        raw: "-----BEGIN OPENSSH PRIVATE KEY-----\nsynthetic redaction fixture\n-----END OPENSSH PRIVATE KEY-----",
        needles: &[
            "b3BlbnNzaC1W586CanarySshBody023GhIj",
            "BEGIN OPENSSH PRIVATE KEY",
        ],
        has_control_or_bidi: true,
    },
    SecretCanary {
        id: "cookie_header",
        raw: "Cookie: session=W586CanaryCookieSess024; theme=dark",
        needles: &["W586CanaryCookieSess024", "Cookie: session=W586"],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "set_cookie_header",
        raw: "Set-Cookie: sid=W586CanarySetCookie025; HttpOnly; Secure",
        needles: &["W586CanarySetCookie025", "Set-Cookie: sid=W586"],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "hex32_secret",
        raw: "api_key=9f8e7d6c5b4a39281726354453625860",
        needles: &["9f8e7d6c5b4a39281726354453625860"],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "base64_32_secret",
        raw: "client_secret=VzU4NkNhbmFyeUI2NFRva2VuMDI3WFl6",
        needles: &["VzU4NkNhbmFyeUI2NFRva2VuMDI3WFl6"],
        has_control_or_bidi: false,
    },
    SecretCanary {
        id: "bidi_rlo_aws",
        raw: "\u{202E}AKIAFIXTURE57CD4\u{202C}",
        needles: &["AKIAFIXTURE57CD4", "W586CANARYBIDI28"],
        has_control_or_bidi: true,
    },
    SecretCanary {
        id: "bidi_isolate_ghp",
        raw: "\u{2066}ghp_FIXTURECC6\u{2069}",
        needles: &["ghp_FIXTURECC6", "W586CanaryBidiIso029AbCd"],
        has_control_or_bidi: true,
    },
    SecretCanary {
        id: "crlf_bearer_injection",
        raw: "ok\r\nAuthorization: Bearer W586CanaryCrlfHdr030\r\nX-Api-Key: W586CanaryCrlfKey030",
        needles: &["W586CanaryCrlfHdr030", "W586CanaryCrlfKey030"],
        has_control_or_bidi: true,
    },
    SecretCanary {
        id: "c0_nul_esc_del_stripe",
        raw: "\x00\x1b[31m sk_live_FIXTURE0B9\x07\x7f",
        needles: &["sk_live_FIXTURE0B9", "W586CanaryC0Del031"],
        has_control_or_bidi: true,
    },
    SecretCanary {
        id: "c1_nel_csi_bidi_gitlab",
        raw: "\u{0085}\u{009B}31m\u{200F}glpat-FIXTURE6554\u{202E}\u{2067}tok\u{2069}\u{202C}",
        needles: &["glpat-FIXTURE6554", "W586CanaryC1Bidi032"],
        has_control_or_bidi: true,
    },
];

// ---------------------------------------------------------------------------
// Hygiene & assertion helpers
// ---------------------------------------------------------------------------

#[inline]
fn is_forbidden_control_or_bidi(ch: char, allow_pretty_lf: bool) -> bool {
    let cp = ch as u32;
    if allow_pretty_lf && ch == '\n' {
        return false;
    }
    cp <= 0x001F
        || cp == 0x007F
        || (0x0080..=0x009F).contains(&cp)
        || matches!(
            cp,
            0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069 | 0x2028 | 0x2029
        )
}

fn assert_rendered_clean_all(context: &str, rendered: &str, allow_pretty_lf: bool) {
    for ch in rendered.chars() {
        assert!(
            !is_forbidden_control_or_bidi(ch, allow_pretty_lf),
            "{context}: forbidden C0/DEL/C1/BiDi char U+{:04X} survived in {rendered:?}",
            ch as u32
        );
    }

    let lowered = rendered.to_ascii_lowercase();
    for canary in &SECRET_CANARIES {
        assert!(
            !rendered.contains(canary.raw),
            "{context}: exact raw canary '{}' leaked in {rendered:?}",
            canary.id
        );
        let raw_lower = canary.raw.to_ascii_lowercase();
        assert!(
            !lowered.contains(&raw_lower),
            "{context}: lowercase raw canary '{}' leaked in {rendered:?}",
            canary.id
        );
        for &needle in canary.needles {
            assert!(
                !rendered.contains(needle),
                "{context}: exact canary '{}' needle {needle:?} leaked in {rendered:?}",
                canary.id
            );
            let needle_lower = needle.to_ascii_lowercase();
            assert!(
                !lowered.contains(&needle_lower),
                "{context}: lowercase canary '{}' needle {needle_lower:?} leaked in {rendered:?}",
                canary.id
            );
        }
    }
}

fn assert_display_and_debug_clean<T: fmt::Display + fmt::Debug>(context: &str, value: &T) {
    let disp = format!("{value}");
    let dbg = format!("{value:?}");
    let pretty = format!("{value:#?}");
    let mut written = String::new();
    write!(&mut written, "{value}").expect("fmt::Write on String cannot fail");
    assert_eq!(written, disp);

    assert_rendered_clean_all(&format!("{context}::Display"), &disp, false);
    assert_rendered_clean_all(&format!("{context}::Debug"), &dbg, false);
    assert_rendered_clean_all(&format!("{context}::PrettyDebug"), &pretty, true);
    assert_rendered_clean_all(&format!("{context}::fmt::Write"), &written, false);
}

fn assert_debug_only_clean<T: fmt::Debug>(context: &str, value: &T) {
    let dbg = format!("{value:?}");
    let pretty = format!("{value:#?}");
    assert_rendered_clean_all(&format!("{context}::Debug"), &dbg, false);
    assert_rendered_clean_all(&format!("{context}::PrettyDebug"), &pretty, true);
}

fn assert_error_chain_clean(context: &str, err: &(dyn Error + 'static)) {
    let mut current: Option<&(dyn Error + 'static)> = Some(err);
    let mut depth = 0usize;
    while let Some(node) = current {
        let disp = format!("{node}");
        let dbg = format!("{node:?}");
        let pretty = format!("{node:#?}");
        assert_rendered_clean_all(&format!("{context}[depth={depth}]::Display"), &disp, false);
        assert_rendered_clean_all(&format!("{context}[depth={depth}]::Debug"), &dbg, false);
        assert_rendered_clean_all(
            &format!("{context}[depth={depth}]::PrettyDebug"),
            &pretty,
            true,
        );
        current = node.source();
        depth += 1;
        assert!(depth <= 32, "unexpected Error::source cycle on {context}");
    }
    assert!(depth >= 1);
}

/// Extract an ASCII-alphanumeric identifier fragment from a canary so we can also
/// feed secret-bearing identifiers into surfaces that validate `is_valid_name`.
fn valid_name_for_canary(prefix: &str, canary: &SecretCanary) -> String {
    let mut out = format!("{prefix}-");
    for ch in canary.needles[0].chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.') {
            out.push(ch);
        }
        if out.len() >= 60 {
            break;
        }
    }
    assert!(
        is_valid_name(&out),
        "generated fixture identifier must satisfy is_valid_name: {out:?}"
    );
    out
}

fn relay_key_from_canary(raw: &str) -> [u8; 32] {
    let mut key = [0u8; 32];
    let bytes = raw.as_bytes();
    for (idx, slot) in key.iter_mut().enumerate() {
        *slot = bytes[idx % bytes.len()];
    }
    key[0] |= 0x01;
    key
}

fn percent_encode_component(raw: &str) -> String {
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

// ---------------------------------------------------------------------------
// Live Catalog / Registry binding ALL 19 locked hexu-* Core crates
// ---------------------------------------------------------------------------

struct FullCoreUiHost;

impl Plugin for FullCoreUiHost {
    fn id(&self) -> &'static str {
        "wave5-ui-redaction-host"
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
    catalog.register(FullCoreUiHost).unwrap();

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
        plugin: "wave5-ui-redaction-host".into(),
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

// Helper error types to exercise Error::source() chains across diagnostics.

#[derive(Debug)]
struct InnerSecretTransportError {
    detail: String,
}

impl fmt::Display for InnerSecretTransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "transport error: {}", self.detail)
    }
}

impl Error for InnerSecretTransportError {}

#[derive(Debug)]
struct OuterSecretTransportError {
    context: &'static str,
    source: InnerSecretTransportError,
}

impl fmt::Display for OuterSecretTransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.context, self.source)
    }
}

impl Error for OuterSecretTransportError {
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
        write!(f, "{}", self.summary)
    }
}

impl Error for RedactedCompositeError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.source.as_deref()
    }
}

// ---------------------------------------------------------------------------
// Test 0: 32-pattern canary corpus integrity
// ---------------------------------------------------------------------------

#[test]
fn wave5_canary_corpus_integrity_32_distinct_patterns() {
    assert_eq!(SECRET_CANARIES.len(), 32);
    let ids: BTreeSet<&str> = SECRET_CANARIES.iter().map(|c| c.id).collect();
    let raws: BTreeSet<&str> = SECRET_CANARIES.iter().map(|c| c.raw).collect();
    assert_eq!(ids.len(), 32, "all 32 canary IDs must be unique");
    assert_eq!(raws.len(), 32, "all 32 canary payloads must be unique");

    let mut with_ctrl_or_bidi = 0usize;
    for canary in &SECRET_CANARIES {
        assert!(!canary.raw.is_empty());
        assert!(!canary.needles.is_empty());
        for &needle in canary.needles {
            assert!(!needle.is_empty());
            assert!(
                canary.raw.contains(needle),
                "canary '{}' raw payload must contain needle {needle:?}",
                canary.id
            );
        }
        assert!(
            contains_secret(canary.raw),
            "provider contains_secret must classify canary '{}' as secret",
            canary.id
        );
        let has_ctrl = canary
            .raw
            .chars()
            .any(|ch| is_forbidden_control_or_bidi(ch, false));
        assert_eq!(
            has_ctrl, canary.has_control_or_bidi,
            "control/BiDi metadata mismatch on canary '{}'",
            canary.id
        );
        if has_ctrl {
            with_ctrl_or_bidi += 1;
        }
    }
    assert!(
        with_ctrl_or_bidi >= 5,
        "corpus must include BiDi/CRLF/C0/DEL/C1 control-wrapped variants"
    );
}

// ---------------------------------------------------------------------------
// Test 1: hexu-plugin-api (Catalog, Registry, PlanError, HostError, LeaseError,
//         StartError, ManifestError, Blocker, diagnostic surfaces)
// ---------------------------------------------------------------------------

struct FailingCanaryPlugin {
    id: &'static str,
    secret_msg: String,
}

impl Plugin for FailingCanaryPlugin {
    fn id(&self) -> &'static str {
        self.id
    }

    fn mount(&self, context: Context<'_>) -> io::Result<Exports> {
        let diag: ContractDiagnostic = context.diagnose_require(ENDPOINT);
        assert_display_and_debug_clean("plugin Context::diagnose_require", &diag);
        if let Err(err) = context.require(ENDPOINT) {
            assert_error_chain_clean("plugin Context::require(err)", &err);
        }
        Err(io::Error::other(self.secret_msg.clone()))
    }
}

#[test]
fn wave5_crate_01_plugin_api_redaction_invariants() {
    let mut registry = build_full_core_registry();
    let v1 = NonZeroU32::new(1).unwrap();

    let summary = registry.diagnostic();
    assert_display_and_debug_clean("plugin RegistrySummary", &summary);

    for canary in &SECRET_CANARIES {
        // 1. Live registry lookup/service/lease diagnostics with canary names.
        let lookup_diag: ContractDiagnostic = registry.diagnose_lookup(canary.raw, ENDPOINT);
        assert_display_and_debug_clean("plugin Registry::diagnose_lookup(raw)", &lookup_diag);

        let svc_diag: LookupDisposition = registry.diagnose_service(canary.raw, canary.raw);
        assert_display_and_debug_clean("plugin Registry::diagnose_service(raw)", &svc_diag);

        // Raw canary as lease resource: if rejected (e.g. invalid control/whitespace chars),
        // LeaseError must stay clean; if accepted, release cleanly.
        match registry.acquire("endpoint", canary.raw) {
            Ok(mut raw_lease) => {
                registry
                    .release(&mut raw_lease)
                    .expect("raw lease release works");
            }
            Err(err) => {
                assert_error_chain_clean("plugin LeaseError(raw_resource)", &err);
            }
        }

        // Valid-syntax canary-embedding lease resource always acquires, creates blocker, and
        // yields LeaseError::Stale on double-release without leaking the canary.
        let lease_resource = valid_name_for_canary("res", canary);
        let mut lease = registry
            .acquire("endpoint", &lease_resource)
            .expect("lease acquisition on active endpoint succeeds");
        assert_eq!(registry.blockers("endpoint").len(), 2);
        assert_display_and_debug_clean(
            "plugin BlockerSummary(active_lease)",
            &registry.blocker_summary("endpoint"),
        );
        registry.release(&mut lease).expect("first release works");
        let stale_err: LeaseError = registry
            .release(&mut lease)
            .expect_err("second release fails as stale");
        assert_error_chain_clean("plugin LeaseError(stale)", &stale_err);

        let missing_lease_err = registry
            .acquire(canary.raw, canary.raw)
            .expect_err("unknown instance lease must fail");
        assert_error_chain_clean("plugin LeaseError(missing)", &missing_lease_err);

        // 2. PlanError::InvalidName + ResolutionDiagnostic.
        let invalid_dep = Deployment {
            instances: vec![Instance {
                id: format!("bad\0{}", canary.raw),
                plugin: canary.raw.to_owned(),
                provides: BTreeMap::new(),
                needs: BTreeMap::new(),
            }],
            pins: BTreeSet::new(),
        };
        let plan_err: PlanError = invalid_dep.resolve().unwrap_err();
        assert_error_chain_clean("plugin PlanError::InvalidName", &plan_err);
        let plan_diag: ResolutionDiagnostic = plan_err.diagnostic();
        assert_display_and_debug_clean("plugin ResolutionDiagnostic::InvalidName", &plan_diag);
        assert!(format!("{plan_err}").contains(PLUGIN_REDACTED));

        // 3. PlanError::Missing with valid-syntax canary-embedding identifiers.
        let c_name = valid_name_for_canary("c", canary);
        let s_name = valid_name_for_canary("svc", canary);
        let p_name = valid_name_for_canary("prov", canary);
        let missing_dep = Deployment {
            instances: vec![Instance {
                id: c_name,
                plugin: "p".into(),
                provides: BTreeMap::new(),
                needs: BTreeMap::from([(
                    s_name,
                    Need {
                        version: v1,
                        provider: Some(p_name),
                        optional: false,
                    },
                )]),
            }],
            pins: BTreeSet::new(),
        };
        let missing_err = missing_dep.resolve().unwrap_err();
        assert_error_chain_clean("plugin PlanError::Missing", &missing_err);
        assert_display_and_debug_clean(
            "plugin ResolutionDiagnostic::Missing",
            &missing_err.diagnostic(),
        );

        // 4. PlanError::UnknownPin.
        let pin_dep = Deployment {
            instances: vec![Instance {
                id: "alpha".into(),
                plugin: "alpha-plugin".into(),
                provides: BTreeMap::new(),
                needs: BTreeMap::new(),
            }],
            pins: BTreeSet::from([valid_name_for_canary("pin", canary)]),
        };
        let pin_err = pin_dep.resolve().unwrap_err();
        assert_error_chain_clean("plugin PlanError::UnknownPin", &pin_err);

        // 5. StartError::DuplicateInstance & HostError::UnknownPlugin + HostError::Start(MountFailed).
        let mut bad_catalog = Catalog::default();
        bad_catalog.register(EndpointPlugin).unwrap();
        let unknown_plugin_dep = Deployment {
            instances: vec![Instance {
                id: "alpha".into(),
                plugin: valid_name_for_canary("missing-plug", canary),
                provides: BTreeMap::new(),
                needs: BTreeMap::new(),
            }],
            pins: BTreeSet::new(),
        };
        let host_err: HostError = bad_catalog.start(unknown_plugin_dep).unwrap_err();
        assert_error_chain_clean("plugin HostError::UnknownPlugin", &host_err);
        let host_diag: HostErrorDiagnostic = host_err.diagnostic();
        assert_display_and_debug_clean("plugin HostErrorDiagnostic::UnknownPlugin", &host_diag);

        let mut fail_catalog = Catalog::default();
        fail_catalog
            .register(FailingCanaryPlugin {
                id: "failing-canary",
                secret_msg: canary.raw.to_owned(),
            })
            .unwrap();
        let mount_err: HostError = fail_catalog
            .start(Deployment {
                instances: vec![Instance {
                    id: valid_name_for_canary("fail-inst", canary),
                    plugin: "failing-canary".into(),
                    provides: BTreeMap::new(),
                    needs: BTreeMap::new(),
                }],
                pins: BTreeSet::new(),
            })
            .unwrap_err();
        // HostErrorDiagnostic intentionally strips raw mount io::Error messages.
        assert_display_and_debug_clean(
            "plugin HostErrorDiagnostic::MountFailed",
            &mount_err.diagnostic(),
        );
        // Plan::start with explicit StartError<io::Error>.
        let start_plan = Deployment {
            instances: vec![Instance {
                id: valid_name_for_canary("inst", canary),
                plugin: "p".into(),
                provides: BTreeMap::new(),
                needs: BTreeMap::new(),
            }],
            pins: BTreeSet::new(),
        }
        .resolve()
        .expect("single-instance plan must resolve");
        let start_err: StartError<io::Error> = start_plan
            .start::<Exports, io::Error>(|_, _| Err(io::Error::other(PLUGIN_REDACTED)))
            .unwrap_err();
        assert_error_chain_clean("plugin StartError(redacted)", &start_err);

        // 6. ManifestError from adapters discovery with secret-tainted wasm module path.
        let bad_manifest = serde_json::json!({
            "wasm": {
                "abi": 1,
                "ui": format!("../{}.wasm", canary.raw),
            }
        });
        let manifest_err: ManifestError =
            hexu_plugin_api::adapters::discover(&bad_manifest, &serde_json::json!({}), &[])
                .unwrap_err();
        assert_error_chain_clean("plugin ManifestError", &manifest_err);

        // 7. Blocker display/debug & BlockerSummary hygiene with raw secret payloads.
        assert_display_and_debug_clean("plugin Blocker::Pinned", &Blocker::Pinned);
        assert_display_and_debug_clean("plugin Blocker::Lease", &Blocker::Lease(canary.raw));
        assert_display_and_debug_clean(
            "plugin Blocker::RequiredBy",
            &Blocker::RequiredBy(canary.raw),
        );
        assert_display_and_debug_clean(
            "plugin BlockerSummary",
            &registry.blocker_summary("endpoint"),
        );
    }

    // Exercise dynamic Contract creation with clean name.
    let _: Contract<dyn EndpointResolver> = ENDPOINT;
}

// ---------------------------------------------------------------------------
// Test 2: hexu-skills-api + hexu-skills-catalog-plugin
// ---------------------------------------------------------------------------

#[test]
fn wave5_crates_02_03_skills_api_and_catalog_plugin_redaction_invariants() {
    let registry = build_full_core_registry();
    let service: &dyn SkillsCatalogService = registry
        .lookup("ui", SKILLS_CATALOG)
        .expect("skills.catalog v1 bound");

    let budget = SkillContextBudget {
        max_catalog_metadata_bytes: Some(512),
        max_catalog_metadata_tokens: Some(128),
        max_total_bytes: Some(2048),
        max_total_tokens: Some(512),
    };

    for canary in &SECRET_CANARIES {
        let raw_md = format!(
            "---\nname: \"{}\"\ndescription: >-\n  secret payload {}\nmetadata:\n  version: \"{}\"\n---\n# Skill Body\n{}\n",
            canary.raw.replace(['"', '\n', '\r'], " "),
            canary.raw,
            canary.raw.replace(['"', '\n', '\r'], " "),
            canary.raw
        );
        let path_str = format!("/srv/hexu/skills/{}/SKILL.md", canary.raw);

        let mut fm = Frontmatter::with_capacity(MAX_NAME_BYTES, MAX_DESCRIPTION_BYTES.min(512), 64);
        let stats = parse_frontmatter_with_stats_into(service, &path_str, &raw_md, &mut fm);
        let parsed = service.parse_frontmatter(&raw_md);
        assert_eq!(fm, parsed);

        let direct_stats = skill_context_stats(&fm.name, &fm.description, &path_str, &raw_md);
        let fm_stats = skill_context_stats_from_frontmatter(&fm, &path_str, &raw_md);
        assert_eq!(stats, direct_stats);
        assert_eq!(stats, fm_stats);

        let fm_redacted: RedactedFrontmatterSummary = fm.redacted_summary();
        assert_display_and_debug_clean("skills RedactedFrontmatterSummary", &fm_redacted);
        assert!(format!("{fm_redacted}").contains(SKILLS_REDACTED) || fm_redacted.name_bytes() > 0);

        let view = FrontmatterView {
            name: &fm.name,
            description: &fm.description,
            version: &fm.version,
        };
        assert_display_and_debug_clean("skills FrontmatterView", &view);
        assert_display_and_debug_clean(
            "skills FrontmatterView::redacted",
            &view.redacted_summary(),
        );

        let doc_view = SkillDocumentView::from_frontmatter(&fm, &path_str, &raw_md);
        let ctx_redacted: RedactedContextSummary = doc_view.redacted_summary();
        assert_display_and_debug_clean("skills RedactedContextSummary", &ctx_redacted);

        let budgeted: RedactedBudgetedContextSummary = ctx_redacted.with_budget(budget);
        assert_display_and_debug_clean("skills RedactedBudgetedContextSummary", &budgeted);

        let eval = stats.evaluate_budget(budget);
        assert_debug_only_clean("skills SkillBudgetEvaluation", &eval);

        let summed = sum_skill_context_stats([stats, fm_stats]);
        assert_debug_only_clean("skills SkillContextStats(summed)", &summed);

        // Verify Error::source() chain carrying only redacted skill summaries.
        let inner = RedactedCompositeError {
            summary: format!("{fm_redacted}"),
            source: None,
        };
        let outer = RedactedCompositeError {
            summary: format!("{budgeted}"),
            source: Some(Box::new(inner)),
        };
        assert_error_chain_clean("skills RedactedCompositeError", &outer);
    }
}

// ---------------------------------------------------------------------------
// Test 3: hexu-files-api + hexu-files-presentation-plugin
// ---------------------------------------------------------------------------

#[test]
fn wave5_crates_04_05_files_api_and_presentation_plugin_redaction_invariants() {
    let registry = build_full_core_registry();
    let service: &dyn FilesPresentationService = registry
        .lookup("ui", FILES_PRESENTATION)
        .expect("files.presentation v1 bound");

    // Verify live bound service ordering & helper predicates on canary inputs.
    assert!(contains_path_separator("a/b"));
    assert!(is_hidden_dotfile(".secret"));

    for canary in &SECRET_CANARIES {
        let _ = service.compare_classified(
            EntryClass::from_is_dir(true),
            canary.raw,
            EntryClass::from_is_dir(false),
            "alpha",
        );
        let _ = service.compare_names(canary.raw, "alpha");

        // 1. Direct hazard inspection (PathHazards + PathViolation) on raw canary across limits.
        for limit in [0usize, 8, MAX_ENTRY_LABEL_BYTES, MAX_RELATIVE_PATH_BYTES] {
            let lh: PathHazards = inspect_entry_label_hazards(canary.raw, limit);
            assert_debug_only_clean("files PathHazards(entry_label)", &lh);
            if let Some(viol) = lh.primary_violation() {
                let viol: PathViolation = viol;
                assert_display_and_debug_clean("files PathViolation(entry_label)", &viol);
                assert_error_chain_clean("files PathViolation(entry_label)", &viol);
                assert_eq!(inspect_entry_label_with_limit(canary.raw, limit), Err(viol));
            }

            let ph: PathHazards = inspect_relative_path_hazards(canary.raw, limit);
            assert_debug_only_clean("files PathHazards(relative_path)", &ph);
            if let Some(viol) = ph.primary_violation() {
                assert_display_and_debug_clean("files PathViolation(relative_path)", &viol);
                assert_error_chain_clean("files PathViolation(relative_path)", &viol);
                assert_eq!(
                    inspect_relative_path_with_limit(canary.raw, limit),
                    Err(viol)
                );
            }
        }

        // 2. Hazardous label wrappers force full redaction for all 32 canaries.
        let bad_labels = [
            format!("\0{}", canary.raw),
            format!("{}\u{202E}txt", canary.raw),
            format!("../{}", canary.raw),
            format!("\\\\?\\{}", canary.raw),
            format!("CON.{}", canary.raw),
            format!("{}{}", "x".repeat(MAX_ENTRY_LABEL_BYTES + 1), canary.raw),
        ];
        for raw_label in &bad_labels {
            let viol = inspect_entry_label(raw_label).unwrap_err();
            assert_error_chain_clean("files inspect_entry_label(err)", &viol);

            let red_fn: RedactedLabel<'_> = sanitize_entry_label(raw_label);
            let red_new = RedactedLabel::new(raw_label);
            let red_lim = RedactedLabel::with_max_bytes(raw_label, MAX_ENTRY_LABEL_BYTES);
            let red_exp = RedactedLabel::redacted(viol);
            assert_eq!(red_fn, red_new);
            assert_eq!(red_fn, red_lim);
            for red in [red_fn, red_exp] {
                assert!(red.is_redacted());
                assert_eq!(red.as_str(), FILES_REDACTED);
                assert_display_and_debug_clean("files RedactedLabel", &red);
            }

            let mut streamed = String::new();
            write_sanitized_label(raw_label, MAX_ENTRY_LABEL_BYTES, &mut streamed).unwrap();
            assert_eq!(streamed, FILES_REDACTED);
            assert_rendered_clean_all("files write_sanitized_label", &streamed, false);
        }

        // 3. Hazardous relative-path wrappers force full redaction for all 32 canaries.
        let bad_paths = [
            format!("a/../{}", canary.raw),
            format!("/abs/{}", canary.raw),
            format!("\\\\server\\share\\{}", canary.raw),
            format!("dir/{}\x07/file", canary.raw),
            format!("dir/\u{2066}{}/file", canary.raw),
            format!("dir/NUL/{}", canary.raw),
            format!(
                "a/{}{}",
                "y".repeat(MAX_RELATIVE_PATH_BYTES + 4),
                canary.raw
            ),
        ];
        for raw_path in &bad_paths {
            let viol = inspect_relative_path(raw_path).unwrap_err();
            assert_error_chain_clean("files inspect_relative_path(err)", &viol);

            let red_fn: RedactedPath<'_> = sanitize_relative_path(raw_path);
            let red_new = RedactedPath::new(raw_path);
            let red_lim = RedactedPath::with_max_bytes(raw_path, MAX_RELATIVE_PATH_BYTES);
            let red_exp = RedactedPath::redacted(viol);
            assert_eq!(red_fn, red_new);
            assert_eq!(red_fn, red_lim);
            for red in [red_fn, red_exp] {
                assert!(red.is_redacted());
                assert_eq!(red.as_str(), FILES_REDACTED);
                assert_display_and_debug_clean("files RedactedPath", &red);
            }

            let mut streamed = String::new();
            write_sanitized_path(raw_path, MAX_RELATIVE_PATH_BYTES, &mut streamed).unwrap();
            assert_eq!(streamed, FILES_REDACTED);
            assert_rendered_clean_all("files write_sanitized_path", &streamed, false);
        }
    }
}

// ---------------------------------------------------------------------------
// Test 4: hexu-activity-api + hexu-activity-presentation-plugin
// ---------------------------------------------------------------------------

#[test]
fn wave5_crates_06_07_activity_api_and_presentation_plugin_redaction_invariants() {
    let registry = build_full_core_registry();
    let presentation: &dyn ActivityPresentationService = registry
        .lookup("ui", ACTIVITY_PRESENTATION)
        .expect("activity.presentation v1 bound");
    let profiler: &dyn ActivityProfiler = registry
        .lookup("ui", ACTIVITY_PROFILER)
        .expect("activity.profiler v1 bound");

    let wait_proj: WaitProjection = presentation.project_wait(WaitTimingInput {
        now_secs: 2_000,
        start_ms: Some(1_950_000),
        row_ts_secs: Some(1_940),
        last_update_ms: Some(1_960_000),
        live: true,
    });
    assert_display_and_debug_clean("activity WaitProjection", &wait_proj);
    let mut wait_buf = String::new();
    write_wait_diagnostic(wait_proj, &mut wait_buf).unwrap();
    assert_rendered_clean_all("activity write_wait_diagnostic", &wait_buf, false);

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

    for canary in &SECRET_CANARIES {
        // 1. Tool status redaction across raw and wrapped forms.
        for raw_status in [
            canary.raw.to_owned(),
            format!("running:{}", canary.raw),
            format!("completed\r\n{}", canary.raw),
            format!("\u{202E}{}\u{202C}", canary.raw),
        ] {
            let red: RedactedToolStatus = sanitize_tool_status(&raw_status);
            assert!(red.is_redacted());
            assert_eq!(red.as_str(), ACTIVITY_REDACTED);
            assert_eq!(
                presentation.classify_tool_phase(&raw_status),
                ToolPhase::Unknown
            );
            assert!(!presentation.is_active(&raw_status));
            assert_display_and_debug_clean("activity RedactedToolStatus", &red);

            let mut out = String::new();
            write_sanitized_tool_status(&raw_status, &mut out).unwrap();
            assert_eq!(out, ACTIVITY_REDACTED);
            assert_rendered_clean_all("activity write_sanitized_tool_status", &out, false);
        }

        // 2. Span label inspection & redaction across raw and prefixed forms.
        for raw_label in [
            canary.raw.to_owned(),
            format!("tool/{}", canary.raw),
            format!("mcp:{}", canary.raw),
        ] {
            let viol: SpanLabelViolation = inspect_span_label(&raw_label)
                .expect_err("secret canary span label must fail inspection");
            let viol_wide = inspect_span_label_with_limit(&raw_label, 512)
                .expect_err("secret canary span label must fail wide inspection");
            assert_display_and_debug_clean("activity SpanLabelViolation", &viol);
            assert_display_and_debug_clean("activity SpanLabelViolation(wide)", &viol_wide);

            let san = sanitize_span_label(&raw_label);
            let san_wide = SanitizedSpanLabel::with_max_bytes(&raw_label, 512);
            for s in [san, san_wide] {
                assert!(s.is_redacted());
                assert_eq!(s.as_str(), REDACTED_SPAN_LABEL);
                assert_display_and_debug_clean("activity SanitizedSpanLabel", &s);
            }

            let mut buf = String::new();
            write_sanitized_span_label(&raw_label, &mut buf).unwrap();
            assert_eq!(buf, REDACTED_SPAN_LABEL);
            assert_rendered_clean_all("activity write_sanitized_span_label", &buf, false);

            buf.clear();
            write_sanitized_span_label_with_limit(&raw_label, MAX_SPAN_LABEL_BYTES * 8, &mut buf)
                .unwrap();
            assert_eq!(buf, REDACTED_SPAN_LABEL);
            assert_rendered_clean_all(
                "activity write_sanitized_span_label_with_limit",
                &buf,
                false,
            );
        }
    }

    // 3. Feed all 32 raw canaries into TimelineTimestampInput -> bound ActivityProfiler::derive_profile.
    let now_ms = 50_000_i64;
    let raw_inputs: Vec<TimelineTimestampInput<'_>> = SECRET_CANARIES
        .iter()
        .enumerate()
        .map(|(idx, canary)| TimelineTimestampInput {
            id: (idx as u32) + 1,
            parent_id: if idx == 0 {
                None
            } else {
                Some(((idx - 1) / 3) as u32 + 1)
            },
            kind: all_kinds[idx % all_kinds.len()],
            label: canary.raw,
            start_ms: 10_000 + (idx as i64) * 200,
            end_ms: if idx % 7 == 0 {
                None
            } else {
                Some(10_500 + (idx as i64) * 250)
            },
        })
        .collect();

    for rec in &raw_inputs {
        assert_debug_only_clean("activity TimelineTimestampInput", rec);
        let input_diag: TimelineInputDiagnostic<'_> = rec.diagnostic();
        assert_display_and_debug_clean("activity TimelineInputDiagnostic", &input_diag);
        assert!(rec.sanitized_label().is_redacted());
    }

    let raw_timeline: ProfilerTimeline = profiler.derive_profile(77, now_ms, &raw_inputs);
    assert_eq!(raw_timeline.span_count(), SECRET_CANARIES.len());
    assert_debug_only_clean("activity ProfilerTimeline(raw)", &raw_timeline);
    let tl_diag: TimelineDiagnostic = raw_timeline.diagnostic();
    assert_display_and_debug_clean("activity TimelineDiagnostic(raw)", &tl_diag);

    for span in &raw_timeline.spans {
        assert_debug_only_clean("activity ProfilerSpan", span);
        let sdiag: SpanDiagnostic<'_> = span.diagnostic();
        assert_display_and_debug_clean("activity SpanDiagnostic", &sdiag);
        assert!(span.sanitized_label().is_redacted());
    }
    for node in &raw_timeline.flame_nodes {
        assert_debug_only_clean("activity FlameNode", node);
        let fdiag: FlameNodeDiagnostic<'_> = node.diagnostic();
        assert_display_and_debug_clean("activity FlameNodeDiagnostic", &fdiag);
        assert!(node.sanitized_label().is_redacted());
    }

    let summary_tl: LatencySummary = summarize_timeline_latencies(&raw_timeline);
    let summary_rec: LatencySummary = summarize_record_latencies(now_ms, &raw_inputs);
    assert_debug_only_clean("activity LatencySummary(timeline)", &summary_tl);
    assert_debug_only_clean("activity LatencySummary(records)", &summary_rec);

    let mut hist = LatencyHistogram::new();
    for rec in &raw_inputs {
        hist.record_span_timestamps(rec.start_ms, rec.end_ms, now_ms);
    }
    assert_debug_only_clean("activity LatencyHistogram", &hist);

    // 4. Sanitized ingestion boundary -> SpanRing + ChromeTrace & Speedscope exports.
    let sanitized_inputs: Vec<TimelineTimestampInput<'_>> = raw_inputs
        .iter()
        .map(|rec| TimelineTimestampInput {
            label: rec.sanitized_label().as_str(),
            ..*rec
        })
        .collect();
    let sanitized_tl = derive_profile(78, now_ms, &sanitized_inputs);
    let mut ring: SpanRing<64> = SpanRing::new();
    for rec in &sanitized_inputs {
        ring.complete_input(*rec, now_ms);
    }
    assert_debug_only_clean("activity SpanRing", &ring);
    for rec in ring.iter() {
        let completed: &CompletedSpanRecord = rec;
        assert_eq!(completed.label(), REDACTED_SPAN_LABEL);
        assert_debug_only_clean("activity CompletedSpanRecord", completed);
    }
    let ring_tl = ring.derive_profile(79, now_ms);
    for view in [&sanitized_tl, &ring_tl] {
        for format in [
            TraceExportFormat::ChromeTraceJson,
            TraceExportFormat::SpeedscopeJson,
        ] {
            let exported = export_trace(view, format);
            assert_rendered_clean_all("activity export_trace", &exported, false);
        }
    }

    // 5. Error::source() chain carrying profiler diagnostic.
    let err = RedactedCompositeError {
        summary: format!("profiler diagnostic: {tl_diag}"),
        source: Some(Box::new(RedactedCompositeError {
            summary: format!("wait diagnostic: {wait_proj}"),
            source: None,
        })),
    };
    assert_error_chain_clean("activity Error::source chain", &err);
}

// ---------------------------------------------------------------------------
// Test 5: hexu-provider-api + hexu-provider-plugin
// ---------------------------------------------------------------------------

#[test]
fn wave5_crates_08_09_provider_api_and_plugin_redaction_invariants() {
    let registry = build_full_core_registry();
    let account: &dyn Account = registry
        .lookup("ui", ACCOUNT)
        .expect("provider.account v1 bound");
    let _composer: &dyn Composer = registry
        .lookup("ui", COMPOSER)
        .expect("provider.composer v1 bound");
    let _fallback = registry
        .lookup("ui", FALLBACK)
        .expect("provider.fallback v1 bound");

    assert_eq!(account.quota_tone(95.0), Some(QuotaTone::Danger));
    let mut acct_buf = String::new();
    account.format_tokens(Some(128_000), &mut acct_buf).unwrap();
    account
        .format_context(
            ContextUsage {
                used_tokens: Some(64_000),
                capacity_tokens: Some(200_000),
            },
            &mut acct_buf,
        )
        .unwrap();
    assert_rendered_clean_all("provider Account formatting", &acct_buf, false);

    let fallback_plugin = FallbackPlugin;
    let mut breaker = ProviderCircuitBreaker::new(3, CircuitBreakerConfig::new_default());

    for (idx, canary) in SECRET_CANARIES.iter().enumerate() {
        // 1. Direct secret detection, redaction, and scope identifier validation.
        assert!(
            contains_secret(canary.raw) || has_control_chars(canary.raw),
            "provider redaction must flag canary '{}'",
            canary.id
        );
        let redacted = redact_str(canary.raw);
        assert_eq!(redacted, PROVIDER_REDACTED);
        assert_rendered_clean_all("provider redact_str", redacted, false);

        assert!(!is_valid_scope_identifier(canary.raw));
        let bad_scope = Scope {
            account: canary.raw,
            provider: "openai",
            host: "api.example.invalid",
            model: "gpt",
            execution: Execution::Cloud,
        };
        assert!(!is_valid_scope(bad_scope));

        // 2. redact_io_error across flat and nested Error::source() chains.
        for kind in [
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::InvalidInput,
            io::ErrorKind::TimedOut,
            io::ErrorKind::Other,
        ] {
            let flat = redact_io_error(io::Error::new(kind, canary.raw));
            assert_eq!(flat.kind(), kind);
            assert_eq!(flat.to_string(), PROVIDER_REDACTED);
            assert!(flat.source().is_none());
            assert_error_chain_clean("provider redact_io_error(flat)", &flat);

            let nested = io::Error::new(
                kind,
                OuterSecretTransportError {
                    context: "provider upstream failure",
                    source: InnerSecretTransportError {
                        detail: canary.raw.to_owned(),
                    },
                },
            );
            let nested_redacted = redact_io_error(nested);
            assert_eq!(nested_redacted.kind(), kind);
            assert_eq!(nested_redacted.to_string(), PROVIDER_REDACTED);
            assert!(nested_redacted.source().is_none());
            assert_error_chain_clean("provider redact_io_error(nested)", &nested_redacted);
        }

        // 3. FailureClass wire parsing & Retry-After parsing with tainted inputs.
        let fc_wire = FailureClass::from_wire_code(canary.raw);
        assert_debug_only_clean("provider FailureClass::from_wire_code", &fc_wire);
        let fc_http = FailureClass::from_http_or_wire_code(Some(429), Some(canary.raw));
        assert_debug_only_clean("provider FailureClass::from_http_or_wire_code", &fc_http);
        let retry = parse_retry_after_seconds_ms(canary.raw, 1_000, 60_000);
        assert_debug_only_clean("provider parse_retry_after_seconds_ms", &retry);

        // 4. FallbackPlugin routing + ChainHealthSnapshot summary with tainted wire error.
        let mut route = fallback_plugin.start_route(&mut breaker, 3, 1_000 + (idx as u64) * 50);
        let wire_msg = format!("rate_limit_exceeded: {}", canary.raw);
        let decision = fallback_plugin.route_wire_failure(
            &mut route,
            &mut breaker,
            Some(429),
            Some(&wire_msg),
            Some(canary.raw),
            1_010 + (idx as u64) * 50,
        );
        assert_debug_only_clean("provider RoutedDecision", &decision);

        let snap: ChainHealthSnapshot =
            fallback_plugin.health_snapshot(&breaker, 1_020 + (idx as u64) * 50);
        assert_debug_only_clean("provider ChainHealthSnapshot", &snap);
        let mut summary = String::new();
        format_chain_health_summary(&snap, &mut summary).unwrap();
        assert_rendered_clean_all("provider format_chain_health_summary", &summary, false);
    }
}

// ---------------------------------------------------------------------------
// Test 6: hexu-updates-selection-api + hexu-updates-selection-plugin
// ---------------------------------------------------------------------------

#[test]
fn wave5_crates_10_11_updates_selection_api_and_plugin_redaction_invariants() {
    let registry = build_full_core_registry();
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

    for canary in &SECRET_CANARIES {
        let bad_tag_raw = canary.raw.to_owned();
        let bad_tag_prefixed = format!("hexu-ui-v1.0.0\0/{}", canary.raw);
        let bad_tag_query = format!("hexu-ui-v?token={}", canary.raw);
        assert!(!is_safe_tag(&bad_tag_prefixed));
        assert!(!is_safe_tag(&bad_tag_query));

        let candidates = [
            ReleaseCandidate {
                tag: &bad_tag_raw,
                draft: false,
                prerelease: false,
                has_required_asset: true,
            },
            ReleaseCandidate {
                tag: &bad_tag_prefixed,
                draft: false,
                prerelease: false,
                has_required_asset: true,
            },
            ReleaseCandidate {
                tag: &bad_tag_query,
                draft: false,
                prerelease: false,
                has_required_asset: true,
            },
            ReleaseCandidate {
                tag: "hexu-ui-v2.3.0",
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
            assert_display_and_debug_clean("updates_selection ReleaseSelectionSummary", &summary);

            let summary2 =
                summarize_component_selection(&candidates, ReleaseChannel::Prerelease, comp);
            assert_display_and_debug_clean("updates_selection summarize_component", &summary2);

            for cand in &candidates {
                match inspect_candidate_for_component(*cand, ReleaseChannel::Stable, comp) {
                    Ok(insp) => {
                        let insp: TagInspection = insp;
                        assert_display_and_debug_clean("updates_selection TagInspection", &insp);
                    }
                    Err(reason) => {
                        let reason: TagRejectionReason = reason;
                        assert_display_and_debug_clean(
                            "updates_selection TagRejectionReason",
                            &reason,
                        );
                    }
                }
                match inspect_tag_for_component(cand.tag, comp) {
                    Ok(insp) => {
                        assert_display_and_debug_clean("updates_selection tag ok", &insp);
                    }
                    Err(reason) => {
                        assert_display_and_debug_clean("updates_selection tag err", &reason);
                        let err = RedactedCompositeError {
                            summary: format!("tag rejected: {reason}"),
                            source: Some(Box::new(RedactedCompositeError {
                                summary: format!("summary: {summary}"),
                                source: None,
                            })),
                        };
                        assert_error_chain_clean("updates_selection Error::source", &err);
                    }
                }
            }
        }
    }

    let next_action =
        resolve_next_asset_action(PackageFeed::PackagesRepo, AssetLookupOutcome::NotFound);
    assert_debug_only_clean("updates_selection NextAssetAction", &next_action);
}

// ---------------------------------------------------------------------------
// Test 7: hexu-endpoint-api + hexu-endpoint-plugin
// ---------------------------------------------------------------------------

#[test]
fn wave5_crates_12_13_endpoint_api_and_plugin_redaction_invariants() {
    let registry = build_full_core_registry();
    let resolver: &dyn EndpointResolver = registry
        .lookup("ui", ENDPOINT)
        .expect("connectivity.endpoint v1 bound");

    for canary in &SECRET_CANARIES {
        let encoded = percent_encode_component(canary.raw);

        // 1. Direct WS normalization with URL userinfo, query token, and credentials.
        let direct_url = format!(
            "wss://u_{encoded}:{encoded}@relay.example.invalid:8443/ws?token={encoded}&api_key={encoded}"
        );
        let res = resolver.normalize_direct_ws(&direct_url);
        assert_eq!(res, normalize_direct_ws(&direct_url));
        match res {
            Ok(ep) => {
                let red: RedactedDirectEndpoint = ep.redacted_summary();
                assert!(red.requires_secret_redaction());
                assert_display_and_debug_clean("endpoint RedactedDirectEndpoint", &red);
                assert_debug_only_clean("endpoint DirectEndpoint", &ep);
            }
            Err(err) => {
                assert_error_chain_clean("endpoint DirectEndpointError(direct)", &err);
                let red: RedactedDirectError = err.redacted_summary();
                assert_display_and_debug_clean("endpoint RedactedDirectError(direct)", &red);
            }
        }

        // 2. Raw canary input (may normalize as bare host or fail) must redact on both paths.
        match resolver.normalize_direct_ws(canary.raw) {
            Ok(ep) => {
                let red: RedactedDirectEndpoint = ep.redacted_summary();
                assert_display_and_debug_clean("endpoint RedactedDirectEndpoint(raw)", &red);
                assert_debug_only_clean("endpoint DirectEndpoint(raw)", &ep);
            }
            Err(err) => {
                assert_error_chain_clean("endpoint DirectEndpointError(raw)", &err);
                let red_err: RedactedDirectError = err.redacted_summary();
                assert_display_and_debug_clean("endpoint RedactedDirectError(raw)", &red_err);
            }
        }

        // 3. Strictly adversarial inputs (fragment, backslash, double-@, port 0, bad scheme, control).
        let bad_inputs = [
            format!("wss://relay.example.invalid/ws#offer={}", canary.raw),
            format!("ws://relay.example.invalid\\evil/{}", canary.raw),
            format!("ws://a@{}@relay.example.invalid/ws", canary.raw),
            format!("ws://relay.example.invalid:0/ws?token={}", canary.raw),
            format!("ftp://relay.example.invalid/{}", canary.raw),
            format!("ws://relay\x07.example.invalid/{}", canary.raw),
        ];
        for bad in &bad_inputs {
            let err: DirectEndpointError = resolver
                .normalize_direct_ws(bad)
                .expect_err("adversarial endpoint input must fail");
            assert_error_chain_clean("endpoint DirectEndpointError(bad)", &err);
            let red_err: RedactedDirectError = err.redacted_summary();
            assert_display_and_debug_clean("endpoint RedactedDirectError(bad)", &red_err);

            if let Err(pe) = resolver.parse(bad) {
                let pe: ParseError = pe;
                assert_error_chain_clean("endpoint ParseError", &pe);
                let red_pe: RedactedParseError = pe.redacted_summary();
                assert_display_and_debug_clean("endpoint RedactedParseError", &red_pe);
            }
        }

        // 4. Full Endpoint carrying URL credentials + Relay key/password + KeylessRelay server_id.
        let secret_url = Url::parse(&format!(
            "wss://u_{encoded}:{encoded}@relay.example.invalid:443/ws?api_key={encoded}#offer={encoded}"
        ))
        .expect("percent-encoded secret URL must parse");
        let endpoint = Endpoint {
            url: secret_url,
            relay: Some(Relay {
                key: relay_key_from_canary(canary.raw),
                password: Some(canary.raw.to_owned()),
            }),
            disposition: EndpointDisposition::KeylessRelay {
                server_id: canary.raw.to_owned(),
            },
        };
        let red_ep: RedactedEndpoint = endpoint.redacted_summary();
        assert!(red_ep.requires_secret_redaction());
        assert_display_and_debug_clean("endpoint RedactedEndpoint", &red_ep);
        assert!(format!("{red_ep}").contains(ENDPOINT_REDACTED));

        let mob_disp: MobileDisposition = resolver.mobile_disposition(&endpoint);
        let red_diag: RedactedDispositionDiagnostic = mob_disp.redacted_diagnostic_for(&endpoint);
        assert_display_and_debug_clean("endpoint RedactedDispositionDiagnostic", &red_diag);

        if let Some(d_err) = mob_disp.dial_error() {
            assert_error_chain_clean("endpoint MobileDisposition::dial_error", &d_err);
        }
        if let Some(s_err) = mob_disp.save_error() {
            assert_error_chain_clean("endpoint MobileDisposition::save_error", &s_err);
        }

        // 4. DirectAuth redacts credentials in Debug.
        let auth = DirectAuth {
            username: Some(canary.raw.to_owned()),
            password: Some(canary.raw.to_owned()),
        };
        assert_debug_only_clean("endpoint DirectAuth", &auth);
    }
}

// ---------------------------------------------------------------------------
// Test 8: hexu-update-api + hexu-update-policy-plugin (non-wasm32)
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn wave5_crates_14_15_update_api_and_policy_plugin_redaction_invariants() {
    let registry = build_full_core_registry();
    let bg_updates: &dyn BackgroundUpdates = registry
        .lookup("ui", BACKGROUND_UPDATES)
        .expect("updates.background v1 bound");
    assert!(bg_updates.enabled(false, false));
    assert!(!bg_updates.enabled(true, false));

    let policy = UpdatePolicy;

    for canary in &SECRET_CANARIES {
        let feed_url = format!("https://updates.example.invalid/feed?token={}", canary.raw);
        let source = RedactedUpdateSource::new(canary.raw, Some(&feed_url), Some(canary.raw));
        assert_display_and_debug_clean("update RedactedUpdateSource", &source);
        assert!(format!("{source}").contains(UPDATE_REDACTED));

        let elig_sum = UpdateEligibilitySummary::evaluate_with_source(
            false, false, true, source, true, 100, 200,
        );
        assert_display_and_debug_clean("update UpdateEligibilitySummary", &elig_sum);

        let sched_sum = UpdateScheduleSummary::evaluate_with_source(
            50_000,
            Some(49_000),
            Some(50_010),
            300,
            600,
            2,
            source,
        );
        assert_display_and_debug_clean("update UpdateScheduleSummary", &sched_sum);

        // Adversarial channel & version parsing must fail closed without leaking.
        assert_eq!(parse_channel(canary.raw), None);
        assert_eq!(UpdateVersion::parse(canary.raw), None);
        assert_eq!(
            parse_channel("stable"),
            Some(UpdateReleaseChannel::Stable.policy_code())
        );

        let req = UpdateEligibilityRequest {
            startup_benchmark: false,
            scripted: false,
            user_enabled: true,
            channel: canary.raw,
            opt_in_prerelease: false,
            current_version: canary.raw,
            available_version: canary.raw,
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
        assert_debug_only_clean("update UpdateEligibility", &res_fn);
        assert_debug_only_clean(
            "update evaluate_environment",
            &evaluate_environment(req.device),
        );
        assert_debug_only_clean("update evaluate_schedule", &evaluate_schedule(req.clock));

        assert_display_and_debug_clean("update UpdateDecision", &elig_sum.decision());
        assert_display_and_debug_clean("update ScheduleDisposition", &sched_sum.disposition());

        let err = RedactedCompositeError {
            summary: format!("eligibility={elig_sum}"),
            source: Some(Box::new(RedactedCompositeError {
                summary: format!("schedule={sched_sum}"),
                source: None,
            })),
        };
        assert_error_chain_clean("update Error::source", &err);
    }

    let _ = UpdateDecision::from_policy_code_fail_closed(255);
    let _ = ScheduleDisposition::from_policy_code_fail_closed(255);
}

// ---------------------------------------------------------------------------
// Test 9: hexu-home-api + hexu-paseo-home-plugin (non-wasm32)
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn wave5_crates_16_17_home_api_and_paseo_home_plugin_redaction_invariants() {
    let registry = build_full_core_registry();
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

    for canary in &SECRET_CANARIES {
        let unix_path = format!("/srv/hexu/{}", canary.raw);
        let unix_nul = format!("/srv/hexu/{}\0tail", canary.raw);
        let unix_ctrl = format!("/srv/hexu/{}\r\nX-Inject: 1", canary.raw);
        let win_path = format!(r"D:\hexu\{}\.hexu", canary.raw);
        let win_nul = format!("D:\\hexu\\{}\0\\.hexu", canary.raw);
        let win_ctrl = format!("D:\\hexu\\{}\x1b[31m\\.hexu", canary.raw);

        for raw in [
            &unix_path, &unix_nul, &unix_ctrl, &win_path, &win_nul, &win_ctrl,
        ] {
            if let Err(kind) = sanitize_env_value(raw) {
                assert_display_and_debug_clean("home HomeEnvErrorKind", &kind);
            }
            if let Err(kind) = sanitize_optional_env_value(Some(raw)) {
                assert_display_and_debug_clean("home HomeEnvErrorKind(opt)", &kind);
            }
        }

        let envs = [
            HexuHomeEnv {
                platform: HomePlatform::Unix,
                user_home: &unix_path,
                cwd: &unix_ctrl,
                cli_home: Some(&unix_path),
                hexu_home: Some(&unix_nul),
                paseo_home: Some(&unix_ctrl),
            },
            HexuHomeEnv {
                platform: HomePlatform::Windows,
                user_home: &win_path,
                cwd: r"D:\work",
                cli_home: Some(&win_path),
                hexu_home: Some(&win_nul),
                paseo_home: Some(&win_ctrl),
            },
            HexuHomeEnv {
                platform: HomePlatform::Unix,
                user_home: "/var/work/acct",
                cwd: "/var/work/app",
                cli_home: None,
                hexu_home: Some(&unix_path),
                paseo_home: None,
            },
        ];

        for env in &envs {
            let env_diag: HomeEnvDiagnostic = env.diagnose_env();
            assert_display_and_debug_clean("home HomeEnvDiagnostic", &env_diag);
            if let Some(err) = env_diag.error() {
                let err: HomeEnvError = err;
                assert_error_chain_clean("home HomeEnvError(diag)", &err);
                assert!(err.to_string().contains(REDACTED_HOME_VALUE));
            }

            if let Err(err) = env.sanitize() {
                assert_error_chain_clean("home HomeEnvError(sanitize)", &err);
            }

            match env.resolve_env_precedence() {
                Ok(sanitized) => {
                    let sanitized: SanitizedHomeEnv<'_> = sanitized;
                    assert_display_and_debug_clean("home SanitizedHomeEnv", &sanitized);
                    assert!(sanitized.to_string().contains(REDACTED_HOME_VALUE));
                    assert_display_and_debug_clean(
                        "home HomeEnvDiagnostic(sanitized)",
                        &sanitized.diagnostic(),
                    );
                }
                Err(err) => {
                    assert_error_chain_clean("home HomeEnvError(precedence)", &err);
                }
            }

            match resolve_home_env(env.hexu_home, env.paseo_home, Some(env.user_home)) {
                Ok(sanitized) => {
                    assert_display_and_debug_clean("home resolve_home_env(Ok)", &sanitized);
                }
                Err(err) => {
                    assert_error_chain_clean("home resolve_home_env(Err)", &err);
                }
            }

            for &(probe, conflict) in &probes {
                let resolution: HomeResolution = paseo_home_svc.evaluate(probe, conflict);
                assert_display_and_debug_clean("home HomeResolution", &resolution);

                let res_diag: HomeResolutionDiagnostic = env.diagnose_resolution(probe, conflict);
                assert_display_and_debug_clean("home HomeResolutionDiagnostic", &res_diag);
            }
        }

        // Exercise bound HexuHomeService + paseo-home structured junction errors.
        let src = hexu_home_svc.resolve_source(Some(canary.raw), None);
        assert_display_and_debug_clean("home HexuHomeSource", &src);

        let nul_target = format!("D:\\hexu\\{}\0\\paseo", canary.raw);
        let dotdot_target = format!("D:\\hexu\\{}\\..\\paseo", canary.raw);
        let dot_target = format!("D:\\hexu\\{}\\", canary.raw) + ".\\paseo";
        let oversized_target = format!("D:\\hexu\\{}\\{}", canary.raw, "x".repeat(9_000));
        for target in [&nul_target, &dotdot_target, &dot_target, &oversized_target] {
            let junc_err = build_junction_reparse_buffer(target)
                .expect_err("adversarial junction target must be rejected");
            assert_error_chain_clean("paseo-home build_junction_reparse_buffer(Err)", &junc_err);
        }
    }

    // Verify clean resolve_with_service path produces clean output.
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
    assert_rendered_clean_all("paseo-home resolve_with_service(sel)", sel.as_str(), false);
    assert_rendered_clean_all("paseo-home resolve_with_service(chosen)", &chosen, false);
}

// ---------------------------------------------------------------------------
// Test 10: hexu-updates-replacement-api + hexu-updates-replacement-plugin
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn wave5_crates_18_19_updates_replacement_api_and_plugin_redaction_invariants() {
    let registry = build_full_core_registry();
    let service: &dyn UpdatesReplacementService = registry
        .lookup("ui", UPDATES_REPLACEMENT)
        .expect("updates.replacement v1 bound");

    // Exercise FencedHandoverState surfaces.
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
    assert_display_and_debug_clean("replacement HandoverPhase", &committed);
    assert_rendered_clean_all(
        "replacement HandoverEvent",
        HandoverEvent::PrepareStandby.as_str(),
        false,
    );

    let mut ambig_handover = FencedHandoverState::new(20, 21, 88, 5);
    let _ = ambig_handover.prepare_standby();
    let _ = ambig_handover.begin_quiesce();
    let _ = ambig_handover.commit_owner_swap(true, false, DurableCommitOutcome::Ambiguous);
    let res: DurableOwnerResolution = ambig_handover.resolve_ack_loss(DurableOwnerRecord {
        epoch: 21,
        owner_candidate_id: 88,
        cas_version: 6,
    });
    assert_display_and_debug_clean("replacement DurableOwnerResolution", &res);

    for canary in &SECRET_CANARIES {
        let bad_pairs = [
            (
                format!("/opt/{}/bin/hexu", canary.raw),
                format!("/opt/{}/bin/../hexu.new", canary.raw),
                ReplacementPlatform::Posix,
            ),
            (
                format!("\\\\server.invalid\\share\\{}\\hexu.exe", canary.raw),
                format!("\\\\server.invalid\\share\\{}\\hexu.new", canary.raw),
                ReplacementPlatform::WindowsExe,
            ),
            (
                format!("D:\\hexu\\{}\\CON.exe", canary.raw),
                format!("D:\\hexu\\{}\\hexu.new", canary.raw),
                ReplacementPlatform::WindowsExe,
            ),
            (
                format!("/opt/hexu/bin/hexu\0{}", canary.raw),
                "/opt/hexu/bin/hexu.new".to_owned(),
                ReplacementPlatform::Posix,
            ),
        ];

        for (target, staged, platform) in &bad_pairs {
            let err: StagingPathError = validate_staging_pair(target, staged, *platform)
                .expect_err("adversarial staging pair must fail");
            assert_display_and_debug_clean("replacement StagingPathError", &err);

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
            assert_display_and_debug_clean("replacement ReplacementDiagnostic", &diag);

            let composite = RedactedCompositeError {
                summary: format!("replacement diagnostic: {diag}"),
                source: Some(Box::new(RedactedCompositeError {
                    summary: format!("staging error: {err}"),
                    source: None,
                })),
            };
            assert_error_chain_clean("replacement composite Error::source", &composite);
        }

        // Backup slot name parser must ignore canary-tainted filenames cleanly.
        assert_eq!(
            parse_backup_slot_name("hexu", canary.raw, ReplacementPlatform::Posix),
            None
        );
        assert_eq!(
            parse_backup_slot_name(canary.raw, ".hexu.1.old", ReplacementPlatform::Posix),
            None
        );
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
    assert_debug_only_clean(
        "replacement RollbackDisposition",
        &classify_rollback_disposition(false, true, true, false),
    );
    assert_display_and_debug_clean(
        "replacement safe_rollback_state",
        &safe_rollback_state(ReplacementState::RestoreOriginal, true),
    );
}
