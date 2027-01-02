//! Hover previews for workspace files linked in messages.

use crate::browser::linked_file_if;
use crate::diff_cache::language_of;
use crate::display::{home_relative, plural, relative_time};
use crate::icons::{FileIcon, Icon};
use crate::markdown::highlighted_source;
use crate::theme::{Palette, icon_px, ui_font, ui_mono, ui_px, ui_row};
use crate::ui::processes::format_memory;
use crate::ui::widgets::{
    TOOLTIP_PAD, cached_no_wrap_galley, first_baseline, paint_file_icon, paint_icon,
    paint_truncated_text, wrapped_galley,
};
use egui::{Color32, CornerRadius, Id, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use fastframe_fonts::Weight;
use std::borrow::Cow;
use std::cell::Cell;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};
use crate::time::{Duration, Instant};
use std::time::UNIX_EPOCH;

const WIDTH: f32 = 440.0;
const THUMBNAIL_HEIGHT: f32 = 220.0;
/// Lines shown before and after the one a link names.
const AROUND: usize = 3;
const MAX_LINE_CHARS: usize = 200;
/// A larger file has no excerpt.
const MAX_TEXT_BYTES: u64 = 512 * 1024;
const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_ITEMS: usize = 1000;
const FRESH: Duration = Duration::from_secs(3);

enum Content {
    Missing,
    Folder(Option<usize>),
    Image(egui::TextureHandle),
    Text(Excerpt),
    /// The requested line exceeds this line count.
    PastEnd(usize),
    Other,
}

struct Excerpt {
    text: String,
    first: usize,
    marked: Option<std::ops::RangeInclusive<usize>>,
}

struct Target {
    path: PathBuf,
    content: Content,
    bytes: u64,
    modified: Option<i64>,
}

thread_local! {
    static LOCAL: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn set_local(local: bool) {
    LOCAL.set(local);
}

/// One entry per window. A late reply can only fill the original entry.
struct Preview {
    link: String,
    cwd: String,
    ready: OnceLock<(Instant, Option<Arc<Target>>)>,
    /// Previous read for the exact same `(link, cwd)` kept visible while a refresh runs.
    stale: Option<Arc<Target>>,
}

impl Preview {
    fn target(&self) -> Option<&Target> {
        match self.ready.get() {
            Some((_, target)) => target.as_deref(),
            None => self.stale.as_deref(),
        }
    }
}

type Job = (egui::Context, Weak<Preview>);

fn worker() -> Option<&'static crossbeam_channel::Sender<Job>> {
    static WORKER: OnceLock<Option<crossbeam_channel::Sender<Job>>> = OnceLock::new();
    WORKER
        .get_or_init(|| {
            let (tx, rx) = crossbeam_channel::bounded::<Job>(4);
            std::thread::Builder::new()
                .name("hexu-ui-link-preview".into())
                .spawn(move || {
                    crate::perf::lower_worker_thread_priority();
                    while let Ok((ctx, pending)) = rx.recv() {
                        let Some(request) = pending.upgrade() else { continue };
                        let target = Target::read(&ctx, &request.link, Path::new(&request.cwd)).map(Arc::new);
                        let _ = request.ready.set((Instant::now(), target));
                        drop(request);
                        if pending.strong_count() > 0 {
                            ctx.request_repaint();
                        }
                    }
                })
                .ok()
                .map(|_| tx)
        })
        .as_ref()
}

fn preview(ctx: &egui::Context, link: &str, cwd: &str) -> Option<Arc<Preview>> {
    let id = Id::unique("message_link_preview");
    let existing = ctx.data(|d| d.get_temp::<Arc<Preview>>(id));
    let same = existing.filter(|entry| entry.link == link && entry.cwd == cwd);
    if let Some(entry) = &same
        && entry.ready.get().is_none_or(|(at, _)| at.elapsed() < FRESH)
    {
        return Some(Arc::clone(entry));
    }
    let stale = same.as_ref().and_then(|entry| {
        entry
            .ready
            .get()
            .and_then(|(_, target)| target.clone())
            .or_else(|| entry.stale.clone())
    });
    let entry = Arc::new(Preview {
        link: link.into(),
        cwd: cwd.into(),
        ready: OnceLock::new(),
        stale,
    });
    let Some(tx) = worker() else {
        return same;
    };
    if tx.try_send((ctx.clone(), Arc::downgrade(&entry))).is_err() {
        return same;
    }
    ctx.data_mut(|d| d.insert_temp(id, entry.clone()));
    Some(entry)
}

/// Concise hover hint for local / `file://` links.
pub(crate) fn file_link_hover_hint() -> &'static str {
    if cfg!(target_os = "macos") {
        "Click to view in hexu · Cmd+Click to open externally"
    } else {
        "Click to view in hexu · Ctrl+Click to open externally"
    }
}

fn tooltip_max_width(ctx: &egui::Context) -> f32 {
    WIDTH.min(ctx.content_rect().width() - 24.0).max(1.0)
}

pub(crate) fn link_tooltip(resp: Response, p: &Palette, link: &str, cwd: Option<&str>) {
    let trimmed = link.trim();
    if trimmed.is_empty() {
        return;
    }
    crate::render_cache::record_tooltip_rect(resp.interact_rect);
    if !resp.contains_pointer() {
        return;
    }
    resp.on_hover_ui(|ui| {
        let entry = cwd
            .filter(|_| LOCAL.get() && can_preview(trimmed))
            .and_then(|cwd| preview(ui.ctx(), trimmed, cwd));
        if let Some(target) = entry.as_deref().and_then(Preview::target) {
            ui.set_max_width(tooltip_max_width(ui.ctx()));
            egui::Frame::new().inner_margin(TOOLTIP_PAD).show(ui, |ui| show_card(ui, p, target));
        } else if crate::browser::is_file_url(trimmed) {
            show_file_url_tooltip(ui, p, trimmed);
        } else {
            show_url_tooltip(ui, p, trimmed);
        }
    });
}

fn show_url_tooltip(ui: &mut Ui, p: &Palette, link: &str) {
    let p = &p.on_own_surface();
    ui.set_max_width(tooltip_max_width(ui.ctx()));
    egui::Frame::new().inner_margin(TOOLTIP_PAD).show(ui, |ui| {
        ui.label(wrapped_galley(
            ui,
            link,
            ui_font(Weight::Regular, 12.0),
            p.foreground,
            ui.available_width().max(1.0),
        ));
    });
}

fn show_file_url_tooltip(ui: &mut Ui, p: &Palette, link: &str) {
    let p = &p.on_own_surface();
    ui.set_max_width(tooltip_max_width(ui.ctx()));
    let parsed = crate::browser::parse_file_url(link);
    let display = if let Some(path) = &parsed {
        let base = home_relative(path);
        match crate::browser::parse_line_anchor(link) {
            Some(crate::browser::LineAnchor {
                start,
                end: Some(end),
            }) => {
                format!("{base}#L{start}-L{end}")
            }
            Some(crate::browser::LineAnchor { start, end: None }) => format!("{base}#L{start}"),
            None => base,
        }
    } else {
        link.trim().to_owned()
    };
    let hint = parsed.is_some().then(|| {
        if crate::browser::is_remote_host(ui.ctx()) {
            "Remote host file"
        } else {
            file_link_hover_hint()
        }
    });
    egui::Frame::new().inner_margin(TOOLTIP_PAD).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        let width = ui.available_width().max(1.0);
        ui.label(wrapped_galley(ui, &display, ui_mono(11.5), p.foreground, width));
        if let Some(hint) = hint {
            ui.label(wrapped_galley(
                ui,
                hint,
                ui_font(Weight::Regular, 11.0),
                p.foreground_extra_muted,
                width,
            ));
        }
    });
}

fn can_preview(link: &str) -> bool {
    let link = link.trim();
    !link.starts_with('#')
        && !link.starts_with("//")
        && !link.starts_with("\\\\")
        && !link.chars().any(char::is_control)
        && (!crate::browser::is_safe_external_url(link)
            || link.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("file://")))
}

// Don't follow message links outside the workspace, into hidden directories or through symlinks.
fn allowed(path: &Path, cwd: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(cwd) else { return false };
    let mut at = cwd.to_owned();
    for component in relative.components() {
        let Component::Normal(name) = component else { return false };
        let lower = name.to_string_lossy().to_ascii_lowercase();
        if lower.starts_with('.')
            || lower.starts_with("id_")
            || lower.contains("secret")
            || lower.contains("credential")
            || lower.contains("password")
            || lower.ends_with(".key")
            || lower.ends_with(".pem")
        {
            return false;
        }
        at.push(name);
        match at.symlink_metadata() {
            Ok(meta) if is_redirect(&meta) => return false,
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return false,
            _ => {}
        }
    }
    true
}

fn is_redirect(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

impl Target {
    fn read(ctx: &egui::Context, link: &str, cwd: &Path) -> Option<Self> {
        if !cwd.is_absolute() || cwd.parent().is_none() || !can_preview(link) {
            return None;
        }
        let path = linked_file_if(link, cwd.to_str(), |p| allowed(p, cwd) && p.exists())?;
        if !allowed(&path, cwd) {
            return None;
        }
        let Ok(meta) = path.symlink_metadata() else {
            return Some(Self { path, content: Content::Missing, bytes: 0, modified: None });
        };
        if is_redirect(&meta) {
            return None;
        }
        let modified = meta.modified().ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok());
        let content = if meta.is_dir() {
            Content::Folder(std::fs::read_dir(&path).ok().map(|it| it.take(MAX_ITEMS + 1).count()))
        } else if !meta.is_file() {
            Content::Other
        } else if is_image(&path) {
            thumbnail(cwd, &path).map_or(Content::Other, |image| {
                Content::Image(ctx.load_texture("link-preview", image, egui::TextureOptions::LINEAR))
            })
        } else {
            read_bytes(cwd, &path, MAX_TEXT_BYTES)
                .and_then(|data| String::from_utf8(data).ok())
                .filter(|s| !s.contains('\0'))
                .map_or(Content::Other, |text| excerpt(&text, line_range_in(link)))
        };
        Some(Self { path, content, bytes: meta.len(), modified: modified.map(|at| at.as_secs() as i64) })
    }

    fn facts(&self, now: i64) -> String {
        let kind = match &self.content {
            Content::Missing => return String::new(),
            Content::Folder(None) => return "Folder".to_owned(),
            Content::Folder(Some(1)) => return "Folder, 1 item".to_owned(),
            Content::Folder(Some(n)) if *n > MAX_ITEMS => return format!("Folder, {MAX_ITEMS}+ items"),
            Content::Folder(Some(n)) => return format!("Folder, {n} items"),
            _ => self.path.extension().map(|ext| ext.to_string_lossy().to_uppercase()),
        };
        let mut facts: Vec<String> = kind.into_iter().collect();
        facts.push(match self.bytes {
            bytes @ ..1024 => format!("{bytes} B"),
            bytes => format_memory(bytes),
        });
        if let Some(modified) = self.modified {
            facts.push(match relative_time(modified, now).as_str() {
                "now" => "changed just now".to_owned(),
                age => format!("changed {age} ago"),
            });
        }
        facts.join(" · ")
    }

    fn problem(&self) -> Option<String> {
        match self.content {
            Content::Missing => Some("Not found on this computer".to_owned()),
            Content::PastEnd(0) => Some("The file is empty".to_owned()),
            Content::PastEnd(lines) => Some(format!("The file has only {}", plural(lines, "line"))),
            _ => None,
        }
    }
}

fn is_image(path: &Path) -> bool {
    let ext = path.extension().and_then(|ext| ext.to_str()).unwrap_or_default();
    ["png", "jpg", "jpeg", "webp", "gif", "svg"].iter().any(|image| ext.eq_ignore_ascii_case(image))
}

// Open components relative to their parents so a rename cannot substitute a symlink between checks.
#[cfg(unix)]
fn open_preview_file(cwd: &Path, path: &Path) -> Option<std::fs::File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
    let mut components = path.strip_prefix(cwd).ok()?.components().peekable();
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY)
        .open(cwd)
        .ok()?;
    while let Some(Component::Normal(name)) = components.next() {
        let name = std::ffi::CString::new(name.as_bytes()).ok()?;
        let mut flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC;
        if components.peek().is_some() {
            flags |= libc::O_DIRECTORY;
        }
        // SAFETY: file owns the directory descriptor and name is NUL-terminated.
        let fd = unsafe { libc::openat(file.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            return None;
        }
        // SAFETY: openat returned a new descriptor.
        file = unsafe { std::fs::File::from_raw_fd(fd) };
        if components.peek().is_none() {
            return Some(file);
        }
    }
    None
}

#[cfg(not(unix))]
fn open_preview_file(cwd: &Path, path: &Path) -> Option<std::fs::File> {
    if !allowed(path, cwd) {
        return None;
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(path).ok()
}

fn read_bytes(cwd: &Path, path: &Path, limit: u64) -> Option<Vec<u8>> {
    let file = open_preview_file(cwd, path)?;
    let meta = file.metadata().ok()?;
    if is_redirect(&meta) || !meta.is_file() || meta.len() > limit {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn thumbnail(cwd: &Path, path: &Path) -> Option<egui::ColorImage> {
    if path.extension()?.eq_ignore_ascii_case("svg") {
        let data = read_bytes(cwd, path, MAX_TEXT_BYTES)?;
        std::str::from_utf8(&data).ok()?;
        let mut options = resvg::usvg::Options::default();
        options.image_href_resolver.resolve_string = Box::new(|_, _| None);
        options.image_href_resolver.resolve_data = Box::new(|_, _, _| None);
        let size = egui::load::SizeHint::Size {
            width: WIDTH as u32,
            height: THUMBNAIL_HEIGHT as u32,
            maintain_aspect_ratio: true,
        };
        return egui_extras::image::load_svg_bytes_with_size(&data, size, &options).ok();
    }
    let data = read_bytes(cwd, path, MAX_IMAGE_BYTES)?;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let small = image.thumbnail(image.width().min(WIDTH as u32), image.height().min(THUMBNAIL_HEIGHT as u32));
    Some(egui::ColorImage::from_rgba_unmultiplied([small.width() as usize, small.height() as usize], &small.to_rgba8()))
}

/// Line range from suffixes such as `main.rs:12:3`, `main.rs#L12`, or `main.rs#L12-L20`.
fn line_range_in(link: &str) -> Option<std::ops::RangeInclusive<usize>> {
    let anchor = crate::browser::parse_line_anchor(link)?;
    let start = anchor.start as usize;
    let end = anchor.end.map_or(start, |line| line as usize);
    Some(start..=end)
}

#[cfg(test)]
fn line_in(link: &str) -> Option<usize> {
    line_range_in(link).map(|range| *range.start())
}

/// The lines around `lines`, or the first ones, without the indent they share.
fn excerpt(text: &str, lines_range: Option<std::ops::RangeInclusive<usize>>) -> Content {
    let count = text.lines().count();
    let start = lines_range.as_ref().map(|range| *range.start());
    if start.is_some_and(|line| line > count) {
        return Content::PastEnd(count);
    }
    let first = start.map_or(1, |line| line.saturating_sub(AROUND).max(1));
    let last = start.map_or(2 * AROUND + 1, |line| line + AROUND);
    let lines: Vec<&str> = text.lines().skip(first - 1).take(last + 1 - first).collect();
    if lines.iter().all(|line| line.trim().is_empty()) {
        return Content::Other;
    }
    let blank = |c: &char| matches!(c, ' ' | '\t');
    let filled = lines.iter().filter(|line| !line.trim().is_empty());
    let indent = filled.map(|line| line.chars().take_while(blank).count()).min().unwrap_or(0);
    let short = |line: &&str| {
        line.chars().skip(indent).take(MAX_LINE_CHARS).collect::<String>().replace('\t', "    ")
    };
    let text = lines.iter().map(short).collect::<Vec<_>>().join("\n");
    Content::Text(Excerpt { text, first, marked: lines_range })
}

fn preview_radius(p: &Palette) -> CornerRadius {
    if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(6)
    }
}

fn show_card(ui: &mut Ui, p: &Palette, target: &Target) {
    let p = &p.on_own_surface();
    ui.spacing_mut().item_spacing.y = 6.0;
    let max_width = ui.available_width().max(1.0);
    let name = target.path.file_name().unwrap_or(target.path.as_os_str()).to_string_lossy();
    let now = UNIX_EPOCH.elapsed().map_or(0, |now| now.as_secs() as i64);
    let facts = target.facts(now);
    let problem = target.problem();
    let path = home_relative(&target.path);
    let show_hint = !crate::browser::is_remote_host(ui.ctx()) && !matches!(target.content, Content::Missing);
    let icon_size = icon_px(16.0);
    let text_offset = icon_size + 8.0;
    let danger = p.status_text(p.status_danger, p.surface1);

    let width = if matches!(target.content, Content::Text(_)) {
        max_width
    } else {
        let mut needed = text_offset
            + cached_no_wrap_galley(ui.painter(), &name, ui_font(Weight::SemiBold, 13.0), Color32::PLACEHOLDER)
                .size()
                .x;
        if !facts.is_empty() {
            needed = needed.max(
                cached_no_wrap_galley(ui.painter(), &facts, ui_font(Weight::Regular, 12.0), Color32::PLACEHOLDER)
                    .size()
                    .x,
            );
        }
        if let Some(ref problem) = problem {
            needed = needed.max(
                cached_no_wrap_galley(ui.painter(), problem, ui_font(Weight::Regular, 12.0), Color32::PLACEHOLDER)
                    .size()
                    .x,
            );
        }
        if let Content::Image(texture) = &target.content {
            let size = texture.resolution_vec2();
            if size.x > 0.0 && size.y > 0.0 {
                let scale = (max_width / size.x).min(THUMBNAIL_HEIGHT / size.y).min(1.0);
                needed = needed.max(size.x * scale);
            }
        }
        needed = needed.max(
            cached_no_wrap_galley(ui.painter(), &path, ui_mono(11.0), Color32::PLACEHOLDER)
                .size()
                .x,
        );
        if show_hint {
            needed = needed.max(
                cached_no_wrap_galley(
                    ui.painter(),
                    file_link_hover_hint(),
                    ui_font(Weight::Regular, 11.0),
                    Color32::PLACEHOLDER,
                )
                .size()
                .x,
            );
        }
        needed.ceil().clamp(1.0, max_width)
    };

    let (row, _) = ui.allocate_exact_size(vec2(width, ui_row(20.0)), Sense::hover());
    let icon_at = pos2(row.left() + icon_size * 0.5, row.center().y);
    match target.content {
        Content::Missing => paint_icon(ui, Icon::CircleAlert, icon_at, 16.0, danger),
        Content::Folder(_) => paint_icon(ui, Icon::Folder, icon_at, 16.0, p.foreground_muted),
        _ => paint_file_icon(ui, FileIcon::for_name(&name), icon_at, 16.0),
    }
    paint_truncated_text(
        ui.painter(),
        row.left() + text_offset,
        row.center().y,
        (row.width() - text_offset).max(0.0),
        &name,
        ui_font(Weight::SemiBold, 13.0),
        p.foreground,
    );

    let lines = [(Some(facts), p.foreground_muted), (problem, danger)];
    for (text, color) in lines {
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            ui.label(wrapped_galley(ui, &text, ui_font(Weight::Regular, 12.0), color, width));
        }
    }

    match &target.content {
        Content::Image(texture) => {
            let size = texture.resolution_vec2();
            if size.x > 0.0 && size.y > 0.0 {
                let scale = (width / size.x).min(THUMBNAIL_HEIGHT / size.y).min(1.0);
                let draw_size = vec2((size.x * scale).max(1.0), (size.y * scale).max(1.0));
                let radius = preview_radius(p);
                let resp = ui.add(
                    egui::Image::new(texture)
                        .fit_to_exact_size(draw_size)
                        .corner_radius(radius),
                );
                ui.painter().rect_stroke(
                    resp.rect,
                    radius,
                    Stroke::new(1.0, p.border),
                    StrokeKind::Inside,
                );
            }
        }
        Content::Text(excerpt) => show_excerpt(ui, p, excerpt, &name, width),
        _ => {}
    }
    ui.label(wrapped_galley(ui, &path, ui_mono(11.0), p.foreground_muted, width));
    if show_hint {
        ui.label(wrapped_galley(
            ui,
            file_link_hover_hint(),
            ui_font(Weight::Regular, 11.0),
            p.foreground_extra_muted,
            width,
        ));
    }
}

/// A line that is too long ends with a mark, like other text that was cut.
fn cut_line(line: &str, columns: usize) -> Cow<'_, str> {
    if columns == 0 {
        return Cow::Borrowed("");
    }
    if line.chars().nth(columns).is_none() {
        return line.into();
    }
    line.chars().take(columns.saturating_sub(1)).chain(['…']).collect::<String>().into()
}

fn show_excerpt(ui: &mut Ui, p: &Palette, excerpt: &Excerpt, name: &str, width: f32) {
    const PAD: f32 = 8.0;
    let size = ui_px(11.5);
    let font = ui_mono(11.5);
    let column = ui.fonts_mut(|fonts| fonts.glyph_width(&font, '0')).max(1.0);
    let last_line = excerpt.first + excerpt.text.lines().count().saturating_sub(1);
    let digits = last_line.to_string().len();
    let gutter = (digits as f32 * column).ceil();
    let columns = ((width - gutter - 3.0 * PAD) / column).max(1.0) as usize;
    let source: Vec<_> = excerpt.text.lines().map(|line| cut_line(line, columns)).collect();
    let card = p.on_card();
    let mut job = (*highlighted_source(ui, &card, &source.join("\n"), language_of(name), size)).clone();
    job.wrap.max_width = f32::INFINITY;
    let galley = ui.painter().layout_job(job);
    let (area, _) = ui.allocate_exact_size(vec2(width, galley.size().y + 2.0 * PAD), Sense::hover());
    let painter = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
    let radius = preview_radius(p);
    let fill = card.surface2;
    painter.rect_filled(area, radius, fill);

    let at = pos2(area.left() + PAD + gutter + PAD, area.top() + PAD);
    // The first line may be blank.
    let baseline = galley.rows.iter().find_map(|row| Some(row.glyphs.first()?.pos.y)).unwrap_or_default();
    let inner_x = area.x_range().shrink(1.0);
    for (number, row) in (excerpt.first..).zip(&galley.rows) {
        let row = row.rect().translate(at.to_vec2());
        let marked = excerpt.marked.as_ref().is_some_and(|range| range.contains(&number));
        if marked {
            let band = Rect::from_x_y_ranges(inner_x, row.y_range());
            painter.rect_filled(band, 0.0, p.accent_tint(0.18));
            let edge = band.with_max_x((band.left() + 2.0).min(band.right()));
            painter.rect_filled(edge, 0.0, p.accent_text());
        }
        let color = if marked { p.foreground } else { p.foreground_extra_muted };
        let label = number.to_string();
        let number = cached_no_wrap_galley(ui.painter(), &label, font.clone(), color);
        // On the baseline of the code, whose lines are higher.
        let top = row.top() + baseline - first_baseline(&number);
        painter.galley(pos2(at.x - PAD - number.size().x, top), number, color);
    }
    let code_clip = area.with_max_x((area.right() - PAD).max(area.left())).intersect(ui.clip_rect());
    ui.painter().with_clip_rect(code_clip).galley(at, galley, p.foreground);
    painter.rect_stroke(area, radius, Stroke::new(1.0, p.border), StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_can_name_a_line() {
        for (link, line) in [
            ("src/main.rs:12", Some(12)),
            ("src/main.rs:12:3", Some(12)),
            ("src/main.rs#L12", Some(12)),
            ("src/main.rs#l12", Some(12)),
            ("src/main.rs#L12-L20", Some(12)),
            ("src/main.rs#l12-l20", Some(12)),
            ("dir:5/main.rs", None),
            ("src/main.rs", None),
            ("src/main.rs:0", None),
            ("README.md#usage", None),
        ] {
            assert_eq!(line_in(link), line, "{link}");
        }
        assert_eq!(line_range_in("src/main.rs#L10-L14"), Some(10..=14));
        assert_eq!(line_range_in("src/main.rs#l10-l12"), Some(10..=12));
        assert_eq!(line_range_in("src/main.rs:12:3"), Some(12..=12));
    }

    #[test]
    fn an_excerpt_surrounds_the_line_without_the_shared_indent() {
        let text = (1..=20).map(|n| format!("    line {n}\n")).collect::<String>();
        let Content::Text(found) = excerpt(&text, Some(10..=10)) else { panic!("no excerpt") };
        assert_eq!((found.first, found.marked), (7, Some(10..=10)));
        assert!(found.text.starts_with("line 7\n") && found.text.ends_with("line 13"));
        let Content::Text(found) = excerpt(&text, Some(1..=1)) else { panic!("no excerpt") };
        assert_eq!((found.first, found.text.lines().count()), (1, 4));
        let Content::Text(found) = excerpt(&text, None) else { panic!("no excerpt") };
        assert_eq!((found.first, found.text.lines().count()), (1, 7));
        assert!(matches!(excerpt(&text, Some(21..=21)), Content::PastEnd(20)));
        assert!(matches!(excerpt("", None), Content::Other));
    }

    #[test]
    fn a_line_that_is_too_long_ends_with_a_mark() {
        assert_eq!(cut_line("let x = 1;", 10), "let x = 1;");
        assert_eq!(cut_line("let x = 12;", 10), "let x = 1…");
        assert_eq!(cut_line("ü漢字ab", 4), "ü漢字…");
        assert_eq!(cut_line("ab", 1), "…");
        assert_eq!(cut_line("ab", 0), "");
    }

    #[test]
    fn a_card_says_what_is_there() {
        let root = std::env::temp_dir().join(format!("hexu-ui-card-{}", crate::browser::new_uuid_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("song.m4a"), [0, 159, 146, 150]).unwrap();
        let ctx = egui::Context::default();
        let song = Target::read(&ctx, "song.m4a", &root).unwrap();
        assert!(matches!(song.content, Content::Other));
        assert_eq!(song.facts(song.modified.unwrap() + 300), "M4A · 4 B · changed 5m ago");
        assert_eq!(Target::read(&ctx, "./", &root).unwrap().facts(0), "Folder, 1 item");
        let gone = Target::read(&ctx, "./gone.rs", &root).unwrap();
        assert_eq!((gone.facts(0).as_str(), gone.problem().as_deref()), ("", Some("Not found on this computer")));
        std::fs::write(root.join("short.rs"), "one\ntwo\n").unwrap();
        let short = Target::read(&ctx, "short.rs:9", &root).unwrap();
        assert_eq!(short.facts(short.modified.unwrap()), "RS · 8 B · changed just now");
        assert_eq!(short.problem().as_deref(), Some("The file has only 2 lines"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn only_workspace_files_get_previews() {
        let ctx = egui::Context::default();
        let root = std::env::temp_dir().join(format!("hexu-ui-links-{}", crate::browser::new_uuid_v4()));
        let cwd = root.join("work");
        std::fs::create_dir_all(&cwd).unwrap();
        let source = cwd.join("line numbers.rs");
        std::fs::write(&source, "first\nsecond\n").unwrap();
        for link in ["line%20numbers.rs#L2", "line numbers.rs:2:5"] {
            let file = Target::read(&ctx, link, &cwd).unwrap();
            assert_eq!(file.path, source);
            let Content::Text(lines) = file.content else { panic!("expected source") };
            assert_eq!((lines.marked, lines.text.as_str()), (Some(2..=2), "first\nsecond"));
        }
        let url = url::Url::from_file_path(&source).unwrap();
        assert_eq!(Target::read(&ctx, url.as_str(), &cwd).unwrap().path, source);
        std::fs::write(root.join("outside.txt"), "private").unwrap();
        for link in
            ["../outside.txt", "%2E%2E/outside.txt", "//server/share", "https://a.test/report", "mailto:a@b.com"]
        {
            assert!(Target::read(&ctx, link, &cwd).is_none(), "{link}");
        }
        for name in [".env", "api.key", "credentials.json", "server.pem"] {
            std::fs::write(cwd.join(name), "private").unwrap();
            assert!(Target::read(&ctx, name, &cwd).is_none(), "{name}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&root, cwd.join("escape")).unwrap();
            assert!(Target::read(&ctx, "escape/outside.txt", &cwd).is_none());
            assert!(read_bytes(&cwd, &cwd.join("escape/outside.txt"), 100).is_none());
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn thumbnail_and_excerpt_sizes_are_bounded() {
        let dir = std::env::temp_dir().join(format!("hexu-ui-thumbnail-{}", crate::browser::new_uuid_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("large.png");
        image::RgbaImage::new(800, 800).save(&path).unwrap();
        assert_eq!(thumbnail(&dir, &path).unwrap().resolution(), [220, 220]);
        let path = dir.join("source.svg");
        std::fs::write(&path, r#"<svg xmlns="http://www.w3.org/2000/svg" width="440" height="110"><rect width="440" height="110"/></svg>"#).unwrap();
        assert_eq!(thumbnail(&dir, &path).unwrap().resolution(), [440, 110]);
        assert!(read_bytes(&dir, &path, 1).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn preview_matches_a_fresh_read_when_the_workspace_or_line_changes() {
        let root = std::env::temp_dir().join(format!("hexu-ui-cache-{}", crate::browser::new_uuid_v4()));
        let ctx = egui::Context::default();
        let (tx, rx) = crossbeam_channel::unbounded();
        ctx.set_repaint_observer(move |_| {
            let _ = tx.send(());
        });
        for (workspace, line) in [("one", 1), ("one", 2), ("two", 2)] {
            let dir = root.join(workspace);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("readme.txt"), format!("{workspace}\nline two")).unwrap();
            let link = format!("readme.txt#L{line}");
            let cwd = dir.to_str().unwrap();
            let cached = preview(&ctx, &link, cwd).unwrap();
            assert!(Arc::ptr_eq(&cached, &preview(&ctx, &link, cwd).unwrap()));
            while cached.ready.get().is_none() {
                rx.recv_timeout(Duration::from_secs(10)).expect("worker did not publish a reply");
            }
            let target = cached.ready.get().unwrap().1.as_ref().unwrap();
            let fresh = Target::read(&ctx, &link, &dir).unwrap();
            assert_eq!(target.path, fresh.path);
            let (Content::Text(actual), Content::Text(expected)) = (&target.content, &fresh.content) else {
                panic!("expected both source excerpts");
            };
            assert_eq!(actual.marked, expected.marked);
            assert_eq!(actual.text, expected.text);
            ctx.run_ui(Default::default(), |ui| {
                ui.set_max_width(320.0);
                show_card(ui, &Palette::for_theme(crate::theme::ThemeKind::PaseoDark), target);
                assert!(ui.min_size().x <= 320.0);
            })
            .drop_without_applying_deltas();
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn empty_file_line_and_missing_card_states_stay_clear_and_bounded() {
        let root = std::env::temp_dir().join(format!("hexu-ui-card-states-{}", crate::browser::new_uuid_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("empty.rs"), "").unwrap();
        let ctx = egui::Context::default();

        let empty = Target::read(&ctx, "empty.rs:3", &root).unwrap();
        assert_eq!(empty.problem().as_deref(), Some("The file is empty"));

        let missing = Target::read(&ctx, "./missing.rs", &root).unwrap();
        let out = ctx.run_ui(Default::default(), |ui| {
            ui.set_max_width(240.0);
            show_card(ui, &Palette::for_theme(crate::theme::ThemeKind::Windows2000).on_selection(), &missing);
            assert!(ui.min_size().x <= 240.0);
        });
        let has_hint = out.shapes.iter().any(|c| match &c.shape {
            egui::Shape::Text(t) => t.galley.text().contains("Click to view"),
            _ => false,
        });
        assert!(!has_hint, "missing file card should not advertise clicking to view");
        out.drop_without_applying_deltas();

        // Long web URLs wrap neatly within max width.
        let long_url = format!("https://example.com/{}", "segment/".repeat(40));
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(300.0, 400.0))),
                ..Default::default()
            },
            |ui| {
                show_url_tooltip(ui, &Palette::for_theme(crate::theme::ThemeKind::Light), &long_url);
                assert!(ui.min_size().x <= 300.0);
            },
        );
        out.drop_without_applying_deltas();

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn preview_keeps_stale_target_until_refresh_finishes() {
        let root = std::env::temp_dir().join(format!("hexu-ui-refresh-{}", crate::browser::new_uuid_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("sample.rs");
        std::fs::write(&file, "fn main() {}\n").unwrap();
        let ctx = egui::Context::default();
        let initial = Arc::new(Target::read(&ctx, "sample.rs:1", &root).unwrap());

        let pending = Preview {
            link: "sample.rs:1".into(),
            cwd: root.to_string_lossy().into_owned(),
            ready: OnceLock::new(),
            stale: Some(Arc::clone(&initial)),
        };
        assert_eq!(pending.target().map(|t| t.path.as_path()), Some(file.as_path()));

        // Once the refresh resolves to None (e.g. file became restricted), stale is no longer shown.
        let _ = pending.ready.set((Instant::now(), None));
        assert!(pending.target().is_none());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_file_url_omits_open_hint_and_narrow_cards_stay_bounded() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 400.0))),
                ..Default::default()
            },
            |ui| {
                show_file_url_tooltip(ui, &p, "file://remote-host/share/file.txt");
            },
        );
        let has_hint = out.shapes.iter().any(|c| match &c.shape {
            egui::Shape::Text(t) => t.galley.text().contains("Click to view"),
            _ => false,
        });
        assert!(!has_hint, "unparseable file:// URL should not advertise click-to-view hint");
        out.drop_without_applying_deltas();

        // Ultra-narrow viewport stays bounded across URL tooltips, file tooltips, and CJK excerpts.
        let root = std::env::temp_dir().join(format!("hexu-ui-narrow-card-{}", crate::browser::new_uuid_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("wide.rs"),
            "let title = \"漢字漢字漢字漢字漢字漢字漢字漢字\";\nlet second = 2;\n",
        )
        .unwrap();
        let target = Target::read(&ctx, "wide.rs#L1-L2", &root).unwrap();
        let Content::Text(ref excerpt_data) = target.content else {
            panic!("expected text excerpt");
        };
        assert_eq!(excerpt_data.marked, Some(1..=2));

        let narrow_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(20.0, 400.0))),
            ..Default::default()
        };
        ctx.run_ui(narrow_input.clone(), |ui| {
            show_url_tooltip(ui, &p, "https://example.com/very/long/path");
            show_file_url_tooltip(ui, &p, "file:///tmp/example.rs#L1-L2");
            ui.set_max_width(80.0);
            show_card(ui, &Palette::for_theme(crate::theme::ThemeKind::Windows2000), &target);
            assert!(ui.min_size().x <= 80.0);
        })
        .drop_without_applying_deltas();
        std::fs::remove_dir_all(root).unwrap();
    }
}
