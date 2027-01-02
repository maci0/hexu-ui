//! Syntax colours for code blocks and file previews: `syntect` finds the tokens, and the palette
//! is the GitHub one the Paseo app uses, or that of Visual C++ 6 in the Windows 2000 theme.

use crate::mono_font;
use crate::theme::Palette;
use crate::win2k::rgb;
use egui::{Color32, TextFormat, text::LayoutJob};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::str::FromStr;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use syntect::highlighting::{
    Color, HighlightState, Highlighter, RangedHighlightIterator, ScopeSelectors, StyleModifier,
    Theme, ThemeItem, ThemeSettings,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

/// Longer lines, as in minified code, stay plain: matching them takes too long.
pub const MAX_LINE: usize = 2_000;
/// Lines a grammar is prepared with.
const SAMPLE_LINES: usize = 200;
/// How much code the tokens are kept of, in bytes. Up to twice as much while newer code replaces it.
const KEPT_CODE: usize = 1 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Plain,
    Comment,
    Keyword,
    Text,
    /// Numbers, literals, operators, attributes and properties.
    Constant,
    Function,
    Class,
    Tag,
    Added,
    Removed,
}

impl Token {
    pub const ALL: [Self; 10] = [
        Self::Plain,
        Self::Comment,
        Self::Keyword,
        Self::Text,
        Self::Constant,
        Self::Function,
        Self::Class,
        Self::Tag,
        Self::Added,
        Self::Removed,
    ];

    pub const fn color(self, p: &Palette) -> Color32 {
        if p.macos9 {
            return self.macos9_color(p);
        }
        if p.high_contrast {
            return crate::high_contrast::token(self, p);
        }
        if p.win2k {
            return self.win2k_color(p);
        }
        if p.tokyo_night {
            return crate::tokyo_night::token_color(self);
        }
        if p.catppuccin {
            return crate::catppuccin::code(self, p);
        }
        if p.gruvbox {
            return crate::gruvbox::code(self, p);
        }
        if p.rose_pine {
            return crate::rose_pine::token_color(self, p.dark);
        }
        if p.nextstep {
            return self.nextstep_color(p);
        }
        if p.eink {
            return crate::eink::token(self, p);
        }
        let (dark, light) = match self {
            Self::Plain => return p.foreground,
            // The palette's own colours, which are readable on every theme's surfaces.
            Self::Comment => return p.foreground_extra_muted,
            Self::Added => return p.diff_add_text,
            Self::Removed => return p.diff_del_text,
            Self::Keyword => (0xFF_82_79, 0xBE_1B_27),
            Self::Text => (0xA5_D6_FF, 0x0A_30_69),
            Self::Constant => (0x79_C0_FF, 0x05_50_AE),
            Self::Function => (0xD2_A8_FF, 0x6E_3C_CC),
            Self::Class => (0xFF_A6_57, 0x95_38_00),
            Self::Tag => (0x7E_E7_87, 0x11_63_29),
        };
        rgb(if p.dark { dark } else { light })
    }

    /// Deep Platinum-friendly hues that keep >= 4.5:1 contrast on `#DDDDDD` panels
    /// while preserving distinct keyword vs. function colours.
    const fn macos9_color(self, p: &Palette) -> Color32 {
        rgb(match self {
            Self::Plain => return p.foreground,
            Self::Comment => return p.foreground_extra_muted,
            Self::Added => return p.diff_add_text,
            Self::Removed => return p.diff_del_text,
            Self::Keyword => 0x9E_14_22,
            Self::Text => 0x0A_30_69,
            Self::Constant => 0x05_46_9E,
            Self::Function => return crate::macos9::ACCENT,
            Self::Class => 0x82_30_00,
            Self::Tag => 0x0E_56_22,
        })
    }

    /// The colours of Visual C++ 6, whose code is mostly black.
    /// Dark enough for the light gray panels of NeXTSTEP.
    const fn nextstep_color(self, p: &Palette) -> Color32 {
        rgb(match self {
            Self::Plain => return p.foreground,
            Self::Comment => return p.foreground_extra_muted,
            Self::Added => return p.diff_add_text,
            Self::Removed => return p.diff_del_text,
            Self::Keyword => 0x6A_00_50,
            Self::Text => 0x00_3A_6E,
            Self::Constant => 0x1A_1A_90,
            Self::Function => 0x4A_1A_8C,
            Self::Class => 0x5E_30_00,
            Self::Tag => 0x00_48_0F,
        })
    }

    const fn win2k_color(self, p: &Palette) -> Color32 {
        rgb(match self {
            Self::Plain | Self::Function => return p.foreground,
            Self::Added => return p.diff_add_text,
            Self::Removed => return p.diff_del_text,
            Self::Comment => 0x00_60_00,
            Self::Keyword => 0x00_00_FF,
            Self::Text | Self::Tag => 0x80_00_00,
            Self::Constant => 0x00_00_80,
            Self::Class => 0x00_60_60,
        })
    }
}

/// The token of each scope. The most specific match wins, and scopes left out are plain.
const SCOPES: &[(&str, Token)] = &[
    ("comment, meta.annotation, meta.preprocessor, meta.diff.range", Token::Comment),
    (
        "keyword, storage, variable.language, support.type.primitive, support.type.builtin",
        Token::Keyword,
    ),
    ("string, markup.underline.link", Token::Text),
    (
        "constant, keyword.operator, keyword.other.unit, storage.type.numeric, \
         entity.other.attribute-name, entity.other.pseudo-class, support.type.property-name, \
         support.variable.property, variable.object.property, variable.other.object.property, \
         variable.other.member, variable.other.property, markup.heading, \
         meta.mapping.key.json string",
        Token::Constant,
    ),
    // Operators that are words read as keywords.
    (
        "keyword.operator.word, keyword.operator.expression, keyword.operator.new, \
         keyword.operator.logical.python",
        Token::Keyword,
    ),
    (
        "entity.name.function, support.function, variable.function, entity.name.macro, \
         support.macro",
        Token::Function,
    ),
    (
        "entity.name.class, entity.name.struct, entity.name.enum, entity.name.trait, \
         entity.name.type, entity.name.impl, entity.name.interface, entity.name.union, \
         entity.name.table, entity.other.inherited-class, support.class, support.type",
        Token::Class,
    ),
    ("entity.name.tag, entity.name.tag support.class", Token::Tag),
    ("markup.inserted", Token::Added),
    ("markup.deleted", Token::Removed),
    // Colons and question marks in types, and code inside a string.
    (
        "keyword.operator.type.annotation, keyword.operator.optional, meta.interpolation, \
         meta.template.expression",
        Token::Plain,
    ),
];

fn syntax_set() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(two_face::syntax::extra_newlines)
}

/// A highlighter whose "colours" are indices into [`Token::ALL`].
fn highlighter() -> &'static Highlighter<'static> {
    static THEME: OnceLock<Theme> = OnceLock::new();
    static HIGHLIGHTER: OnceLock<Highlighter<'static>> = OnceLock::new();
    let index = |token: Token| Color {
        r: token as u8,
        g: 0,
        b: 0,
        a: 0,
    };
    let theme = THEME.get_or_init(|| Theme {
        settings: ThemeSettings {
            foreground: Some(index(Token::Plain)),
            ..Default::default()
        },
        scopes: SCOPES
            .iter()
            .filter_map(|(scope, token)| {
                Some(ThemeItem {
                    scope: ScopeSelectors::from_str(scope).ok()?,
                    style: StyleModifier {
                        foreground: Some(index(*token)),
                        ..Default::default()
                    },
                })
            })
            .collect(),
        ..Default::default()
    });
    HIGHLIGHTER.get_or_init(|| Highlighter::new(theme))
}

/// The grammar for a language name or a file extension.
fn find_syntax(lang: &str) -> Option<&'static SyntaxReference> {
    let trimmed = lang.trim();
    if trimmed.is_empty() {
        return None;
    }
    thread_local! {
        static CACHE: RefCell<HashMap<String, Option<&'static SyntaxReference>>> =
            RefCell::new(HashMap::new());
    }
    CACHE.with(|cache| {
        if let Some(&cached) = cache.borrow().get(trimmed) {
            return cached;
        }
        let lower = trimmed.to_ascii_lowercase();
        fn syntax_alias(name: &str) -> &str {
            match name {
                // Covers plain JavaScript and its JSX as well, in the same colours.
                "js" | "jsx" | "mjs" | "cjs" | "javascript" => "tsx",
                "mts" | "cts" => "ts",
                "python3" | "python2" | "py3" | "starlark" | "bzl" | "bazel" => "py",
                "shell" | "shellscript" | "console" | "dotenv" | "env" | "ash" | "dash"
                | "ksh" | "bash-session" | "sh-session" => "sh",
                "just" | "justfile" => "Makefile",
                "containerfile" => "dockerfile",
                "jsonc" | "json5" | "jsonl" | "ndjson" => "json",
                "golang" => "go",
                "csharp" | "c#" => "cs",
                "patch" => "diff",
                "pgsql" | "postgresql" | "mysql" | "sqlite" | "plsql" => "sql",
                "mdx" => "md",
                other => other,
            }
        }
        let token = syntax_alias(lower.as_str());
        let found = syntax_set().find_syntax_by_token(token).or_else(|| {
            // Handle Pandoc `{.rust}` / `.rust`, HTML `language-rust`, and fenced metadata like `rust,no_run` or `ts:app.ts`.
            let stripped = lower
                .trim_start_matches('{')
                .trim_end_matches('}')
                .trim_start_matches('.');
            let stripped = stripped
                .strip_prefix("language-")
                .or_else(|| stripped.strip_prefix("lang-"))
                .unwrap_or(stripped);
            let base = stripped.split([':', ',', ' ']).next().filter(|s| !s.is_empty())?;
            syntax_set().find_syntax_by_token(syntax_alias(base))
        });
        let mut map = cache.borrow_mut();
        if map.len() >= 128 {
            map.clear();
        }
        map.insert(trimmed.to_owned(), found);
        found
    })
}

/// Whether `lang` has a known syntax grammar.
pub fn has_syntax(lang: &str) -> bool {
    find_syntax(lang).is_some()
}

/// Inline word-diff highlight fill derived from `accent` for the active palette.
pub fn diff_word_bg(p: &Palette, accent: Color32) -> Color32 {
    // Bright text needs a darker fill for its contrast.
    let share = if p.high_contrast { 0.2 } else if p.dark { 0.28 } else { 0.22 };
    accent.gamma_multiply(share)
}

/// Contrast-checked syntax token colours for a diff row and its inline word-diff span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffColors {
    pub row: [Color32; Token::ALL.len()],
    pub word: [Color32; Token::ALL.len()],
    pub word_bg: Color32,
    /// Whether some tokens are bold.
    pub weighted: bool,
}

/// The font of `token` in a theme that is `weighted`. A bold letter is as wide as a regular one.
pub(crate) fn token_font(font: &egui::FontId, token: Token, weighted: bool) -> egui::FontId {
    if weighted && crate::eink::is_bold(token) { mono_font::face(font.size, true, false) } else { font.clone() }
}

impl DiffColors {
    /// Computes readable token colours over `surface`, blended with `row_bg` and the stronger
    /// inline word-diff highlight derived from `accent`.
    pub fn new(p: &Palette, surface: Color32, row_bg: Color32, accent: Color32) -> Self {
        let row_surface = if row_bg == Color32::TRANSPARENT {
            surface
        } else {
            surface.blend(row_bg)
        };
        let word_bg = if accent == Color32::TRANSPARENT {
            Color32::TRANSPARENT
        } else {
            diff_word_bg(p, accent)
        };
        let word_surface = if word_bg == Color32::TRANSPARENT {
            row_surface
        } else {
            row_surface.blend(word_bg)
        };
        let mut row = [p.foreground; Token::ALL.len()];
        let mut word = [p.foreground; Token::ALL.len()];
        for (i, token) in Token::ALL.iter().enumerate() {
            let base = token.color(p);
            row[i] = p.status_text(base, row_surface);
            word[i] = p.status_text(base, word_surface);
        }
        Self { row, word, word_bg, weighted: p.eink }
    }
}

/// The grammars in use, and the window that waits for one.
struct Grammars {
    ready: BTreeMap<&'static str, bool>,
    waiting: Option<egui::Context>,
}

fn grammars() -> MutexGuard<'static, Grammars> {
    static GRAMMARS: Mutex<Grammars> = Mutex::new(Grammars {
        ready: BTreeMap::new(),
        waiting: None,
    });
    GRAMMARS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether code in `lang` can be coloured without a pause. If not, `ctx` repaints once it can.
pub fn is_ready(lang: &str, code: &str, ctx: &egui::Context) -> bool {
    prepare(lang, code, Some(ctx))
}

/// Loads the grammar for `lang` unless that was done before, and returns whether it is loaded. The
/// first use of a grammar compiles its patterns, for up to 0.3 s. A thread does that by colouring
/// `code`.
pub fn prepare(lang: &str, code: &str, waiting: Option<&egui::Context>) -> bool {
    let Some(name) = find_syntax(lang).map(|syntax| syntax.name.as_str()) else {
        return true;
    };
    thread_local! {
        static READY_LOCAL: RefCell<HashSet<&'static str>> = RefCell::new(HashSet::new());
    }
    if READY_LOCAL.with(|set| set.borrow().contains(name)) {
        return true;
    }
    let mut list = grammars();
    let known = list.ready.get(name).copied();
    if known == Some(true) {
        drop(list);
        READY_LOCAL.with(|set| set.borrow_mut().insert(name));
        return true;
    }
    if let Some(ctx) = waiting {
        list.waiting = Some(ctx.clone());
    }
    if known == Some(false) {
        return false;
    }
    list.ready.insert(name, false);
    drop(list);
    // Only clone the lines that the warmup thread actually highlights.
    let sample_end = code
        .match_indices('\n')
        .nth(SAMPLE_LINES.saturating_sub(1))
        .map_or(code.len(), |(at, _)| at + 1);
    let (lang, sample) = (lang.to_owned(), code[..sample_end].to_owned());
    let spawned = std::thread::Builder::new()
        .name("hexu-grammar".into())
        .spawn(move || {
            crate::perf::lower_worker_thread_priority();
            if let Some(mut highlighter) = LineHighlighter::new(&lang) {
                for line in sample.lines().take(SAMPLE_LINES) {
                    highlighter.next_line(line);
                }
            }
            let mut list = grammars();
            list.ready.insert(name, true);
            let waiting = list.waiting.clone();
            drop(list);
            if let Some(ctx) = waiting {
                ctx.request_repaint();
            }
        });
    if spawned.is_err() {
        grammars().ready.insert(name, true);
    }
    false
}

#[cfg(test)]
thread_local! {
    /// How many lines this thread looked for tokens in.
    pub static LINES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Token and byte span within its line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
    pub token: Token,
}

/// Finds the tokens of one file or code block, line by line from the start.
#[derive(Clone, Debug)]
pub struct LineHighlighter {
    parse: ParseState,
    highlight: HighlightState,
    /// The grammar leaves the names of types plain.
    finds_types: bool,
    line: String,
}

impl LineHighlighter {
    /// `lang` is a language name, as after a code fence, or a file extension.
    pub fn new(lang: &str) -> Option<Self> {
        let syntax = find_syntax(lang)?;
        Some(Self {
            parse: ParseState::new(syntax),
            highlight: HighlightState::new(highlighter(), ScopeStack::new()),
            finds_types: matches!(
                syntax.name.as_str(),
                "Rust" | "C" | "C++" | "Swift" | "Kotlin" | "Zig"
            ),
            line: String::new(),
        })
    }

    /// The tokens of the next line, given without its line break. Plain text gets no span.
    pub fn next_line(&mut self, line: &str) -> Vec<Span> {
        if line.len() > MAX_LINE {
            return Vec::new();
        }
        #[cfg(test)]
        LINES.set(LINES.get() + 1);
        self.line.clear();
        self.line.push_str(line);
        self.line.push('\n');
        let Ok(changes) = self.parse.parse_line(&self.line, syntax_set()) else {
            return Vec::new();
        };
        let mut spans: Vec<Span> = Vec::new();
        let tokens =
            RangedHighlightIterator::new(&mut self.highlight, &changes, &self.line, highlighter());
        for (style, _, range) in tokens {
            let range = range.start..range.end.min(line.len());
            let token = Token::ALL
                .get(usize::from(style.foreground.r))
                .copied()
                .unwrap_or(Token::Plain);
            if range.is_empty() {
                continue;
            }
            if token == Token::Plain {
                if self.finds_types {
                    add_types(line, range, &mut spans);
                }
                continue;
            }
            match spans.last_mut() {
                Some(last) if last.token == token && last.range.end == range.start => {
                    last.range.end = range.end;
                }
                _ => spans.push(Span { range, token }),
            }
        }
        spans
    }
}

/// The tokens of the lines of a code block, from its first one on.
#[derive(Clone, Debug, Default)]
pub struct Tokens {
    spans: Vec<Span>,
    /// Where the spans of each line end.
    ends: Vec<usize>,
}

impl Tokens {
    pub fn push(&mut self, spans: Vec<Span>) {
        self.spans.extend(spans);
        self.ends.push(self.spans.len());
    }

    /// How many lines it holds.
    pub fn len(&self) -> usize {
        self.ends.len()
    }

    /// The tokens of line `at`, counted from 0.
    pub fn line(&self, at: usize) -> &[Span] {
        let start = at.checked_sub(1).map_or(0, |before| self.ends[before]);
        &self.spans[start..self.ends[at]]
    }
}

/// The tokens of code by grammar and text.
type Found = HashMap<&'static str, HashMap<Box<str>, Arc<Tokens>>>;

/// Drops what was not asked for since `KEPT_CODE` of other code came.
#[derive(Default)]
struct Store {
    new: Found,
    old: Found,
    bytes: usize,
}

impl Store {
    fn get(&mut self, grammar: &'static str, code: &str) -> Option<Arc<Tokens>> {
        if let Some(tokens) = self.new.get(grammar).and_then(|all| all.get(code)) {
            return Some(Arc::clone(tokens));
        }
        let (code, tokens) = self.old.get_mut(grammar)?.remove_entry(code)?;
        self.put(grammar, code, Arc::clone(&tokens));
        Some(tokens)
    }

    fn put(&mut self, grammar: &'static str, code: Box<str>, tokens: Arc<Tokens>) {
        if code.len() > KEPT_CODE {
            return;
        }
        self.bytes += code.len();
        if self.bytes > KEPT_CODE {
            self.bytes = code.len();
            self.old = std::mem::take(&mut self.new);
        }
        self.new.entry(grammar).or_default().insert(code, tokens);
    }
}

fn store() -> MutexGuard<'static, Store> {
    static STORE: LazyLock<Mutex<Store>> = LazyLock::new(Mutex::default);
    STORE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The tokens of `code`, from before if it was seen lately. `None` without a grammar for `lang`.
pub fn tokens(lang: &str, code: &str) -> Option<Arc<Tokens>> {
    let grammar = find_syntax(lang)?.name.as_str();
    if let Some(tokens) = store().get(grammar, code) {
        return Some(tokens);
    }
    let mut highlighter = LineHighlighter::new(lang)?;
    let mut tokens = Tokens::default();
    for line in code.split('\n') {
        tokens.push(highlighter.next_line(line));
    }
    let tokens = Arc::new(tokens);
    store().put(grammar, code.into(), Arc::clone(&tokens));
    Some(tokens)
}

/// Adds the words of a plain `range` that are spelled like the name of a type.
fn add_types(line: &str, range: Range<usize>, spans: &mut Vec<Span>) {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut rest = range.start;
    while let Some(offset) = line[rest..range.end].find(is_word) {
        let start = rest + offset;
        let end = line[start..range.end]
            .find(|c| !is_word(c))
            .map_or(range.end, |len| start + len);
        rest = end;
        let word = &line[start..end];
        if word.starts_with(char::is_uppercase) && word.contains(char::is_lowercase) {
            spans.push(Span {
                range: start..end,
                token: Token::Class,
            });
        }
    }
}

/// Appends `line` to `job`, each span in its colour and the rest plain.
pub fn append_line(
    job: &mut LayoutJob,
    line: &str,
    spans: &[Span],
    format: &TextFormat,
    p: &Palette,
) {
    let mut append = |text: &str, token: Token| {
        if !text.is_empty() {
            let color = token.color(p);
            let font_id = token_font(&format.font_id, token, p.eink);
            job.append(text, 0.0, TextFormat { font_id, color, ..format.clone() });
        }
    };
    let mut end = 0;
    for span in spans {
        let start = span.range.start.max(end).min(line.len());
        let stop = span.range.end.min(line.len());
        if start >= stop || !line.is_char_boundary(start) || !line.is_char_boundary(stop) {
            continue;
        }
        append(&line[end..start], Token::Plain);
        append(&line[start..stop], span.token);
        end = stop;
    }
    append(&line[end..], Token::Plain);
}

/// Appends a diff `line` to `job`, compositing syntax token colours with an optional inline
/// word-diff highlight range while keeping WCAG AA contrast on every theme surface.
pub fn append_diff_line(
    job: &mut LayoutJob,
    line: &str,
    spans: &[Span],
    word_hl: Option<Range<usize>>,
    format: &TextFormat,
    colors: &DiffColors,
) {
    let hl = word_hl.filter(|r| {
        r.start < r.end
            && r.end <= line.len()
            && line.is_char_boundary(r.start)
            && line.is_char_boundary(r.end)
            && colors.word_bg != Color32::TRANSPARENT
    });
    let mut emit = |range: Range<usize>, token: Token| {
        if range.is_empty() {
            return;
        }
        let bold;
        let format = if colors.weighted {
            bold = TextFormat { font_id: token_font(&format.font_id, token, true), ..format.clone() };
            &bold
        } else {
            format
        };
        let Some(hl) = hl.as_ref() else {
            job.append(
                &line[range],
                0.0,
                TextFormat {
                    color: colors.row[token as usize],
                    ..format.clone()
                },
            );
            return;
        };
        let before = range.start..range.end.min(hl.start);
        if !before.is_empty() {
            job.append(
                &line[before],
                0.0,
                TextFormat {
                    color: colors.row[token as usize],
                    ..format.clone()
                },
            );
        }
        let overlap = range.start.max(hl.start)..range.end.min(hl.end);
        if !overlap.is_empty() {
            let left = if overlap.start == hl.start { 3 } else { 0 };
            let right = if overlap.end == hl.end { 3 } else { 0 };
            job.append(
                &line[overlap],
                0.0,
                TextFormat {
                    color: colors.word[token as usize],
                    background: colors.word_bg,
                    background_corner_radius: egui::CornerRadius {
                        nw: left,
                        sw: left,
                        ne: right,
                        se: right,
                    },
                    ..format.clone()
                },
            );
        }
        let after = range.start.max(hl.end)..range.end;
        if !after.is_empty() {
            job.append(
                &line[after],
                0.0,
                TextFormat {
                    color: colors.row[token as usize],
                    ..format.clone()
                },
            );
        }
    };
    if line.is_empty() {
        job.append(
            "",
            0.0,
            TextFormat {
                color: colors.row[0],
                ..format.clone()
            },
        );
        return;
    }
    let mut cursor = 0;
    for span in spans {
        let start = span.range.start.max(cursor).min(line.len());
        let end = span.range.end.min(line.len());
        if start >= end || !line.is_char_boundary(start) || !line.is_char_boundary(end) {
            continue;
        }
        if cursor < start {
            emit(cursor..start, Token::Plain);
        }
        emit(start..end, span.token);
        cursor = end;
    }
    if cursor < line.len() {
        emit(cursor..line.len(), Token::Plain);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{ThemeKind, contrast};

    fn tokens(lang: &str, code: &str) -> Vec<(String, Token)> {
        let mut highlighter = LineHighlighter::new(lang).expect("a grammar");
        code.lines()
            .flat_map(|line| {
                let spans = highlighter.next_line(line);
                spans
                    .into_iter()
                    .map(|s| (line[s.range].to_owned(), s.token))
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn token_of(lang: &str, code: &str, word: &str) -> Token {
        tokens(lang, code)
            .into_iter()
            .find(|(text, _)| text.contains(word))
            .map_or(Token::Plain, |(_, token)| token)
    }

    #[test]
    fn tokens_of_a_block_are_those_of_its_lines_and_are_found_once() {
        let code = "/* one\n two */\n\nfn next(cart: &Cart) -> bool { true }\n\"open\n text\"";
        for (lang, code) in [("rust", code.to_owned()), ("py", code.to_owned()), ("rust", format!("{code}\n"))] {
            let mut highlighter = LineHighlighter::new(lang).expect("a grammar");
            let lines: Vec<_> = code.split('\n').map(|line| highlighter.next_line(line)).collect();
            LINES.set(0);
            let found = super::tokens(lang, &code).expect("a grammar");
            assert_eq!(LINES.get(), lines.len(), "each text and grammar has its own tokens");
            for (at, line) in lines.iter().enumerate() {
                assert_eq!(found.line(at), line, "{lang} line {at}");
            }
            assert!(Arc::ptr_eq(&found, &super::tokens(lang, &code).unwrap()));
            assert_eq!(LINES.get(), lines.len());
        }
        assert!(super::tokens("no such language", "a").is_none());
    }

    #[test]
    fn the_store_drops_code_that_is_no_longer_shown() {
        let mut store = Store::default();
        let code = |i: usize| format!("{}{i}", " ".repeat(KEPT_CODE / 4));
        for i in 0..40 {
            store.put("Rust", code(i).into(), Arc::default());
            assert!(store.get("Rust", &code(0)).is_some(), "code in use stays, after {i}");
            let held: usize = [&store.new, &store.old].iter().flat_map(|all| all.values()).map(HashMap::len).sum();
            assert!(held <= 9, "{held} blocks after {i}");
        }
        assert!(store.get("Rust", &code(20)).is_none());
        assert!(store.get("Python", &code(0)).is_none());
    }

    #[test]
    fn every_scope_selector_parses() {
        for (scope, _) in SCOPES {
            assert!(ScopeSelectors::from_str(scope).is_ok(), "{scope}");
        }
        for (i, token) in Token::ALL.iter().enumerate() {
            assert_eq!(*token as usize, i);
        }
    }

    #[test]
    fn code_gets_its_tokens() {
        let rust = "pub fn next(cart: &Cart) -> bool { cart.is_empty(\"a\", 3) } // done";
        assert_eq!(token_of("rust", rust, "pub"), Token::Keyword);
        assert_eq!(token_of("rust", rust, "next"), Token::Function);
        assert_eq!(token_of("rs", rust, "Cart"), Token::Class);
        assert_eq!(token_of("rs", rust, "\"a\""), Token::Text);
        assert_eq!(token_of("rs", rust, "3"), Token::Constant);
        assert_eq!(token_of("rs", rust, "done"), Token::Comment);
        assert_eq!(token_of("toml", "[package]\nname = \"a\" # b", "\"a\""), Token::Text);
        assert_eq!(token_of("json", "{\"key\": \"value\"}", "key"), Token::Constant);
        assert_eq!(token_of("json", "{\"key\": \"value\"}", "value"), Token::Text);
        assert_eq!(token_of("diff", "+new\n-old", "new"), Token::Added);
    }

    #[test]
    fn typescript_keeps_its_tokens_after_a_type() {
        let code = "export async function total(cart: Cart): number {\n  const n = 3;\n}";
        for (word, token) in [
            ("async", Token::Keyword),
            ("total", Token::Function),
            ("Cart", Token::Class),
            ("number", Token::Keyword),
            ("const", Token::Keyword),
            ("3", Token::Constant),
        ] {
            assert_eq!(token_of("ts", code, word), token, "{word}");
        }
        assert_eq!(token_of("js", "const a = <Foo bar=\"x\" />;", "Foo"), Token::Tag);
    }

    #[test]
    fn a_grammar_is_prepared_once_and_away_from_the_caller() {
        let ctx = egui::Context::default();
        assert!(is_ready("no such language", "a", &ctx));
        assert!(!is_ready("lua", "local a = 1", &ctx));
        let start = crate::time::Instant::now();
        while !is_ready("lua", "", &ctx) {
            assert!(start.elapsed().as_secs() < 30);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn a_comment_can_span_lines() {
        let spans = tokens("rust", "/* one\ntwo\n*/ let x = 1;");
        assert_eq!(spans[1], ("two".to_owned(), Token::Comment));
        assert!(spans.contains(&("let".to_owned(), Token::Keyword)));
    }

    #[test]
    fn spans_stay_inside_their_line() {
        let line = "let é = \"ü\"; // ünïcode Ébène";
        let mut highlighter = LineHighlighter::new("rust").expect("a grammar");
        let spans = highlighter.next_line(line);
        let mut job = LayoutJob::default();
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        append_line(&mut job, line, &spans, &TextFormat::default(), &p);
        assert_eq!(job.text, line);
        assert!(highlighter.next_line(&"x".repeat(MAX_LINE + 1)).is_empty());
    }

    #[test]
    fn tokens_are_readable_in_every_theme() {
        for kind in ThemeKind::ALL {
            let p = Palette::for_theme(kind);
            let min = p.least_contrast();
            // Code blocks and previews paint raw tokens on surface0, surface1, and block_fill.
            // High Contrast themes also guarantee 7:1 on surface2.
            let mut surfaces = vec![p.surface0, p.surface1, p.block_fill()];
            if p.high_contrast {
                surfaces.push(p.on_card().surface2);
            }
            for surface in surfaces {
                for token in Token::ALL {
                    let ratio = contrast(token.color(&p), surface);
                    assert!(
                        ratio >= min,
                        "{kind:?} {token:?} on {surface:?}: {ratio:.2} < {min}"
                    );
                }
            }
            // Dedicated syntax hues also meet AA on surface2 across all themes.
            let s2 = p.on_card().surface2;
            for token in [
                Token::Plain,
                Token::Keyword,
                Token::Text,
                Token::Constant,
                Token::Function,
                Token::Class,
                Token::Tag,
            ] {
                let ratio = contrast(token.color(&p), s2);
                assert!(
                    ratio >= min,
                    "{kind:?} {token:?} on surface2 {s2:?}: {ratio:.2} < {min}"
                );
            }
        }
        let macos9 = Palette::for_theme(ThemeKind::MacOs9);
        assert_ne!(
            Token::Keyword.color(&macos9),
            Token::Function.color(&macos9),
            "Mac OS 9 keywords and functions should remain visually distinct"
        );
    }

    #[test]
    fn language_aliases_and_fence_metadata_resolve() {
        assert!(has_syntax("mts"));
        assert!(has_syntax("cts"));
        assert!(has_syntax("jsonl"));
        assert!(has_syntax("ndjson"));
        assert!(has_syntax("dotenv"));
        assert!(has_syntax("shellscript"));
        assert!(has_syntax("justfile"));
        assert!(has_syntax("starlark"));
        assert!(has_syntax("bazel"));
        assert!(has_syntax("patch"));
        assert!(has_syntax("pgsql"));
        assert!(has_syntax("sqlite"));
        assert!(has_syntax("mdx"));
        assert!(has_syntax("py3"));
        assert!(has_syntax("c#"));
        assert!(has_syntax("rust,no_run"));
        assert!(has_syntax("ts:src/app.ts"));
        assert!(has_syntax("{.rust}"));
        assert!(has_syntax("{.language-rust}"));
        assert!(has_syntax("language-ts"));
        assert!(has_syntax(".ts"));
        assert!(!has_syntax("no_such_lang,meta"));
    }

    #[test]
    fn oversized_code_does_not_evict_cached_tokens() {
        let mut store = Store::default();
        store.put("Rust", "fn kept() {}".into(), Arc::default());
        let huge = "x".repeat(KEPT_CODE + 16);
        store.put("Rust", huge.clone().into(), Arc::default());
        assert!(store.get("Rust", "fn kept() {}").is_some());
        assert!(store.get("Rust", &huge).is_none());
    }

    #[test]
    fn append_line_ignores_out_of_bounds_or_non_boundary_spans() {
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let line = "éx";
        let spans = [
            Span { range: 1..2, token: Token::Keyword }, // mid-UTF-8 char
            Span { range: 0..100, token: Token::Function }, // past end
        ];
        let mut job = LayoutJob::default();
        append_line(&mut job, line, &spans, &TextFormat::default(), &p);
        assert_eq!(job.text, line);
    }
}
