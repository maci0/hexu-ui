/// The files of the bundled skills, by their path in a skills directory.
pub(crate) const SKILL_FILES: [(&str, &[u8]); 8] = [
    (
        "hexu-ui/SKILL.md",
        include_bytes!("../../skills/hexu-ui/SKILL.md"),
    ),
    (
        "hexu-ui-tabbar/SKILL.md",
        include_bytes!("../../skills/hexu-ui-tabbar/SKILL.md"),
    ),
    (
        "hexu-ui-plugin/SKILL.md",
        include_bytes!("../../skills/hexu-ui-plugin/SKILL.md"),
    ),
    (
        "hexu-ui-plugin/scripts/preview.ts",
        include_bytes!("../../skills/hexu-ui-plugin/scripts/preview.ts"),
    ),
    (
        "hexu-tidy/SKILL.md",
        include_bytes!("../../skills/hexu-tidy/SKILL.md"),
    ),
    (
        "hexu-tidy/scripts/tidy.ts",
        include_bytes!("../../skills/hexu-tidy/scripts/tidy.ts"),
    ),
    (
        "hexu-ui-bug-triage/SKILL.md",
        include_bytes!("../../skills/hexu-ui-bug-triage/SKILL.md"),
    ),
    (
        "hexu-ui-bug-fix/SKILL.md",
        include_bytes!("../../skills/hexu-ui-bug-fix/SKILL.md"),
    ),
];

pub(crate) const HOME_ROOTS: &[&str] = &[
    ".gemini/config/skills",
    ".gemini/antigravity/skills",
    ".gemini/antigravity-cli/skills",
];

pub(crate) const ROOTS: &[&str] = &[
    ".agents/skills",
    ".agent/skills",
    ".codex/skills",
    ".claude/skills",
    ".gemini/skills",
    ".config/opencode/skills",
    ".config/opencode/skill",
    ".opencode/skills",
    ".opencode/skill",
    ".cursor/skills",
    ".github/skills",
    ".windsurf/skills",
    ".kiro/skills",
    ".copilot/skills",
    ".microagent/skills",
];

/// Renamed bundled skills mapped from their legacy name to their current canonical name.
#[allow(unused_imports)]
pub(crate) use hexu_skills_api::{
    Frontmatter, LEGACY_SKILL_ALIASES, canonical_skill_name, is_release_skill,
};

pub(crate) const MANIFEST: &str = ".hexu-managed-files.json";
#[allow(dead_code)]
pub(crate) const LEGACY_MANIFEST: &str = ".paseo-managed-files.json";
#[allow(dead_code)]
pub(crate) const MANIFESTS: [&str; 2] = [MANIFEST, LEGACY_MANIFEST];

#[allow(dead_code)]
pub(crate) fn is_manifest_file(path: &std::path::Path) -> bool {
    MANIFESTS.iter().any(|name| path == std::path::Path::new(name))
}

pub(crate) fn parse_frontmatter(text: &str) -> Frontmatter {
    crate::core_services::skills_catalog().parse_frontmatter(text)
}
