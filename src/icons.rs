use crate::theme::contrast;
use egui::Color32;

/// The least contrast of a coloured icon with a light surface, dark surface, E-ink, and High Contrast.
const LIGHT_CONTRAST: f32 = 2.4;
const DARK_CONTRAST: f32 = 3.0;
const EINK_CONTRAST: f32 = 3.0;
const HIGH_CONTRAST: f32 = 4.5;
/// The surface of a usual dark theme, the brightest part of the Vista Aero backdrop,
/// the darkest part of the Liquid Glass backdrop, E-ink selected sidebar paper, High Contrast
/// selected surfaces, NeXTSTEP panels, and macOS 9 Platinum selections.
const DARK_SURFACE: Color32 = Color32::from_rgb(0x1E, 0x1E, 0x1E);
const GLASS_SURFACE: Color32 = Color32::from_rgb(0x1F, 0x5C, 0x68);
const LIGHT_GLASS_SURFACE: Color32 = Color32::from_rgb(0xBD, 0xD5, 0xF2);
const EINK_SURFACE: Color32 = Color32::from_rgb(0xD7, 0xD4, 0xCA);
const HC_LIGHT_SURFACE: Color32 = Color32::from_rgb(0xCC, 0xE4, 0xFF);
const HC_DARK_SURFACE: Color32 = Color32::from_rgb(0x00, 0x2E, 0x6B);
const NEXTSTEP_SURFACE: Color32 = crate::nextstep::FACE;
const MACOS9_SURFACE: Color32 = crate::macos9::SELECTION;

/// What a file icon lies on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Under {
    Light,
    Dark,
    /// The backdrop of the dark glass theme.
    Glass,
}

/// Resolved surface treatment for multi-colour file and brand SVGs across all theme families.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SurfaceTone {
    Light,
    LightGlass,
    Dark,
    DarkGlass,
    EInk,
    HighContrastLight,
    HighContrastDark,
    NextStep,
    MacOs9,
}

impl SurfaceTone {
    /// Resolves the active surface tone from an explicit [`Under`] plus thread-local theme flags.
    pub(crate) fn for_under(under: Under) -> Self {
        if crate::eink::is_active() {
            return Self::EInk;
        }
        if crate::high_contrast::is_active() {
            return match under {
                Under::Light => Self::HighContrastLight,
                Under::Dark | Under::Glass => Self::HighContrastDark,
            };
        }
        match under {
            Under::Light if crate::ui::glass::is_active() => Self::LightGlass,
            Under::Light if crate::nextstep::is_active() => Self::NextStep,
            Under::Light if crate::macos9::is_active() => Self::MacOs9,
            Under::Light => Self::Light,
            Under::Dark => Self::Dark,
            Under::Glass => Self::DarkGlass,
        }
    }

    /// Resolves the active surface tone for a brand mark from `dark` plus thread-local theme flags.
    pub(crate) fn for_brand(dark: bool) -> Self {
        let under = match (dark, crate::ui::glass::is_active()) {
            (false, _) => Under::Light,
            (true, false) => Under::Dark,
            (true, true) => Under::Glass,
        };
        Self::for_under(under)
    }

    /// Adjusts `svg` hex colours so every fill/stroke remains legible under `self`.
    pub(crate) fn apply(self, svg: &str) -> String {
        match self {
            Self::Light => darken_pale(svg),
            Self::LightGlass => with_contrast(svg, LIGHT_GLASS_SURFACE, LIGHT_CONTRAST),
            Self::Dark => with_contrast(svg, DARK_SURFACE, DARK_CONTRAST),
            Self::DarkGlass => with_contrast(svg, GLASS_SURFACE, DARK_CONTRAST),
            Self::EInk => with_contrast_mapped(svg, EINK_SURFACE, EINK_CONTRAST, crate::eink::grey),
            Self::HighContrastLight => with_contrast(svg, HC_LIGHT_SURFACE, HIGH_CONTRAST),
            Self::HighContrastDark => with_contrast(svg, HC_DARK_SURFACE, HIGH_CONTRAST),
            Self::NextStep => with_contrast(svg, NEXTSTEP_SURFACE, LIGHT_CONTRAST),
            Self::MacOs9 => with_contrast(svg, MACOS9_SURFACE, LIGHT_CONTRAST),
        }
    }
}

fastframe_icons::icons! {
    /// Lucide interface icons and provider marks, drawn in white and tinted at paint time.
    pub enum Icon {
        prefix: "paseo-icon-",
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
        Snowflake => "snowflake",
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
        prefix: "paseo-brand-icon-",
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
        prefix: "paseo-file-icon-",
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
        BrandIcon::for_provider(provider).map_or(Self::Bot, BrandIcon::icon)
    }
}

impl BrandIcon {
    /// The monochrome [`Icon`] variant corresponding to this brand mark.
    pub const fn icon(self) -> Icon {
        match self {
            Self::Antigravity => Icon::BrandAntigravity,
            Self::Claude => Icon::BrandClaude,
            Self::Cursor => Icon::BrandCursor,
            Self::Copilot => Icon::BrandCopilot,
            Self::Gemini => Icon::BrandGemini,
            Self::Grok => Icon::BrandGrok,
            Self::Microagent => Icon::BrandMicroagent,
            Self::Mistral => Icon::BrandMistral,
            Self::Muse => Icon::BrandMuse,
            Self::OpenAi => Icon::BrandOpenAi,
            Self::OpenCode => Icon::BrandOpenCode,
            Self::Pi => Icon::BrandPi,
            Self::Qwen => Icon::BrandQwen,
            Self::Zai => Icon::BrandZai,
        }
    }

    /// The coloured mark of an agent provider, or `None` when it has no brand mark.
    pub fn for_provider(provider: &str) -> Option<Self> {
        let p = provider.to_ascii_lowercase();
        let has = |needle: &str| p.contains(needle);
        let has_token = |needle: &str| {
            p.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|tok| tok == needle)
        };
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
        } else if has_token("pi") || has_token("omp") {
            Some(Self::Pi)
        } else if has("codex") || has("openai") {
            Some(Self::OpenAi)
        } else if has("antigravity") {
            Some(Self::Antigravity)
        } else if has("grok") || has_token("xai") || has("x-ai") {
            Some(Self::Grok)
        } else if has("microagent") {
            Some(Self::Microagent)
        } else if has("glm") || has_token("zai") || has("z.ai") || has("z-ai") || has("zhipu") {
            Some(Self::Zai)
        } else if has_token("muse") {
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
        } else if has("orchestrator") || has("antigravity") {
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
        } else if has("grok") || has_token("xai") || has("x-ai") {
            Some(Self::Grok)
        } else if has("mistral")
            || has("mixtral")
            || has("devstral")
            || has("codestral")
            || has("pixtral")
            || has("ministral")
            || has("magistral")
        {
            Some(Self::Mistral)
        } else if has("qwen") || has_token("qwq") {
            Some(Self::Qwen)
        } else if has("glm") || has_token("zai") || has("z.ai") || has("z-ai") || has("zhipu") {
            Some(Self::Zai)
        } else if has_token("muse") {
            Some(Self::Muse)
        } else {
            Self::for_provider(provider)
        }
    }

    /// The drawing in the colours that show on `under`.
    pub fn svg_on(self, under: Under) -> String {
        let tone = match under {
            Under::Light => SurfaceTone::Light,
            Under::Dark => SurfaceTone::Dark,
            Under::Glass => SurfaceTone::DarkGlass,
        };
        self.svg_for_tone(tone)
    }

    pub(crate) fn svg_for_tone(self, tone: SurfaceTone) -> String {
        tone.apply(std::str::from_utf8(self.bytes()).unwrap_or_default())
    }

    /// The icon in colours that read on a dark or a light surface.
    pub fn image_on(self, dark: bool, size: f32) -> egui::Image<'static> {
        let tone = SurfaceTone::for_brand(dark);
        egui::Image::from_bytes(
            format!("{}-{tone:?}.svg", self.uri()),
            self.svg_for_tone(tone).into_bytes(),
        )
        .fit_to_exact_size(egui::Vec2::splat(size))
    }
}

impl FileIcon {
    /// The icon for a file name, matched on well-known names first and then on the extension.
    pub fn for_name(name: &str) -> Self {
        let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
        let lower = base.to_ascii_lowercase();
        match lower.as_str() {
            "dockerfile" | "containerfile" | ".dockerignore" => return Self::Docker,
            "makefile" | "gnumakefile" | "bsdmakefile" | "justfile" | ".justfile" => {
                return Self::Makefile;
            }
            ".gitignore"
            | ".gitattributes"
            | ".gitmodules"
            | ".gitconfig"
            | ".gitkeep"
            | ".gitmessage"
            | ".git-blame-ignore-revs" => {
                return Self::Git;
            }
            ".editorconfig"
            | ".env"
            | ".envrc"
            | ".npmrc"
            | ".nvmrc"
            | ".pnpmrc"
            | ".yarnrc"
            | ".browserslistrc"
            | ".prettierrc"
            | ".eslintrc"
            | ".stylelintrc"
            | ".babelrc"
            | ".tool-versions"
            | ".node-version"
            | ".python-version"
            | ".ruby-version" => {
                return Self::Settings;
            }
            ".bashrc" | ".zshrc" | ".bash_profile" | ".zprofile" | ".zshenv" | ".profile" => {
                return Self::Console;
            }
            "go.mod" | "go.sum" | "go.work" => return Self::Go,
            "gradlew" => return Self::Gradle,
            "jenkinsfile" => return Self::Groovy,
            "pipfile" => return Self::Python,
            "package.resolved" => return Self::Lock,
            "gemfile" | "rakefile" | "podfile" | "fastfile" | "brewfile" | "vagrantfile"
            | "guardfile" => return Self::Ruby,
            "license" | "licence" | "notice" | "copying" => return Self::Document,
            _ => {}
        }
        if lower.starts_with("dockerfile.") || lower.starts_with("containerfile.") {
            return Self::Docker;
        }
        if lower.starts_with("makefile.") {
            return Self::Makefile;
        }
        if lower.starts_with(".env.") {
            return Self::Settings;
        }
        let Some((_, ext)) = lower.rsplit_once('.') else {
            return Self::File;
        };
        match ext {
            "astro" => Self::Astro,
            "bash" | "bat" | "cmd" | "csh" | "fish" | "ksh" | "nu" | "ps1" | "psd1" | "psm1"
            | "sh" | "zsh" => Self::Console,
            "c" => Self::C,
            "cfg" | "conf" | "env" | "ini" | "properties" => Self::Settings,
            "clj" | "cljc" | "cljs" | "edn" => Self::Clojure,
            "c++" | "cc" | "cpp" | "cppm" | "cu" | "cxx" | "ixx" => Self::Cpp,
            "cs" | "csx" => Self::Csharp,
            "css" => Self::Css,
            "dart" => Self::Dart,
            "db" | "duckdb" | "psql" | "sql" | "sqlite" | "sqlite3" => Self::Database,
            "containerfile" | "dockerfile" => Self::Docker,
            "erl" | "hrl" => Self::Erlang,
            "ex" | "exs" | "heex" | "leex" => Self::Elixir,
            "avif" | "bmp" | "cur" | "gif" | "heic" | "heif" | "icns" | "ico" | "jpeg" | "jpg"
            | "jxl" | "png" | "psd" | "qoi" | "tga" | "tif" | "tiff" | "webp" => Self::Image,
            "go" => Self::Go,
            "gql" | "graphql" => Self::Graphql,
            "gradle" => Self::Gradle,
            "groovy" => Self::Groovy,
            "h" => Self::H,
            "hcl" => Self::Hcl,
            "cuh" | "h++" | "hh" | "hpp" | "hxx" | "inl" => Self::Hpp,
            "hs" | "lhs" => Self::Haskell,
            "htm" | "html" => Self::Html,
            "java" => Self::Java,
            "cjs" | "js" | "mjs" => Self::Javascript,
            "geojson" | "json" | "json5" | "jsonc" | "jsonl" | "ndjson" | "webmanifest" => {
                Self::Json
            }
            "jsx" => Self::React,
            "kt" | "kts" => Self::Kotlin,
            "less" => Self::Less,
            "lock" | "lockb" => Self::Lock,
            "log" => Self::Log,
            "lua" | "luau" => Self::Lua,
            "markdown" | "md" | "mdc" | "mdown" | "mdx" | "mkd" => Self::Markdown,
            "ml" | "mli" | "mll" | "mly" => Self::Ocaml,
            "just" | "mak" | "mk" => Self::Makefile,
            "nix" => Self::Nix,
            "php" | "phtml" => Self::Php,
            "pxd" | "py" | "pyi" | "pyw" | "pyx" => Self::Python,
            "r" | "rmd" => Self::R,
            "erb" | "gemspec" | "rake" | "rb" | "ru" => Self::Ruby,
            "rs" => Self::Rust,
            "sass" | "scss" => Self::Sass,
            "sbt" | "sc" | "scala" => Self::Scala,
            "svelte" => Self::Svelte,
            "svg" => Self::Svg,
            "swift" => Self::Swift,
            "tf" | "tfstate" | "tfvars" => Self::Terraform,
            "toml" => Self::Toml,
            "cts" | "mts" | "ts" => Self::Typescript,
            "tsx" => Self::ReactTs,
            "txt" => Self::Document,
            "vue" => Self::Vue,
            "wasm" | "wast" | "wat" => Self::Webassembly,
            "csproj" | "fsproj" | "nuspec" | "plist" | "props" | "targets" | "vbproj"
            | "vcxproj" | "xaml" | "xhtml" | "xml" | "xsd" | "xsl" | "xslt" => Self::Xml,
            "yaml" | "yml" => Self::Yaml,
            "zig" | "zon" => Self::Zig,
            _ => Self::File,
        }
    }

    /// The drawing in the colours that show on `under`.
    pub fn svg_on(self, under: Under) -> String {
        let tone = match under {
            Under::Light => SurfaceTone::Light,
            Under::Dark => SurfaceTone::Dark,
            Under::Glass => SurfaceTone::DarkGlass,
        };
        self.svg_for_tone(tone)
    }

    pub(crate) fn svg_for_tone(self, tone: SurfaceTone) -> String {
        tone.apply(std::str::from_utf8(self.bytes()).unwrap_or_default())
    }

    pub fn image_on(self, under: Under, size: f32) -> egui::Image<'static> {
        let tone = SurfaceTone::for_under(under);
        egui::Image::from_bytes(
            format!("{}-{tone:?}.svg", self.uri()),
            self.svg_for_tone(tone).into_bytes(),
        )
        .fit_to_exact_size(egui::Vec2::splat(size))
    }
}

/// Darkens the colours of an SVG that are too pale for a light surface, and keeps their hue.
pub(crate) fn darken_pale(svg: &str) -> String {
    with_contrast(svg, Color32::WHITE, LIGHT_CONTRAST)
}

/// Parses a `#RRGGBB` or shorthand `#RGB` hex colour immediately after `#`, rejecting
/// longer hex/identifier tokens (such as `#rrggbbaa` or `#abcdef1`).
fn parse_hex_color(part: &str) -> Option<(u8, u8, u8, usize)> {
    let bytes = part.as_bytes();
    let boundary = |len: usize| {
        bytes
            .get(len)
            .is_none_or(|b| !(b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-'))
    };
    if bytes.len() >= 6 && bytes[..6].iter().all(u8::is_ascii_hexdigit) && boundary(6) {
        let rgb = u32::from_str_radix(&part[..6], 16).ok()?;
        let [_, r, g, b] = rgb.to_be_bytes();
        Some((r, g, b, 6))
    } else if bytes.len() >= 3 && bytes[..3].iter().all(u8::is_ascii_hexdigit) && boundary(3) {
        let nibble = |b: u8| -> u8 {
            let d = match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                b'A'..=b'F' => b - b'A' + 10,
                _ => 0,
            };
            d * 17
        };
        Some((nibble(bytes[0]), nibble(bytes[1]), nibble(bytes[2]), 3))
    } else {
        None
    }
}

/// Moves the colours of an SVG that are too close to `surface` away from it, and keeps their hue.
fn with_contrast(svg: &str, surface: Color32, least: f32) -> String {
    with_contrast_mapped(svg, surface, least, |color| color)
}

/// Transforms each hex colour in `svg` via `map_color` and shifts it away from `surface` until it
/// reaches `least` contrast (or hits black/white without overflowing).
fn with_contrast_mapped(
    svg: &str,
    surface: Color32,
    least: f32,
    map_color: impl Fn(Color32) -> Color32,
) -> String {
    let surface_vs_white = contrast(surface, Color32::WHITE);
    let surface_vs_black = contrast(surface, Color32::BLACK);
    let lighter = surface_vs_white > surface_vs_black;
    let satisfies = |color: Color32, target: f32| {
        if contrast(color, surface) < target {
            return false;
        }
        // Keep adjusted colours on the intended luminance side of `surface` so a bright colour
        // never passes on a tinted light surface only to disappear against adjacent white paper,
        // nor a dark colour against a bright dark-glass stop only to disappear against black.
        if lighter {
            contrast(color, Color32::WHITE) < surface_vs_white
        } else {
            contrast(color, Color32::BLACK) < surface_vs_black
        }
    };
    let mut parts = svg.split('#');
    let mut out = String::with_capacity(svg.len());
    out.push_str(parts.next().unwrap_or_default());
    for part in parts {
        let trimmed = out.trim_end();
        let is_id_ref = trimmed.ends_with("url(")
            || trimmed
                .strip_suffix(['\'', '"'])
                .map(str::trim_end)
                .is_some_and(|prefix| prefix.ends_with("url(") || prefix.ends_with("href="));
        let parsed = if is_id_ref { None } else { parse_hex_color(part) };
        let Some((r, g, b, consumed)) = parsed else {
            out.push('#');
            out.push_str(part);
            continue;
        };
        let is_gradient_stop = trimmed.ends_with("stop-color=\"")
            || trimmed.ends_with("stop-color='")
            || trimmed.ends_with("stop-color:");
        // sRGB gradient interpolation between complementary hues dips in luminance at the
        // midpoint on dark surfaces (convex gamma curve), and stacked semi-transparent
        // gradients on light surfaces round slightly upward in 8-bit premultiplied blending.
        let target = if is_gradient_stop {
            least * if lighter { 1.15 } else { 1.05 }
        } else {
            least
        };
        let [r, g, b, _] = map_color(Color32::from_rgb(r, g, b)).to_array();
        let mut color = Color32::from_rgb(r, g, b);
        if !satisfies(color, target) {
            for by in 1u8..=u8::MAX {
                let [nr, ng, nb] = [r, g, b].map(|channel: u8| {
                    if lighter {
                        channel.saturating_add(by)
                    } else {
                        channel.saturating_sub(by)
                    }
                });
                color = Color32::from_rgb(nr, ng, nb);
                if satisfies(color, target) {
                    break;
                }
            }
        }
        let [r, g, b, _] = color.to_array();
        out.push_str(&format!("#{r:02x}{g:02x}{b:02x}{}", &part[consumed..]));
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
    fn monochrome_icons_render_strictly_white_so_tinting_never_darkens() {
        let options = Default::default();
        for icon in Icon::ALL {
            let img = load_svg_bytes(icon.bytes(), &options)
                .unwrap_or_else(|e| panic!("{}: {e}", icon.uri()));
            for px in img.pixels().iter().filter(|px| px.a() > 0) {
                assert!(
                    px.r() == px.a() && px.g() == px.a() && px.b() == px.a(),
                    "{icon:?} ({}) has non-white premultiplied pixel {px:?}",
                    icon.uri()
                );
            }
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
            for (tone, surface, least) in [
                (SurfaceTone::LightGlass, LIGHT_GLASS_SURFACE, LIGHT_CONTRAST),
                (SurfaceTone::EInk, EINK_SURFACE, EINK_CONTRAST),
                (SurfaceTone::HighContrastLight, HC_LIGHT_SURFACE, HIGH_CONTRAST),
                (SurfaceTone::HighContrastDark, HC_DARK_SURFACE, HIGH_CONTRAST),
                (SurfaceTone::NextStep, NEXTSTEP_SURFACE, LIGHT_CONTRAST),
                (SurfaceTone::MacOs9, MACOS9_SURFACE, LIGHT_CONTRAST),
            ] {
                let img = load_svg_bytes(icon.svg_for_tone(tone).as_bytes(), &Default::default()).unwrap();
                let solid: Vec<_> = img.pixels().iter().copied().filter(|px| px.a() == 255).collect();
                assert!(!solid.is_empty(), "{icon:?} on {tone:?} had no opaque pixels");
                let dimmest = solid.iter().map(|px| contrast(*px, surface)).fold(f32::MAX, f32::min);
                assert!(dimmest > least - 0.1, "{icon:?} on {tone:?}: {dimmest}");
                if tone == SurfaceTone::EInk {
                    assert!(
                        solid.iter().all(|px| px.r() == px.g() && px.g() == px.b()),
                        "{icon:?} on E-ink is not monochrome"
                    );
                }
            }
        }
        let vista = crate::theme::GlassMaterial::vista_aero();
        let liquid = crate::theme::GlassMaterial::liquid_glass();
        for at in (0..=400).map(|i| ((i % 20) as f32 / 20.0, (i / 20) as f32 / 20.0)) {
            let vista_bg = crate::ui::glass::aurora_sample(at.0, at.1, vista);
            assert!(
                contrast(vista_bg, Color32::WHITE) >= contrast(GLASS_SURFACE, Color32::WHITE),
                "vista {at:?} {vista_bg:?}"
            );
            let liquid_bg = crate::ui::glass::aurora_sample(at.0, at.1, liquid);
            assert!(
                contrast(liquid_bg, Color32::BLACK) >= contrast(LIGHT_GLASS_SURFACE, Color32::BLACK),
                "liquid {at:?} {liquid_bg:?}"
            );
        }
        let strong = r##"<path fill="#4a87b6"/>"##;
        assert_eq!(darken_pale(strong), strong);
        assert_eq!(darken_pale(r##"<path fill="#f2d88b"/>"##), r##"<path fill="#bfa558"/>"##);
    }

    #[test]
    fn with_contrast_handles_shorthand_id_refs_and_unreachable_targets() {
        // Shorthand 3-digit #RGB is normalized and darkened for light surfaces.
        let light_white = darken_pale(r##"<path fill="#fff"/>"##);
        assert_ne!(light_white, r##"<path fill="#fff"/>"##);
        assert!(light_white.starts_with(r##"<path fill="#"##));
        // Gradient / href IDs that happen to be 6 hex digits must stay untouched.
        let grad = r##"<defs><linearGradient id="abcdef"/></defs><path fill="url(#abcdef)" stroke="url( '#abcdef' )" mask='url("#abcdef")' href="#facade"/>"##;
        assert_eq!(darken_pale(grad), grad);
        // CSS inline stop-color on dark surface gets the same gradient midpoint boost.
        let css_stop = with_contrast(r##"<stop style="stop-color:#3859ff"/>"##, DARK_SURFACE, DARK_CONTRAST);
        let attr_stop = with_contrast(r##"<stop stop-color="#3859ff"/>"##, DARK_SURFACE, DARK_CONTRAST);
        assert_eq!(
            css_stop.split('#').nth(1).map(|s| &s[..6]),
            attr_stop.split('#').nth(1).map(|s| &s[..6]),
        );
        // A pure-white fill on NeXTSTEP mid-gray must darken below the surface even with a
        // relaxed threshold so it stays legible against both mid-gray panels and white paper.
        let white_on_next = with_contrast(r##"<path fill="#ffffff"/>"##, NEXTSTEP_SURFACE, 2.0);
        let shifted = white_on_next.split('#').nth(1).unwrap();
        let rgb = u32::from_str_radix(&shifted[..6], 16).unwrap();
        let [_, r, g, b] = rgb.to_be_bytes();
        let adjusted = Color32::from_rgb(r, g, b);
        assert!(contrast(adjusted, NEXTSTEP_SURFACE) >= 2.0);
        assert!(contrast(adjusted, Color32::WHITE) >= 2.0);
        // Non-hex "+12345" and 8-digit tokens are left untouched.
        let odd = r##"<path data-a="#+12345" data-b="#abcdef12"/>"##;
        assert_eq!(darken_pale(odd), odd);
        // Unreachable contrast saturates cleanly to black/white without overflowing.
        let mid = Color32::from_rgb(0x80, 0x80, 0x80);
        assert_eq!(
            with_contrast(r##"<path fill="#808080"/>"##, mid, 21.0),
            r##"<path fill="#000000"/>"##
        );
    }

    #[test]
    fn icon_assets_have_uniform_intrinsic_sizes_and_stroke_weight() {
        let options = Default::default();
        for icon in Icon::ALL {
            let img = load_svg_bytes(icon.bytes(), &options)
                .unwrap_or_else(|e| panic!("{}: {e}", icon.uri()));
            assert_eq!(img.resolution(), [24, 24], "{} intrinsic size", icon.uri());
            let svg = std::str::from_utf8(icon.bytes()).unwrap();
            if svg.contains("stroke-width=") {
                assert!(
                    svg.contains(r#"stroke-width="1.5""#),
                    "{} should use standard 1.5 stroke width",
                    icon.uri()
                );
            }
        }
        for icon in BrandIcon::ALL {
            let img = load_svg_bytes(icon.bytes(), &options)
                .unwrap_or_else(|e| panic!("{}: {e}", icon.uri()));
            assert_eq!(img.resolution(), [24, 24], "{} intrinsic size", icon.uri());
        }
        for icon in FileIcon::ALL {
            let img = load_svg_bytes(icon.bytes(), &options)
                .unwrap_or_else(|e| panic!("{}: {e}", icon.uri()));
            assert_eq!(img.resolution(), [32, 32], "{} intrinsic size", icon.uri());
        }
    }

    #[test]
    fn file_icons_match_names_then_extensions() {
        assert_eq!(FileIcon::for_name("Dockerfile"), FileIcon::Docker);
        assert_eq!(FileIcon::for_name("deploy/Dockerfile.prod"), FileIcon::Docker);
        assert_eq!(FileIcon::for_name("prod.dockerfile"), FileIcon::Docker);
        assert_eq!(FileIcon::for_name("dev.Containerfile"), FileIcon::Docker);
        assert_eq!(FileIcon::for_name("src/main.RS"), FileIcon::Rust);
        assert_eq!(FileIcon::for_name("build.zig.zon"), FileIcon::Zig);
        assert_eq!(FileIcon::for_name(".env.local"), FileIcon::Settings);
        assert_eq!(FileIcon::for_name(".envrc"), FileIcon::Settings);
        assert_eq!(FileIcon::for_name("bun.lockb"), FileIcon::Lock);
        assert_eq!(FileIcon::for_name("script.ps1"), FileIcon::Console);
        assert_eq!(FileIcon::for_name("header.hxx"), FileIcon::Hpp);
        assert_eq!(FileIcon::for_name("rules.mak"), FileIcon::Makefile);
        assert_eq!(FileIcon::for_name(".justfile"), FileIcon::Makefile);
        assert_eq!(FileIcon::for_name("tasks.just"), FileIcon::Makefile);
        assert_eq!(FileIcon::for_name("go.mod"), FileIcon::Go);
        assert_eq!(FileIcon::for_name("go.sum"), FileIcon::Go);
        assert_eq!(FileIcon::for_name("go.work"), FileIcon::Go);
        assert_eq!(FileIcon::for_name("gradlew"), FileIcon::Gradle);
        assert_eq!(FileIcon::for_name("Jenkinsfile"), FileIcon::Groovy);
        assert_eq!(FileIcon::for_name("Pipfile"), FileIcon::Python);
        assert_eq!(FileIcon::for_name("Package.resolved"), FileIcon::Lock);
        assert_eq!(FileIcon::for_name("Podfile"), FileIcon::Ruby);
        assert_eq!(FileIcon::for_name("template.erb"), FileIcon::Ruby);
        assert_eq!(FileIcon::for_name(".zshrc"), FileIcon::Console);
        assert_eq!(FileIcon::for_name(".prettierrc"), FileIcon::Settings);
        assert_eq!(FileIcon::for_name(".git-blame-ignore-revs"), FileIcon::Git);
        assert_eq!(FileIcon::for_name("events.ndjson"), FileIcon::Json);
        assert_eq!(FileIcon::for_name("archive.tar.zst"), FileIcon::File);
        assert_eq!(FileIcon::for_name("README"), FileIcon::File);
    }

    #[test]
    fn providers_fall_back_to_the_generic_agent() {
        assert_eq!(Icon::for_provider("claude-work"), Icon::BrandClaude);
        assert_eq!(Icon::for_provider("codex"), Icon::BrandOpenAi);
        assert_eq!(Icon::for_provider("pi"), Icon::BrandPi);
        assert_eq!(Icon::for_provider("pi_work"), Icon::BrandPi);
        assert_eq!(Icon::for_provider("omp"), Icon::BrandPi);
        assert_eq!(Icon::for_provider("omp-work"), Icon::BrandPi);
        assert_eq!(Icon::for_provider("xai"), Icon::BrandGrok);
        assert_eq!(Icon::for_provider("x-ai"), Icon::BrandGrok);
        assert_eq!(Icon::for_provider("z.ai"), Icon::BrandZai);
        assert_eq!(Icon::for_provider("z-ai"), Icon::BrandZai);
        assert_eq!(Icon::for_provider("zai-work"), Icon::BrandZai);
        assert_eq!(Icon::for_provider("microagent"), Icon::BrandMicroagent);
        assert_eq!(Icon::for_provider("glm-acp-agent"), Icon::BrandZai);
        assert_eq!(Icon::for_provider("muse"), Icon::BrandMuse);
        assert_eq!(Icon::for_provider("muse-work"), Icon::BrandMuse);
        assert_eq!(BrandIcon::for_provider("museum"), None);
        assert_eq!(BrandIcon::for_provider("mozaic"), None);
        assert_eq!(Icon::for_provider("pipeline"), Icon::Bot);
        assert_eq!(BrandIcon::for_provider("pipeline"), None);
        for provider in ["claude", "opencode", "copilot", "gemini", "cursor", "qwen", "mistral", "pi", "omp", "codex", "antigravity", "grok", "xai", "microagent", "zai", "muse"] {
            assert_eq!(
                Icon::for_provider(provider),
                BrandIcon::for_provider(provider).expect(provider).icon(),
                "provider parity for {provider}"
            );
        }
    }

    #[test]
    fn brand_icons_resolve_model_families_and_show_on_all_surfaces() {
        assert_eq!(BrandIcon::for_model("gemini-4-neon", "Gemini Neon", "antigravity"), Some(BrandIcon::Gemini));
        assert_eq!(BrandIcon::for_model("claude-opus-5-5", "Claude Opus 5.5", "antigravity"), Some(BrandIcon::Claude));
        assert_eq!(
            BrandIcon::for_model("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", "antigravity"),
            Some(BrandIcon::Antigravity)
        );
        assert_eq!(
            BrandIcon::for_model("antigravity/custom", "Custom", "openrouter"),
            Some(BrandIcon::Antigravity)
        );
        assert_eq!(BrandIcon::for_model("gpt-5.4", "GPT-5.4", "opencode"), Some(BrandIcon::OpenAi));
        assert_eq!(BrandIcon::for_model("mixtral-8x22b", "Mixtral", "opencode"), Some(BrandIcon::Mistral));
        assert_eq!(BrandIcon::for_model("qwq-32b", "QwQ", "opencode"), Some(BrandIcon::Qwen));
        assert_eq!(BrandIcon::for_model("glm-5.3", "GLM-5.3", "opencode"), Some(BrandIcon::Zai));
        assert_eq!(BrandIcon::for_model("z-ai/custom", "Custom", "openrouter"), Some(BrandIcon::Zai));
        assert_eq!(BrandIcon::for_model("x-ai/custom", "Custom", "openrouter"), Some(BrandIcon::Grok));
        assert_eq!(BrandIcon::for_model("glm-5.2", "GLM-5.2", "glm-acp-agent"), Some(BrandIcon::Zai));
        assert_eq!(BrandIcon::for_model("custom-local", "Custom", "opencode"), Some(BrandIcon::OpenCode));
        assert_eq!(BrandIcon::for_model("custom-local", "Custom", "microagent"), Some(BrandIcon::Microagent));
        assert_eq!(BrandIcon::for_model("custom-local", "Custom", "pipeline"), None);
        assert_eq!(BrandIcon::for_provider("muse"), Some(BrandIcon::Muse));

        for icon in BrandIcon::ALL {
            for (tone, surface, least) in [
                (SurfaceTone::Light, Color32::WHITE, LIGHT_CONTRAST),
                (SurfaceTone::LightGlass, LIGHT_GLASS_SURFACE, LIGHT_CONTRAST),
                (SurfaceTone::Dark, DARK_SURFACE, DARK_CONTRAST),
                (SurfaceTone::DarkGlass, GLASS_SURFACE, DARK_CONTRAST),
                (SurfaceTone::EInk, EINK_SURFACE, EINK_CONTRAST),
                (SurfaceTone::HighContrastLight, HC_LIGHT_SURFACE, HIGH_CONTRAST),
                (SurfaceTone::HighContrastDark, HC_DARK_SURFACE, HIGH_CONTRAST),
                (SurfaceTone::NextStep, NEXTSTEP_SURFACE, LIGHT_CONTRAST),
                (SurfaceTone::MacOs9, MACOS9_SURFACE, LIGHT_CONTRAST),
            ] {
                let img = load_svg_bytes(icon.svg_for_tone(tone).as_bytes(), &Default::default()).unwrap();
                let solid: Vec<_> = img.pixels().iter().copied().filter(|px| px.a() == 255).collect();
                assert!(!solid.is_empty(), "{icon:?} on {tone:?} had no opaque pixels");
                let dimmest = solid.iter().map(|px| contrast(*px, surface)).fold(f32::MAX, f32::min);
                assert!(dimmest > least - 0.1, "{icon:?} on {tone:?}: {dimmest}");
                if tone == SurfaceTone::EInk {
                    assert!(
                        solid.iter().all(|px| px.r() == px.g() && px.g() == px.b()),
                        "{icon:?} on E-ink is not monochrome"
                    );
                }
            }
        }
        let hc_dark = crate::theme::Palette::for_theme(crate::theme::ThemeKind::HighContrastDark);
        let hc_light = crate::theme::Palette::for_theme(crate::theme::ThemeKind::HighContrastLight);
        let eink = crate::theme::Palette::for_theme(crate::theme::ThemeKind::EInk);
        assert_eq!(HC_DARK_SURFACE, hc_dark.surface_selected);
        assert_eq!(HC_LIGHT_SURFACE, hc_light.surface_selected);
        assert_eq!(EINK_SURFACE, eink.surface_sidebar_selected);
        assert_eq!(NEXTSTEP_SURFACE, crate::nextstep::FACE);
        assert_eq!(MACOS9_SURFACE, crate::macos9::SELECTION);
    }
}
