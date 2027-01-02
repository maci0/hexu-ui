use super::*;

pub(super) fn task_role(task: &Task, active: Option<Role>) -> Role {
    match (task.status, active, task.attempts.back()) {
        (_, Some(role), _) => role,
        (Status::Open | Status::Decomposing, _, _) => Role::Decomposer,
        (Status::Reviewing | Status::AwaitingApproval, _, _) => Role::Reviewer,
        (Status::Blocked, _, _) => Role::Synthesizer,
        (Status::Closed | Status::Failed, _, Some(attempt)) => attempt.role,
        _ if task.children.is_empty() => Role::Worker,
        _ => Role::Synthesizer,
    }
}

#[derive(Clone, Copy)]
pub(super) struct Style {
    pub icon: Icon,
    pub ink: Color32,
    pub corners: [bool; 4],
}

impl Style {
    pub fn new(role: Role, p: &Palette) -> Self {
        let (icon, accent, corners) = match role {
            Role::Decomposer => (Icon::GitBranch, p.dot_running, [false, true, true, false]),
            Role::Worker => (Icon::SquarePen, p.status_success, [false; 4]),
            Role::Synthesizer => (Icon::Blocks, p.status_merged, [true, false, false, true]),
            Role::Reviewer => (Icon::Eye, p.status_warning, [true; 4]),
            Role::Aggregator => (Icon::Columns2, p.status_danger, [true, false, true, false]),
        };
        Self {
            icon,
            ink: p.status_text(accent, p.surface1),
            corners,
        }
    }

    pub fn radius(&self, rect: Rect) -> CornerRadius {
        let radius = (rect.height().min(rect.width()) * 0.32).round() as u8;
        let [nw, ne, sw, se] = self.corners.map(|round| if round { radius } else { 0 });
        CornerRadius { nw, ne, sw, se }
    }

    pub fn badge_text(&self, painter: &egui::Painter, text: &str, scale: f32) -> std::sync::Arc<egui::Galley> {
        cached_no_wrap_galley(painter, text, ui_font(Weight::Medium, (22.0 * scale).round() * 0.5), self.ink)
    }

    pub fn badge(&self, ui: &Ui, painter: &egui::Painter, fill: Color32, rect: Rect, text: std::sync::Arc<egui::Galley>, scale: f32) {
        let ink = self.ink;
        painter.rect(rect, self.radius(rect), fill, Stroke::new(1.0, ink), StrokeKind::Inside);
        let center = Pos2::new(rect.left() + 11.0 * scale, rect.center().y);
        paint_icon(ui, self.icon, center, 12.0 * scale, ink.gamma_multiply(painter.opacity()));
        let at = Pos2::new(rect.left() + 20.0 * scale, center.y - text.size().y * 0.5);
        painter.galley(at, text, ink);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{ThemeKind, contrast};

    #[test]
    fn spydr_roles_have_distinct_silhouettes_icons_and_readable_colors() {
        for theme in ThemeKind::ALL {
            let p = Palette::for_theme_resolved(theme, false);
            let fill = p.surface1;
            let mut silhouettes = HashSet::new();
            let mut icons = HashSet::new();
            let mut accents = HashSet::new();
            for role in Role::ALL {
                let style = Style::new(role, &p);
                assert!(silhouettes.insert(style.corners), "{theme:?} {role:?}");
                assert!(icons.insert(style.icon), "{theme:?} {role:?}");
                assert!(accents.insert(style.ink), "{theme:?} {role:?}");
                assert!(contrast(style.ink, fill) >= 4.5, "{theme:?} {role:?}");
            }
        }
    }
}
