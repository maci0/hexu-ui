//! Local spellchecking for prose editors. One worker per egui context serializes dictionary
//! changes with checks. Replaced drafts leave only weak references in its queue.
mod dictionary;

use self::dictionary::{Dictionary, Word};
use super::widgets::{MenuRow, menu_message, menu_row, menu_separator};
use crate::icons::Icon;
use crate::theme::Palette;
use egui::{
    Context, Galley, Id, Pos2, Rect, Shape, Stroke, Ui, text::CharIndex, text_edit::TextEditOutput,
};
use std::sync::{Arc, OnceLock, Weak, mpsc};

const MAX_DRAFTS: usize = 8;
const MAX_DRAFT_BYTES: usize = 256 * 1024;

type Job = Box<dyn FnOnce(&mut Dictionary) + Send>;

#[derive(Clone, Default)]
struct Spelling {
    disabled: bool,
    worker: Option<mpsc::Sender<Job>>,
    drafts: Vec<Draft>,
    menu: Option<Arc<Menu>>,
    save_failed: bool,
}

fn with_state<T>(ctx: &Context, f: impl FnOnce(&mut Spelling) -> T) -> T {
    ctx.data_mut(|data| f(data.get_temp_mut_or_default(Id::unique("editor spelling"))))
}

/// Returns a pending write failure for the normal toast channel.
pub(super) fn configure(ctx: &Context, enabled: bool) -> bool {
    with_state(ctx, |s| {
        s.disabled = !enabled;
        if !enabled {
            s.clear();
        }
        std::mem::take(&mut s.save_failed)
    })
}

struct Check {
    text: String,
    errors: OnceLock<Vec<Word>>,
}

#[derive(Clone)]
struct Draft {
    id: Id,
    check: Arc<Check>,
    layout: Weak<Galley>,
    marks: Arc<Vec<Mark>>,
}

impl Spelling {
    fn clear(&mut self) {
        self.drafts.clear();
        self.menu = None;
    }

    fn submit(&mut self, job: impl FnOnce(&mut Dictionary) + Send + 'static) {
        if self.worker.is_none() {
            let (tx, rx) = mpsc::channel::<Job>();
            let worker = std::thread::Builder::new()
                .name("spelling".into())
                .spawn(move || {
                    let dir = (!cfg!(test)).then(crate::session::state_dir).flatten();
                    let mut dictionary = Dictionary::load(dir);
                    for run in rx {
                        run(&mut dictionary);
                    }
                });
            if worker.is_err() {
                return;
            }
            self.worker = Some(tx);
        }
        if let Some(worker) = &self.worker {
            let _ = worker.send(Box::new(job));
        }
    }

    fn draft(&mut self, ctx: &Context, id: Id, galley: &Arc<Galley>) -> Option<Draft> {
        // Cache only recent editors, with at most one snapshot per editor.
        if let Some(i) = self.drafts.iter().position(|d| d.id == id) {
            let mut draft = self.drafts.remove(i);
            if draft.layout.ptr_eq(&Arc::downgrade(galley)) {
                self.drafts.push(draft.clone());
                return Some(draft);
            }
            if draft.check.text == galley.text() {
                let Some(errors) = draft.check.errors.get() else {
                    self.drafts.push(draft);
                    return None;
                };
                draft.marks = Arc::new(marks(galley, errors));
                draft.layout = Arc::downgrade(galley);
                self.drafts.push(draft.clone());
                return Some(draft);
            }
        }
        if galley.is_empty() || galley.text().len() > MAX_DRAFT_BYTES {
            return None;
        }
        if self.drafts.len() == MAX_DRAFTS {
            self.drafts.remove(0);
        }
        let check = Arc::new(Check {
            text: galley.text().to_owned(),
            errors: OnceLock::new(),
        });
        let pending = Arc::downgrade(&check);
        let ctx = ctx.clone();
        self.submit(move |dict| {
            if let Some(check) = pending.upgrade() {
                let errors = dict.check(&check.text);
                // The edit frame already cleared old marks. A clean draft needs no extra frame.
                let repaint = !errors.is_empty();
                let _ = check.errors.set(errors);
                if repaint && id == super::composer::composer_id() {
                    crate::pane::wake_panes(&ctx, &[crate::pane::Pane::Composer]);
                } else if repaint {
                    ctx.request_repaint();
                }
            }
        });
        self.drafts.push(Draft {
            id,
            check,
            layout: Weak::new(),
            marks: Arc::default(),
        });
        None
    }
}

struct Mark {
    word: usize,
    rect: Rect,
}

/// Split a word at soft wraps. Both hit-testing and painting use the same galley-local boxes.
fn marks(galley: &Galley, errors: &[Word]) -> Vec<Mark> {
    let mut marks = Vec::new();
    let mut start = 0;
    let mut i = 0;
    for row in &galley.rows {
        let end = start + row.glyphs.len();
        while let Some(word) = errors.get(i).filter(|w| w.chars.start < end) {
            let x = |c| row.pos.x + row.x_offset(CharIndex(c));
            let left = x(word.chars.start.saturating_sub(start));
            let right = x(word.chars.end.min(end) - start);
            marks.push(Mark {
                word: i,
                rect: Rect::from_x_y_ranges(left..=right, row.min_y()..=row.max_y()),
            });
            if word.chars.end > end {
                break;
            }
            i += 1;
        }
        if i == errors.len() {
            break;
        }
        start += row.char_count_including_newline().0;
    }
    marks
}

fn wave(rect: Rect) -> Vec<Pos2> {
    let steps = (rect.width() / 2.0).ceil() as usize;
    (0..=steps)
        .map(|i| {
            let x = (rect.left() + 2.0 * i as f32).min(rect.right());
            Pos2::new(x, rect.bottom() - if i % 2 == 0 { 1.0 } else { 2.6 })
        })
        .collect()
}

pub(super) struct Menu {
    check: Weak<Check>,
    index: usize,
    choices: OnceLock<Vec<String>>,
}

pub(super) fn paint(ui: &Ui, p: &Palette, out: &TextEditOutput) -> Option<Arc<Menu>> {
    let resp = &out.response.response;
    if cfg!(target_arch = "wasm32") || !resp.enabled() {
        return None;
    }
    let ctx = ui.ctx();
    let draft = with_state(ctx, |s| {
        if s.disabled {
            return None;
        }
        s.draft(ctx, resp.id, &out.galley)
    })?;
    let clip = ui.clip_rect().intersect(out.text_clip_rect);
    let painter = ui.painter().with_clip_rect(clip);
    let pointer = resp
        .interact_pointer_pos()
        .filter(|pos| clip.contains(*pos));
    let offset = out.galley_pos.to_vec2();
    let first = draft
        .marks
        .partition_point(|m| m.rect.bottom() + offset.y < clip.top());
    let mut hit = None;
    for mark in &draft.marks[first..] {
        let rect = mark.rect.translate(offset);
        if rect.top() > clip.bottom() {
            break;
        }
        if rect.intersects(clip) && rect.width() > 0.0 {
            painter.add(Shape::line(wave(rect), Stroke::new(1.1, p.status_danger)));
            if pointer.is_some_and(|pos| rect.contains(pos)) {
                hit = Some(mark.word);
            }
        }
    }
    let opening = resp.secondary_clicked();
    if !opening && !egui::Popup::is_id_open(ctx, resp.id.with("popup")) {
        return None;
    }
    with_state(ctx, |s| {
        let check = Arc::downgrade(&draft.check);
        if opening {
            s.menu = None;
            let index = hit?;
            let menu = Arc::new(Menu {
                check,
                index,
                choices: OnceLock::new(),
            });
            let pending = Arc::downgrade(&menu);
            let ctx = ctx.clone();
            s.submit(move |_| {
                if let Some(menu) = pending.upgrade()
                    && let Some(check) = menu.check.upgrade()
                    && let Some(word) = check.errors.get().and_then(|errors| errors.get(menu.index))
                {
                    let _ = menu
                        .choices
                        .set(dictionary::suggestions(&check.text[word.bytes.clone()]));
                    ctx.request_repaint();
                }
            });
            s.menu = Some(menu.clone());
            Some(menu)
        } else {
            s.menu.clone().filter(|menu| menu.check.ptr_eq(&check))
        }
    })
}

pub(super) struct Correction {
    pub bytes: std::ops::Range<usize>,
    pub chars: std::ops::Range<usize>,
    pub replacement: String,
}

impl Menu {
    pub fn show(&self, ui: &mut Ui, p: &Palette, text: &str) -> Option<Correction> {
        let check = self.check.upgrade()?;
        if text != check.text {
            return None;
        }
        let word = check.errors.get()?.get(self.index)?;
        let row = |ui: &mut Ui, icon: Option<Icon>, label: &str| {
            menu_row(
                ui,
                p,
                MenuRow {
                    icon,
                    label,
                    ..Default::default()
                },
            )
            .clicked()
        };
        let mut correction = None;
        if let Some(choices) = self.choices.get() {
            if choices.is_empty() {
                menu_message(ui, p, "No suggestions");
            } else {
                for choice in choices {
                    if row(ui, None, choice) {
                        correction = Some(Correction {
                            bytes: word.bytes.clone(),
                            chars: word.chars.clone(),
                            replacement: choice.clone(),
                        });
                    }
                }
            }
            menu_separator(ui, p);
        } else {
            // Rows below will move when suggestions arrive. Do not start clicks on them yet.
            ui.disable();
            menu_message(ui, p, "Checking…");
            menu_separator(ui, p);
        }
        let ignore = row(ui, Some(Icon::X), "Ignore");
        let save = row(ui, Some(Icon::Plus), "Add to dictionary");
        if ignore || save {
            let value = text[word.bytes.clone()].to_owned();
            let ctx = ui.ctx().clone();
            with_state(ui.ctx(), |s| {
                s.clear();
                s.submit(move |dict| {
                    if dict.accept(&value, save).is_err() {
                        with_state(&ctx, |s| s.save_failed = true);
                    }
                    ctx.request_repaint();
                });
            });
        }
        menu_separator(ui, p);
        correction
    }
}

#[cfg(test)]
pub(super) fn flush(ctx: &Context) {
    let (tx, rx) = mpsc::channel();
    with_state(ctx, |s| s.submit(move |_| tx.send(()).unwrap()));
    rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_squiggles_use_glyph_bounds_and_cache_only_matching_layouts() {
        let ctx = Context::default();
        let id = Id::unique("check");
        let mut state = Spelling::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let layout = |text: &str, width| {
                ui.painter().layout(
                    text.to_owned(),
                    egui::FontId::proportional(15.0),
                    ui.visuals().text_color(),
                    width,
                )
            };
            let text = "🌍\nmissspellling";
            let galley = layout(text, 36.0);
            let check = Arc::new(Check {
                text: text.to_owned(),
                errors: OnceLock::from(Dictionary::load(None).check(text)),
            });
            state.drafts.push(Draft {
                id,
                check: check.clone(),
                layout: Weak::new(),
                marks: Arc::default(),
            });
            let first = state.draft(&ctx, id, &galley).unwrap();
            assert!(first.marks.len() >= 2);
            assert_eq!(first.marks.len(), galley.rows.len() - 1);
            for (mark, row) in first.marks.iter().zip(&galley.rows[1..]) {
                assert_eq!(mark.word, 0);
                assert_eq!(mark.rect, row.rect());
                let points = wave(mark.rect);
                assert_eq!(points.first().unwrap().x, mark.rect.left());
                assert_eq!(points.last().unwrap().x, mark.rect.right());
                assert!(points.iter().all(|p| mark.rect.contains(*p)));
                assert!(points.windows(2).all(|pair| pair[0].y != pair[1].y));
            }
            let hit = state.draft(&ctx, id, &galley).unwrap();
            assert!(Arc::ptr_eq(&first.marks, &hit.marks));
            let wide = state.draft(&ctx, id, &layout(text, 400.0)).unwrap();
            assert!(Arc::ptr_eq(&wide.check, &check));
            assert_eq!(wide.marks.len(), 1);
            assert!(state.draft(&ctx, id, &layout("fixed", 400.0)).is_none());
        });
        output.textures_delta.clear();
    }

    #[test]
    fn draft_cache_stays_bounded_at_max_drafts() {
        let ctx = Context::default();
        let mut state = Spelling::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            for i in 0..(MAX_DRAFTS + 5) {
                let galley = ui.painter().layout_no_wrap(
                    format!("word{i}"),
                    egui::FontId::proportional(14.0),
                    ui.visuals().text_color(),
                );
                let _ = state.draft(&ctx, Id::unique(("editor", i)), &galley);
            }
            assert_eq!(state.drafts.len(), MAX_DRAFTS);
        });
        output.textures_delta.clear();
    }
}
