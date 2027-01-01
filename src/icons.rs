use crate::theme::contrast;
use egui::Color32;

/// The least contrast of a coloured icon with a light surface, and with a dark one.
const LIGHT_CONTRAST: f32 = 2.4;
const DARK_CONTRAST: f32 = 3.0;
/// The surface of a usual dark theme, and the brightest part of the Vista Aero backdrop.
const DARK_SURFACE: Color32 = Color32::from_rgb(0x1E, 0x1E, 0x1E);
const GLASS_SURFACE: Color32 = Color32::from_rgb(0x1F, 0x5C, 0x68);

/// What a file icon lies on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Under {
    Light,
    Dark,
    /// The backdrop of the dark glass theme.
    Glass,
}

fastframe_icons::icons! {
    /// Lucide interface icons and provider marks, drawn in white and tinted at paint time.
    pub enum Icon {
        prefix: "hexu-icon-",
        directory: "../assets/icons/",
        Activity => "lucide/activity",
        Archive => "lucide/archive",
        ArrowDown => "lucide/arrow-down",
        ArrowLeft => "lucide/arrow-left",
        ArrowLeftRight => "lucide/arrow-left-right",
        ArrowRight => "lucide/arrow-right",
        ArrowRightLeft => "lucide/arrow-right-left",
        ArrowUp => "lucide/arrow-up",
        Bell => "lucide/bell",
        BellDot => "lucide/bell-dot",
        BellOff => "lucide/bell-off",
        Blocks => "lucide/blocks",
        BookOpen => "lucide/book-open",
        Bot => "lucide/bot",
        Brain => "lucide/brain",
        BrushCleaning => "lucide/brush-cleaning",
        Bug => "lucide/bug",
        CalendarDays => "lucide/calendar-days",
        Check => "lucide/check",
        ChevronDown => "lucide/chevron-down",
        ChevronLeft => "lucide/chevron-left",
        ChevronRight => "lucide/chevron-right",
        ChevronUp => "lucide/chevron-up",
        Circle => "lucide/circle",
        CircleAlert => "lucide/circle-alert",
        CircleArrowUp => "lucide/circle-arrow-up",
        CircleCheck => "lucide/circle-check",
        CircleDot => "lucide/circle-dot",
        CirclePause => "lucide/circle-pause",
        CirclePlay => "lucide/circle-play",
        CircleQuestionMark => "lucide/circle-question-mark",
        CircleStop => "lucide/circle-stop",
        CircleUserRound => "lucide/circle-user-round",
        CircleX => "lucide/circle-x",
        ClipboardPaste => "lucide/clipboard-paste",
        Clock => "lucide/clock",
        Cloud => "lucide/cloud",
        Columns2 => "lucide/columns-2",
        Copy => "lucide/copy",
        Cpu => "lucide/cpu",
        Database => "lucide/database",
        Disc3 => "lucide/disc-3",
        Ellipsis => "lucide/ellipsis",
        ExternalLink => "lucide/external-link",
        Eye => "lucide/eye",
        File => "lucide/file",
        FileDiff => "lucide/file-diff",
        FileText => "lucide/file-text",
        Folder => "lucide/folder",
        FolderGit2 => "lucide/folder-git-2",
        FolderOpen => "lucide/folder-open",
        FolderOutput => "lucide/folder-output",
        FolderPen => "lucide/folder-pen",
        FolderPlus => "lucide/folder-plus",
        Gauge => "lucide/gauge",
        ChartColumn => "lucide/chart-column",
        GitBranch => "lucide/git-branch",
        GitFork => "lucide/git-fork",
        GitMerge => "lucide/git-merge",
        GitPullRequest => "lucide/git-pull-request",
        GitPullRequestClosed => "lucide/git-pull-request-closed",
        GitPullRequestDraft => "lucide/git-pull-request-draft",
        Globe => "lucide/globe",
        Gpu => "lucide/gpu",
        GripVertical => "lucide/grip-vertical",
        Group => "lucide/group",
        HardDrive => "lucide/hard-drive",
        Hive => "hive",
        Hourglass => "lucide/hourglass",
        Image => "lucide/image",
        ImageOff => "lucide/image-off",
        Import => "lucide/import",
        Info => "lucide/info",
        /// The mark of an issue on GitHub.
        Issue => "lucide/circle-dot",
        KeyRound => "lucide/key-round",
        Keyboard => "lucide/keyboard",
        LayoutGrid => "lucide/layout-grid",
        Leaf => "lucide/leaf",
        Link => "lucide/link",
        ListChecks => "lucide/list-checks",
        ListChevronsDownUp => "lucide/list-chevrons-down-up",
        ListChevronsUpDown => "lucide/list-chevrons-up-down",
        ListCollapse => "lucide/list-collapse",
        ListFilter => "lucide/list-filter",
        ListOrdered => "lucide/list-ordered",
        Lock => "lucide/lock",
        LogIn => "lucide/log-in",
        LogOut => "lucide/log-out",
        Maximize2 => "lucide/maximize-2",
        MemoryStick => "lucide/memory-stick",
        MessageCircleQuestionMark => "lucide/message-circle-question-mark",
        MessageSquare => "lucide/message-square",
        MicVocal => "lucide/mic-vocal",
        Microchip => "lucide/microchip",
        Minimize2 => "lucide/minimize-2",
        Minus => "lucide/minus",
        Monitor => "lucide/monitor",
        Network => "lucide/network",
        Palette => "lucide/palette",
        PanelLeft => "lucide/panel-left",
        PanelRight => "lucide/panel-right",
        Pause => "lucide/pause",
        Pencil => "lucide/pencil",
        Pilcrow => "lucide/pilcrow",
        Pin => "lucide/pin",
        PinOff => "lucide/pin-off",
        Play => "lucide/play",
        Plug => "lucide/plug",
        Plus => "lucide/plus",
        Puzzle => "lucide/puzzle",
        Quote => "lucide/quote",
        RefreshCw => "lucide/refresh-cw",
        RotateCcw => "lucide/rotate-ccw",
        Route => "lucide/route",
        Rows2 => "lucide/rows-2",
        Scissors => "lucide/scissors",
        Search => "lucide/search",
        Server => "lucide/server",
        Settings => "lucide/settings",
        ShieldCheck => "lucide/shield-check",
        ShieldQuestionMark => "lucide/shield-question-mark",
        SlidersHorizontal => "lucide/sliders-horizontal",
        Smartphone => "lucide/smartphone",
        Sparkles => "lucide/sparkles",
        Star => "lucide/star",
        SquareDot => "lucide/square-dot",
        SquareKanban => "lucide/square-kanban",
        SquareMinus => "lucide/square-minus",
        SquarePen => "lucide/square-pen",
        SquarePlus => "lucide/square-plus",
        SquareSlash => "lucide/square-slash",
        SquareTerminal => "lucide/square-terminal",
        Summary => "lucide/summary",
        Sunrise => "lucide/sunrise",
        Swords => "lucide/swords",
        Target => "lucide/target",
        TextWrap => "lucide/text-wrap",
        TimerReset => "lucide/timer-reset",
        Trash => "lucide/trash",
        TriangleAlert => "lucide/triangle-alert",
        Type => "lucide/type",
        Volume2 => "lucide/volume-2",
        VolumeX => "lucide/volume-x",
        Undo2 => "lucide/undo-2",
        Unlink => "lucide/unlink",
        Users => "lucide/users",
        Wallet => "lucide/wallet",
        Waypoints => "lucide/waypoints",
        Wrench => "lucide/wrench",
        X => "lucide/x",
        Zap => "lucide/zap",
        BrandAntigravity => "brands/antigravity",
        BrandClaude => "brands/claude",
        BrandCursor => "brands/cursor",
        BrandCopilot => "brands/githubcopilot",
        BrandGemini => "brands/googlegemini",
        BrandGrok => "brands/grok",
        BrandMicroagent => "brands/microagent",
        BrandMistral => "brands/mistralai",
        BrandMuse => "brands/muse",
        BrandOpenAi => "brands/openai",
        BrandOpenCode => "brands/opencode",
        BrandPi => "brands/pi",
        BrandQwen => "brands/qwen",
        BrandZai => "brands/zai",
    }
}

fastframe_icons::icons! {
    /// Provider and model-family marks painted in their brand colours.
    pub enum BrandIcon {
        prefix: "hexu-brand-icon-",
        directory: "../assets/icons/brands-color/",
        Antigravity => "antigravity",
        Claude => "claude",
        Cursor => "cursor",
        Copilot => "githubcopilot",
        Gemini => "googlegemini",
        Grok => "grok",
        Microagent => "microagent",
        Mistral => "mistralai",
        Muse => "muse",
        OpenAi => "openai",
        OpenCode => "opencode",
        Pi => "pi",
        Qwen => "qwen",
        Zai => "zai",
    }
}

fastframe_icons::icons! {
    /// Material file-type icons, painted in their own colours.
    pub enum FileIcon {
        prefix: "hexu-file-icon-",
        directory: "../assets/icons/files/",
        Astro => "astro",
        C => "c",
        Clojure => "clojure",
        Console => "console",
        Cpp => "cpp",
        Csharp => "csharp",
        Css => "css",
        Dart => "dart",
        Database => "database",
        Docker => "docker",
        Document => "document",
        Elixir => "elixir",
        Erlang => "erlang",
        File => "file",
        Git => "git",
        Go => "go",
        Gradle => "gradle",
        Graphql => "graphql",
        Groovy => "groovy",
        H => "h",
        Haskell => "haskell",
        Hcl => "hcl",
        Hpp => "hpp",
        Html => "html",
        Image => "image",
        Java => "java",
        Javascript => "javascript",
        Json => "json",
        Kotlin => "kotlin",
        Less => "less",
        Lock => "lock",
        Log => "log",
        Lua => "lua",
        Makefile => "makefile",
        Markdown => "markdown",
        Nix => "nix",
        Ocaml => "ocaml",
        Php => "php",
        Python => "python",
        R => "r",
        React => "react",
        ReactTs => "react_ts",
        Ruby => "ruby",
        Rust => "rust",
        Sass => "sass",
        Scala => "scala",
        Settings => "settings",
        Svelte => "svelte",
        Svg => "svg",
        Swift => "swift",
        Terraform => "terraform",
        Toml => "toml",
        Typescript => "typescript",
        Vue => "vue",
        Webassembly => "webassembly",
        Xml => "xml",
        Yaml => "yaml",
        Zig => "zig",
    }
}

impl Icon {
    /// The mark of an agent provider, or a generic agent glyph when it has none.
    pub fn for_provider(provider: &str) -> Self {
        let p = provider.to_ascii_lowercase();
        let has = |needle: &str| p.contains(needle);
        if has("claude") || has("anthropic") {
            Self::BrandClaude
        } else if has("opencode") {
            Self::BrandOpenCode
        } else if has("copilot") {
            Self::BrandCopilot
        } else if has("gemini") {
            Self::BrandGemini
        } else if has("cursor") {
            Self::BrandCursor
        } else if has("qwen") {
            Self::BrandQwen
        } else if has("mistral") {
            Self::BrandMistral
        } else if p == "pi" {
            Self::BrandPi
        } else if has("codex") || has("openai") {
            Self::BrandOpenAi
        } else if has("antigravity") {
            Self::BrandAntigravity
        } else if has("grok") {
            Self::BrandGrok
        } else if has("microagent") {
            Self::BrandMicroagent
        } else if has("glm") || has("zai") || has("zhipu") {
            Self::BrandZai
        } else if has("muse") {
            Self::BrandMuse
        } else {
            Self::Bot
        }
    }
}

impl BrandIcon {
    /// The coloured mark of an agent provider, or `None` when it has no brand mark.
    pub fn for_provider(provider: &str) -> Option<Self> {
        let p = provider.to_ascii_lowercase();
        let has = |needle: &str| p.contains(needle);
        if has("claude") || has("anthropic") {
            Some(Self::Claude)
        } else if has("opencode") {
            Some(Self::OpenCode)
        } else if has("copilot") {
            Some(Self::Copilot)
        } else if has("gemini") {
            Some(Self::Gemini)
        } else if has("cursor") {
            Some(Self::Cursor)
        } else if has("qwen") {
            Some(Self::Qwen)
        } else if has("mistral") {
            Some(Self::Mistral)
        } else if p == "pi" || p == "omp" {
            Some(Self::Pi)
        } else if has("codex") || has("openai") {
            Some(Self::OpenAi)
        } else if has("antigravity") {
            Some(Self::Antigravity)
        } else if has("grok") {
            Some(Self::Grok)
        } else if has("microagent") {
            Some(Self::Microagent)
        } else if has("glm") || has("zai") || has("zhipu") {
            Some(Self::Zai)
        } else if has("muse") {
            Some(Self::Muse)
        } else {
            None
        }
    }

    /// The coloured mark of a model, inferred from its id and label before falling back to its provider.
    pub fn for_model(id: &str, label: &str, provider: &str) -> Option<Self> {
        let combined = format!("{} {}", id.to_ascii_lowercase(), label.to_ascii_lowercase());
        let has = |needle: &str| combined.contains(needle);
        let has_token = |needle: &str| {
            combined
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|tok| tok == needle)
        };
        if has("claude")
            || has("anthropic")
            || has_token("opus")
            || has_token("sonnet")
            || has_token("haiku")
            || has_token("fable")
        {
            Some(Self::Claude)
        } else if has("orchestrator") {
            Some(Self::Antigravity)
        } else if has("gemini") {
            Some(Self::Gemini)
        } else if has("gpt")
            || has("codex")
            || has("openai")
            || has_token("o1")
            || has_token("o3")
            || has_token("o4")
        {
            Some(Self::OpenAi)
        } else if has("grok") || has_token("xai") {
            Some(Self::Grok)
        } else if has("mistral")
            || has("devstral")
            || has("codestral")
            || has("pixtral")
            || has("ministral")
        {
            Some(Self::Mistral)
        } else if has("qwen") {
            Some(Self::Qwen)
        } else if has("glm") || has_token("zai") || has("z.ai") || has("zhipu") {
            Some(Self::Zai)
        } else if has_token("muse") {
            Some(Self::Muse)
        } else {
            Self::for_provider(provider)
        }
    }

    /// The icon in colours that read on a dark or a light surface.
    pub fn image_on(self, dark: bool, size: f32) -> egui::Image<'static> {
        if dark {
            return self.image(Color32::WHITE, size);
        }
        let svg = std::str::from_utf8(self.bytes()).unwrap_or_default();
        egui::Image::from_bytes(format!("{}-light.svg", self.uri()), darken_pale(svg).into_bytes())
            .fit_to_exact_size(egui::Vec2::splat(size))
    }
}

impl FileIcon {
    /// The icon for a file name, matched on well-known names first and then on the extension.
    pub fn for_name(name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "dockerfile" | "containerfile" | ".dockerignore" => return Self::Docker,
            "makefile" | "justfile" => return Self::Makefile,
            ".gitignore" | ".gitattributes" | ".gitmodules" => return Self::Git,
            ".editorconfig" | ".env" => return Self::Settings,
            "license" | "licence" | "notice" | "copying" => return Self::Document,
            _ => {}
        }
        let Some((_, ext)) = lower.rsplit_once('.') else {
            return Self::File;
        };
        match ext {
            "astro" => Self::Astro,
            "bash" | "fish" | "sh" | "zsh" => Self::Console,
            "c" => Self::C,
            "cfg" | "conf" | "ini" | "properties" => Self::Settings,
            "clj" => Self::Clojure,
            "cc" | "cpp" | "cxx" => Self::Cpp,
            "cs" => Self::Csharp,
            "css" => Self::Css,
            "dart" => Self::Dart,
            "db" | "sql" | "sqlite" => Self::Database,
            "erl" => Self::Erlang,
            "ex" | "exs" => Self::Elixir,
            "avif" | "bmp" | "gif" | "ico" | "jpeg" | "jpg" | "png" | "webp" => Self::Image,
            "go" => Self::Go,
            "gql" | "graphql" => Self::Graphql,
            "gradle" => Self::Gradle,
            "groovy" => Self::Groovy,
            "h" => Self::H,
            "hcl" => Self::Hcl,
            "hpp" => Self::Hpp,
            "hs" => Self::Haskell,
            "htm" | "html" => Self::Html,
            "java" => Self::Java,
            "cjs" | "js" | "mjs" => Self::Javascript,
            "json" | "json5" | "jsonc" | "jsonl" => Self::Json,
            "jsx" => Self::React,
            "kt" | "kts" => Self::Kotlin,
            "less" => Self::Less,
            "lock" => Self::Lock,
            "log" => Self::Log,
            "lua" => Self::Lua,
            "markdown" | "md" | "mdx" => Self::Markdown,
            "ml" | "mli" => Self::Ocaml,
            "mk" => Self::Makefile,
            "nix" => Self::Nix,
            "php" => Self::Php,
            "py" | "pyi" => Self::Python,
            "r" => Self::R,
            "rb" => Self::Ruby,
            "rs" => Self::Rust,
            "sass" | "scss" => Self::Sass,
            "scala" => Self::Scala,
            "svelte" => Self::Svelte,
            "svg" => Self::Svg,
            "swift" => Self::Swift,
            "tf" => Self::Terraform,
            "toml" => Self::Toml,
            "cts" | "mts" | "ts" => Self::Typescript,
            "tsx" => Self::ReactTs,
            "txt" => Self::Document,
            "vue" => Self::Vue,
            "wasm" => Self::Webassembly,
            "xml" => Self::Xml,
            "yaml" | "yml" => Self::Yaml,
            "zig" => Self::Zig,
            _ => Self::File,
        }
    }

    /// The drawing in the colours that show on `under`.
    pub fn svg_on(self, under: Under) -> String {
        let svg = std::str::from_utf8(self.bytes()).unwrap_or_default();
        match under {
            Under::Light => darken_pale(svg),
            Under::Dark => with_contrast(svg, DARK_SURFACE, DARK_CONTRAST),
            Under::Glass => with_contrast(svg, GLASS_SURFACE, DARK_CONTRAST),
        }
    }

    pub fn image_on(self, under: Under, size: f32) -> egui::Image<'static> {
        egui::Image::from_bytes(format!("{}-{under:?}.svg", self.uri()), self.svg_on(under).into_bytes())
            .fit_to_exact_size(egui::Vec2::splat(size))
    }
}

/// Darkens the colours of an SVG that are too pale for a light surface, and keeps their hue.
pub(crate) fn darken_pale(svg: &str) -> String {
    with_contrast(svg, Color32::WHITE, LIGHT_CONTRAST)
}

/// Moves the colours of an SVG that are too close to `surface` away from it, and keeps their hue.
fn with_contrast(svg: &str, surface: Color32, least: f32) -> String {
    let lighter = contrast(surface, Color32::WHITE) > contrast(surface, Color32::BLACK);
    let mut parts = svg.split('#');
    let mut out = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let rgb = part.get(..6).and_then(|hex| u32::from_str_radix(hex, 16).ok());
        let Some(rgb) = rgb else {
            out.push('#');
            out.push_str(part);
            continue;
        };
        let [_, r, g, b] = rgb.to_be_bytes();
        let mut color = Color32::from_rgb(r, g, b);
        let mut by = 0;
        while contrast(color, surface) < least {
            by += 1;
            let [r, g, b] = [r, g, b].map(|channel: u8| {
                if lighter { channel.saturating_add(by) } else { channel.saturating_sub(by) }
            });
            color = Color32::from_rgb(r, g, b);
        }
        let [r, g, b, _] = color.to_array();
        out.push_str(&format!("#{r:02x}{g:02x}{b:02x}{}", &part[6..]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_extras::image::load_svg_bytes;

    #[test]
    fn every_icon_parses_and_paints_something() {
        let options = Default::default();
        for (uri, bytes) in Icon::ALL
            .iter()
            .map(|i| (i.uri(), i.bytes()))
            .chain(FileIcon::ALL.iter().map(|i| (i.uri(), i.bytes())))
            .chain(BrandIcon::ALL.iter().map(|i| (i.uri(), i.bytes())))
        {
            let img = load_svg_bytes(bytes, &options).unwrap_or_else(|e| panic!("{uri}: {e}"));
            assert!(img.pixels().iter().any(|px| px.a() > 0), "{uri} is blank");
        }
    }

    #[test]
    fn file_icons_show_on_every_surface() {
        for icon in FileIcon::ALL {
            for (under, surface, least) in [
                (Under::Light, Color32::WHITE, LIGHT_CONTRAST),
                (Under::Dark, DARK_SURFACE, DARK_CONTRAST),
                (Under::Glass, GLASS_SURFACE, DARK_CONTRAST),
            ] {
                let img = load_svg_bytes(icon.svg_on(under).as_bytes(), &Default::default()).unwrap();
                let solid = img.pixels().iter().filter(|px| px.a() == 255);
                let dimmest = solid.map(|px| contrast(*px, surface)).fold(f32::MAX, f32::min);
                assert!(dimmest > least - 0.1, "{icon:?} on {under:?}: {dimmest}");
            }
        }
        let g = crate::theme::GlassMaterial::vista_aero();
        for at in (0..=400).map(|i| ((i % 20) as f32 / 20.0, (i / 20) as f32 / 20.0)) {
            let backdrop = crate::ui::glass::aurora_sample(at.0, at.1, g);
            assert!(contrast(backdrop, Color32::WHITE) >= contrast(GLASS_SURFACE, Color32::WHITE), "{at:?} {backdrop:?}");
        }
        let strong = r##"<path fill="#4a87b6"/>"##;
        assert_eq!(darken_pale(strong), strong);
        assert_eq!(darken_pale(r##"<path fill="#f2d88b"/>"##), r##"<path fill="#bfa558"/>"##);
    }

    #[test]
    fn file_icons_match_names_then_extensions() {
        assert_eq!(FileIcon::for_name("Dockerfile"), FileIcon::Docker);
        assert_eq!(FileIcon::for_name("main.RS"), FileIcon::Rust);
        assert_eq!(FileIcon::for_name("archive.tar.zst"), FileIcon::File);
        assert_eq!(FileIcon::for_name("README"), FileIcon::File);
    }

    #[test]
    fn providers_fall_back_to_the_generic_agent() {
        assert_eq!(Icon::for_provider("claude-work"), Icon::BrandClaude);
        assert_eq!(Icon::for_provider("codex"), Icon::BrandOpenAi);
        assert_eq!(Icon::for_provider("pi"), Icon::BrandPi);
        assert_eq!(Icon::for_provider("microagent"), Icon::BrandMicroagent);
        assert_eq!(Icon::for_provider("glm-acp-agent"), Icon::BrandZai);
        assert_eq!(Icon::for_provider("muse"), Icon::BrandMuse);
        assert_eq!(Icon::for_provider("pipeline"), Icon::Bot);
    }

    #[test]
    fn brand_icons_resolve_model_families_and_show_on_light_surfaces() {
        assert_eq!(BrandIcon::for_model("gemini-4-neon", "Gemini Neon", "antigravity"), Some(BrandIcon::Gemini));
        assert_eq!(BrandIcon::for_model("claude-opus-5-5", "Claude Opus 5.5", "antigravity"), Some(BrandIcon::Claude));
        assert_eq!(
            BrandIcon::for_model("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", "antigravity"),
            Some(BrandIcon::Antigravity)
        );
        assert_eq!(BrandIcon::for_model("gpt-5.4", "GPT-5.4", "opencode"), Some(BrandIcon::OpenAi));
        assert_eq!(BrandIcon::for_model("glm-5.3", "GLM-5.3", "opencode"), Some(BrandIcon::Zai));
        assert_eq!(BrandIcon::for_model("glm-5.2", "GLM-5.2", "glm-acp-agent"), Some(BrandIcon::Zai));
        assert_eq!(BrandIcon::for_model("custom-local", "Custom", "opencode"), Some(BrandIcon::OpenCode));
        assert_eq!(BrandIcon::for_model("custom-local", "Custom", "microagent"), Some(BrandIcon::Microagent));
        assert_eq!(BrandIcon::for_model("custom-local", "Custom", "pipeline"), None);
        assert_eq!(BrandIcon::for_provider("muse"), Some(BrandIcon::Muse));

        for icon in BrandIcon::ALL {
            let svg = darken_pale(std::str::from_utf8(icon.bytes()).unwrap());
            let img = load_svg_bytes(svg.as_bytes(), &Default::default()).unwrap();
            let solid = img.pixels().iter().filter(|px| px.a() == 255);
            let palest = solid.map(|px| contrast(*px, Color32::WHITE)).fold(f32::MAX, f32::min);
            assert!(palest > LIGHT_CONTRAST - 0.1, "{icon:?}: {palest}");
        }
    }
}
