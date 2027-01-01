use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{Palette, ui_font};
use crate::ui::widgets::{paint_icon, paint_truncated_text};
use egui::{
    Align, Button, Context, CornerRadius, Frame, Id, Layout, Modal, Sense, Stroke, Ui, Vec2,
};
use fastframe_fonts::Weight;
use hexu_navigation_api::{Availability, DestinationGroup, DestinationId, View};

use super::navigation;

const GROUPS: [(DestinationGroup, &str); 5] = [
    (DestinationGroup::Workspace, "Workspace"),
    (DestinationGroup::Explorer, "Explorer"),
    (DestinationGroup::Management, "Management"),
    (DestinationGroup::Tools, "Tools"),
    (DestinationGroup::Help, "Help"),
];
const ROW: f32 = 56.0;

#[derive(Clone, Copy)]
enum ToolView {
    Directory(DestinationGroup),
    Tabs,
    Overview,
}

enum Selection {
    Route(DestinationId),
    Plugin { plugin: String, screen: String },
    Tab(String),
}

fn id() -> Id {
    Id::unique("phone_tools_sheet")
}

#[cfg(all(target_os = "android", hexu_ui_ghostty))]
pub(super) fn is_open(ctx: &Context) -> bool {
    ctx.data(|data| data.get_temp::<ToolView>(id()).is_some())
}

pub(super) fn open(ctx: &Context) {
    ctx.data_mut(|data| data.insert_temp(id(), ToolView::Directory(DestinationGroup::Workspace)));
    ctx.request_repaint();
}

pub(super) fn open_tabs(ctx: &Context) {
    ctx.data_mut(|data| data.insert_temp(id(), ToolView::Tabs));
}

pub(super) fn open_overview(ctx: &Context) {
    ctx.data_mut(|data| data.insert_temp(id(), ToolView::Overview));
}

pub(super) fn show(ctx: &Context, state: &mut AppState, palette: &Palette) {
    let Some(sheet) = ctx.data(|data| data.get_temp::<ToolView>(id())) else {
        return;
    };
    let screen = ctx.content_rect();
    let sheet_width = (screen.width() - 16.0).clamp(22.0, 522.0);
    let sheet_height = (screen.height() * 0.78).max(44.0);
    let left = screen.center().x - sheet_width * 0.5;
    let bottom = screen.bottom() - 8.0;
    let top = bottom - sheet_height;
    let frame = Frame::new()
        .fill(palette.surface0)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(CornerRadius::same(18))
        .inner_margin(egui::Margin::same(10));
    let area = Modal::default_area(id())
        .fixed_pos(egui::pos2(left, top))
        .default_size(Vec2::new(sheet_width, sheet_height));
    let mut next = None;
    let resp = Modal::new(id()).area(area).frame(frame).show(ctx, |ui| {
        ui.set_width(sheet_width - 22.0);
        ui.spacing_mut().item_spacing.y = 6.0;
        let title = match sheet {
            ToolView::Directory(_) => "Tools",
            ToolView::Tabs => "Switch tabs",
            ToolView::Overview => "Overview",
        };
        let mut close = false;
        ui.horizontal(|ui| {
            ui.heading(title);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let button = ui.add_sized([58.0, 44.0], Button::new("Close"));
                button.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::Button, true, "Close tools")
                });
                close = button.clicked();
            });
        });
        let mut group = None;
        if let ToolView::Directory(current) = sheet {
            ui.horizontal_wrapped(|ui| {
                for (value, label) in GROUPS {
                    let chip = Button::new(label).selected(current == value);
                    if ui.add_sized([56.0, 44.0], chip).clicked() {
                        next = Some(ToolView::Directory(value));
                    }
                }
            });
            group = Some(current);
        }
        ui.separator();
        // Measure against the safe-area bottom, independently of the popup's previous size.
        let height = (bottom - 12.0 - ui.next_widget_position().y).max(44.0);
        let mut selection = None;
        egui::ScrollArea::vertical()
            .id_salt(group.map_or(title, |kind| {
                GROUPS
                    .iter()
                    .find(|(value, _)| *value == kind)
                    .map_or(title, |(_, label)| *label)
            }))
            .max_height(height)
            .auto_shrink([false, false])
            .show(ui, |ui| match sheet {
                ToolView::Directory(group) => selection = directory(ui, state, palette, group),
                ToolView::Tabs => selection = tabs(ui, state, palette),
                ToolView::Overview => {
                    close |= super::super::overview::show_phone_overview(ui, state)
                }
            });
        (close, selection)
    });
    if resp.should_close() || resp.inner.0 || resp.inner.1.is_some() {
        ctx.data_mut(|data| data.remove::<ToolView>(id()));
        ctx.request_repaint();
    } else if let Some(next) = next {
        ctx.data_mut(|data| data.insert_temp(id(), next));
        ctx.request_repaint();
    }
    match resp.inner.1 {
        Some(Selection::Route(route)) => navigation::activate(ctx, state, route),
        Some(Selection::Plugin { plugin, screen }) => {
            navigation::open_screen(state, plugin, screen);
            ctx.request_discard("open phone plugin");
        }
        Some(Selection::Tab(agent)) => {
            navigation::open_tab(state, agent);
            ctx.request_discard("open phone tab");
        }
        None => {}
    }
}

fn directory(
    ui: &mut Ui,
    state: &AppState,
    palette: &Palette,
    group: DestinationGroup,
) -> Option<Selection> {
    let catalog = match crate::connection::navigation_catalog() {
        Ok(catalog) => catalog,
        Err(error) => {
            ui.label(error);
            return None;
        }
    };
    let scope = navigation::scopes(state);
    for destination in catalog
        .destinations()
        .iter()
        .filter(|route| route.group == group)
    {
        let available = navigation::availability(catalog, state, destination.id, scope);
        if destination.id == DestinationId::View(View::AotPlugin)
            && available == Availability::Available
        {
            for (plugin, screen, icon) in navigation::screens(state) {
                let title = if screen.title.is_empty() {
                    state.plugin_name(plugin)
                } else {
                    &screen.title
                };
                if ui
                    .push_id((plugin, &screen.id), |ui| {
                        row(ui, palette, icon, title, state.plugin_name(plugin), true)
                    })
                    .inner
                {
                    return Some(Selection::Plugin {
                        plugin: plugin.to_owned(),
                        screen: screen.id.clone(),
                    });
                }
            }
        } else {
            let why = navigation::unavailable(destination.id, available);
            if ui
                .push_id(destination.key, |ui| {
                    row(
                        ui,
                        palette,
                        navigation::icon(destination.id),
                        destination.label,
                        why.unwrap_or(destination.description),
                        why.is_none(),
                    )
                })
                .inner
            {
                return Some(Selection::Route(destination.id));
            }
        }
    }
    None
}

fn tabs(ui: &mut Ui, state: &AppState, palette: &Palette) -> Option<Selection> {
    let ids = state.workspace_tab_ids();
    let catalog = crate::connection::navigation_catalog().ok()?;
    let scope = navigation::scopes(state);
    let mut any = false;
    for id in ids {
        let Some(agent) = state.agents.get(id) else {
            continue;
        };
        any = true;
        let active = state.selected_agent_id.as_ref() == Some(id);
        if ui
            .push_id(id, |ui| {
                row(
                    ui,
                    palette,
                    Icon::MessageSquare,
                    agent.snapshot.display_title(),
                    if active {
                        "Current conversation"
                    } else {
                        &agent.project_label
                    },
                    true,
                )
            })
            .inner
        {
            return Some(Selection::Tab(id.clone()));
        }
    }
    for view in navigation::special_tabs(state) {
        let route = DestinationId::View(view);
        let Some(destination) = catalog
            .destinations()
            .iter()
            .find(|destination| destination.id == route)
        else {
            continue;
        };
        any = true;
        let why = navigation::unavailable(
            route,
            navigation::availability(catalog, state, route, scope),
        );
        if ui
            .push_id(destination.key, |ui| {
                row(
                    ui,
                    palette,
                    navigation::icon(route),
                    destination.label,
                    why.unwrap_or(destination.description),
                    why.is_none(),
                )
            })
            .inner
        {
            return Some(Selection::Route(route));
        }
    }
    if !any {
        ui.label("No tabs open in this workspace");
    }
    None
}

fn row(
    ui: &mut Ui,
    palette: &Palette,
    icon: Icon,
    label: &str,
    detail: &str,
    enabled: bool,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), ROW),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| {
        let label = if enabled {
            label.to_owned()
        } else {
            format!("{label}. {detail}")
        };
        egui::WidgetInfo::labeled(egui::Role::Button, enabled, label)
    });
    if ui.is_rect_visible(rect) {
        let p = palette;
        let fill = if response.hovered() && enabled {
            p.surface_hover
        } else {
            p.surface1
        };
        let tint = if enabled {
            p.accent_text()
        } else {
            p.foreground_muted
        };
        let text = if enabled {
            p.foreground
        } else {
            p.foreground_muted
        };
        ui.painter().rect_filled(rect, CornerRadius::same(9), fill);
        paint_icon(
            ui,
            icon,
            egui::pos2(rect.left() + 22.0, rect.center().y),
            18.0,
            tint,
        );
        let left = rect.left() + 43.0;
        let room = (rect.right() - left - 24.0).max(0.0);
        paint_truncated_text(
            ui.painter(),
            left,
            rect.center().y - 9.0,
            room,
            label,
            ui_font(Weight::SemiBold, 15.0),
            text,
        );
        paint_truncated_text(
            ui.painter(),
            left,
            rect.center().y + 10.0,
            room,
            detail,
            ui_font(Weight::Regular, 12.0),
            p.foreground_muted,
        );
        if enabled {
            paint_icon(
                ui,
                Icon::ChevronRight,
                egui::pos2(rect.right() - 14.0, rect.center().y),
                14.0,
                p.foreground_muted,
            );
        }
        if response.has_focus() {
            super::super::widgets::paint_focus_ring(ui, p, rect, &response);
        }
    }
    enabled && response.clicked()
}
