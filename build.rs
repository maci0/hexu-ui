use flate2::{Compression, write::ZlibEncoder};
use std::{env, io::Write as _, path::PathBuf, process::Command};

#[allow(dead_code)]
#[path = "windows/resource.rs"]
mod win_resource;

#[allow(dead_code)]
#[path = "src/sound/pcm_codec.rs"]
mod pcm_codec;

/// Where `make hexu-ui-ghostty` puts the library.
fn built_here() -> Option<PathBuf> {
    if env::var_os("HOST") != env::var_os("TARGET") {
        return None;
    }
    let prefix = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR")?).join("builds/ghostty-vt");
    prefix.join("lib").join(terminal_library().1).exists().then_some(prefix)
}

/// The name of the static libghostty-vt for the linker, and its file.
fn terminal_library() -> (&'static str, &'static str) {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        ("ghostty-vt-static", "ghostty-vt-static.lib")
    } else {
        ("ghostty-vt", "libghostty-vt.a")
    }
}

/// What only release builds carry, from files that the Makefile names.
fn pack_files() {
    println!("cargo:rustc-check-cfg=cfg(hexu_ui_keyboard_libraries)");
    println!("cargo:rerun-if-env-changed=HEXU_UI_KEYBOARD_LIBRARIES");
    println!("cargo:rerun-if-env-changed=HEXU_UI_LICENSES");
    println!("cargo:rerun-if-env-changed=HEXU_UI_PGO_BENCH");
    if env::var_os("HEXU_UI_PGO_BENCH").is_some_and(|v| !v.is_empty() && v != "0") {
        println!("cargo:rustc-cfg=feature=\"bench\"");
    }
    if env::var_os("HEXU_UI_KEYBOARD_LIBRARIES").is_some() {
        println!("cargo:rustc-cfg=hexu_ui_keyboard_libraries");
    }
    let licenses = env::var_os("HEXU_UI_LICENSES").map_or_else(Vec::new, |file| {
        println!("cargo:rerun-if-changed={}", file.display());
        std::fs::read(file).expect("HEXU_UI_LICENSES names a file")
    });
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(out.join("licenses.txt"), licenses).expect("OUT_DIR is writable");
}

/// The commit of a release build, with `-dirty` if files differ from it. Other builds have none, so
/// that they are not built again after each commit.
fn revision() -> String {
    let git = |args: &[&str]| {
        let output = Command::new("git").args(args).output().ok().filter(|output| output.status.success())?;
        Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    println!("cargo:rerun-if-env-changed=HEXU_UI_REVISION");
    if let Ok(revision) = env::var("HEXU_UI_REVISION") {
        return revision;
    }
    if env::var("PROFILE").as_deref() != Ok("release") {
        return String::new();
    }
    let log = git(&["rev-parse", "--git-path", "logs/HEAD"]).filter(|path| PathBuf::from(path).exists());
    if let Some(log) = log {
        println!("cargo:rerun-if-changed={log}");
    }
    let Some(commit) = git(&["rev-parse", "HEAD"]) else { return String::new() };
    let is_dirty = git(&["status", "--porcelain", "--untracked-files=no", "--", "."]).is_none_or(|files| !files.is_empty());
    if is_dirty { format!("{commit}-dirty") } else { commit }
}

/// A double click on a release build for Windows opens no console. The attribute for this cannot be in
/// `main.rs`, since the app of macOS includes that file.
fn hide_console() {
    let of_target = |name: &str| env::var(name).unwrap_or_default();
    if of_target("CARGO_CFG_TARGET_OS") != "windows" || of_target("PROFILE") != "release" {
        return;
    }
    let arguments: &[&str] = match of_target("CARGO_CFG_TARGET_ENV").as_str() {
        "msvc" => &["/SUBSYSTEM:WINDOWS", "/ENTRY:mainCRTStartup"],
        _ => &["-mwindows"],
    };
    for argument in arguments {
        println!("cargo:rustc-link-arg-bins={argument}");
    }
}

/// Embeds the multi-resolution app icon, `VS_VERSION_INFO`, and DPI/UAC manifest into `hexu-ui.exe`.
fn embed_windows_resources() {
    println!("cargo:rerun-if-changed=windows/resource.rs");
    for size in win_resource::ICON_SIZES {
        println!("cargo:rerun-if-changed=assets/icons/{size}x{size}/hexu.png");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let icon_files: Vec<Vec<u8>> = win_resource::ICON_SIZES
        .iter()
        .map(|size| {
            let path = manifest_dir.join(format!("assets/icons/{size}x{size}/hexu.png"));
            std::fs::read(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()))
        })
        .collect();
    let icon_slices: Vec<&[u8]> = icon_files.iter().map(Vec::as_slice).collect();
    let version = env::var("CARGO_PKG_VERSION").expect("cargo sets CARGO_PKG_VERSION");
    let res = win_resource::build_res(&icon_slices, &win_resource::VersionMeta::hexu_ui(&version))
        .expect("Windows resource generation should succeed");

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let res_path = out.join("hexu-ui.res");
    std::fs::write(&res_path, &res).expect("OUT_DIR is writable");

    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Disable link.exe's automatic manifest so it does not collide with RT_MANIFEST (ID 1).
        println!("cargo:rustc-link-arg-bins=/MANIFEST:NO");
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
        return;
    }

    let obj_path = out.join("hexu-ui-res.o");
    let tools = ["windres", "llvm-windres", "x86_64-w64-mingw32-windres"];
    for tool in tools {
        let status = Command::new(tool)
            .args(["-i"])
            .arg(&res_path)
            .args(["-O", "coff", "-o"])
            .arg(&obj_path)
            .status();
        if status.is_ok_and(|s| s.success()) {
            println!("cargo:rustc-link-arg-bins={}", obj_path.display());
            return;
        }
    }
    println!("cargo:warning=could not convert Windows resources to COFF: install windres or llvm-windres");
}

fn zlib_best(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    encoder.write_all(bytes).expect("zlib encode succeeds");
    encoder.finish().expect("zlib finish succeeds")
}

fn pack_manager() {
    println!("cargo:rerun-if-changed=manager-files.txt");
    println!("cargo:rerun-if-env-changed=HEXU_PLUGINS_DIR");
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let manager_root = env::var_os("HEXU_PLUGINS_DIR")
        .filter(|v| !v.is_empty())
        .map(|d| PathBuf::from(d).join("manager"))
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| manifest_dir.join("bundled-plugins/manager"));
    let mut raw = Vec::new();
    for name in include_str!("manager-files.txt").lines() {
        let source = manager_root.join(name);
        println!("cargo:rerun-if-changed={}", source.display());
        let body = std::fs::read(&source)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", source.display()));
        let name_bytes = name.as_bytes();
        raw.extend_from_slice(&u32::try_from(name_bytes.len()).expect("name fits").to_le_bytes());
        raw.extend_from_slice(name_bytes);
        raw.extend_from_slice(&u32::try_from(body.len()).expect("body fits").to_le_bytes());
        raw.extend_from_slice(&body);
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(out.join("manager.zlib"), zlib_best(&raw)).expect("OUT_DIR manager.zlib is writable");
}

fn pack_fonts() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let files = [
        "assets/fonts/JetBrainsMonoNL-Regular.ttf",
        "assets/fonts/JetBrainsMonoNL-Bold.ttf",
        "assets/fonts/JetBrainsMonoNL-Italic.ttf",
        "assets/fonts/JetBrainsMonoNL-BoldItalic.ttf",
    ];
    let mut raw = Vec::new();
    let mut bodies = Vec::with_capacity(4);
    for rel in files {
        println!("cargo:rerun-if-changed={rel}");
        let body = std::fs::read(manifest_dir.join(rel))
            .unwrap_or_else(|err| panic!("failed to read {rel}: {err}"));
        raw.extend_from_slice(&u32::try_from(body.len()).expect("font fits").to_le_bytes());
        bodies.push(body);
    }
    for body in bodies {
        raw.extend_from_slice(&body);
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(out.join("jetbrains_mono.zlib"), zlib_best(&raw))
        .expect("OUT_DIR jetbrains_mono.zlib is writable");
}

fn pack_prices() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let rel = "assets/prices/models.json";
    println!("cargo:rerun-if-changed={rel}");
    let body = std::fs::read(manifest_dir.join(rel)).expect("models.json is readable");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(out.join("models.json.zlib"), zlib_best(&body))
        .expect("OUT_DIR models.json.zlib is writable");
}

fn to_pascal(name: &str) -> String {
    let mut out = String::new();
    for part in name.split('-') {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

fn pack_win2k_icons() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let dir = manifest_dir.join("assets/icons/win2k");
    println!("cargo:rerun-if-changed=assets/icons/win2k");
    let mut names = Vec::new();
    for entry in std::fs::read_dir(&dir).expect("win2k icon dir exists") {
        let path = entry.expect("dir entry readable").path();
        if path.extension().and_then(|e| e.to_str()) == Some("svg") {
            let stem = path.file_stem().and_then(|s| s.to_str()).expect("UTF-8 icon name").to_owned();
            names.push(stem);
        }
    }
    names.sort();

    let mut raw = Vec::new();
    let mut ranges = Vec::with_capacity(names.len());
    for stem in &names {
        println!("cargo:rerun-if-changed=assets/icons/win2k/{stem}.svg");
        let body = std::fs::read(dir.join(format!("{stem}.svg"))).expect("win2k svg readable");
        let start = raw.len();
        raw.extend_from_slice(&body);
        ranges.push((start, raw.len()));
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    std::fs::write(out.join("win2k_icons.zlib"), zlib_best(&raw))
        .expect("OUT_DIR win2k_icons.zlib is writable");

    let mut code = String::from(
        "/// The icons of win2kcss, painted in their own colours. Each holds a drawing of 32 pixels and one of 16.\n\
         #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\n\
         pub enum Win2kIcon {\n",
    );
    for stem in &names {
        // Match existing variant casing for OpenAi.
        let variant = match stem.as_str() {
            "brand-openai" => "BrandOpenAi".to_owned(),
            "brand-opencode" => "BrandOpenCode".to_owned(),
            _ => to_pascal(stem),
        };
        code.push_str(&format!("    {variant},\n"));
    }
    code.push_str("}\n\nimpl Win2kIcon {\n    #[cfg_attr(not(test), allow(dead_code))]\n    pub const ALL: &[Self] = &[\n");
    for stem in &names {
        let variant = match stem.as_str() {
            "brand-openai" => "BrandOpenAi".to_owned(),
            "brand-opencode" => "BrandOpenCode".to_owned(),
            _ => to_pascal(stem),
        };
        code.push_str(&format!("        Self::{variant},\n"));
    }
    code.push_str(
        "    ];\n\n\
         pub fn bytes(self) -> &'static [u8] {\n\
             static DATA: std::sync::OnceLock<Box<[u8]>> = std::sync::OnceLock::new();\n\
             let blob = DATA.get_or_init(|| {\n\
                 use std::io::Read as _;\n\
                 let mut out = Vec::new();\n\
                 flate2::read::ZlibDecoder::new(\n\
                     include_bytes!(concat!(env!(\"OUT_DIR\"), \"/win2k_icons.zlib\")).as_slice(),\n\
                 )\n\
                 .read_to_end(&mut out)\n\
                 .expect(\"bundled win2k icons decode\");\n\
                 out.into_boxed_slice()\n\
             });\n\
             const RANGES: &[(usize, usize)] = &[\n",
    );
    for (start, end) in ranges {
        code.push_str(&format!("        ({start}, {end}),\n"));
    }
    code.push_str("    ];\n    let (start, end) = RANGES[self as usize];\n    &blob[start..end]\n    }\n}\n");
    std::fs::write(out.join("win2k_icons.rs"), code).expect("OUT_DIR win2k_icons.rs is writable");
}

fn pack_pcm() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let codec_path = manifest_dir.join("src/sound/pcm_codec.rs");
    println!("cargo:rerun-if-changed=src/sound/pcm_codec.rs");
    let codec_mtime = std::fs::metadata(&codec_path).and_then(|m| m.modified()).ok();

    let groups = [
        ("arena", "assets/arena/audio"),
        ("instrument", "assets/instruments"),
        ("string", "assets/strings"),
    ];
    let mut code = String::new();
    let mut raw_total = 0u64;
    let mut enc_total = 0u64;

    for (fn_name, rel_dir) in groups {
        let src_dir = manifest_dir.join(rel_dir);
        let dst_dir = out_dir.join("pcm").join(fn_name);
        std::fs::create_dir_all(&dst_dir).expect("OUT_DIR pcm dir is writable");
        println!("cargo:rerun-if-changed={rel_dir}");

        let mut names = Vec::new();
        for entry in std::fs::read_dir(&src_dir).expect("PCM asset dir exists") {
            let entry = entry.expect("dir entry is readable");
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("pcm") {
                continue;
            }
            let stem = path.file_stem().and_then(|s| s.to_str()).expect("UTF-8 PCM filename").to_owned();
            let dst_path = dst_dir.join(format!("{stem}.rice"));
            println!("cargo:rerun-if-changed={rel_dir}/{stem}.pcm");

            let src_mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
            let dst_mtime = std::fs::metadata(&dst_path).and_then(|m| m.modified()).ok();
            let up_to_date = matches!((dst_mtime, src_mtime, codec_mtime), (Some(d), Some(s), Some(c)) if d >= s && d >= c);
            let raw_len = std::fs::metadata(&path).expect("PCM file metadata").len();
            raw_total += raw_len;
            if !up_to_date {
                let raw = std::fs::read(&path).expect("PCM file is readable");
                let encoded = pcm_codec::encode(&raw);
                enc_total += encoded.len() as u64;
                std::fs::write(&dst_path, encoded).expect("OUT_DIR rice file is writable");
            } else {
                enc_total += std::fs::metadata(&dst_path).expect("rice file metadata").len();
            }
            names.push(stem);
        }
        names.sort();

        let upper = fn_name.to_ascii_uppercase();
        for (idx, name) in names.iter().enumerate() {
            let rel = format!("/pcm/{fn_name}/{name}.rice");
            code.push_str(&format!(
                "static {upper}_{idx}: EncodedPcm = EncodedPcm::new(include_bytes!(concat!(env!(\"OUT_DIR\"), {rel:?})));\n"
            ));
        }
        code.push_str(&format!("pub fn {fn_name}(name: &str) -> &'static [u8] {{\n    match name {{\n"));
        for (idx, name) in names.iter().enumerate() {
            code.push_str(&format!("        {name:?} => {upper}_{idx}.get(),\n"));
        }
        code.push_str(&format!("        other => panic!(\"missing {fn_name} audio clip: {{other}}\"),\n    }}\n}}\n"));

        let list_name = match fn_name {
            "arena" => "all_arena",
            "instrument" => "all_instruments",
            "string" => "all_strings",
            _ => unreachable!(),
        };
        code.push_str(&format!("#[cfg(test)]\npub(super) fn {list_name}() -> Vec<(&'static str, &'static EncodedPcm)> {{\n    vec![\n"));
        for (idx, name) in names.iter().enumerate() {
            code.push_str(&format!("        ({name:?}, &{upper}_{idx}),\n"));
        }
        code.push_str("    ]\n}\n");
    }

    let _ = (raw_total, enc_total);
    std::fs::write(out_dir.join("pcm_assets.rs"), code).expect("OUT_DIR pcm_assets.rs is writable");
}

fn main() {
    pack_manager();
    pack_fonts();
    pack_prices();
    pack_win2k_icons();
    pack_pcm();
    pack_files();
    hide_console();
    embed_windows_resources();
    println!("cargo:rustc-env=HEXU_UI_REVISION={}", revision());
    println!("cargo:rustc-check-cfg=cfg(hexu_ui_ghostty)");
    println!("cargo:rerun-if-env-changed=HEXU_UI_GHOSTTY_PREFIX");
    println!("cargo:rerun-if-changed=deps/ghostty/hexu-ui.c");
    println!("cargo:rerun-if-changed=src/processes/macos_inspect.c");
    println!("cargo:rerun-if-changed=src/audio_mute_windows.c");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-env-changed=HEXU_DARWIN_STUBS_SHA256");
        cc::Build::new()
            .file("src/processes/macos_inspect.c")
            .compile("hexu_ui_macos_inspect");
        println!("cargo:rustc-link-lib=framework=IOKit");
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
    }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        cc::Build::new()
            .file("src/audio_mute_windows.c")
            .compile("hexu_ui_windows_audio_mute");
        println!("cargo:rustc-link-lib=dylib=ole32");
    }
    println!("cargo:rerun-if-changed=src/glibc.c");
    let is_target = |key: &str, value: &str| env::var(key).as_deref() == Ok(value);
    if is_target("CARGO_CFG_TARGET_ARCH", "wasm32") {
        return;
    }
    if is_target("CARGO_CFG_TARGET_OS", "linux") && is_target("CARGO_CFG_TARGET_ENV", "gnu") {
        // Before libghostty-vt, and without what would drop the symbol versions or call itself.
        cc::Build::new()
            .file("src/glibc.c")
            .flag("-fno-builtin")
            .flag("-fno-lto")
            .compile("hexu_ui_glibc");
        println!("cargo:rustc-link-lib=dylib=m");
    }
    let Some(prefix) = env::var_os("HEXU_UI_GHOSTTY_PREFIX").map(PathBuf::from).or_else(built_here) else {
        println!("cargo:warning=no terminals in this build, since libghostty-vt is missing: run `make hexu-ui-ghostty`");
        return;
    };
    let lib = prefix.join("lib");
    let include = prefix.join("include");
    let (name, archive) = terminal_library();
    let archive = lib.join(archive);
    println!("cargo:rerun-if-changed={}", include.display());
    println!("cargo:rerun-if-changed={}", archive.display());
    cc::Build::new()
        .include(include)
        .define("GHOSTTY_STATIC", None)
        .file("deps/ghostty/hexu-ui.c")
        .compile("hexu_ui_ghostty_bridge");
    println!("cargo:rustc-link-search=native={}", lib.display());
    if is_target("CARGO_CFG_TARGET_OS", "macos") {
        // The macOS linker may select the adjacent dylib when it searches by name.
        println!("cargo:rustc-link-arg={}", archive.display());
    } else {
        println!("cargo:rustc-link-lib=static={name}");
    }
    println!("cargo:rustc-cfg=hexu_ui_ghostty");
}
