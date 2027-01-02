use crate::icons::{BrandIcon, Icon};
use crate::theme::{ui_font, ui_row};
use egui::{Color32, Ui};
use fastframe_fonts::Weight;

/// One toolbar select: what it shows, and what it says when there is only room for its icon.
pub struct Pill<'a> {
    pub icon: Icon,
    pub brand: Option<BrandIcon>,
    pub text: std::borrow::Cow<'a, str>,
    pub tooltip: String,
    pub tint: Option<Color32>,
    pub gauge: Option<(f32, Color32)>,
}

/// The text width each pill gets, zero for icon only.
pub fn fit_pills(ui: &Ui, pills: &[Pill<'_>]) -> Vec<f32> {
    let mut widths = measure_pills(ui, pills);
    shrink_to_fit(&mut widths, ui.available_width(), ui.spacing().item_spacing.x);
    widths
}

pub(in crate::ui) fn fit_account_pills(ui: &Ui, pills: &mut [Pill<'_>], usage_at: Option<usize>) -> Vec<f32> {
    let mut widths = measure_pills(ui, pills);
    let available = ui.available_width();
    let gap = ui.spacing().item_spacing.x;
    if let Some(i) = usage_at {
        let long = format!("{} used", pills[i].text);
        let wide = pill_text_width(ui, &long);
        if use_wider_pill(&mut widths, i, wide, available, gap) {
            pills[i].text = long.into();
        }
    }
    shrink_to_fit(&mut widths, available, gap);
    widths
}

fn pill_text_width(ui: &Ui, text: &str) -> f32 {
    let font = ui_font(Weight::Regular, 13.0);
    let galley = crate::ui::widgets::cached_no_wrap_galley(ui.painter(), text, font, Color32::PLACEHOLDER);
    galley.size().x.ceil() + 1.0
}

fn measure_pills(ui: &Ui, pills: &[Pill<'_>]) -> Vec<f32> {
    pills.iter().map(|pill| pill_text_width(ui, &pill.text)).collect()
}

fn pill_row_width(widths: &[f32], gap: f32) -> f32 {
    // Side padding with the icon, and the extra gap and chevron when there is text.
    const ICON_ONLY: f32 = 30.0;
    const TEXT_EXTRA: f32 = 22.0;
    widths.iter().map(|w| ICON_ONLY + if *w > 0.0 { w + TEXT_EXTRA } else { 0.0 }).sum::<f32>()
        + gap * widths.len().saturating_sub(1) as f32
}

fn use_wider_pill(widths: &mut [f32], i: usize, wide: f32, available: f32, gap: f32) -> bool {
    if pill_row_width(widths, gap) + wide - widths[i] > available {
        return false;
    }
    widths[i] = wide;
    true
}

/// Drops texts from the last pill backwards until the row fits `available`, then cuts the first.
fn shrink_to_fit(widths: &mut [f32], available: f32, gap: f32) {
    for i in (1..widths.len()).rev() {
        if pill_row_width(widths, gap) <= available {
            return;
        }
        widths[i] = 0.0;
    }
    let excess = pill_row_width(widths, gap) - available;
    if excess > 0.0
        && let Some(first) = widths.first_mut()
    {
        // The first letter or two of a name say nothing.
        *first -= excess;
        if *first < ui_row(48.0) {
            *first = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_usage_uses_the_longest_label_that_fits_the_row() {
        let mut widths = [60.0, 40.0, 70.0];
        assert!(!use_wider_pill(&mut widths, 2, 100.0, 350.0, 2.0));
        assert_eq!(widths, [60.0, 40.0, 70.0]);
        shrink_to_fit(&mut widths, 250.0, 2.0);
        assert_eq!(widths[2], 0.0);
        let mut widths = [60.0, 40.0, 70.0];
        assert!(use_wider_pill(&mut widths, 2, 100.0, 360.0, 2.0));
        assert_eq!(widths, [60.0, 40.0, 100.0]);
    }

    #[test]
    fn pills_keep_their_text_when_the_row_fits() {
        let mut widths = [60.0, 40.0, 70.0];
        shrink_to_fit(&mut widths, 500.0, 2.0);
        assert_eq!(widths, [60.0, 40.0, 70.0]);
    }

    #[test]
    fn pills_lose_text_from_the_end_before_the_model_is_cut() {
        let mut widths = [60.0, 40.0, 70.0];
        shrink_to_fit(&mut widths, 250.0, 2.0);
        assert_eq!(widths, [60.0, 40.0, 0.0]);

        let mut widths = [60.0, 40.0, 70.0];
        shrink_to_fit(&mut widths, 170.0, 2.0);
        assert_eq!(widths, [54.0, 0.0, 0.0]);

        let mut widths = [60.0, 40.0, 70.0];
        shrink_to_fit(&mut widths, 150.0, 2.0);
        assert_eq!(widths, [0.0, 0.0, 0.0], "a few letters of the model say nothing");
    }
}
