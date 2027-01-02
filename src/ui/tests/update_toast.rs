//! The notice about updates in the bottom left corner.

use super::*;
use crate::known_good::Skipped;
use crate::releases::ReleaseStatus;
use crate::state::ActiveView;
use crate::toast::Toast;
use crate::hexu_cli::{SkippedReleases, UpdateOutcome};
use crate::ui::settings::updates::tests::{finish_update, found};
use crate::ui::update_toast::{CARD, CLOSE_BUTTON, poll};
use egui::Id;

fn state() -> (egui::Context, AppState) {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.config.download_updates = false;
    state.config.restart_on_update = false;
    state.updates_itself = true;
    (ctx, state)
}

/// Runs a frame as the app does, and returns the texts of the notice.
fn shown(ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>) -> Option<String> {
    let mut out = ctx.run_ui(raw_input(events), |ui| {
        render_app(ui, state);
        poll(ctx, state);
    });
    out.textures_delta.clear();
    let area = place(ctx, CARD)?;
    let mut texts = String::new();
    for shape in &out.shapes {
        if let egui::Shape::Text(text) = &shape.shape
            && area.contains_rect(text.visual_bounding_rect())
        {
            texts.push_str(text.galley.text());
            texts.push('\n');
        }
    }
    Some(texts)
}

/// Where a part of the notice is in the last frame.
fn place(ctx: &egui::Context, part: &str) -> Option<Rect> {
    let id = Id::unique(part);
    ctx.viewport(|viewport| viewport.prev_pass.widgets.get(id).map(|widget| widget.rect))
}

fn click(ctx: &egui::Context, state: &mut AppState, part: &str) {
    let pos = if part == CARD {
        place(ctx, part).expect("the notice").left_center() + Vec2::new(8.0, 0.0)
    } else {
        place(ctx, part).expect("its button").center()
    };
    shown(ctx, state, vec![egui::Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        let button = egui::PointerButton::Primary;
        shown(ctx, state, vec![egui::Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE }]);
    }
}

/// The first frame finds out what to tell, and the second one measures the notice without showing it.
fn settle(ctx: &egui::Context, state: &mut AppState) -> Option<String> {
    shown(ctx, state, Vec::new());
    shown(ctx, state, Vec::new());
    shown(ctx, state, Vec::new())
}

#[test]
fn a_click_updates_and_restarts_even_when_that_is_not_automatic() {
    let (ctx, mut state) = state();
    assert_eq!(settle(&ctx, &mut state), None, "nothing to tell");
    state.update_status = ReleaseStatus::Available { latest: "hexu-ui-v1.4.0".into() };
    let text = settle(&ctx, &mut state).expect("a notice");
    assert!(text.contains("Update available") && text.contains("hexu 1.4.0"), "{text}");

    click(&ctx, &mut state, CARD);
    assert!(state.install_update_requested && state.update_wanted);
    assert!(!state.restart_requested, "there is nothing to restart into yet");

    // What the app does next, as the thread for releases reports it.
    state.install_update_requested = false;
    state.update_status = ReleaseStatus::Downloading("hexu-ui-v1.4.0".into());
    let text = settle(&ctx, &mut state).expect("a notice");
    assert!(text.contains("Updating") && text.contains("Downloading hexu 1.4.0"), "{text}");
    assert!(place(&ctx, CLOSE_BUTTON).is_none());
    assert!(!state.takes_restart(false), "the user is typing");

    state.update_status = ReleaseStatus::Installed { latest: "hexu-ui-v1.4.0".into() };
    settle(&ctx, &mut state);
    assert!(state.update_wanted, "the new build is about to be noticed");
    state.update_ready = true;
    state.update_version = Some("hexu-ui-v1.4.0".into());
    let text = settle(&ctx, &mut state).expect("a notice");
    assert!(text.contains("hexu 1.4.0 is ready") && text.contains("Restarts when you pause"), "{text}");
    assert!(!state.takes_restart(false) && state.takes_restart(true));
}

#[test]
fn a_build_that_is_ready_restarts_with_a_click_or_a_key() {
    let (ctx, mut state) = state();
    state.update_ready = true;
    state.update_version = Some("hexu-ui-v1.4.0".into());
    let text = settle(&ctx, &mut state).expect("a notice");
    assert!(text.contains("Click to restart into it"), "{text}");
    assert!(!state.takes_restart(true), "not without a click");
    click(&ctx, &mut state, CARD);
    assert!(std::mem::take(&mut state.restart_requested));

    ctx.memory_mut(|memory| memory.request_focus(Id::unique(CARD)));
    settle(&ctx, &mut state);
    shown(&ctx, &mut state, key_press(Key::Enter));
    assert!(state.restart_requested);
}

#[test]
fn a_dismissed_notice_stays_away_until_there_is_another_version() {
    let (ctx, mut state) = state();
    state.update_status = ReleaseStatus::Available { latest: "hexu-ui-v1.4.0".into() };
    settle(&ctx, &mut state);
    click(&ctx, &mut state, CLOSE_BUTTON);
    assert!(!state.install_update_requested && !state.update_wanted);
    assert_eq!(settle(&ctx, &mut state), None);

    // Also after a restart of the app.
    let config = serde_json::to_string(&state.config).unwrap();
    state.config = serde_json::from_str(&config).unwrap();
    assert_eq!(settle(&ctx, &mut state), None);
    state.update_status = ReleaseStatus::Available { latest: "hexu-ui-v1.5.0".into() };
    assert!(settle(&ctx, &mut state).expect("a notice").contains("1.5.0"));
}

#[test]
fn a_version_that_did_not_start_is_told_once_and_not_offered_again() {
    let (ctx, mut state) = state();
    state.update_status = ReleaseStatus::Available { latest: "hexu-ui-v1.4.0".into() };
    let skipped = Skipped { tag: "hexu-ui-v1.4.0".into(), restored: Some("hexu-ui-v1.3.0".into()), ..Default::default() };
    state.update_skipped = Some(skipped);
    let text = settle(&ctx, &mut state).expect("a notice");
    assert!(text.contains("hexu 1.4.0 did not start") && text.contains("1.3.0 is back"), "{text}");
    click(&ctx, &mut state, CARD);
    assert_eq!(state.active_view, ActiveView::Settings);
    state.active_view = ActiveView::Conversation;
    assert_eq!(settle(&ctx, &mut state), None, "it was read");

    // Left with `hexu rollback`, it did not fail.
    let reason = "left with hexu rollback".into();
    state.update_skipped = Some(Skipped { tag: "hexu-ui-v1.5.0".into(), reason, ..Default::default() });
    state.update_status = ReleaseStatus::Available { latest: "hexu-ui-v1.5.0".into() };
    assert_eq!(settle(&ctx, &mut state), None);
}

#[test]
fn the_daemon_is_updated_with_a_click_and_reloaded_after_a_question() {
    let (ctx, mut state) = state();
    state.hexu_updates = found("v0.23.0-hexu-8", "v0.23.0-hexu-9", SkippedReleases::default());
    let text = settle(&ctx, &mut state).expect("a notice");
    assert!(text.contains("Daemon 0.23.0-hexu-9, hexu CLI 0.23.0-hexu-9"), "hexu-ui updates itself: {text}");
    assert!(!text.contains("restart"), "hexu-ui goes on: {text}");
    click(&ctx, &mut state, CARD);
    assert!(state.hexu_updates.progress.is_some());

    let done = UpdateOutcome { tag: "v0.23.0-hexu-9".into(), paseo_changed: true, changed: true, ..Default::default() };
    finish_update(&ctx, &mut state.hexu_updates, Ok(done));
    state.hexu_updates.snapshot = found("v0.23.0-hexu-9", "v0.23.0-hexu-9", SkippedReleases::default()).snapshot;
    let text = settle(&ctx, &mut state).expect("a notice");
    assert!(text.contains("Daemon 0.23.0-hexu-9 is ready"), "{text}");
    assert!(!state.update_wanted, "hexu-ui has not changed");
    click(&ctx, &mut state, CARD);
    assert_eq!(state.active_view, ActiveView::Settings);
    assert!(state.hexu_updates.confirm_daemon_restart && !state.hexu_updates.is_restarting_daemon());
}

#[test]
fn an_update_that_fails_after_a_click_is_told() {
    let (ctx, mut state) = state();
    state.hexu_updates = found("v0.23.0-hexu-8", "v0.23.0-hexu-9", SkippedReleases::default());
    settle(&ctx, &mut state);
    click(&ctx, &mut state, CARD);
    finish_update(&ctx, &mut state.hexu_updates, Err("no space left".into()));
    let text = settle(&ctx, &mut state).expect("a notice");
    assert!(text.contains("Update failed") && text.contains("no space left. Click"), "{text}");
    assert!(!state.update_wanted);

    // The same in the background says nothing.
    state.update_toast = Default::default();
    state.hexu_updates.snapshot = None;
    state.update_status = ReleaseStatus::Failed("no network".into());
    assert_eq!(settle(&ctx, &mut state), None);
}

#[test]
fn a_hexu_ui_of_hexu_is_offered_only_when_updates_are_not_automatic() {
    let (ctx, mut state) = state();
    state.updates_itself = false;
    state.managed_by_hexu = true;
    state.hexu_updates = found("hexu-ui-v1.0.0", "hexu-ui-v1.1.0", SkippedReleases::default());
    assert!(settle(&ctx, &mut state).expect("a notice").contains("hexu 1.1.0"));
    assert!(state.hexu_updates.progress.is_none());
    state.config.download_updates = true;
    state.config.restart_on_update = true;
    settle(&ctx, &mut state);
    assert!(state.hexu_updates.progress.is_some(), "it is installed without a click");
}

#[test]
fn the_notice_covers_neither_the_composer_nor_the_sidebar_footer() {
    for has_sidebar in [true, false] {
        let (ctx, mut state) = state();
        state.show_left_sidebar = has_sidebar;
        state.update_ready = true;
        settle(&ctx, &mut state).expect("a notice");
        let notice = place(&ctx, CARD).expect("the notice");
        assert!(notice.left() < 40.0 && notice.bottom() > 500.0, "bottom left: {notice:?}");
        let list = state.update_toast.sidebar;
        assert_eq!(list.is_some(), has_sidebar);
        match list {
            Some(list) => assert!(list.contains_rect(notice), "{notice:?} in {list:?}"),
            None => {
                let composer = ctx.data(|data| data.get_temp::<f32>(Id::unique("composer_height")));
                let composer = composer.expect("a composer");
                assert!(composer > 60.0 && notice.bottom() < 820.0 - composer, "{notice:?} on {composer}");
            }
        }
        // Other toasts sit in the middle, and this one makes way for them.
        let wide = "A message that is long enough to be as wide as a toast can be, so that it reaches far to both sides";
        for (toast, is_tall) in [
            (Toast::note(wide), false),
            (Toast::failed(wide).detail("some words of a reason ".repeat(80)), true),
        ] {
            state.show_toast(toast);
            settle(&ctx, &mut state);
            let toast = ctx.memory(|memory| memory.area_rect(Id::unique("paseo_toast"))).expect("a toast");
            assert_eq!(toast.height() > 100.0, is_tall, "{toast:?}");
            let beside = place(&ctx, CARD).expect("the notice");
            assert!(!beside.intersects(toast), "{beside:?} on {toast:?}");
        }
        state.toast = None;
        settle(&ctx, &mut state);
        assert_eq!(place(&ctx, CARD), Some(notice), "it goes back to its place");
    }
}

#[test]
fn the_notice_follows_a_sidebar_that_hides_and_comes_back() {
    let (ctx, mut state) = state();
    state.update_ready = true;
    settle(&ctx, &mut state).expect("a notice");
    let beside_list = place(&ctx, CARD).expect("the notice");
    assert!(state.update_toast.sidebar.expect("a sidebar").contains_rect(beside_list));
    // Most frames show the sidebar as it was painted before.
    for _ in 0..4 {
        shown(&ctx, &mut state, Vec::new());
        assert_eq!(place(&ctx, CARD), Some(beside_list));
        assert!(state.update_toast.sidebar.is_some());
    }
    state.show_left_sidebar = false;
    settle(&ctx, &mut state).expect("a notice");
    assert_ne!(place(&ctx, CARD), Some(beside_list));
    state.show_left_sidebar = true;
    settle(&ctx, &mut state).expect("a notice");
    assert_eq!(place(&ctx, CARD), Some(beside_list));
}

#[test]
fn the_list_of_the_sidebar_ends_above_the_notice() {
    let (ctx, mut state) = state();
    settle(&ctx, &mut state);
    assert_eq!(state.update_toast.covers, 0.0);
    state.update_ready = true;
    settle(&ctx, &mut state).expect("a notice");
    let list = state.update_toast.sidebar.expect("a sidebar");
    let notice = place(&ctx, CARD).expect("the notice");
    let gap = notice.top() - (list.bottom() - state.update_toast.covers);
    assert!((5.0..=7.0).contains(&gap), "{notice:?} in {list:?}");
    // The painted list is cut there too.
    state.changes.pane(crate::pane::Pane::Sidebar);
    let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, &mut state));
    out.textures_delta.clear();
    let ends: Vec<f32> =
        out.shapes.iter().filter(|s| s.clip_rect.min == list.min).map(|s| s.clip_rect.bottom()).collect();
    assert!(!ends.is_empty(), "the list has something to say");
    assert!(ends.iter().all(|end| *end < notice.top()), "{ends:?} behind {notice:?}");

    state.show_left_sidebar = false;
    settle(&ctx, &mut state).expect("a notice");
    assert_eq!(state.update_toast.covers, 0.0, "it is beside the conversation");
    state.show_left_sidebar = true;
    settle(&ctx, &mut state).expect("a notice");
    click(&ctx, &mut state, CLOSE_BUTTON);
    settle(&ctx, &mut state);
    assert_eq!(state.update_toast.covers, 0.0, "it was closed");
}

#[test]
fn settings_questions_and_zen_hide_the_notice() {
    let (ctx, mut state) = state();
    state.update_ready = true;
    settle(&ctx, &mut state).expect("a notice");
    state.active_view = ActiveView::Settings;
    assert_eq!(settle(&ctx, &mut state), None);
    state.active_view = ActiveView::Conversation;
    state.yolo_confirm_open = true;
    assert_eq!(settle(&ctx, &mut state), None);
    state.yolo_confirm_open = false;
    settle(&ctx, &mut state).expect("a notice");
    state.config.zen_mode = true;
    assert_eq!(settle(&ctx, &mut state), None);
}

#[test]
fn clicking_update_immediately_shows_updating_before_download_starts() {
    let (ctx, mut state) = state();
    state.update_status = ReleaseStatus::Available { latest: "hexu-ui-v1.4.0".into() };
    settle(&ctx, &mut state).expect("available notice");
    click(&ctx, &mut state, CARD);
    assert!(state.install_update_requested && state.update_wanted);
    let text = settle(&ctx, &mut state).expect("updating notice");
    assert!(text.contains("Updating") && text.contains("Starting update"), "{text}");
    assert!(place(&ctx, CLOSE_BUTTON).is_none(), "in-progress notice cannot be closed");
}

#[test]
fn escape_on_focused_notice_dismisses_it_without_triggering_action() {
    let (ctx, mut state) = state();
    state.update_ready = true;
    state.update_version = Some("hexu-ui-v1.4.0".into());
    settle(&ctx, &mut state).expect("ready notice");
    ctx.memory_mut(|memory| memory.request_focus(Id::unique(CARD)));
    settle(&ctx, &mut state);
    shown(&ctx, &mut state, key_press(Key::Escape));
    assert!(!state.restart_requested, "Escape must dismiss, not restart");
    assert_eq!(settle(&ctx, &mut state), None);
}

#[test]
fn skipped_reason_change_invalidates_notice_key() {
    let (ctx, mut state) = state();
    state.update_skipped = Some(Skipped {
        tag: "hexu-ui-v1.4.0".into(),
        restored: Some(String::new()),
        ..Default::default()
    });
    let text = settle(&ctx, &mut state).expect("skipped notice");
    assert!(text.contains("The earlier version is back"), "empty restored should fall back cleanly: {text}");

    // Changing only `reason` to a manual rollback must invalidate the cached notice.
    state.update_skipped.as_mut().unwrap().reason = "left with hexu rollback".into();
    assert_eq!(settle(&ctx, &mut state), None);
}

#[test]
fn empty_failure_message_has_no_stray_leading_period() {
    let (ctx, mut state) = state();
    state.hexu_updates = found("v0.23.0-hexu-8", "v0.23.0-hexu-9", SkippedReleases::default());
    settle(&ctx, &mut state);
    click(&ctx, &mut state, CARD);
    finish_update(&ctx, &mut state.hexu_updates, Err("...".into()));
    let text = settle(&ctx, &mut state).expect("failure notice");
    assert!(text.contains("Update failed") && text.contains("Click for details."), "{text}");
    assert!(!text.contains(". Click for details."), "must not start with a stray period: {text}");
}

#[test]
fn update_notice_renders_cleanly_across_theme_families() {
    for kind in [
        ThemeKind::PaseoDark,
        ThemeKind::Light,
        ThemeKind::HighContrastDark,
        ThemeKind::HighContrastLight,
        ThemeKind::EInk,
        ThemeKind::Windows2000,
        ThemeKind::WinXp,
        ThemeKind::MacOs9,
        ThemeKind::NextStep,
        ThemeKind::LiquidGlass,
    ] {
        let (ctx, mut state) = state();
        state.set_theme(&ctx, kind);
        state.update_ready = true;
        state.update_version = Some("hexu-ui-v2.0.0".into());
        let text = settle(&ctx, &mut state).unwrap_or_else(|| panic!("notice missing on {kind:?}"));
        assert!(text.contains("hexu 2.0.0 is ready"), "{kind:?}: {text}");
        let card = place(&ctx, CARD).unwrap_or_else(|| panic!("card missing on {kind:?}"));
        assert!(card.width() > 100.0 && card.height() > 30.0, "{kind:?}: {card:?}");
    }
}
