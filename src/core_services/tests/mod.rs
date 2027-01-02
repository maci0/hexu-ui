use super::*;
use hexu_activity_api::{ToolPhase, WaitTimingInput};
use hexu_plugin_api::lifecycle::Blocker;
use hexu_provider_api::account::QuotaTone;
use hexu_updates_selection_api::{
    AssetLookupOutcome, NextAssetAction, PackageFeed, ReleaseCandidate, ReleaseChannel,
};
use std::cmp::Ordering;

// ---------------------------------------------------------------------------
// Registry lifecycle: binding, missing provider, version mismatch, unload protection
// ---------------------------------------------------------------------------

#[test]
fn registry_enforces_unload_protection_for_all_core_providers() {
    let mut host = start(serde_json::from_str(PROFILE).unwrap()).unwrap();
    #[cfg(not(target_arch = "wasm32"))]
    let providers = [
        "skills",
        "files",
        "activity",
        "account",
        "selection",
        "replacement",
        "endpoint",
        "paseo-home",
    ];
    #[cfg(target_arch = "wasm32")]
    let providers = ["skills", "files", "activity", "account", "selection", "endpoint"];

    assert!(!host.unload("ui"));
    for provider in providers {
        assert_eq!(
            host.blockers(provider),
            [Blocker::RequiredBy("ui")],
            "provider {provider} must be blocked by ui"
        );
        assert!(
            !host.unload(provider),
            "provider {provider} must refuse unload while required by ui"
        );
    }
}

#[test]
fn registry_rejects_any_missing_provider() {
    #[cfg(not(target_arch = "wasm32"))]
    let providers = [
        "skills",
        "files",
        "activity",
        "account",
        "selection",
        "replacement",
        "endpoint",
        "paseo-home",
    ];
    #[cfg(target_arch = "wasm32")]
    let providers = ["skills", "files", "activity", "account", "selection", "endpoint"];

    for missing in providers {
        let mut profile: Deployment = serde_json::from_str(PROFILE).unwrap();
        profile.instances.retain(|inst| inst.id != missing);
        assert!(
            start(profile).is_err(),
            "missing provider {missing} must fail startup without fallback"
        );
    }
}

#[test]
fn registry_rejects_contract_version_mismatch() {
    let contracts = [
        ("skills", "skills.catalog"),
        ("files", "files.presentation"),
        ("activity", "activity.presentation"),
        ("account", "provider.account"),
        ("selection", "updates.selection"),
        #[cfg(not(target_arch = "wasm32"))]
        ("replacement", "updates.replacement"),
        ("endpoint", "connectivity.endpoint"),
        #[cfg(not(target_arch = "wasm32"))]
        ("paseo-home", "host.paseo-home"),
    ];
    for (provider_id, contract) in contracts {
        let mut val: serde_json::Value = serde_json::from_str(PROFILE).unwrap();
        for inst in val["instances"].as_array_mut().unwrap() {
            if inst["id"] == provider_id {
                inst["provides"][contract] = serde_json::json!(2);
            }
        }
        let profile: Deployment = serde_json::from_value(val).unwrap();
        assert!(
            start(profile).is_err(),
            "version mismatch on {contract} must fail startup"
        );
    }
}

#[test]
fn wasm_profile_parses_and_excludes_desktop_only_services() {
    let wasm_json = include_str!("../../core-plugins-wasm.json");
    let profile: Deployment = serde_json::from_str(wasm_json).expect("valid wasm profile");
    assert!(profile.instances.iter().all(|i| i.id != "replacement" && i.id != "paseo-home"));
    assert_eq!(profile.instances.len(), 7);
}

// ---------------------------------------------------------------------------
// Candidate #1: skills.catalog v1 parity
// ---------------------------------------------------------------------------

#[test]
fn skills_catalog_frontmatter_parity() {
    let bom_folded = "\u{feff}---\nname: \"hexu-demo\"\ndescription: >-\n  First line\n  second line\nmetadata:\n  version: \"0.1.0\"\nversion: '1.2.3'\n---\nbody\n";
    let svc = skills_catalog();
    let fm = svc.parse_frontmatter(bom_folded);
    assert_eq!(fm.name, "hexu-demo");
    assert_eq!(fm.description, "First line second line");
    assert_eq!(fm.version, "1.2.3");

    // Top-level version wins over nested metadata.version regardless of order.
    let top_first = "---\nversion: 2.0.0\nmetadata:\n  version: 0.9.0\n---\n";
    assert_eq!(svc.parse_frontmatter(top_first).version, "2.0.0");

    // Nested metadata.version used when top-level version is absent.
    let nested_only = "---\nname: nested\nmetadata:\n  version: '3.4.5'\n---\n";
    assert_eq!(svc.parse_frontmatter(nested_only).version, "3.4.5");

    // Missing delimiter yields empty frontmatter.
    let no_delim = "name: ignored\n";
    assert_eq!(svc.parse_frontmatter(no_delim).name, "");

    assert_eq!(hexu_skills_api::canonical_skill_name("paseo-tidy"), "hexu-tidy");
    assert!(hexu_skills_api::is_release_skill("hexu-ui"));
    assert!(hexu_skills_api::is_release_skill("paseo"));
    assert!(!hexu_skills_api::is_release_skill("custom-skill"));
}

// ---------------------------------------------------------------------------
// Candidate #2: files.presentation v1 parity
// ---------------------------------------------------------------------------

#[test]
fn files_presentation_ordering_parity() {
    let files = files_presentation();
    assert_eq!(files.compare_entries(true, "z", false, "a"), Ordering::Less);
    assert_eq!(files.compare_entries(false, "a", true, "z"), Ordering::Greater);
    assert_eq!(files.compare_names("Alpha", "alpha"), Ordering::Less);
    assert_eq!(files.compare_names("alpha", "Alpha"), Ordering::Greater);
    assert_eq!(files.compare_names("a", "aa"), Ordering::Less);
    assert_eq!(files.compare_names("abc", "abc"), Ordering::Equal);
    assert_eq!(files.compare_names("café", "CAFÉ"), Ordering::Greater);
}

// ---------------------------------------------------------------------------
// Candidates #3 & #6: activity.presentation v1 wait projection & tool phases
// ---------------------------------------------------------------------------

#[test]
fn activity_presentation_wait_and_phase_parity() {
    let activity = activity_presentation();
    // 29s / 30s / 31s quiet boundary
    let p29 = activity.project_wait(WaitTimingInput {
        now_secs: 1_029,
        start_ms: Some(1_000_000),
        row_ts_secs: None,
        last_update_ms: None,
        live: true,
    });
    assert_eq!((p29.elapsed_secs, p29.quiet_secs, p29.warn_quiet), (Some(29), Some(29), false));

    let p30 = activity.project_wait(WaitTimingInput {
        now_secs: 1_030,
        start_ms: Some(1_000_000),
        row_ts_secs: None,
        last_update_ms: None,
        live: true,
    });
    assert_eq!((p30.elapsed_secs, p30.quiet_secs, p30.warn_quiet), (Some(30), Some(30), true));

    let p31_archived = activity.project_wait(WaitTimingInput {
        now_secs: 1_031,
        start_ms: Some(1_000_000),
        row_ts_secs: None,
        last_update_ms: None,
        live: false,
    });
    assert_eq!(
        (p31_archived.elapsed_secs, p31_archived.quiet_secs, p31_archived.warn_quiet),
        (Some(31), Some(31), false)
    );

    // Output resuming resets quiet time below warning threshold.
    let resumed = activity.project_wait(WaitTimingInput {
        now_secs: 1_100,
        start_ms: Some(1_000_000),
        row_ts_secs: Some(900),
        last_update_ms: Some(1_090_500),
        live: true,
    });
    assert_eq!(
        (resumed.elapsed_secs, resumed.quiet_secs, resumed.warn_quiet),
        (Some(100), Some(10), false)
    );

    // Clock skew saturates to 0; missing timestamps yield None / false.
    let skewed = activity.project_wait(WaitTimingInput {
        now_secs: 500,
        start_ms: Some(600_000),
        row_ts_secs: None,
        last_update_ms: None,
        live: true,
    });
    assert_eq!((skewed.elapsed_secs, skewed.quiet_secs, skewed.warn_quiet), (Some(0), Some(0), false));

    let missing = activity.project_wait(WaitTimingInput {
        now_secs: 500,
        start_ms: None,
        row_ts_secs: None,
        last_update_ms: None,
        live: true,
    });
    assert_eq!((missing.elapsed_secs, missing.quiet_secs, missing.warn_quiet), (None, None, false));

    // Tool phases
    for active in ["pending", "running", "in_progress"] {
        assert_eq!(activity.classify_tool_phase(active), ToolPhase::Active);
        assert!(crate::state::is_tool_running_status(active));
    }
    assert_eq!(activity.classify_tool_phase("completed"), ToolPhase::Completed);
    assert_eq!(activity.classify_tool_phase("failed"), ToolPhase::Failed);
    assert_eq!(activity.classify_tool_phase("canceled"), ToolPhase::Canceled);
    for unknown in ["", "cancelled", "queued", "RUNNING", "other"] {
        assert_eq!(activity.classify_tool_phase(unknown), ToolPhase::Unknown);
        assert!(!crate::state::is_tool_running_status(unknown));
    }
}

// ---------------------------------------------------------------------------
// Candidates #4 & #5: provider.account v1 tokens & quota tone parity
// ---------------------------------------------------------------------------

#[test]
fn provider_account_token_and_quota_tone_parity() {
    let mut missing = String::new();
    provider_account().format_tokens(None, &mut missing).unwrap();
    assert_eq!(missing, "Unknown");

    for (count, expected) in [
        (0, "0"),
        (512, "512"),
        (999, "999"),
        (1_000, "1k"),
        (1_050, "1k"),
        (1_150, "1.2k"),
        (2_000, "2k"),
        (12_400, "12.4k"),
        (99_950, "100k"),
        (235_370, "235k"),
        (999_499, "999k"),
        (999_500, "1M"),
        (999_700, "1M"),
        (1_250_000, "1.2M"),
        (1_350_000, "1.4M"),
    ] {
        assert_eq!(crate::ui::timeline_tasks::format_tokens(count), expected, "count={count}");
    }

    assert_eq!(quota_tone(-5.0), Some(QuotaTone::Normal));
    assert_eq!(quota_tone(74.9999), Some(QuotaTone::Normal));
    assert_eq!(quota_tone(75.0), Some(QuotaTone::Warning));
    assert_eq!(quota_tone(89.9999), Some(QuotaTone::Warning));
    assert_eq!(quota_tone(90.0), Some(QuotaTone::Danger));
    assert_eq!(quota_tone(150.0), Some(QuotaTone::Danger));
    assert_eq!(quota_tone(f64::NAN), None);
    assert_eq!(quota_tone(f64::INFINITY), None);
    assert_eq!(quota_tone(f64::NEG_INFINITY), None);

    assert_eq!(crate::ui::composer::usage_tone(74.9999), None);
    assert_eq!(crate::ui::composer::usage_tone(75.0), Some(crate::ui::widgets::Tone::Warning));
    assert_eq!(crate::ui::composer::usage_tone(89.9999), Some(crate::ui::widgets::Tone::Warning));
    assert_eq!(crate::ui::composer::usage_tone(90.0), Some(crate::ui::widgets::Tone::Danger));
    assert_eq!(crate::ui::composer::usage_tone(f64::NAN), None);
    assert_eq!(crate::ui::composer::usage_tone(f64::INFINITY), None);
    assert_eq!(crate::ui::composer::usage_tone(f64::NEG_INFINITY), None);
}

// ---------------------------------------------------------------------------
// Candidates #7 & #8: updates.selection v1 release ordering & routing parity
// ---------------------------------------------------------------------------

#[test]
fn updates_selection_ordering_and_routing_parity() {
    let sel = updates_selection();
    let cand = |tag| ReleaseCandidate {
        tag,
        draft: false,
        prerelease: false,
        has_required_asset: true,
    };

    // Permutation invariance across canonical vs legacy tags.
    let perms = [
        [cand("v0.23.1-hexu-1"), cand("hexu-ui-v1.0.0"), cand("hexu-ui-v1.0.1")],
        [cand("hexu-ui-v1.0.1"), cand("v0.23.1-hexu-1"), cand("hexu-ui-v1.0.0")],
        [cand("hexu-ui-v1.0.0"), cand("hexu-ui-v1.0.1"), cand("v0.23.1-hexu-1")],
    ];
    for order in &perms {
        assert_eq!(sel.select_release(order, ReleaseChannel::Stable), Some("hexu-ui-v1.0.1"));
    }

    // Equal-rank tie break is ascending exact tag bytes, independent of feed order.
    let tie_a = [cand("hexu-ui-v1.0.0"), cand("hexu-ui-v1.0.00")];
    let tie_b = [cand("hexu-ui-v1.0.00"), cand("hexu-ui-v1.0.0")];
    assert_eq!(sel.select_release(&tie_a, ReleaseChannel::Stable), Some("hexu-ui-v1.0.0"));
    assert_eq!(sel.select_release(&tie_b, ReleaseChannel::Stable), Some("hexu-ui-v1.0.0"));

    // Pairwise `is_newer` is strict rank inequality: equal-rank tags are never newer.
    assert!(!crate::releases::is_newer("hexu-ui-v01.0.0", "hexu-ui-v1.0.0"));
    assert!(!crate::releases::is_newer("hexu-ui-v1.0.0", "hexu-ui-v01.0.0"));
    assert!(!crate::releases::is_newer("hexu-ui-v1.0.0", "hexu-ui-v1.0.00"));
    assert!(crate::releases::is_newer("hexu-ui-v10.0.0", "hexu-ui-v2.0.0"));

    // Overflowing u64 numeric runs are rejected cleanly.
    let overflow = [cand("hexu-ui-v999999999999999999999999.0.0"), cand("hexu-ui-v1.0.0")];
    assert_eq!(sel.select_release(&overflow, ReleaseChannel::Stable), Some("hexu-ui-v1.0.0"));

    // Prerelease channel gating.
    let pre = [
        ReleaseCandidate { tag: "hexu-ui-v2.0.0-rc1", draft: false, prerelease: true, has_required_asset: true },
        cand("hexu-ui-v1.9.0"),
    ];
    assert_eq!(sel.select_release(&pre, ReleaseChannel::Stable), Some("hexu-ui-v1.9.0"));
    assert_eq!(sel.select_release(&pre, ReleaseChannel::Prerelease), Some("hexu-ui-v2.0.0-rc1"));

    // Desktop package inventory & routing parity with install.sh.
    for pkg in ["hexu-ui-linux-x64.AppImage", "hexu-ui-linux-x64.flatpak", "hexu-ui-macos.dmg"] {
        assert_eq!(sel.package_feed(pkg), PackageFeed::PackagesRepo);
    }
    for standalone in ["hexu-ui-linux-x64", "hexu-ui-windows-x64.exe", "hexu-ui"] {
        assert_eq!(sel.package_feed(standalone), PackageFeed::LegacyUiRepo);
    }
    assert_eq!(
        sel.next_asset_source(PackageFeed::PackagesRepo, AssetLookupOutcome::NotFound),
        NextAssetAction::FallbackLegacyUi
    );
    assert_eq!(
        sel.next_asset_source(PackageFeed::PackagesRepo, AssetLookupOutcome::TransientError),
        NextAssetAction::SurfaceError
    );
    assert_eq!(
        sel.next_asset_source(PackageFeed::PackagesRepo, AssetLookupOutcome::IntegrityError),
        NextAssetAction::SurfaceError
    );
    assert_eq!(
        sel.next_asset_source(PackageFeed::LegacyUiRepo, AssetLookupOutcome::NotFound),
        NextAssetAction::SurfaceError
    );
}

// ---------------------------------------------------------------------------
// Candidate #9: connectivity.endpoint v1 direct defaults parity
// ---------------------------------------------------------------------------

#[test]
fn connectivity_endpoint_direct_defaults_parity() {
    use crate::web::url_util::normalize_ws_url;

    for (input, expected) in [
        ("localhost", "ws://localhost:6767/ws"),
        ("127.0.0.1", "ws://127.0.0.1:6767/ws"),
        ("127.0.0.1:6767", "ws://127.0.0.1:6767/ws"),
        ("[::1]", "ws://[::1]:6767/ws"),
        ("[::1]:8080/custom?a=1", "ws://[::1]:8080/custom?a=1"),
        ("http://example.com", "ws://example.com/ws"),
        ("https://example.com/", "wss://example.com/ws"),
        ("HTTPS://host.local:7000/rpc?v=2", "wss://host.local:7000/rpc?v=2"),
        ("ws://alice:s3cr3t@example.com:6767/ws", "ws://example.com:6767/ws"),
    ] {
        assert_eq!(normalize_ws_url(input).as_deref(), Ok(expected), "input={input}");
    }

    for rejected in [
        "",
        "ws://example.com/ws#frag",
        "ws://example.com:0/ws",
        "example.com:0",
        "ws:///ws",
        "ftp://example.com",
        "javascript:alert(1)",
    ] {
        assert!(normalize_ws_url(rejected).is_err(), "expected rejection for {rejected}");
    }
}

// ---------------------------------------------------------------------------
// Candidate #10: updates.replacement v1 host adapter parity (desktop)
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn updates_replacement_host_adapter_parity() {
    use crate::releases::{
        ReplacementHost, execute_replacement, rename_with_retry, select_backup_slot_with,
        select_recovery_backup_with,
    };
    use std::path::{Path, PathBuf};

    let exe = Path::new("/tmp/hexu-ui.exe");

    // Slot allocation picks first reclaimable numbered slot and fails on exhaustion.
    let picked = select_backup_slot_with(exe, |p| p.ends_with(".hexu-ui.exe.3.old"));
    assert_eq!(picked, Some(PathBuf::from("/tmp/.hexu-ui.exe.3.old")));
    assert_eq!(select_backup_slot_with(exe, |_| false), None);

    // Recovery picks newest readable backup; ties break by numbered slot order, legacy last.
    let recovered = select_recovery_backup_with(exe, |p| {
        if p.ends_with("hexu-ui.exe.old") || p.ends_with(".hexu-ui.exe.2.old") {
            Some(500)
        } else if p.ends_with(".hexu-ui.exe.0.old") {
            Some(400)
        } else {
            None
        }
    });
    assert_eq!(recovered, Some(PathBuf::from("/tmp/.hexu-ui.exe.2.old")));

    let legacy_only = select_recovery_backup_with(exe, |p| {
        p.ends_with("hexu-ui.exe.old").then_some(500)
    });
    assert_eq!(legacy_only, Some(PathBuf::from("/tmp/hexu-ui.exe.old")));

    // Retry policy retries Windows errors 5, 32, 33 until 5000ms and surfaces others immediately.
    for code in [5_i32, 32, 33] {
        let mut attempts = 0usize;
        let mut sleeps = Vec::new();
        let elapsed = std::cell::Cell::new(0u64);
        let res = rename_with_retry(
            || {
                attempts += 1;
                if attempts < 3 {
                    Err(std::io::Error::from_raw_os_error(code))
                } else {
                    Ok(())
                }
            },
            |d| {
                let ms = d.as_millis() as u64;
                sleeps.push(ms);
                elapsed.set(elapsed.get() + ms);
            },
            || elapsed.get(),
        );
        assert!(res.is_ok());
        assert_eq!(sleeps, vec![100, 100]);
    }

    let mut non_retry_sleeps = 0usize;
    let immediate_err = rename_with_retry(
        || Err(std::io::Error::from_raw_os_error(2)),
        |_| non_retry_sleeps += 1,
        || 0,
    );
    assert!(immediate_err.is_err());
    assert_eq!(non_retry_sleeps, 0);

    // State machine host adapter: hard-link fail -> two-rename -> install fail -> restore fail retains backup.
    struct MockHost {
        target_exists: bool,
        hard_link_ok: bool,
        install_ok: bool,
        restore_ok: bool,
        removed: bool,
        hidden: bool,
        restored: bool,
    }
    impl ReplacementHost for MockHost {
        fn target_exists(&mut self) -> std::io::Result<bool> { Ok(self.target_exists) }
        fn allocate_slot(&mut self) -> Option<PathBuf> { Some(PathBuf::from("/tmp/.hexu-ui.exe.0.old")) }
        fn hard_link(&mut self, _: &Path) -> std::io::Result<()> {
            if self.hard_link_ok { Ok(()) } else { Err(std::io::Error::other("no hard link")) }
        }
        fn rename_staged_to_target(&mut self) -> std::io::Result<()> {
            if self.install_ok { Ok(()) } else { Err(std::io::Error::other("install failed")) }
        }
        fn rename_target_to_backup(&mut self, _: &Path) -> std::io::Result<()> { Ok(()) }
        fn rename_backup_to_target(&mut self, _: &Path) -> std::io::Result<()> {
            self.restored = true;
            if self.restore_ok { Ok(()) } else { Err(std::io::Error::other("restore failed")) }
        }
        fn remove_backup(&mut self, _: &Path) { self.removed = true; }
        fn hide_backup(&mut self, _: &Path) { self.hidden = true; }
    }

    // Hard-link happy path hides backup.
    let mut ok_host = MockHost {
        target_exists: true,
        hard_link_ok: true,
        install_ok: true,
        restore_ok: true,
        removed: false,
        hidden: false,
        restored: false,
    };
    assert!(execute_replacement(exe, &mut ok_host).is_ok());
    assert!(ok_host.hidden && !ok_host.removed && !ok_host.restored);

    // Hard-link install failure removes unused backup.
    let mut hl_fail = MockHost {
        target_exists: true,
        hard_link_ok: true,
        install_ok: false,
        restore_ok: true,
        removed: false,
        hidden: false,
        restored: false,
    };
    assert!(execute_replacement(exe, &mut hl_fail).is_err());
    assert!(hl_fail.removed && !hl_fail.hidden);

    // Two-rename install failure attempts restore and retains backup when restore fails.
    let mut retained = MockHost {
        target_exists: true,
        hard_link_ok: false,
        install_ok: false,
        restore_ok: false,
        removed: false,
        hidden: false,
        restored: false,
    };
    assert!(execute_replacement(exe, &mut retained).is_err());
    assert!(retained.restored && !retained.removed && !retained.hidden);
}

// ---------------------------------------------------------------------------
// Candidate #11: host.paseo-home v1 selection & preflight parity (desktop)
// ---------------------------------------------------------------------------

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn paseo_home_policy_and_host_adapter_parity() {
    use hexu_home_api::{ConflictProbe, HomeProbe, HomeSelection, PreflightStatus};

    let svc = paseo_home();
    // Exhaustive 16-state selection precedence: override > server/paseo > legacy > upstream > default.
    for h in 0_u8..16 {
        let probe = HomeProbe {
            has_override: (h & 1) != 0,
            server_paseo_present: (h & 2) != 0,
            legacy_paseo_present: (h & 4) != 0,
            upstream_present: (h & 8) != 0,
        };
        let expected = if probe.has_override {
            HomeSelection::ExplicitOverride
        } else if probe.server_paseo_present {
            HomeSelection::ServerPaseo
        } else if probe.legacy_paseo_present {
            HomeSelection::LegacyPaseo
        } else if probe.upstream_present {
            HomeSelection::UpstreamFallback
        } else {
            HomeSelection::DefaultServerPaseo
        };
        assert_eq!(svc.resolve(probe), expected, "{probe:?}");
    }

    // Preflight refusal precedence: writer lock > broken link > split homes > identity mismatch > needs link > ready.
    assert_eq!(
        svc.preflight(ConflictProbe {
            conflicting_writer_lock: true,
            broken_link: true,
            split_homes: true,
            identity_mismatch: true,
            needs_alias_link: true,
        }),
        PreflightStatus::RefuseConflictingWriter
    );
    assert_eq!(
        svc.preflight(ConflictProbe {
            broken_link: true,
            split_homes: true,
            identity_mismatch: true,
            needs_alias_link: true,
            ..ConflictProbe::default()
        }),
        PreflightStatus::RefuseBrokenLink
    );
    assert_eq!(
        svc.preflight(ConflictProbe {
            split_homes: true,
            identity_mismatch: true,
            needs_alias_link: true,
            ..ConflictProbe::default()
        }),
        PreflightStatus::RefuseSplitHome
    );
    assert_eq!(
        svc.preflight(ConflictProbe {
            identity_mismatch: true,
            needs_alias_link: true,
            ..ConflictProbe::default()
        }),
        PreflightStatus::RefuseIdentityMismatch
    );
    assert_eq!(
        svc.preflight(ConflictProbe {
            needs_alias_link: true,
            ..ConflictProbe::default()
        }),
        PreflightStatus::NeedsLink
    );
    assert_eq!(svc.preflight(ConflictProbe::default()), PreflightStatus::Ready);
}
