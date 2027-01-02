//! Theme-matched custom window titlebar, OS window theme sync, and edge resize chrome.
//!
//! Coordinates client-side decorations (`ViewportCommand::Decorations`) and OS dark/light
//! titlebar hints (`ViewportCommand::SetTheme`) across every hexu-ui theme:
//! - Windows 2000 delegates rendering to [`super::win2k_window`].
//! - Windows XP Luna delegates rendering to [`super::winxp_window`].
//! - Mac OS 9 centers the title between Platinum ridges and inset window controls.
//! - Windows Vista Aero renders a translucent Aero glass titlebar with glossy glowing caption buttons.
//! - macOS Liquid Glass renders a translucent crystal titlebar with left-aligned traffic-light orbs
//!   and a centered title.
//! - Standard light/dark themes render a compact `Palette`-matched titlebar.

use crate::config::TitlebarStyle;
use crate::motion;
use crate::state::AppState;
use crate::theme::{GlassKind, GlassMaterial, Palette, ThemeKind, ui_font, ui_row};
use crate::ui::glass;
use crate::ui::widgets::{
    MenuRow, cached_no_wrap_galley, context_menu, menu_row, menu_separator, paint_truncated_text,
    tooltip,
};
use egui::{
    Color32, Context, CornerRadius, CursorIcon, Id, Mesh, Painter, Pos2, Rect, ResizeDirection,
    Response, Role, Sense, Shape, Stroke, StrokeKind, SystemTheme, Ui, Vec2, ViewportCommand,
    WidgetInfo,
};
use crate::nextstep;
use fastframe_fonts::Weight;
use std::cell::Cell;

/// Compact titlebar height at default font size (logical points).
pub const BAR_HEIGHT: f32 = 32.0;

/// Width of the invisible outer resize border around unmaximized custom windows.
pub const RESIZE_BORDER: f32 = 4.0;

/// Distance from a corner along each edge that triggers diagonal corner resizing.
pub const RESIZE_CORNER: f32 = 18.0;

/// Window chrome state observed on the current frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowLook {
    /// The app draws the window titlebar and frame, and the OS draws none.
    pub bare: bool,
    pub focused: bool,
    pub maximized: bool,
    pub fullscreen: bool,
    pub window_theme: SystemTheme,
}

impl WindowLook {
    pub const fn can_resize(self) -> bool {
        self.bare && !self.maximized && !self.fullscreen
    }
}

/// Persisted per-context decoration and OS theme sync state so tests and previews stay isolated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SyncMemory {
    bare: bool,
    window_theme: Option<SystemTheme>,
}

const SYNC_MEM_KEY: &str = "hexu_ui_window_chrome_sync";
const DRAG_HANDOFF_KEY: &str = "hexu_ui_window_drag_handoff";
/// Off-screen position used to guarantee a synthetic primary release after an OS drag/resize
/// cannot register as a click or double-click.
const SYNTHETIC_RELEASE_POS: Pos2 = Pos2::new(-1_000_000.0, -1_000_000.0);

/// Persisted per-context state for OS-handled window drag/resize handoffs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DragHandoffState {
    /// Set when `StartDrag` or `BeginResize` was handed off to the OS/compositor, which
    /// commonly grabs the pointer and never sends a matching primary button release back to egui.
    os_drag_pending_release: bool,
    /// Titlebar grip whose primary drag began while the window was unfocused (`egui-winit`
    /// drops `StartDrag` when `!window.has_focus()`), retried once focus arrives.
    deferred_drag_id: Option<Id>,
}

fn load_drag_handoff(ctx: &Context) -> DragHandoffState {
    ctx.data(|d| d.get_temp::<DragHandoffState>(Id::unique(DRAG_HANDOFF_KEY)))
        .unwrap_or_default()
}

fn store_drag_handoff(ctx: &Context, state: DragHandoffState) {
    ctx.data_mut(|d| d.insert_temp(Id::unique(DRAG_HANDOFF_KEY), state));
}

/// Hands off an interactive window drag to the OS/compositor and clears egui's active drag state
/// so the next titlebar click starts a drag immediately even if the compositor consumes mouse-up.
pub fn start_window_drag(ctx: &Context) {
    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
    ctx.stop_dragging();
    store_drag_handoff(
        ctx,
        DragHandoffState {
            os_drag_pending_release: true,
            deferred_drag_id: None,
        },
    );
}

/// Hands off an interactive edge resize to the OS/compositor and clears egui's active drag state
/// so subsequent window drags or resizes start on the first click even if mouse-up is consumed.
pub fn begin_window_resize(ctx: &Context, direction: ResizeDirection) {
    ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
    ctx.stop_dragging();
    let mut handoff = load_drag_handoff(ctx);
    handoff.os_drag_pending_release = true;
    handoff.deferred_drag_id = None;
    store_drag_handoff(ctx, handoff);
}

/// Handles primary drag and double-click maximize/restore on a custom titlebar grip widget.
///
/// Covers three cases that otherwise force a second click before dragging works:
/// 1. Clears egui's active drag state and marks primary release reconciliation on `StartDrag`,
///    so compositor pointer grabs (Wayland/X11/Windows/macOS) that consume mouse-up cannot leave
///    egui stuck thinking the titlebar is still dragged.
/// 2. Starts dragging immediately when press and motion past `max_click_dist` arrive in the same
///    frame (where egui's `is_decidedly_dragging()` is still false due to `any_pressed()`).
/// 3. Defers `StartDrag` if the drag begins before `window.has_focus()` becomes true (which
///    `egui-winit` would otherwise drop) and retries as soon as focus arrives while primary is held.
pub fn handle_titlebar_grip(ctx: &Context, grip: &Response, look: WindowLook) {
    let mut handoff = load_drag_handoff(ctx);
    let (primary_down, could_be_click, has_focus) = ctx.input(|i| {
        (
            i.pointer.primary_down(),
            i.pointer.could_any_button_be_click(),
            i.viewport().focused.unwrap_or(i.focused),
        )
    });

    let same_frame_drag = grip.is_pointer_button_down_on() && primary_down && !could_be_click;
    let started_drag = grip.drag_started_by(egui::PointerButton::Primary) || same_frame_drag;
    let resuming_deferred = handoff.deferred_drag_id == Some(grip.id)
        && primary_down
        && (grip.dragged_by(egui::PointerButton::Primary) || grip.is_pointer_button_down_on());

    if started_drag || resuming_deferred {
        if has_focus {
            start_window_drag(ctx);
            return;
        }
        if handoff.deferred_drag_id != Some(grip.id) {
            handoff.deferred_drag_id = Some(grip.id);
            store_drag_handoff(ctx, handoff);
        }
        return;
    }

    if handoff.deferred_drag_id == Some(grip.id) {
        handoff.deferred_drag_id = None;
        store_drag_handoff(ctx, handoff);
    }

    if grip.double_clicked_by(egui::PointerButton::Primary) {
        ctx.send_viewport_cmd(ViewportCommand::Maximized(!look.maximized));
    }
}

/// Reconciles stuck primary-button state in `RawInput` after an OS-handled window drag or resize.
///
/// Called from `eframe::App::raw_input_hook` before `egui::Context::begin_pass`. When the OS or
/// compositor grabs the pointer during `drag_window()` / `drag_resize_window()` and consumes the
/// mouse-up event, prepending a synthetic non-click primary release clears `pointer.primary_down()`
/// without recording a click (avoiding false double-clicks) and restores hover and pane retention.
pub fn reconcile_os_drag_input(ctx: &Context, input: &mut egui::RawInput) {
    let mut handoff = load_drag_handoff(ctx);
    if !handoff.os_drag_pending_release {
        return;
    }
    handoff.os_drag_pending_release = false;
    store_drag_handoff(ctx, handoff);

    if !ctx.input(|i| i.pointer.button_down(egui::PointerButton::Primary)) {
        return;
    }

    let has_leading_release = input.events.iter().find_map(|ev| match ev {
        egui::Event::PointerButton {
            button: egui::PointerButton::Primary,
            pressed,
            ..
        } => Some(!*pressed),
        _ => None,
    }) == Some(true);
    if has_leading_release {
        return;
    }

    let mut synthetic = Vec::with_capacity(input.events.len() + 3);
    synthetic.push(egui::Event::PointerMoved(SYNTHETIC_RELEASE_POS));
    synthetic.push(egui::Event::PointerButton {
        pos: SYNTHETIC_RELEASE_POS,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    synthetic.push(egui::Event::PointerGone);
    synthetic.append(&mut input.events);
    input.events = synthetic;
}

thread_local! {
    static LOOK: Cell<WindowLook> = const {
        Cell::new(WindowLook {
            bare: false,
            focused: true,
            maximized: false,
            fullscreen: false,
            window_theme: SystemTheme::SystemDefault,
        })
    };
}

/// Whether the initial native viewport should request OS window decorations.
pub const fn uses_native_decorations(theme: ThemeKind, titlebar_style: TitlebarStyle) -> bool {
    if cfg!(target_os = "ios") {
        return true;
    }
    if matches!(theme, ThemeKind::Windows2000 | ThemeKind::WinXp | ThemeKind::MacOs9 | ThemeKind::NextStep) {
        return false;
    }
    matches!(titlebar_style, TitlebarStyle::System)
}

/// Maps the active hexu-ui theme and resolved palette to the OS window theme hint.
pub const fn system_theme_for_palette(
    theme: ThemeKind,
    has_plugin_theme: bool,
    palette_dark: bool,
) -> SystemTheme {
    if !has_plugin_theme && matches!(theme, ThemeKind::Auto) {
        SystemTheme::SystemDefault
    } else if palette_dark {
        SystemTheme::Dark
    } else {
        SystemTheme::Light
    }
}

/// Records the startup decoration state passed to `ViewportBuilder::with_decorations` so frame 0
/// does not emit a redundant `ViewportCommand::Decorations`.
pub fn init_decorations(ctx: &Context, bare: bool) {
    ctx.options_mut(|o| o.sync_window_theme = false);
    ctx.data_mut(|d| {
        d.insert_temp(
            Id::unique(SYNC_MEM_KEY),
            SyncMemory {
                bare,
                window_theme: None,
            },
        );
    });
    LOOK.set(WindowLook {
        bare,
        focused: true,
        maximized: false,
        fullscreen: false,
        window_theme: SystemTheme::SystemDefault,
    });
}

/// Syncs OS window decorations and dark/light titlebar hints with the active theme and config.
///
/// Theme hover previews keep the existing window frame and OS titlebar hint unchanged so hovering
/// themes does not resize or flicker the window. Returns `true` when `bare` toggled.
pub fn sync(ctx: &Context, state: &AppState) -> bool {
    if ctx.options(|o| o.sync_window_theme) {
        ctx.options_mut(|o| o.sync_window_theme = false);
    }

    let id = Id::unique(SYNC_MEM_KEY);
    let mem = ctx
        .data(|d| d.get_temp::<SyncMemory>(id))
        .unwrap_or_default();
    let is_preview = state.command_center.preview_theme.is_some();

    let bare = if cfg!(target_os = "ios") {
        false
    } else if is_preview {
        mem.bare
    } else {
        state.palette.win2k
            || state.palette.winxp
            || state.palette.macos9
            || state.palette.nextstep
            || state.config.titlebar_style == TitlebarStyle::Custom
    };

    let desired_theme = system_theme_for_palette(
        state.theme,
        state.config.active_plugin_theme.is_some(),
        state.palette.dark,
    );
    let window_theme = if is_preview {
        mem.window_theme.unwrap_or(desired_theme)
    } else {
        desired_theme
    };

    let bare_changed = bare != mem.bare;
    let theme_changed = mem.window_theme != Some(window_theme);

    if bare_changed {
        ctx.send_viewport_cmd(ViewportCommand::Decorations(!bare));
    }
    if theme_changed {
        ctx.send_viewport_cmd(ViewportCommand::SetTheme(window_theme));
    }
    if bare_changed || theme_changed {
        ctx.data_mut(|d| {
            d.insert_temp(
                id,
                SyncMemory {
                    bare,
                    window_theme: Some(window_theme),
                },
            );
        });
    }

    let next_look = ctx.input(|i| {
        let viewport = i.viewport();
        WindowLook {
            bare,
            focused: viewport.focused.unwrap_or(i.focused),
            maximized: viewport.maximized.unwrap_or(false),
            fullscreen: viewport.fullscreen.unwrap_or(false),
            window_theme,
        }
    });
    LOOK.set(next_look);
    bare_changed
}

/// Returns the current frame's window chrome state.
pub fn look() -> WindowLook {
    LOOK.get()
}

/// Whether the shared custom titlebar should wrap this frame (Win2k and WinXP draw their own).
pub fn is_active(state: &AppState) -> bool {
    !cfg!(target_os = "ios") && !state.palette.win2k && !state.palette.winxp && LOOK.get().bare
}

/// Vertical offset consumed by the custom titlebar at the top of the window, in logical points.
pub fn top_offset(state: &AppState) -> f32 {
    if is_active(state) && !LOOK.get().fullscreen {
        ui_row(if state.palette.macos9 {
            24.0
        } else if state.palette.nextstep {
            nextstep::BAR_HEIGHT
        } else {
            BAR_HEIGHT
        })
    } else {
        0.0
    }
}

/// Changes with everything about the window chrome that affects rendered pixels, for retained keys.
pub fn look_key() -> u64 {
    let look = LOOK.get();
    [look.bare, look.focused, look.maximized, look.fullscreen]
        .into_iter()
        .fold(0, |key, part| (key << 1) | u64::from(part))
}

/// Visual rendering variant for the custom titlebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitlebarVisual {
    Standard,
    Platinum,
    NextStep,
    VistaAero(GlassMaterial),
    LiquidGlass(GlassMaterial),
}

impl TitlebarVisual {
    pub const fn from_palette(p: &Palette) -> Self {
        if p.macos9 {
            return Self::Platinum;
        }
        if p.nextstep {
            return Self::NextStep;
        }
        match p.glass {
            Some(g) if matches!(g.kind, GlassKind::VistaAero) => Self::VistaAero(g),
            Some(g) if matches!(g.kind, GlassKind::LiquidGlass) => Self::LiquidGlass(g),
            _ => Self::Standard,
        }
    }

    pub const fn is_macos_style(self) -> bool {
        matches!(self, Self::LiquidGlass(_) | Self::Platinum | Self::NextStep)
    }
}

/// Window caption button identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowButton {
    Minimize,
    MaximizeRestore,
    Close,
}

impl WindowButton {
    pub const fn label(self, maximized: bool) -> &'static str {
        match self {
            Self::Minimize => "Minimize",
            Self::MaximizeRestore if maximized => "Restore",
            Self::MaximizeRestore => "Maximize",
            Self::Close => "Close",
        }
    }

    pub const fn command(self, maximized: bool) -> ViewportCommand {
        match self {
            Self::Minimize => ViewportCommand::Minimized(true),
            Self::MaximizeRestore => ViewportCommand::Maximized(!maximized),
            Self::Close => ViewportCommand::Close,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaptionButtonSlot {
    pub kind: WindowButton,
    pub rect: Rect,
}

/// Whole-pixel geometry computed for the custom titlebar and remaining client region.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TitlebarLayout {
    pub bar: Rect,
    pub client: Rect,
    pub drag_rect: Rect,
    pub title_rect: Rect,
    pub mark_center: Option<Pos2>,
    pub buttons: [CaptionButtonSlot; 3],
}

/// Computes whole-pixel layout rectangles for the custom titlebar, caption buttons, drag strip,
/// title text clip, and client area.
pub fn titlebar_layout(
    window: Rect,
    visual: TitlebarVisual,
    bar_height: f32,
    can_resize: bool,
) -> TitlebarLayout {
    let inset = if can_resize { RESIZE_BORDER } else { 0.0 };
    let bar_h = bar_height.round().max(24.0);
    let bar = Rect::from_min_max(
        Pos2::new(window.left().round(), window.top().round()),
        Pos2::new(window.right().round(), (window.top() + bar_h).round()),
    );
    let client = Rect::from_min_max(
        Pos2::new((window.left() + inset).round(), bar.bottom()),
        Pos2::new(
            (window.right() - inset).round().max((window.left() + inset).round()),
            (window.bottom() - inset).round().max(bar.bottom()),
        ),
    );
    let drag_top = (bar.top() + inset).round();
    let cy = bar.center().y.round();

    match visual {
        TitlebarVisual::Platinum => {
            let slot = |kind, x| CaptionButtonSlot {
                kind,
                rect: Rect::from_center_size(Pos2::new(x, cy), Vec2::splat(16.0)),
            };
            let buttons = [
                slot(WindowButton::Close, bar.left() + 14.0),
                slot(WindowButton::MaximizeRestore, bar.right() - 34.0),
                slot(WindowButton::Minimize, bar.right() - 14.0),
            ];
            let left = buttons[0].rect.right() + 3.0;
            let right = (buttons[1].rect.left() - 3.0).max(left);
            let drag_rect = bar.with_min_x(left).with_max_x(right).with_min_y(drag_top);
            let title_left = (bar.left() + 50.0).round();
            let title_right = (bar.right() - 50.0).round().max(title_left);
            let title_rect = Rect::from_min_max(
                Pos2::new(title_left, bar.top()),
                Pos2::new(title_right, bar.bottom()),
            );
            TitlebarLayout { bar, client, drag_rect, title_rect, mark_center: None, buttons }
        }
        TitlebarVisual::NextStep => {
            // Miniaturize on the left and close on the right, as in NeXTSTEP, whose windows have no
            // button for the largest size. Here it is beside the first.
            let slot = |kind, x| CaptionButtonSlot {
                kind,
                rect: Rect::from_center_size(Pos2::new(x, cy), Vec2::splat(16.0)),
            };
            let buttons = [
                slot(WindowButton::Minimize, bar.left() + 14.0),
                slot(WindowButton::MaximizeRestore, bar.left() + 33.0),
                slot(WindowButton::Close, bar.right() - 14.0),
            ];
            let left = buttons[1].rect.right() + 3.0;
            let right = (buttons[2].rect.left() - 3.0).max(left);
            let drag_rect = bar.with_min_x(left).with_max_x(right).with_min_y(drag_top);
            let title_left = (bar.left() + 46.0).round();
            let symmetric_right = (bar.right() - 46.0).round();
            let title_right = if symmetric_right > title_left + 80.0 {
                symmetric_right
            } else {
                (right - 2.0).round().max(title_left)
            };
            let title_rect = Rect::from_min_max(
                Pos2::new(title_left, bar.top()),
                Pos2::new(title_right.max(title_left), bar.bottom()),
            );
            TitlebarLayout { bar, client, drag_rect, title_rect, mark_center: None, buttons }
        }
        TitlebarVisual::LiquidGlass(_) => {
            // macOS traffic-light controls on the left: Close, Minimize, Maximize/Restore.
            const HIT: f32 = 18.0;
            const STEP: f32 = 20.0;
            let first_cx = (bar.left() + 18.0).round();
            let make_slot = |kind: WindowButton, index: usize| {
                let cx = first_cx + STEP * index as f32;
                let rect = Rect::from_center_size(Pos2::new(cx, cy), Vec2::splat(HIT));
                CaptionButtonSlot { kind, rect }
            };
            let buttons = [
                make_slot(WindowButton::Close, 0),
                make_slot(WindowButton::Minimize, 1),
                make_slot(WindowButton::MaximizeRestore, 2),
            ];
            let controls_right = (buttons[2].rect.right() + 8.0).round();
            let right_edge = (bar.right() - inset).round();
            let drag_rect = Rect::from_min_max(
                Pos2::new(controls_right.min(right_edge), drag_top),
                Pos2::new(right_edge, bar.bottom()),
            );
            // Keep symmetric padding around the centered title when wide enough.
            let left_pad = controls_right - bar.left();
            let symmetric_right = (bar.right() - left_pad).round();
            let title_left = (controls_right + 4.0).round();
            let title_right = if symmetric_right > title_left + 80.0 {
                symmetric_right
            } else {
                (bar.right() - 12.0).round().max(title_left)
            };
            let title_rect = Rect::from_min_max(
                Pos2::new(title_left, bar.top()),
                Pos2::new(title_right.max(title_left), bar.bottom()),
            );
            TitlebarLayout {
                bar,
                client,
                drag_rect,
                title_rect,
                mark_center: None,
                buttons,
            }
        }
        TitlebarVisual::VistaAero(_) => {
            // Vista Aero joined caption button cluster on the right: Min (28), Max (28), Close (42).
            let btn_h = (bar_h - 10.0).clamp(20.0, 24.0).round();
            let btn_top = (bar.top() + ((bar_h - btn_h) * 0.5).floor()).max(drag_top);
            let close_w = 42.0;
            let std_w = 28.0;
            let right = (bar.right() - 6.0).round();
            let close = Rect::from_min_size(Pos2::new(right - close_w, btn_top), Vec2::new(close_w, btn_h));
            let max = Rect::from_min_size(Pos2::new(close.left() - std_w, btn_top), Vec2::new(std_w, btn_h));
            let min = Rect::from_min_size(Pos2::new(max.left() - std_w, btn_top), Vec2::new(std_w, btn_h));
            let buttons = [
                CaptionButtonSlot { kind: WindowButton::Minimize, rect: min },
                CaptionButtonSlot { kind: WindowButton::MaximizeRestore, rect: max },
                CaptionButtonSlot { kind: WindowButton::Close, rect: close },
            ];
            let drag_left = (bar.left() + inset).round();
            let drag_right = (min.left() - 6.0).round().max(drag_left);
            let drag_rect = Rect::from_min_max(
                Pos2::new(drag_left, drag_top),
                Pos2::new(drag_right, bar.bottom()),
            );
            let mark_x = (bar.left() + 18.0).round();
            let show_mark = drag_right >= mark_x + 10.0;
            let title_left = if show_mark {
                (mark_x + 14.0).round()
            } else {
                (bar.left() + 8.0).max(drag_left).round().min(drag_right)
            };
            let title_rect = Rect::from_min_max(
                Pos2::new(title_left, bar.top()),
                Pos2::new(drag_right.max(title_left), bar.bottom()),
            );
            TitlebarLayout {
                bar,
                client,
                drag_rect,
                title_rect,
                mark_center: show_mark.then_some(Pos2::new(mark_x, cy)),
                buttons,
            }
        }
        TitlebarVisual::Standard => {
            // Modern sleek right-aligned buttons: Min, Max, Close.
            let btn_h = (bar_h - 8.0).clamp(20.0, 26.0).round();
            let btn_w = 34.0;
            let gap = 2.0;
            let btn_top = (bar.top() + ((bar_h - btn_h) * 0.5).floor()).max(drag_top);
            let right = (bar.right() - 6.0).round();
            let close = Rect::from_min_size(Pos2::new(right - btn_w, btn_top), Vec2::new(btn_w, btn_h));
            let max = Rect::from_min_size(Pos2::new(close.left() - gap - btn_w, btn_top), Vec2::new(btn_w, btn_h));
            let min = Rect::from_min_size(Pos2::new(max.left() - gap - btn_w, btn_top), Vec2::new(btn_w, btn_h));
            let buttons = [
                CaptionButtonSlot { kind: WindowButton::Minimize, rect: min },
                CaptionButtonSlot { kind: WindowButton::MaximizeRestore, rect: max },
                CaptionButtonSlot { kind: WindowButton::Close, rect: close },
            ];
            let drag_left = (bar.left() + inset).round();
            let drag_right = (min.left() - 6.0).round().max(drag_left);
            let drag_rect = Rect::from_min_max(
                Pos2::new(drag_left, drag_top),
                Pos2::new(drag_right, bar.bottom()),
            );
            let mark_x = (bar.left() + 18.0).round();
            let show_mark = drag_right >= mark_x + 10.0;
            let title_left = if show_mark {
                (mark_x + 14.0).round()
            } else {
                (bar.left() + 8.0).max(drag_left).round().min(drag_right)
            };
            let title_rect = Rect::from_min_max(
                Pos2::new(title_left, bar.top()),
                Pos2::new(drag_right.max(title_left), bar.bottom()),
            );
            TitlebarLayout {
                bar,
                client,
                drag_rect,
                title_rect,
                mark_center: show_mark.then_some(Pos2::new(mark_x, cy)),
                buttons,
            }
        }
    }
}

/// Returns the resize edge or corner under `pos` on the outer frame of `window`, or `None` inside.
pub fn resize_direction_at(window: Rect, pos: Pos2) -> Option<ResizeDirection> {
    if !window.contains(pos) || window.shrink(RESIZE_BORDER).contains(pos) {
        return None;
    }
    let north = pos.y < window.top() + RESIZE_CORNER;
    let south = pos.y > window.bottom() - RESIZE_CORNER;
    let west = pos.x < window.left() + RESIZE_CORNER;
    let east = pos.x > window.right() - RESIZE_CORNER;
    Some(match (north, south, west, east) {
        (true, _, true, _) => ResizeDirection::NorthWest,
        (true, _, _, true) => ResizeDirection::NorthEast,
        (_, true, true, _) => ResizeDirection::SouthWest,
        (_, true, _, true) => ResizeDirection::SouthEast,
        (true, ..) => ResizeDirection::North,
        (_, true, ..) => ResizeDirection::South,
        (_, _, true, _) => ResizeDirection::West,
        _ => ResizeDirection::East,
    })
}

/// Returns the matching cursor icon for a window resize direction.
pub const fn cursor_for_resize(direction: ResizeDirection) -> CursorIcon {
    match direction {
        ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
        ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
        ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::ResizeNwSe,
        ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
    }
}

/// Returns the caption button hit at `pos`, if any.
pub fn button_at(layout: &TitlebarLayout, pos: Pos2) -> Option<WindowButton> {
    layout
        .buttons
        .iter()
        .find(|slot| slot.rect.contains(pos))
        .map(|slot| slot.kind)
}

/// Formats the window title into a bounded thread-local buffer to avoid per-frame allocations.
fn with_window_title<R>(state: &AppState, f: impl FnOnce(&str) -> R) -> R {
    thread_local! {
        static TITLE_SCRATCH: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    }
    TITLE_SCRATCH.with(|buf| {
        let mut buf = buf.borrow_mut();
        buf.clear();
        super::write_window_title(state, &mut buf);
        let result = f(&buf);
        if buf.capacity() > 256 {
            buf.shrink_to(256);
        }
        result
    })
}

/// Computes a retention key for [`crate::pane::Pane::Titlebar`] covering all titlebar inputs.
fn titlebar_key(state: &AppState, window: Rect, bar_h: f32, look: WindowLook) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = crate::ui::widgets::FxHasher::default();
    (look.bare, look.focused, look.maximized, look.fullscreen).hash(&mut h);
    window.min.x.to_bits().hash(&mut h);
    window.min.y.to_bits().hash(&mut h);
    window.max.x.to_bits().hash(&mut h);
    window.max.y.to_bits().hash(&mut h);
    bar_h.to_bits().hash(&mut h);
    crate::theme::ui_px(12.5).to_bits().hash(&mut h);
    with_window_title(state, |title| title.hash(&mut h));
    let p = &state.palette;
    (p.macos9, p.nextstep, p.dark, p.high_contrast, p.eink).hash(&mut h);
    p.surface0.hash(&mut h);
    p.surface3.hash(&mut h);
    p.surface_sidebar.hash(&mut h);
    p.surface_sidebar_hover.hash(&mut h);
    p.surface_sidebar_selected.hash(&mut h);
    p.foreground.hash(&mut h);
    p.foreground_muted.hash(&mut h);
    p.foreground_extra_muted.hash(&mut h);
    p.accent_foreground.hash(&mut h);
    p.border.hash(&mut h);
    p.border_accent.hash(&mut h);
    p.border_focus.hash(&mut h);
    p.destructive.hash(&mut h);
    p.status_danger.hash(&mut h);
    p.dot_danger.hash(&mut h);
    p.dot_warning.hash(&mut h);
    p.dot_success.hash(&mut h);
    if let Some(g) = p.glass {
        std::mem::discriminant(&g.kind).hash(&mut h);
        g.aurora_base.hash(&mut h);
        g.aurora_teal.hash(&mut h);
        g.glow_accent.hash(&mut h);
        g.bevel_outer.hash(&mut h);
        g.rim_top.hash(&mut h);
        g.rim_bottom.hash(&mut h);
        g.sheen_top.hash(&mut h);
        g.sheen_mid.hash(&mut h);
        g.tint_top.hash(&mut h);
        g.tint_bottom.hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    h.finish()
}

/// Draws the custom titlebar and outer resize chrome, returning the remaining client `Ui`.
pub fn show(ui: &mut Ui, state: &AppState) -> Ui {
    let look = LOOK.get();
    let window = ui.max_rect();
    if !look.bare || look.fullscreen {
        return ui.new_child(egui::UiBuilder::new().id_salt("hexu_ui_client").max_rect(window));
    }

    let p = state.palette;
    let visual = TitlebarVisual::from_palette(&p);
    let bar_h = top_offset(state);
    let can_resize = look.can_resize();
    let layout = titlebar_layout(window, visual, bar_h, can_resize);

    let paint_bar = |ui: &mut Ui| {
        paint_window_frame(ui.painter(), window, layout.bar, &p, visual, look);
        show_drag_and_menu(ui, &p, layout.drag_rect, look);
        if can_resize {
            show_resize_edges(ui, window);
        }
        show_caption_buttons(ui, &p, &layout, visual, look);
        paint_title_and_mark(ui.painter(), state, &p, &layout, visual, look);
    };

    // Always route through `Pane::Titlebar` so `ui` auto-IDs stay identical when a popup opens
    // (`Panes::begin` automatically bypasses retention while any popup is open).
    let key = titlebar_key(state, window, bar_h, look);
    crate::pane::show_with_key(ui, crate::pane::Pane::Titlebar, key, window, |ui| {
        paint_bar(ui);
        0.0
    });

    ui.new_child(
        egui::UiBuilder::new()
            .id_salt("hexu_ui_client")
            .max_rect(layout.client),
    )
}

fn vertical_gradient_mesh(rect: Rect, top: Color32, bottom: Color32) -> Mesh {
    let mut mesh = Mesh::default();
    if rect.width() <= 0.5 || rect.height() <= 0.5 {
        return mesh;
    }
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    mesh
}

fn paint_window_frame(
    painter: &Painter,
    window: Rect,
    bar: Rect,
    p: &Palette,
    visual: TitlebarVisual,
    look: WindowLook,
) {
    let focus_alpha = if look.focused { 1.0 } else { 0.55 };
    match visual {
        TitlebarVisual::Platinum => {
            crate::macos9::frame(painter, window, p.surface_sidebar, false);
            let w = 1.0 / painter.ctx().pixels_per_point();
            painter.rect_filled(bar.with_min_y(bar.bottom() - w), 0, p.foreground);
        }
        TitlebarVisual::NextStep => {
            nextstep::window(painter, window, look.can_resize().then_some(RESIZE_BORDER));
            nextstep::title_bar(painter, bar, look.focused);
        }
        TitlebarVisual::Standard => {
            // Paint the titlebar and outer frame strips in `surface_sidebar` to blend seamlessly.
            painter.rect_filled(bar, 0.0, p.surface_sidebar);
            if look.can_resize() {
                let b = RESIZE_BORDER;
                let side_top = bar.bottom();
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(window.left(), side_top), Pos2::new(window.left() + b, window.bottom())),
                    0.0,
                    p.surface_sidebar,
                );
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(window.right() - b, side_top), window.max),
                    0.0,
                    p.surface_sidebar,
                );
                painter.rect_filled(
                    Rect::from_min_max(Pos2::new(window.left(), window.bottom() - b), window.max),
                    0.0,
                    p.surface_sidebar,
                );
            }
            // Subtle bottom divider under the titlebar.
            let y = bar.bottom() - 0.5;
            painter.line_segment([Pos2::new(bar.left(), y), Pos2::new(bar.right(), y)], Stroke::new(1.0, p.border));
            if look.can_resize() {
                let edge = if look.focused { p.border_accent } else { p.border };
                painter.rect_stroke(window, 0.0, Stroke::new(1.0, edge), StrokeKind::Inside);
            }
        }
        TitlebarVisual::VistaAero(g) => {
            // Sits directly over the live Vista Aero Aurora backdrop.
            let upper = Rect::from_min_max(bar.min, Pos2::new(bar.right(), bar.top() + bar.height() * 0.52));
            painter.add(Shape::mesh(vertical_gradient_mesh(
                upper,
                g.sheen_top.gamma_multiply(0.75 * focus_alpha),
                g.sheen_mid.gamma_multiply(0.55 * focus_alpha),
            )));
            let lower = Rect::from_min_max(Pos2::new(bar.left(), upper.bottom()), bar.max);
            painter.add(Shape::mesh(vertical_gradient_mesh(
                lower,
                g.tint_top.gamma_multiply(0.35 * focus_alpha),
                g.tint_bottom.gamma_multiply(0.55),
            )));
            // Crisp top Fresnel specular highlight and delicate bottom caustic hairline.
            let top_y = bar.top() + 0.5;
            painter.line_segment(
                [Pos2::new(bar.left(), top_y), Pos2::new(bar.right(), top_y)],
                Stroke::new(1.0, g.rim_top.gamma_multiply(0.78 * focus_alpha)),
            );
            let bot_y = bar.bottom() - 0.5;
            painter.line_segment(
                [Pos2::new(bar.left(), bot_y), Pos2::new(bar.right(), bot_y)],
                Stroke::new(1.0, g.rim_bottom.gamma_multiply(0.42 * focus_alpha)),
            );
            if look.can_resize() {
                painter.rect_stroke(window, 0.0, Stroke::new(1.0, g.bevel_outer), StrokeKind::Inside);
                painter.rect_stroke(
                    window.shrink(1.0),
                    0.0,
                    Stroke::new(1.0, g.rim_top.gamma_multiply(0.42 * focus_alpha)),
                    StrokeKind::Inside,
                );
            }
        }
        TitlebarVisual::LiquidGlass(g) => {
            // Sits directly over the live macOS Liquid Glass crystal-mist backdrop.
            painter.add(Shape::mesh(vertical_gradient_mesh(
                bar,
                g.sheen_top.gamma_multiply(0.52 * focus_alpha),
                g.tint_top.gamma_multiply(0.28 * focus_alpha),
            )));
            let top_y = bar.top() + 0.5;
            painter.line_segment(
                [Pos2::new(bar.left(), top_y), Pos2::new(bar.right(), top_y)],
                Stroke::new(1.0, g.rim_top.gamma_multiply(0.85 * focus_alpha)),
            );
            let bot_y = bar.bottom() - 0.5;
            painter.line_segment(
                [Pos2::new(bar.left(), bot_y), Pos2::new(bar.right(), bot_y)],
                Stroke::new(1.0, g.bevel_outer.gamma_multiply(0.40)),
            );
            if look.can_resize() {
                painter.rect_stroke(window, 0.0, Stroke::new(1.0, g.bevel_outer), StrokeKind::Inside);
                painter.rect_stroke(
                    window.shrink(1.0),
                    0.0,
                    Stroke::new(1.0, g.rim_top.gamma_multiply(0.60 * focus_alpha)),
                    StrokeKind::Inside,
                );
            }
        }
    }
}

fn show_drag_and_menu(ui: &Ui, p: &Palette, drag_rect: Rect, look: WindowLook) {
    let ctx = ui.ctx();
    let id = ui.scope_id().with("hexu_ui_titlebar_drag");
    // Not `Sense::click_and_drag`: it does nothing for the keyboard, so Tab goes past it.
    let grip = ui.interact(drag_rect, id, Sense::CLICK | Sense::DRAG);
    crate::render_cache::record_widget(&grip);

    handle_titlebar_grip(ctx, &grip, look);

    let toggle_max = ViewportCommand::Maximized(!look.maximized);
    let close_shortcut = if cfg!(target_os = "macos") { "Cmd+Q" } else { "Alt+F4" };
    context_menu(&grip, |ui| {
        for (label, shortcut, usable, command) in [
            ("Restore", "", look.maximized, toggle_max.clone()),
            ("Minimize", "", true, ViewportCommand::Minimized(true)),
            ("Maximize", "", !look.maximized, toggle_max.clone()),
            ("Close", close_shortcut, true, ViewportCommand::Close),
        ] {
            if label == "Close" {
                menu_separator(ui, p);
            }
            let row = MenuRow {
                label,
                shortcut,
                ..Default::default()
            };
            if ui.add_enabled_ui(usable, |ui| menu_row(ui, p, row)).inner.clicked() {
                ui.ctx().send_viewport_cmd(command);
            }
        }
    });
}

fn show_resize_edges(ui: &Ui, window: Rect) {
    if window.width() <= RESIZE_BORDER * 2.0 || window.height() <= RESIZE_BORDER * 2.0 {
        return;
    }
    let id = ui.scope_id().with("hexu_ui_window_resize");
    let inside = window.shrink(RESIZE_BORDER);
    for (i, side) in [
        window.with_max_y(inside.top()),
        window.with_min_y(inside.bottom()),
        window.with_max_x(inside.left()),
        window.with_min_x(inside.right()),
    ]
    .into_iter()
    .enumerate()
    {
        let resp = ui.interact(side, id.with(i), Sense::DRAG);
        crate::render_cache::record_widget(&resp);
        let Some(pos) = resp.interact_pointer_pos().or_else(|| resp.hover_pos()) else {
            continue;
        };
        let Some(direction) = resize_direction_at(window, pos) else {
            continue;
        };
        ui.ctx().set_cursor_icon(cursor_for_resize(direction));
        if resp.drag_started_by(egui::PointerButton::Primary) {
            begin_window_resize(ui.ctx(), direction);
        }
    }
}

fn show_caption_buttons(
    ui: &Ui,
    p: &Palette,
    layout: &TitlebarLayout,
    visual: TitlebarVisual,
    look: WindowLook,
) {
    let ctx = ui.ctx();
    let base_id = ui.scope_id().with("hexu_ui_titlebar_btn");

    match visual {
        TitlebarVisual::LiquidGlass(g) => {
            // Interact all 3 traffic lights first so hovering any one reveals symbols on all 3.
            let mut responses: [Option<Response>; 3] = [None, None, None];
            let mut group_hot = false;
            for (i, slot) in layout.buttons.iter().enumerate() {
                let name = slot.kind.label(look.maximized);
                let resp = ui.interact(slot.rect, base_id.with(i), Sense::click());
                crate::render_cache::record_widget(&resp);
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
                group_hot |= resp.hovered() || resp.has_focus();
                responses[i] = Some(resp);
            }
            for (slot, resp_opt) in layout.buttons.iter().zip(responses) {
                let resp = resp_opt.expect("three traffic-light responses");
                let name = slot.kind.label(look.maximized);
                paint_macos_traffic_light(ui.painter(), slot.rect, slot.kind, &resp, p, g, look, group_hot);
                if tooltip(resp, p, name, None).clicked() {
                    ctx.send_viewport_cmd(slot.kind.command(look.maximized));
                }
            }
        }
        TitlebarVisual::VistaAero(g) => {
            // Draw outer recessed Vista glass tray around the joined 3-button cluster.
            let tray = Rect::from_min_max(
                layout.buttons[0].rect.min,
                layout.buttons[2].rect.max,
            )
            .expand(1.0);
            let cr = CornerRadius::same(4);
            ui.painter().rect_stroke(tray, cr, Stroke::new(1.0, g.bevel_outer), StrokeKind::Inside);
            for (i, slot) in layout.buttons.iter().enumerate() {
                let name = slot.kind.label(look.maximized);
                let resp = ui.interact(slot.rect, base_id.with(i), Sense::click());
                crate::render_cache::record_widget(&resp);
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
                paint_vista_button(ui.painter(), slot.rect, slot.kind, &resp, p, g, look);
                if tooltip(resp, p, name, None).clicked() {
                    ctx.send_viewport_cmd(slot.kind.command(look.maximized));
                }
            }
            // Subtle vertical separators between Min | Max | Close.
            for idx in [1, 2] {
                let x = layout.buttons[idx].rect.left() + 0.5;
                let top = layout.buttons[idx].rect.top() + 1.0;
                let bot = layout.buttons[idx].rect.bottom() - 1.0;
                ui.painter().line_segment([Pos2::new(x, top), Pos2::new(x, bot)], Stroke::new(1.0, g.bevel_outer));
            }
        }
        TitlebarVisual::Standard | TitlebarVisual::Platinum | TitlebarVisual::NextStep => {
            for (i, slot) in layout.buttons.iter().enumerate() {
                let name = slot.kind.label(look.maximized);
                let resp = ui.interact(slot.rect, base_id.with(i), Sense::click());
                crate::render_cache::record_widget(&resp);
                resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
                if p.macos9 {
                    let held = resp.is_pointer_button_down_on() && resp.hovered();
                    crate::macos9::caption(ui.painter(), slot.rect, slot.kind, resp.hovered(),
                        held, resp.has_focus());
                } else if p.nextstep {
                    let held = resp.is_pointer_button_down_on() && resp.hovered();
                    nextstep::caption(ui.painter(), slot.rect, slot.kind, look.maximized, resp.hovered(), held, resp.has_focus());
                } else {
                    paint_standard_button(ui.painter(), slot.rect, slot.kind, &resp, p, look);
                }
                if tooltip(resp, p, name, None).clicked() {
                    ctx.send_viewport_cmd(slot.kind.command(look.maximized));
                }
            }
        }
    }
}

/// What Minimize and Maximize stand on while the pointer lights them up by `glow` or holds them.
fn plate(p: &Palette, glow: f32, held: bool) -> Color32 {
    let lit = if held { p.surface_sidebar_selected } else { p.surface_sidebar_hover };
    p.surface_sidebar.lerp_to_gamma(lit, glow)
}

fn paint_standard_button(
    painter: &Painter,
    rect: Rect,
    kind: WindowButton,
    resp: &Response,
    p: &Palette,
    look: WindowLook,
) {
    let hot = resp.hovered() || resp.has_focus();
    let held = resp.is_pointer_button_down_on() && resp.hovered();
    let glow = motion::hover(resp.id, hot);
    let cr = CornerRadius::same(6);

    let (fill, glyph_color) = if kind == WindowButton::Close {
        if held {
            let fill = p.destructive.lerp_to_gamma(p.surface0, 0.16);
            (fill, p.on_accent(fill))
        } else if glow > 0.01 {
            let fill = p.surface_sidebar.lerp_to_gamma(p.destructive, glow);
            let ink = if glow > 0.45 {
                p.on_accent(p.destructive)
            } else if look.focused {
                p.foreground_muted
            } else {
                p.foreground_extra_muted
            };
            (fill, ink)
        } else {
            let ink = if look.focused { p.foreground_muted } else { p.foreground_extra_muted };
            (Color32::TRANSPARENT, ink)
        }
    } else if held {
        (plate(p, 1.0, true), p.foreground)
    } else if glow > 0.01 {
        (plate(p, glow, false), p.foreground_muted.lerp_to_gamma(p.foreground, glow))
    } else {
        let ink = if look.focused { p.foreground_muted } else { p.foreground_extra_muted };
        (Color32::TRANSPARENT, ink)
    };

    if fill.a() > 0 {
        painter.rect_filled(rect, cr, fill);
    }
    if resp.has_focus() {
        painter.rect_stroke(rect, cr, Stroke::new(1.5, p.border_focus), StrokeKind::Inside);
    }
    paint_window_glyph(painter, rect.center(), kind, look.maximized, glyph_color, 1.25);
}

fn paint_vista_button(
    painter: &Painter,
    rect: Rect,
    kind: WindowButton,
    resp: &Response,
    p: &Palette,
    g: GlassMaterial,
    look: WindowLook,
) {
    let hot = resp.hovered() || resp.has_focus();
    let held = resp.is_pointer_button_down_on() && resp.hovered();
    let glow = motion::hover(resp.id, hot);
    let focus_dim = if look.focused { 1.0 } else { 0.65 };

    let (top, upper_mid, lower_mid, bottom, top_rim, bot_rim) = if kind == WindowButton::Close {
        let base = if held {
            p.destructive.lerp_to_gamma(g.aurora_base, 0.25)
        } else {
            p.destructive.lerp_to_gamma(p.accent_foreground, 0.16 * glow)
        };
        let alpha = ((145.0 + 100.0 * glow) * focus_dim).clamp(80.0, 245.0) as u8;
        let tinted = Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha);
        (
            tinted.blend(g.sheen_top.gamma_multiply(0.85 + 0.15 * glow)),
            tinted.blend(g.sheen_mid),
            tinted,
            tinted.lerp_to_gamma(p.status_danger, 0.28 * glow),
            g.rim_top.gamma_multiply((0.55 + 0.40 * glow) * focus_dim),
            p.status_danger.gamma_multiply(0.45 * glow),
        )
    } else if held {
        let base = g.aurora_teal;
        let tinted = Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), 210);
        (
            tinted.blend(g.sheen_mid),
            tinted,
            tinted.lerp_to_gamma(g.aurora_base, 0.20),
            tinted.lerp_to_gamma(g.glow_accent, 0.25),
            g.rim_top.gamma_multiply(0.65),
            g.glow_accent.gamma_multiply(0.45),
        )
    } else {
        let base = g.aurora_teal.lerp_to_gamma(g.glow_accent, 0.45 * glow);
        let alpha = ((64.0 + 130.0 * glow) * focus_dim).clamp(40.0, 210.0) as u8;
        let tinted = Color32::from_rgba_unmultiplied(base.r(), base.g(), base.b(), alpha);
        (
            tinted.blend(g.sheen_top.gamma_multiply(0.55 + 0.40 * glow)),
            tinted.blend(g.sheen_mid.gamma_multiply(0.75)),
            tinted,
            tinted.lerp_to_gamma(g.glow_accent, 0.35 * glow),
            g.rim_top.gamma_multiply((0.35 + 0.55 * glow) * focus_dim),
            g.glow_accent.gamma_multiply(0.55 * glow),
        )
    };

    let radius = match kind {
        WindowButton::Close | WindowButton::Minimize => 3.0,
        WindowButton::MaximizeRestore => 0.0,
    };
    painter.add(Shape::mesh(glass::build_glass_rect_mesh(
        rect, radius, top, upper_mid, lower_mid, bottom, top_rim, bot_rim,
    )));
    if resp.has_focus() {
        painter.rect_stroke(
            rect,
            CornerRadius::same(3),
            Stroke::new(1.5, p.border_focus),
            StrokeKind::Inside,
        );
    }

    let center = rect.center();
    let ink = if look.focused || hot { p.foreground } else { p.foreground_muted };
    // Classic Vista glyph shadow for crisp contrast over glossy cyan/ruby glass.
    paint_window_glyph(painter, center + Vec2::new(0.0, 1.0), kind, look.maximized, g.bevel_outer, 1.4);
    paint_window_glyph(painter, center, kind, look.maximized, ink, 1.3);
}

#[allow(clippy::too_many_arguments)]
fn paint_macos_traffic_light(
    painter: &Painter,
    rect: Rect,
    kind: WindowButton,
    resp: &Response,
    p: &Palette,
    g: GlassMaterial,
    look: WindowLook,
    group_hot: bool,
) {
    const ORB_RADIUS: f32 = 6.0;
    let center = rect.center();
    let held = resp.is_pointer_button_down_on() && resp.hovered();
    let glow = motion::hover(resp.id, resp.hovered() || resp.has_focus());

    let mut fill = if !look.focused && !group_hot {
        p.surface3
    } else {
        match kind {
            WindowButton::Close => p.dot_danger,
            WindowButton::Minimize => p.dot_warning,
            WindowButton::MaximizeRestore => p.dot_success,
        }
    };
    if held {
        fill = fill.lerp_to_gamma(p.foreground, 0.22);
    }

    glass::paint_glass_orb(painter, center, ORB_RADIUS, fill, g, glow);

    if resp.has_focus() {
        painter.circle_stroke(center, ORB_RADIUS + 2.0, Stroke::new(1.5, p.border_focus));
    }

    if group_hot {
        let symbol_ink = if p.dark { p.surface0 } else { p.foreground }.gamma_multiply(0.82);
        let stroke = Stroke::new(1.2, symbol_ink);
        match kind {
            WindowButton::Close => {
                let d = 2.6;
                painter.line_segment(
                    [center + Vec2::new(-d, -d), center + Vec2::new(d, d)],
                    stroke,
                );
                painter.line_segment(
                    [center + Vec2::new(d, -d), center + Vec2::new(-d, d)],
                    stroke,
                );
            }
            WindowButton::Minimize => {
                let d = 3.0;
                painter.line_segment(
                    [center + Vec2::new(-d, 0.0), center + Vec2::new(d, 0.0)],
                    stroke,
                );
            }
            WindowButton::MaximizeRestore => {
                let d = 2.6;
                if look.maximized {
                    // Two symmetric inward-pointing chevrons representing restore.
                    let inner = 0.5;
                    painter.line_segment(
                        [center + Vec2::new(-d, -inner), center + Vec2::new(-inner, -inner)],
                        stroke,
                    );
                    painter.line_segment(
                        [center + Vec2::new(-inner, -d), center + Vec2::new(-inner, -inner)],
                        stroke,
                    );
                    painter.line_segment(
                        [center + Vec2::new(d, inner), center + Vec2::new(inner, inner)],
                        stroke,
                    );
                    painter.line_segment(
                        [center + Vec2::new(inner, d), center + Vec2::new(inner, inner)],
                        stroke,
                    );
                } else {
                    // Crisp plus / zoom symbol matching macOS green traffic light.
                    painter.line_segment(
                        [center + Vec2::new(-d, 0.0), center + Vec2::new(d, 0.0)],
                        stroke,
                    );
                    painter.line_segment(
                        [center + Vec2::new(0.0, -d), center + Vec2::new(0.0, d)],
                        stroke,
                    );
                }
            }
        }
    }
}

pub(super) fn paint_window_glyph(
    painter: &Painter,
    center: Pos2,
    kind: WindowButton,
    maximized: bool,
    color: Color32,
    width: f32,
) {
    let cx = center.x.round();
    let cy = center.y.round();
    let stroke = Stroke::new(width, color);
    match kind {
        WindowButton::Minimize => {
            painter.line_segment([Pos2::new(cx - 4.5, cy + 0.5), Pos2::new(cx + 4.5, cy + 0.5)], stroke);
        }
        WindowButton::MaximizeRestore if !maximized => {
            let rect = Rect::from_center_size(Pos2::new(cx, cy), Vec2::splat(9.0));
            painter.rect_stroke(rect, 0.0, stroke, StrokeKind::Middle);
        }
        WindowButton::MaximizeRestore => {
            // Overlapping front and back squares for Restore.
            let front = Rect::from_center_size(Pos2::new(cx - 1.0, cy + 1.0), Vec2::splat(7.0));
            painter.rect_stroke(front, 0.0, stroke, StrokeKind::Middle);
            let back_top = front.top() - 2.0;
            let back_right = front.right() + 2.0;
            painter.line_segment(
                [Pos2::new(front.left() + 2.0, back_top), Pos2::new(back_right, back_top)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(back_right, back_top), Pos2::new(back_right, front.bottom() - 2.0)],
                stroke,
            );
        }
        WindowButton::Close => {
            let d = 4.5;
            painter.line_segment(
                [Pos2::new(cx - d, cy - d), Pos2::new(cx + d, cy + d)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(cx + d, cy - d), Pos2::new(cx - d, cy + d)],
                stroke,
            );
        }
    }
}

fn paint_title_and_mark(
    painter: &Painter,
    state: &AppState,
    p: &Palette,
    layout: &TitlebarLayout,
    visual: TitlebarVisual,
    look: WindowLook,
) {
    if let Some(mark_center) = layout.mark_center {
        super::home::paint_logo(painter, mark_center, 15.0, 0.0, mark_center, p.dark);
    }

    let cy = layout.bar.center().y;
    let max_width = layout.title_rect.width();
    if max_width < 8.0 {
        return;
    }

    let (weight, text_color) = match visual {
        TitlebarVisual::Platinum => (Weight::Bold, if look.focused { p.foreground } else { p.foreground_muted }),
        TitlebarVisual::NextStep => (Weight::Bold, if look.focused { nextstep::PAPER } else { nextstep::INK }),
        TitlebarVisual::LiquidGlass(_) => (
            Weight::SemiBold,
            if look.focused { p.foreground } else { p.foreground_muted },
        ),
        TitlebarVisual::VistaAero(_) => (
            Weight::Medium,
            if look.focused { p.foreground } else { p.foreground_muted },
        ),
        TitlebarVisual::Standard => (
            Weight::Medium,
            if look.focused { p.foreground } else { p.foreground_muted },
        ),
    };
    let font = ui_font(weight, 12.5);

    with_window_title(state, |title| {
        if visual.is_macos_style() {
            // Center the title inside the available clip when it fits; otherwise truncate from left.
            let galley = cached_no_wrap_galley(painter, title, font.clone(), text_color);
            if p.macos9 {
                let span = layout.bar.with_min_x(layout.drag_rect.left()).with_max_x(layout.drag_rect.right());
                let gap = galley.size().x.min(max_width) * 0.5 + 7.0;
                crate::macos9::ridges(painter, span, layout.bar.center().x, gap);
            }
            if galley.size().x <= max_width {
                let x = (layout.bar.center().x - galley.size().x * 0.5)
                    .clamp(layout.title_rect.left(), layout.title_rect.right() - galley.size().x);
                let y = cy - galley.size().y * 0.5;
                painter.galley(Pos2::new(x, y).round(), galley, text_color);
            } else {
                paint_truncated_text(
                    painter,
                    layout.title_rect.left(),
                    cy,
                    max_width,
                    title,
                    font,
                    text_color,
                );
            }
        } else {
            if let TitlebarVisual::VistaAero(g) = visual {
                paint_truncated_text(
                    painter,
                    layout.title_rect.left(),
                    cy + 1.0,
                    max_width,
                    title,
                    font.clone(),
                    g.bevel_outer,
                );
            }
            paint_truncated_text(
                painter,
                layout.title_rect.left(),
                cy,
                max_width,
                title,
                font,
                text_color,
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeKind;

    #[test]
    fn native_decorations_follow_theme_and_titlebar_style() {
        assert!(!uses_native_decorations(ThemeKind::PaseoDark, TitlebarStyle::Custom));
        assert!(!uses_native_decorations(ThemeKind::VistaAero, TitlebarStyle::Custom));
        assert!(!uses_native_decorations(ThemeKind::LiquidGlass, TitlebarStyle::Custom));
        assert!(!uses_native_decorations(ThemeKind::Light, TitlebarStyle::Custom));

        assert!(uses_native_decorations(ThemeKind::PaseoDark, TitlebarStyle::System));
        assert!(uses_native_decorations(ThemeKind::VistaAero, TitlebarStyle::System));
        assert!(uses_native_decorations(ThemeKind::LiquidGlass, TitlebarStyle::System));
        assert!(uses_native_decorations(ThemeKind::Light, TitlebarStyle::System));

        // Windows 2000 and Windows XP Luna always draw their own classic titlebars.
        assert!(!uses_native_decorations(ThemeKind::Windows2000, TitlebarStyle::System));
        assert!(!uses_native_decorations(ThemeKind::Windows2000, TitlebarStyle::Custom));
        assert!(!uses_native_decorations(ThemeKind::WinXp, TitlebarStyle::System));
        assert!(!uses_native_decorations(ThemeKind::MacOs9, TitlebarStyle::System));
        assert!(!uses_native_decorations(ThemeKind::NextStep, TitlebarStyle::System));
        assert!(!uses_native_decorations(ThemeKind::WinXp, TitlebarStyle::Custom));
    }

    #[test]
    fn a_window_button_under_the_pointer_stands_out_in_every_theme() {
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            let [hovered, held] = [false, true].map(|held| crate::theme::contrast(p.surface_sidebar, plate(&p, 1.0, held)));
            assert!(hovered >= 1.07, "{kind:?}: {hovered}");
            assert!(held > hovered || p.classic_controls(), "{kind:?}: {held} and {hovered}");
        }
    }

    #[test]
    fn window_theme_mapping_tracks_dark_light_and_auto() {
        // Explicit dark themes map to SystemTheme::Dark.
        for kind in [
            ThemeKind::PaseoDark,
            ThemeKind::Zinc,
            ThemeKind::Midnight,
            ThemeKind::VistaAero,
            ThemeKind::PureBlack,
        ] {
            let p = Palette::for_theme(kind);
            assert_eq!(
                system_theme_for_palette(kind, false, p.dark),
                SystemTheme::Dark,
                "{kind:?}"
            );
        }

        // Explicit light themes map to SystemTheme::Light.
        for kind in [
            ThemeKind::Light,
            ThemeKind::AntigravityLight,
            ThemeKind::LiquidGlass,
            ThemeKind::Windows2000,
            ThemeKind::WinXp,
            ThemeKind::MacOs9,
            ThemeKind::NextStep,
        ] {
            let p = Palette::for_theme(kind);
            assert_eq!(
                system_theme_for_palette(kind, false, p.dark),
                SystemTheme::Light,
                "{kind:?}"
            );
        }

        // ThemeKind::Auto follows the OS appearance unless a plugin theme overrides it.
        assert_eq!(
            system_theme_for_palette(ThemeKind::Auto, false, true),
            SystemTheme::SystemDefault
        );
        assert_eq!(
            system_theme_for_palette(ThemeKind::Auto, false, false),
            SystemTheme::SystemDefault
        );
        assert_eq!(
            system_theme_for_palette(ThemeKind::Auto, true, true),
            SystemTheme::Dark
        );
        assert_eq!(
            system_theme_for_palette(ThemeKind::Auto, true, false),
            SystemTheme::Light
        );
    }

    #[test]
    fn resize_direction_hits_all_edges_corners_and_excludes_interior() {
        let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        for (pos, expected) in [
            ((500.0, 1.0), Some(ResizeDirection::North)),
            ((500.0, 699.0), Some(ResizeDirection::South)),
            ((1.0, 350.0), Some(ResizeDirection::West)),
            ((999.0, 350.0), Some(ResizeDirection::East)),
            ((6.0, 1.0), Some(ResizeDirection::NorthWest)),
            ((1.0, 10.0), Some(ResizeDirection::NorthWest)),
            ((994.0, 1.0), Some(ResizeDirection::NorthEast)),
            ((999.0, 12.0), Some(ResizeDirection::NorthEast)),
            ((10.0, 699.0), Some(ResizeDirection::SouthWest)),
            ((1.0, 690.0), Some(ResizeDirection::SouthWest)),
            ((990.0, 699.0), Some(ResizeDirection::SouthEast)),
            ((999.0, 690.0), Some(ResizeDirection::SouthEast)),
            ((500.0, 350.0), None),
            ((RESIZE_BORDER + 1.0, 350.0), None),
            ((-1.0, 350.0), None),
            ((1001.0, 350.0), None),
        ] {
            assert_eq!(
                resize_direction_at(window, Pos2::new(pos.0, pos.1)),
                expected,
                "{pos:?}"
            );
        }
    }

    #[test]
    fn layout_keeps_buttons_disjoint_from_drag_and_resize_strips() {
        let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0));
        for visual in [
            TitlebarVisual::Standard,
            TitlebarVisual::Platinum,
            TitlebarVisual::NextStep,
            TitlebarVisual::VistaAero(GlassMaterial::vista_aero()),
            TitlebarVisual::LiquidGlass(GlassMaterial::liquid_glass()),
        ] {
            let windowed = titlebar_layout(window, visual, BAR_HEIGHT, true);
            assert_eq!(windowed.bar.height(), BAR_HEIGHT);
            assert_eq!(windowed.client.top(), windowed.bar.bottom());
            assert_eq!(windowed.client.left(), RESIZE_BORDER);
            assert_eq!(windowed.client.right(), window.right() - RESIZE_BORDER);
            assert_eq!(windowed.client.bottom(), window.bottom() - RESIZE_BORDER);
            assert!(windowed.drag_rect.top() >= RESIZE_BORDER);

            for slot in &windowed.buttons {
                assert!(windowed.bar.contains_rect(slot.rect), "{visual:?} {:?}", slot.kind);
                assert!(
                    !windowed.drag_rect.intersects(slot.rect.shrink(0.5)),
                    "{visual:?} drag overlaps {:?}",
                    slot.kind
                );
                assert_eq!(button_at(&windowed, slot.rect.center()), Some(slot.kind));
                assert_eq!(
                    resize_direction_at(window, slot.rect.center()),
                    None,
                    "{visual:?} button center should not fall in resize strip"
                );
            }
            assert_eq!(button_at(&windowed, windowed.drag_rect.center()), None);

            // Maximized layout has zero side/bottom insets.
            let maximized = titlebar_layout(window, visual, BAR_HEIGHT, false);
            assert_eq!(maximized.client.left(), window.left());
            assert_eq!(maximized.client.right(), window.right());
            assert_eq!(maximized.client.bottom(), window.bottom());
        }

        let platinum = titlebar_layout(window, TitlebarVisual::Platinum, 24.0, true);
        let [close, zoom, shade] = platinum.buttons;
        assert_eq!(close.kind, WindowButton::Close);
        assert_eq!(zoom.kind, WindowButton::MaximizeRestore);
        assert_eq!(shade.kind, WindowButton::Minimize);
        assert!(close.rect.right() < platinum.title_rect.left());
        assert!(platinum.title_rect.right() < zoom.rect.left());
        assert!(zoom.rect.right() < shade.rect.left());
        assert_eq!(platinum.title_rect.center(), platinum.bar.center());

        // Liquid Glass places traffic lights on the left (Close leftmost) and centers the title.
        let mac = titlebar_layout(window, TitlebarVisual::LiquidGlass(GlassMaterial::liquid_glass()), BAR_HEIGHT, true);
        assert!(mac.mark_center.is_none());
        assert_eq!(mac.buttons[0].kind, WindowButton::Close);
        assert!(mac.buttons[0].rect.center().x < mac.buttons[1].rect.center().x);
        assert!(mac.buttons[1].rect.center().x < mac.buttons[2].rect.center().x);
        assert!(mac.buttons[2].rect.right() < mac.title_rect.left());

        // Vista Aero places the wider Close button on the far right.
        let vista = titlebar_layout(window, TitlebarVisual::VistaAero(GlassMaterial::vista_aero()), BAR_HEIGHT, true);
        assert!(vista.mark_center.is_some());
        assert_eq!(vista.buttons[2].kind, WindowButton::Close);
        assert!(vista.buttons[2].rect.width() > vista.buttons[0].rect.width());
        assert!(vista.buttons[0].rect.left() > vista.title_rect.right());
    }

    #[test]
    fn sync_toggles_decorations_and_window_theme_without_flickering_on_preview() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.config.titlebar_style = TitlebarStyle::System;
        state.set_theme(&ctx, ThemeKind::PaseoDark);

        let commands_from = |out: &egui::FullOutput| {
            out.viewport_output[&egui::ViewportId::ROOT].commands.clone()
        };

        // Frame 1: System titlebar on PaseoDark -> emits SetTheme(Dark), no Decorations(false).
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            sync(ui.ctx(), &state);
        });
        out.textures_delta.clear();
        let cmds = commands_from(&out);
        assert!(cmds.contains(&ViewportCommand::SetTheme(SystemTheme::Dark)));
        assert!(!cmds.contains(&ViewportCommand::Decorations(false)));

        // Frame 2: Switch live to Custom titlebar -> emits Decorations(false) once.
        state.config.titlebar_style = TitlebarStyle::Custom;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(sync(ui.ctx(), &state));
        });
        out.textures_delta.clear();
        assert!(commands_from(&out).contains(&ViewportCommand::Decorations(false)));
        assert!(is_active(&state));

        // Frame 3: Hover preview of Light theme must not emit SetTheme or Decorations changes.
        state.preview_theme(&ctx, ThemeKind::Light);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(!sync(ui.ctx(), &state));
        });
        out.textures_delta.clear();
        assert!(commands_from(&out).is_empty(), "preview must not flicker window chrome");

        // Frame 4: Commit Light theme and switch back to System -> emits Decorations(true) and SetTheme(Light).
        state.set_theme(&ctx, ThemeKind::Light);
        state.config.titlebar_style = TitlebarStyle::System;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(sync(ui.ctx(), &state));
        });
        out.textures_delta.clear();
        let cmds = commands_from(&out);
        assert!(cmds.contains(&ViewportCommand::Decorations(true)));
        assert!(cmds.contains(&ViewportCommand::SetTheme(SystemTheme::Light)));
        assert!(!is_active(&state));

        // Frame 5: Windows XP Luna enables bare chrome even in System titlebar mode, while
        // deferring rendering to `winxp_window` (`titlebar::is_active == false`).
        state.set_theme(&ctx, ThemeKind::WinXp);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(sync(ui.ctx(), &state));
        });
        out.textures_delta.clear();
        assert!(commands_from(&out).contains(&ViewportCommand::Decorations(false)));
        assert!(look().bare);
        assert!(!is_active(&state));

        // Frame 6: Switching from WinXp to Windows 2000 keeps bare chrome without flickering.
        state.set_theme(&ctx, ThemeKind::Windows2000);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(!sync(ui.ctx(), &state));
        });
        out.textures_delta.clear();
        assert!(!commands_from(&out).contains(&ViewportCommand::Decorations(true)));
        assert!(!commands_from(&out).contains(&ViewportCommand::Decorations(false)));
        assert!(look().bare);
        assert!(!is_active(&state));
    }

    #[test]
    fn narrow_window_hides_logo_before_overlapping_caption_buttons() {
        for visual in [
            TitlebarVisual::Standard,
            TitlebarVisual::VistaAero(GlassMaterial::vista_aero()),
        ] {
            let narrow = titlebar_layout(
                Rect::from_min_size(Pos2::ZERO, Vec2::new(130.0, 400.0)),
                visual,
                BAR_HEIGHT,
                true,
            );
            assert!(narrow.mark_center.is_none(), "{visual:?}: logo should hide when too narrow");
            assert!(narrow.title_rect.width() >= 0.0);

            let narrow_maximized = titlebar_layout(
                Rect::from_min_size(Pos2::ZERO, Vec2::new(130.0, 400.0)),
                visual,
                BAR_HEIGHT,
                false,
            );
            assert!(narrow_maximized.mark_center.is_none());
            if narrow_maximized.title_rect.width() > 0.0 {
                assert!(
                    narrow_maximized.title_rect.left() >= narrow_maximized.bar.left() + 8.0,
                    "{visual:?}: narrow maximized title should keep left padding: {:?}",
                    narrow_maximized.title_rect
                );
            }

            let medium = titlebar_layout(
                Rect::from_min_size(Pos2::ZERO, Vec2::new(240.0, 400.0)),
                visual,
                BAR_HEIGHT,
                true,
            );
            let mark = medium.mark_center.expect("logo fits at 240px");
            assert!(
                mark.x + 8.0 < medium.buttons[0].rect.left(),
                "{visual:?}: logo must stay clear of Minimize button"
            );
        }
    }

    #[test]
    fn titlebar_key_tracks_font_size_and_palette_changes() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0));
        let look = WindowLook { bare: true, focused: true, ..Default::default() };

        crate::theme::set_ui_font_size(crate::config::DEFAULT_UI_FONT_SIZE);
        let k1 = titlebar_key(&state, window, BAR_HEIGHT, look);
        assert_eq!(k1, titlebar_key(&state, window, BAR_HEIGHT, look), "stable cache key");

        // Shrinking UI font below default leaves `ui_row(BAR_HEIGHT)` unchanged, but changes title text size.
        crate::theme::set_ui_font_size(crate::config::DEFAULT_UI_FONT_SIZE - 2.0);
        let k_small_font = titlebar_key(&state, window, BAR_HEIGHT, look);
        assert_ne!(k1, k_small_font, "titlebar key must invalidate on smaller UI font size");
        crate::theme::set_ui_font_size(crate::config::DEFAULT_UI_FONT_SIZE);

        state.palette.border_focus = Color32::from_rgb(0xFF, 0x00, 0xAA);
        assert_ne!(k1, titlebar_key(&state, window, BAR_HEIGHT, look));
    }
}
