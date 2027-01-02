//! The themes in the groups that every picker lists them in.
use crate::config::AppConfig;
use crate::plugin_aot::AotPluginTheme;
use crate::theme::{Palette, ThemeKind};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;

/// A heading in the pickers. [`ThemeKind::group`] puts the built-in themes under one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeGroup {
    Light,
    Dark,
    Retro,
    Accessibility,
    Plugins,
}

impl ThemeGroup {
    pub const ALL: [Self; 5] = [Self::Light, Self::Dark, Self::Retro, Self::Accessibility, Self::Plugins];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Dark => "Dark",
            Self::Retro => "Retro",
            Self::Accessibility => "Accessibility",
            Self::Plugins => "Plugins",
        }
    }
}

/// A theme of the app, or the ID of one of a plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThemeChoice {
    Builtin(ThemeKind),
    Plugin(String),
}

/// Stands before the ID of a plugin's theme where a setting can also name a built-in one.
const PLUGIN_PREFIX: &str = "plugin:";

impl ThemeChoice {
    /// What Auto uses until another theme is chosen for a dark or a light system.
    pub const fn auto_default(system_dark: bool) -> Self {
        Self::Builtin(ThemeKind::Auto.resolve(system_dark))
    }
}

impl Serialize for ThemeChoice {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Builtin(kind) => kind.serialize(serializer),
            Self::Plugin(id) => serializer.collect_str(&format_args!("{PLUGIN_PREFIX}{id}")),
        }
    }
}

/// Reads the saved theme of Auto for a dark or a light system. A value that names no theme for it
/// gives the default, so that one bad entry does not cost the other settings.
pub fn read_auto_theme<'de, const DARK: bool, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<ThemeChoice, D::Error> {
    let saved = serde_json::Value::deserialize(deserializer)?;
    if let Some(id) = saved
        .as_str()
        .and_then(|text| text.strip_prefix(PLUGIN_PREFIX))
        .filter(|id| !id.is_empty())
    {
        return Ok(ThemeChoice::Plugin(id.to_owned()));
    }
    let kind = ThemeKind::deserialize(saved).ok().filter(|kind| ThemeRef::Builtin(*kind).suits(DARK));
    Ok(kind.map_or(ThemeChoice::auto_default(DARK), ThemeChoice::Builtin))
}

impl AppConfig {
    /// The theme that Auto stands for. Nothing else resolves Auto. A theme that is gone, or no longer
    /// fits the system appearance, gives way to the default.
    pub fn auto_theme<'a>(
        &self,
        system_dark: bool,
        plugin: impl FnOnce(&str) -> Option<&'a AotPluginTheme>,
    ) -> ThemeRef<'a> {
        let chosen = if system_dark { &self.auto_dark_theme } else { &self.auto_light_theme };
        let theme = match chosen {
            ThemeChoice::Builtin(kind) => Some(ThemeRef::Builtin(*kind)),
            ThemeChoice::Plugin(id) => plugin(id).map(ThemeRef::Plugin),
        };
        theme
            .filter(|theme| theme.suits(system_dark))
            .unwrap_or(ThemeRef::Builtin(ThemeKind::Auto.resolve(system_dark)))
    }

    /// What `theme` is drawn as before the system appearance and the plugins are known. The first
    /// frame corrects it.
    pub fn startup_theme(&self, theme: ThemeKind) -> ThemeKind {
        match self.auto_theme(true, |_| None) {
            ThemeRef::Builtin(kind) if theme == ThemeKind::Auto => kind,
            _ => theme,
        }
    }
}

/// The name of a plugin's theme that says so.
pub fn plugin_theme_name(name: &str) -> String {
    format!("{name} (plugin)")
}

/// A theme that a picker can list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ThemeRef<'a> {
    Builtin(ThemeKind),
    Plugin(&'a AotPluginTheme),
}

impl<'a> ThemeRef<'a> {
    pub fn name(self) -> &'a str {
        match self {
            Self::Builtin(kind) => kind.name(),
            Self::Plugin(theme) => &theme.name,
        }
    }

    /// The name where no heading tells a plugin's theme from a built-in one of the same name, and for
    /// screen readers.
    pub fn full_name(self) -> Cow<'a, str> {
        match self {
            Self::Builtin(kind) => kind.name().into(),
            Self::Plugin(theme) => plugin_theme_name(&theme.name).into(),
        }
    }

    pub fn palette(self) -> Palette {
        match self {
            Self::Builtin(kind) => Palette::for_theme(kind),
            Self::Plugin(theme) => Palette::from_plugin_theme(theme),
        }
    }

    pub fn choice(self) -> ThemeChoice {
        match self {
            Self::Builtin(kind) => ThemeChoice::Builtin(kind),
            Self::Plugin(theme) => ThemeChoice::Plugin(theme.id.clone()),
        }
    }

    /// Whether Auto can use the theme on a dark or a light system. Neither Auto itself nor a plugin's
    /// theme that does not say what it is suits any.
    pub fn suits(self, system_dark: bool) -> bool {
        match self {
            Self::Builtin(kind) => kind != ThemeKind::Auto && kind.is_dark() == system_dark,
            Self::Plugin(theme) => {
                theme.appearance.trim().eq_ignore_ascii_case(if system_dark { "dark" } else { "light" })
            }
        }
    }

    /// What tells the theme from the others in a list.
    pub fn key(self) -> (Option<ThemeKind>, &'a str) {
        match self {
            Self::Builtin(kind) => (Some(kind), ""),
            Self::Plugin(theme) => (None, &theme.id),
        }
    }
}

/// Themes under their groups, with the score of each for what was searched.
pub type ThemeGroups<'a> = Vec<(Option<ThemeGroup>, Vec<(ThemeRef<'a>, i32)>)>;

/// Every theme under its group, without the empty groups. Auto comes first and has none.
pub fn sections<'a>(
    plugins: impl IntoIterator<Item = &'a AotPluginTheme>,
) -> Vec<(Option<ThemeGroup>, Vec<ThemeRef<'a>>)> {
    let mut sections: Vec<_> = std::iter::once(None)
        .chain(ThemeGroup::ALL.map(Some))
        .map(|group| {
            let themes = ThemeKind::ALL.into_iter().filter(|kind| kind.group() == group);
            (group, themes.map(ThemeRef::Builtin).collect::<Vec<_>>())
        })
        .collect();
    if let Some((_, themes)) = sections.iter_mut().find(|(group, _)| *group == Some(ThemeGroup::Plugins)) {
        themes.extend(plugins.into_iter().map(ThemeRef::Plugin));
    }
    sections.retain(|(_, themes)| !themes.is_empty());
    sections
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_theme_is_listed_once_in_the_order_of_all() {
        let sections = sections([]);
        assert_eq!(sections[0], (None, vec![ThemeRef::Builtin(ThemeKind::Auto)]));
        let mut count = 0;
        for (group, themes) in &sections {
            assert!(!themes.is_empty(), "{group:?} is an empty heading");
            let places: Vec<_> = themes
                .iter()
                .map(|theme| {
                    let ThemeRef::Builtin(kind) = *theme else { panic!("{theme:?} is not built in") };
                    assert_eq!(kind.group(), *group);
                    ThemeKind::ALL.iter().position(|other| *other == kind).expect("in ALL")
                })
                .collect();
            assert!(places.is_sorted(), "{group:?}: {themes:?}");
            count += places.len();
        }
        assert_eq!(count, ThemeKind::ALL.len());
        assert!(sections.iter().all(|(group, _)| *group != Some(ThemeGroup::Plugins)));
    }

    #[test]
    fn a_theme_in_light_or_dark_looks_like_it() {
        for kind in ThemeKind::ALL {
            match kind.group() {
                Some(ThemeGroup::Light) => assert!(!kind.is_dark(), "{kind:?}"),
                Some(ThemeGroup::Dark) => assert!(kind.is_dark(), "{kind:?}"),
                _ => {}
            }
        }
    }

    #[test]
    fn plugin_themes_stand_last_under_their_own_heading() {
        let plugins = ["one", "two"].map(|id| AotPluginTheme { id: id.into(), ..Default::default() });
        let sections = sections(&plugins);
        let (group, themes) = sections.last().unwrap();
        assert_eq!(*group, Some(ThemeGroup::Plugins));
        assert_eq!(themes.iter().map(|theme| theme.key().1).collect::<Vec<_>>(), ["one", "two"]);
    }

    fn plugin(id: &str, appearance: &str) -> AotPluginTheme {
        AotPluginTheme { id: id.into(), name: id.into(), appearance: appearance.into(), ..Default::default() }
    }

    #[test]
    fn auto_uses_light_and_paseo_dark_until_a_pair_is_chosen() {
        let old: AppConfig = serde_json::from_str(r#"{"theme":"auto"}"#).unwrap();
        assert_eq!(old.theme, ThemeKind::Auto);
        assert_eq!(old.auto_theme(false, |_| None), ThemeRef::Builtin(ThemeKind::Light));
        assert_eq!(old.auto_theme(true, |_| None), ThemeRef::Builtin(ThemeKind::PaseoDark));
        assert_eq!(old.startup_theme(ThemeKind::Zinc), ThemeKind::Zinc);

        let config: AppConfig =
            serde_json::from_str(r#"{"autoLightTheme":"macOs9","autoDarkTheme":"midnight"}"#).unwrap();
        assert_eq!(config.auto_theme(false, |_| None), ThemeRef::Builtin(ThemeKind::MacOs9));
        assert_eq!(config.auto_theme(true, |_| None), ThemeRef::Builtin(ThemeKind::Midnight));
        assert_eq!(config.startup_theme(ThemeKind::Auto), ThemeKind::Midnight);
        let saved = serde_json::to_string(&config).unwrap();
        assert_eq!(serde_json::from_str::<AppConfig>(&saved).unwrap(), config);
    }

    #[test]
    fn a_broken_or_unfit_theme_for_auto_gives_the_default_and_keeps_the_other_settings() {
        let read = |text: &str| serde_json::from_str::<AppConfig>(text).expect(text);
        for bad in [r#""no such theme""#, r#""""#, r#""plugin:""#, "null", "7", "{}", r#"["light"]"#, r#""auto""#] {
            let text = format!(r#"{{"autoLightTheme":{bad},"autoDarkTheme":{bad},"theme":"zinc"}}"#);
            assert_eq!(read(&text), read(r#"{"theme":"zinc"}"#), "{bad}");
        }
        assert_eq!(read(r#"{"autoLightTheme":"midnight","autoDarkTheme":"macOs9"}"#), read("{}"));
    }

    #[test]
    fn auto_takes_a_plugin_theme_that_says_it_fits_and_does_without_a_missing_one() {
        let config: AppConfig = serde_json::from_str(r#"{"autoDarkTheme":"plugin:night"}"#).unwrap();
        assert_eq!(config.auto_dark_theme, ThemeChoice::Plugin("night".into()));
        assert_eq!(serde_json::to_value(&config).unwrap()["autoDarkTheme"], "plugin:night");
        let night = plugin("night", " dark ");
        assert_eq!(config.auto_theme(true, |id| (id == "night").then_some(&night)), ThemeRef::Plugin(&night));
        for other in [None, Some(plugin("night", "light")), Some(plugin("night", ""))] {
            assert_eq!(config.auto_theme(true, |_| other.as_ref()), ThemeRef::Builtin(ThemeKind::PaseoDark));
        }
    }

    #[test]
    fn auto_never_offers_itself_and_every_other_theme_on_one_side() {
        for kind in ThemeKind::ALL {
            let sides = [false, true].map(|dark| ThemeRef::Builtin(kind).suits(dark));
            assert_eq!(sides.iter().filter(|suits| **suits).count(), usize::from(kind != ThemeKind::Auto), "{kind:?}");
        }
    }
}
