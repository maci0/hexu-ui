//! Hexu Reusable UI Element & Scientific Visualization Library (`hexu.ui.elements@1`).
//!
//! Architecture:
//! - [`model`] and [`math`] are strictly decoupled from `egui` so they can move cleanly into
//!   `hexu-core` (`crates/hexu-ui-elements-api` and `plugins/ui-elements-math`).
//! - Theme-native `egui::Painter` components ([`line_plot`], [`scatter_plot`], [`bar_chart`],
//!   [`histogram`], [`heatmap`], [`metric_card`], [`data_table`], [`structural`],
//!   [`segmented_progress`], [`status_grid`], [`stream_feed`], [`checklist_tree`], [`action_bar`],
//!   [`control_form`], [`command_preview`]) are reused across Plugin AOT (`src/plugin_aot.rs`),
//!   Visual Ask (`src/ui/visual_ask/`), and native screens.

pub mod action_bar;
pub mod axes;
pub mod bar_chart;
pub mod checklist_tree;
pub mod command_preview;
pub mod control_form;
pub mod data_table;
pub mod heatmap;
pub mod histogram;
pub mod line_plot;
pub mod math;
pub mod metric_card;
pub mod model;
pub mod palette;
pub mod scatter_plot;
pub mod segmented_progress;
pub mod status_grid;
pub mod stream_feed;
pub mod structural;
pub mod vault;

#[cfg(test)]
mod tests;

use crate::theme::{Palette, ui_font};
use fastframe_fonts::Weight;
use egui::Ui;
use model::{ElementEvent, ElementSpec, TabMeta, limits};

fn heading(ui: &mut Ui, p: &Palette, title: &str, subtitle: &str, gap: f32) {
    if title.is_empty() && subtitle.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::Vec2::new(8.0, 4.0);
        heading_labels(ui, p, title, subtitle);
    });
    ui.add_space(gap);
}

/// Interactive headers also place controls in the same row.
fn heading_labels(ui: &mut Ui, p: &Palette, title: &str, subtitle: &str) {
    if !title.is_empty() {
        ui.label(egui::RichText::new(title).font(ui_font(Weight::SemiBold, 13.0)).color(p.foreground));
    }
    if !subtitle.is_empty() {
        ui.label(egui::RichText::new(subtitle).font(ui_font(Weight::Regular, 11.5)).color(p.foreground_muted));
    }
}

/// Allocates a monotonically increasing client mutation identifier scoped to an element.
pub(crate) fn next_mutation_id(ui: &Ui, scope: &str) -> String {
    let counter_id = ui.make_persistent_id(("el_client_mutation_seq", scope));
    let seq = ui.ctx().data_mut(|d| {
        let next = d.get_temp::<u64>(counter_id).unwrap_or(0).saturating_add(1);
        d.insert_temp(counter_id, next);
        next
    });
    if scope.is_empty() {
        format!("mut-{seq}")
    } else {
        format!("mut-{scope}-{seq}")
    }
}

/// Renders any unified [`ElementSpec`] with a strict maximum recursion depth cap.
pub fn render_element(ui: &mut Ui, p: &Palette, spec: &ElementSpec) -> ElementEvent {
    render_element_depth(ui, p, spec, 0)
}

fn render_element_depth(
    ui: &mut Ui,
    p: &Palette,
    spec: &ElementSpec,
    depth: usize,
) -> ElementEvent {
    if depth >= limits::MAX_TREE_DEPTH {
        structural::show_callout(
            ui,
            p,
            &model::CalloutSpec {
                tone: model::SemanticTone::Warning,
                title: "Element depth limit reached".to_owned(),
                body: format!("Nested element tree exceeded max depth ({}).", limits::MAX_TREE_DEPTH),
            },
        );
        return ElementEvent::None;
    }

    match spec {
        ElementSpec::LinePlot(s) => line_plot::show(ui, p, s),
        ElementSpec::ScatterPlot(s) => scatter_plot::show(ui, p, s),
        ElementSpec::BarChart(s) => bar_chart::show(ui, p, s),
        ElementSpec::Histogram(s) => histogram::show(ui, p, s),
        ElementSpec::Heatmap(s) => heatmap::show(ui, p, s),
        ElementSpec::MetricCard(s) => metric_card::show_card(ui, p, s),
        ElementSpec::MetricGrid { columns, cards, .. } => {
            metric_card::show_grid(ui, p, *columns, cards)
        }
        ElementSpec::Sparkline(s) => {
            metric_card::show_sparkline(ui, p, s);
            ElementEvent::None
        }
        ElementSpec::DataTable(s) => data_table::show(ui, p, s),
        ElementSpec::Callout(s) => {
            structural::show_callout(ui, p, s);
            ElementEvent::None
        }
        ElementSpec::KeyValueGrid(s) => {
            structural::show_key_value_grid(ui, p, s);
            ElementEvent::None
        }
        ElementSpec::Stepper(s) => structural::show_stepper(ui, p, s),
        ElementSpec::DiffStrip(s) => {
            structural::show_diff_strip(ui, p, s);
            ElementEvent::None
        }
        ElementSpec::SegmentedProgress(s) => segmented_progress::show(ui, p, s),
        ElementSpec::StatusGrid(s) => status_grid::show(ui, p, s),
        ElementSpec::StreamFeed(s) => stream_feed::show(ui, p, s),
        ElementSpec::ChecklistTree(s) => checklist_tree::show(ui, p, s),
        ElementSpec::ActionBar(s) => action_bar::show(ui, p, s),
        ElementSpec::ControlForm(s) => control_form::show(ui, p, s),
        ElementSpec::CommandPreview(s) => command_preview::show(ui, p, s),
        ElementSpec::SecretField(s) => vault::show_secret_field(ui, p, s),
        ElementSpec::CountdownCode(s) => vault::show_countdown_code(ui, p, s),
        ElementSpec::BadgeRow(s) => vault::show_badge_row(ui, p, s),
        ElementSpec::Split { ratio, left, right } => structural::show_split(
            ui,
            *ratio,
            |ui| render_element_depth(ui, p, left, depth + 1),
            |ui| render_element_depth(ui, p, right, depth + 1),
        ),
        ElementSpec::Tabs { id, active, tabs } => {
            let meta: Vec<TabMeta> = tabs
                .iter()
                .map(|t| TabMeta {
                    id: t.id.clone(),
                    label: t.label.clone(),
                    badge: t.badge.clone(),
                    action_id: t.action_id.clone(),
                })
                .collect();
            let (selected, mut ev) = structural::show_tabs_bar(ui, p, id, active, &meta);
            if let Some(tab) = tabs.iter().find(|t| t.id == selected) {
                ui.add_space(8.0);
                for child in &tab.content {
                    let cev = render_element_depth(ui, p, child, depth + 1);
                    ev = ev.or(cev);
                    ui.add_space(8.0);
                }
            }
            ev
        }
    }
}
