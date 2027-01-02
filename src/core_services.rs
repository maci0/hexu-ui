//! Bind shared `hexu-core` plugin services once at initialization.
//!
//! All service references are resolved from an immutable process-lifetime registry
//! so hot UI rendering, sorting, and projection paths perform zero registry lookups
//! and zero avoidable heap allocations.

use hexu_activity_api::{ACTIVITY_PRESENTATION, ActivityPresentationService};
use hexu_activity_presentation_plugin::ActivityPresentationPlugin;
use hexu_endpoint_api::{DirectEndpoint, DirectEndpointError, ENDPOINT, EndpointResolver};
use hexu_endpoint_plugin::EndpointPlugin;
use hexu_files_api::{FILES_PRESENTATION, FilesPresentationService};
use hexu_files_presentation_plugin::FilesPresentationPlugin;
#[cfg(not(target_arch = "wasm32"))]
use hexu_home_api::{PASEO_HOME, PaseoHomeService};
#[cfg(not(target_arch = "wasm32"))]
use hexu_paseo_home_plugin::PaseoHomePlugin;
use hexu_plugin_api::{
    host::{Catalog, Context, Exports, Plugin},
    registry::{Deployment, Registry},
};
use hexu_provider_api::account::{ACCOUNT, Account, QuotaTone};
use hexu_provider_plugin::AccountPlugin;
use hexu_skills_api::{SKILLS_CATALOG, SkillsCatalogService};
use hexu_skills_catalog_plugin::SkillsCatalogPlugin;
#[cfg(not(target_arch = "wasm32"))]
use hexu_updates_replacement_api::{UPDATES_REPLACEMENT, UpdatesReplacementService};
#[cfg(not(target_arch = "wasm32"))]
use hexu_updates_replacement_plugin::UpdatesReplacementPlugin;
use hexu_updates_selection_api::{UPDATES_SELECTION, UpdatesSelectionService};
use hexu_updates_selection_plugin::UpdatesSelectionPlugin;
use std::{io, sync::LazyLock};

const CONSUMER_ID: &str = "ui";

struct UiHost;

impl Plugin for UiHost {
    fn id(&self) -> &'static str {
        "ui-host"
    }

    fn mount(&self, context: Context<'_>) -> io::Result<Exports> {
        context.require(SKILLS_CATALOG)?;
        context.require(FILES_PRESENTATION)?;
        context.require(ACTIVITY_PRESENTATION)?;
        context.require(ACCOUNT)?;
        context.require(UPDATES_SELECTION)?;
        #[cfg(not(target_arch = "wasm32"))]
        context.require(UPDATES_REPLACEMENT)?;
        context.require(ENDPOINT)?;
        #[cfg(not(target_arch = "wasm32"))]
        context.require(PASEO_HOME)?;
        Ok(Exports::default())
    }
}

fn start(profile: Deployment) -> io::Result<Registry<Exports>> {
    let mut catalog = Catalog::default();
    catalog.register(SkillsCatalogPlugin)?;
    catalog.register(FilesPresentationPlugin)?;
    catalog.register(ActivityPresentationPlugin)?;
    catalog.register(AccountPlugin)?;
    catalog.register(UpdatesSelectionPlugin)?;
    #[cfg(not(target_arch = "wasm32"))]
    catalog.register(UpdatesReplacementPlugin)?;
    catalog.register(EndpointPlugin)?;
    #[cfg(not(target_arch = "wasm32"))]
    catalog.register(PaseoHomePlugin)?;
    catalog.register(UiHost)?;
    catalog
        .start(profile)
        .map_err(|err| io::Error::other(format!("{err:?}")))
}

#[cfg(not(target_arch = "wasm32"))]
const PROFILE: &str = include_str!("core-plugins.json");

#[cfg(target_arch = "wasm32")]
const PROFILE: &str = include_str!("core-plugins-wasm.json");

static REGISTRY: LazyLock<Registry<Exports>> = LazyLock::new(|| {
    let profile: Deployment =
        serde_json::from_str(PROFILE).expect("valid embedded hexu-core plugin profile");
    start(profile).expect("hexu-core plugin services must bind cleanly")
});

struct BoundServices {
    skills: &'static dyn SkillsCatalogService,
    files: &'static dyn FilesPresentationService,
    activity: &'static dyn ActivityPresentationService,
    account: &'static dyn Account,
    updates_selection: &'static dyn UpdatesSelectionService,
    #[cfg(not(target_arch = "wasm32"))]
    updates_replacement: &'static dyn UpdatesReplacementService,
    endpoint: &'static dyn EndpointResolver,
    #[cfg(not(target_arch = "wasm32"))]
    paseo_home: &'static dyn PaseoHomeService,
}

static SERVICES: LazyLock<BoundServices> = LazyLock::new(|| {
    let host = &*REGISTRY;
    BoundServices {
        skills: host
            .lookup(CONSUMER_ID, SKILLS_CATALOG)
            .expect("skills.catalog v1 bound"),
        files: host
            .lookup(CONSUMER_ID, FILES_PRESENTATION)
            .expect("files.presentation v1 bound"),
        activity: host
            .lookup(CONSUMER_ID, ACTIVITY_PRESENTATION)
            .expect("activity.presentation v1 bound"),
        account: host
            .lookup(CONSUMER_ID, ACCOUNT)
            .expect("provider.account v1 bound"),
        updates_selection: host
            .lookup(CONSUMER_ID, UPDATES_SELECTION)
            .expect("updates.selection v1 bound"),
        #[cfg(not(target_arch = "wasm32"))]
        updates_replacement: host
            .lookup(CONSUMER_ID, UPDATES_REPLACEMENT)
            .expect("updates.replacement v1 bound"),
        endpoint: host
            .lookup(CONSUMER_ID, ENDPOINT)
            .expect("connectivity.endpoint v1 bound"),
        #[cfg(not(target_arch = "wasm32"))]
        paseo_home: host
            .lookup(CONSUMER_ID, PASEO_HOME)
            .expect("host.paseo-home v1 bound"),
    }
});

#[inline]
pub(crate) fn skills_catalog() -> &'static dyn SkillsCatalogService {
    SERVICES.skills
}

#[inline]
pub(crate) fn files_presentation() -> &'static dyn FilesPresentationService {
    SERVICES.files
}

#[inline]
pub(crate) fn activity_presentation() -> &'static dyn ActivityPresentationService {
    SERVICES.activity
}

#[inline]
pub(crate) fn provider_account() -> &'static dyn Account {
    SERVICES.account
}

#[inline]
pub(crate) fn updates_selection() -> &'static dyn UpdatesSelectionService {
    SERVICES.updates_selection
}

#[cfg(not(target_arch = "wasm32"))]
#[inline]
pub(crate) fn updates_replacement() -> &'static dyn UpdatesReplacementService {
    SERVICES.updates_replacement
}

#[inline]
#[allow(dead_code)]
pub(crate) fn endpoint_resolver() -> &'static dyn EndpointResolver {
    SERVICES.endpoint
}

#[cfg(not(target_arch = "wasm32"))]
#[inline]
pub(crate) fn paseo_home() -> &'static dyn PaseoHomeService {
    SERVICES.paseo_home
}

/// Normalize a direct WebSocket endpoint through the bound `connectivity.endpoint` v1 provider.
pub(crate) fn normalize_direct_ws(input: &str) -> Result<DirectEndpoint, DirectEndpointError> {
    endpoint_resolver().normalize_direct_ws(input)
}

/// Classify a percentage reading through the bound `provider.account` v1 contract with zero
/// heap allocations.
pub(crate) fn quota_tone(used_percent: f64) -> Option<QuotaTone> {
    provider_account().quota_tone(used_percent)
}

#[cfg(test)]
mod tests;
