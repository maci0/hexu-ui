use crossbeam_channel::{Receiver, TryRecvError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};
use url::Url;

pub mod bundled;

mod catalog;
mod provenance;
#[cfg(not(target_arch = "wasm32"))]
mod legacy_index;
use catalog::{HOME_ROOTS, ROOTS};
pub(crate) use catalog::SKILL_FILES;

#[derive(Clone, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Source {
    pub source: String,
    pub source_type: String,
    pub source_url: String,
    pub updated_at: String,
    pub skill_path: String,
    pub installed_at: String,
    pub commit: String,
    pub computed_hash: String,
    pub skill_name: String,
    skill_folder_hash: String,
    source_base_url: String,
    well_known_digest: String,
    #[serde(alias = "ref")]
    pub source_ref: String,
}

impl Source {
    pub fn url(&self) -> Option<Url> {
        if matches!(self.source_type.as_str(), "github" | "Skillfish") {
            let mut url = https_url(&format!("https://github.com/{}", self.source))?;
            if !self.skill_path.is_empty() {
                let revision = if !self.commit.is_empty() { &self.commit }
                    else if !self.source_ref.is_empty() { &self.source_ref } else { "HEAD" };
                url.path_segments_mut().ok()?.push("blob").push(revision).extend(self.skill_path.split('/'));
            }
            return Some(url);
        }
        https_url(&self.source_url)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Local,
    Unsupported,
    Unchecked,
    Current,
    Update,
    Unavailable,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::Unsupported => "Update check unavailable",
            Self::Unchecked => "Not checked",
            Self::Current => "Up to date",
            Self::Update => "Update available",
            Self::Unavailable => "Couldn’t verify",
        }
    }
}

#[derive(Clone)]
pub struct Location {
    pub path: PathBuf,
    pub project: bool,
    pub linked: bool,
}

#[derive(Clone)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub version: String,
    pub file: PathBuf,
    pub directory: PathBuf,
    pub instruction_tokens: Option<u64>,
    pub locations: Vec<Location>,
    pub source: Option<Source>,
    pub status: Status,
    pub update: Option<Update>,
}

#[derive(Clone)]
pub struct Update {
    pub name: String,
    tracked: Source,
    directory: PathBuf,
    file: PathBuf,
    project: bool,
}

impl Update {
    pub fn source(&self) -> &str {
        &self.tracked.source
    }

    pub fn scope(&self) -> &'static str {
        if self.project { "workspace" } else { "user" }
    }
}

pub const CLI_VERSION: &str = "1.12.1";

#[derive(Clone)]
pub struct BrokenLink {
    pub path: PathBuf,
    pub target: PathBuf,
    parent: PathBuf,
}

#[derive(Clone)]
pub struct Consolidation {
    pub path: PathBuf,
    pub target: PathBuf,
}

#[derive(Clone)]
pub enum Action {
    Update(Update),
    Unlink(BrokenLink),
    Consolidate(Consolidation),
    ConsolidateAll(std::sync::Arc<[Consolidation]>),
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Updates,
    Hygiene,
    Usage,
}

#[derive(Clone, Default)]
pub struct Inventory {
    pub skills: Vec<Skill>,
    pub warnings: Vec<String>,
    pub broken_links: Vec<BrokenLink>,
    pub unmatched: Vec<(String, PathBuf)>,
    pub duplicates: Vec<String>,
    pub consolidations: Vec<Consolidation>,
    pub notice: Option<String>,
    pub consolidations_ready: bool,
    pub unique_name_count: usize,
    pub unavailable_count: usize,
    pub current_count: usize,
    pub tracked_count: usize,
    pub update_count: usize,
}

impl Inventory {
    pub fn recompute_stats(&mut self) {
        let mut unique = 0usize;
        let mut updates = 0usize;
        let mut unavailable = 0usize;
        self.current_count = 0;
        self.tracked_count = 0;
        let mut previous: Option<&str> = None;
        for skill in &self.skills {
            if previous != Some(skill.name.as_str()) {
                unique += 1;
                previous = Some(skill.name.as_str());
            }
            self.tracked_count += usize::from(skill.update.is_some());
            match skill.status {
                Status::Update => updates += 1,
                Status::Unavailable => unavailable += 1,
                Status::Current => self.current_count += 1,
                _ => {}
            }
        }
        self.unique_name_count = unique;
        self.update_count = updates;
        self.unavailable_count = unavailable;
    }

    pub fn copy_for(&self, skill: &Skill) -> Option<&Consolidation> {
        let index = self.consolidations.binary_search_by(|copy| copy.path.cmp(&skill.directory)).ok()?;
        self.consolidations.get(index)
    }

    pub fn update_count(&self) -> usize {
        self.update_count
    }
}

struct ScanUpdate {
    inventory: Inventory,
    done: bool,
}

#[derive(Deserialize)]
struct LegacyReads {
    latest: String,
    calls: HashSet<(String, String)>,
}

#[derive(Default, Deserialize, Serialize)]
struct ObservedReads {
    latest: String,
    sessions: HashMap<String, HashMap<String, Option<ReadDetail>>>,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
struct ReadDetail {
    at: i64,
    project: Option<String>,
    provider: Option<String>,
    output_tokens: Option<u64>,
}

#[derive(Default)]
pub struct ReadContext<'a> {
    pub project: Option<&'a str>,
    pub provider: Option<&'a str>,
    pub output_bytes: Option<usize>,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub enum UsagePeriod {
    #[default]
    All,
    Days7,
    Days30,
    Days90,
    Dormant,
}

impl UsagePeriod {
    fn days(self) -> i64 {
        match self {
            Self::All => 0,
            Self::Days7 => 7,
            Self::Days30 | Self::Dormant => 30,
            Self::Days90 => 90,
        }
    }
}

pub struct RecentRead {
    pub agent: String,
    call: String,
    pub at: i64,
    pub project: Option<String>,
    pub provider: Option<String>,
    pub output_tokens: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub enum UsageOrder {
    #[default]
    MostRead,
    Unused,
    Largest,
    Recent,
}

#[derive(Default)]
pub struct SkillStats {
    pub name: String,
    /// The first of the installed copies.
    pub file: PathBuf,
    pub reads: usize,
    pub last_read: Option<jiff::Timestamp>,
    sessions: HashSet<String>,
    pub projects: BTreeMap<String, usize>,
    pub providers: BTreeMap<String, usize>,
    pub recent: Vec<RecentRead>,
    pub output_tokens: u64,
    pub reads_with_output: usize,
    ever_used: bool,
    pub instruction_tokens: Option<u64>,
}

impl SkillStats {
    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    fn add_read(&mut self, agent: &str, call: &str, detail: &ReadDetail) {
        if let Some(project) = &detail.project {
            *self.projects.entry(project.clone()).or_default() += 1;
        }
        if let Some(provider) = &detail.provider {
            *self.providers.entry(provider.clone()).or_default() += 1;
        }
        if let Some(tokens) = detail.output_tokens {
            self.output_tokens += tokens;
            self.reads_with_output += 1;
        }
        let index = self.recent.partition_point(|read| {
            (read.at, read.agent.as_str(), read.call.as_str()) >= (detail.at, agent, call)
        });
        if index < 5 {
            self.recent.insert(index, RecentRead {
                agent: agent.to_owned(),
                call: call.to_owned(),
                at: detail.at,
                project: detail.project.clone(),
                provider: detail.provider.clone(),
                output_tokens: detail.output_tokens,
            });
            self.recent.truncate(5);
        }
    }
}

#[derive(Default)]
pub struct UsageStats {
    pub rows: Vec<SkillStats>,
    pub used: usize,
    pub used_in_period: usize,
    /// Skills that were read, but not in the last days of [`UsagePeriod::Dormant`].
    pub dormant: usize,
    pub reads: usize,
    pub instruction_tokens: u64,
    pub unused_instruction_tokens: u64,
    pub sized_skills: usize,
    pub first_detailed_read: Option<i64>,
    pub last_detailed_read: Option<i64>,
    row_indices: HashMap<String, usize>,
}

impl UsageStats {
    pub fn skill(&self, name: &str) -> Option<&SkillStats> {
        self.row_indices.get(name).map(|&index| &self.rows[index])
    }
}

pub struct DuplicateGroup {
    pub skills: std::ops::Range<usize>,
    pub identical: usize,
    pub targets: HashSet<PathBuf>,
}

#[derive(Default)]
pub struct Library {
    pub duplicate_query: String,
    pub duplicate_groups: Vec<DuplicateGroup>,
    pub matching_copies: usize,
    pub inventory: Inventory,
    pub query: String,
    pub filter: Filter,
    pub recent_first: bool,
    pub pending: Option<Action>,
    pub usage: HashMap<PathBuf, String>,
    usage_timestamps: HashMap<PathBuf, jiff::Timestamp>,
    search_haystacks: Vec<String>,
    cached_query_raw: String,
    cached_query_lower: String,
    usage_loaded: bool,
    observed_reads: HashMap<PathBuf, ObservedReads>,
    usage_stats: Option<UsageStats>,
    pub usage_order: UsageOrder,
    pub usage_period: UsagePeriod,
    usage_day: i64,
    workspace: Option<PathBuf>,
    result: Option<Receiver<ScanUpdate>>,
    loaded: bool,
    pub checking: bool,
    pub applying: bool,
}

impl Library {
    pub fn busy(&self) -> bool {
        self.result.is_some()
    }

    pub fn search_haystack(&self, index: usize) -> &str {
        self.search_haystacks
            .get(index)
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn query_lower(&mut self) -> &str {
        let trimmed = self.query.trim();
        if self.cached_query_raw != trimmed {
            self.usage_stats = None;
            self.cached_query_raw.clear();
            self.cached_query_raw.push_str(trimmed);
            self.cached_query_lower = trimmed.to_lowercase();
        }
        &self.cached_query_lower
    }

    pub fn usage_timestamp(&self, file: &Path) -> Option<jiff::Timestamp> {
        self.usage_timestamps.get(file).copied()
    }

    fn rebuild_search_index(&mut self) {
        self.search_haystacks.clear();
        self.search_haystacks.reserve(self.inventory.skills.len());
        for skill in &self.inventory.skills {
            let mut text = String::with_capacity(
                skill.name.len() + skill.description.len() + 64,
            );
            text.push_str(&skill.name);
            text.push('\n');
            text.push_str(&skill.description);
            text.push('\n');
            text.push_str(&skill.file.to_string_lossy());
            if let Some(source) = &skill.source {
                text.push('\n');
                text.push_str(&source.source);
                text.push('\n');
                text.push_str(&source.source_type);
                for field in [&source.skill_path, &source.source_ref, &source.commit] {
                    text.push('\n');
                    text.push_str(field);
                }
            }
            for location in &skill.locations {
                text.push('\n');
                text.push_str(&location.path.to_string_lossy());
            }
            self.search_haystacks.push(text.to_lowercase());
        }
    }

    // The inventory is sorted by name. Rebuild only on a scan or search edit.
    pub fn filter_duplicates(&mut self) {
        let query = self.duplicate_query.trim().to_lowercase();
        self.duplicate_groups.clear();
        self.matching_copies = 0;
        let mut start = 0;
        for group in self.inventory.skills.chunk_by(|a, b| a.name == b.name) {
            let range = start..start + group.len();
            start = range.end;
            if group.len() < 2 || (!query.is_empty()
                && !range.clone().any(|i| self.search_haystack(i).contains(&query))) {
                continue;
            }
            let mut targets = HashSet::new();
            let mut identical = 0;
            for copy in group.iter().filter_map(|skill| self.inventory.copy_for(skill)) {
                targets.insert(copy.target.clone());
                identical += 1;
            }
            self.matching_copies += identical;
            self.duplicate_groups.push(DuplicateGroup { skills: range, identical, targets });
        }
    }

    pub fn matching_links(&self) -> std::sync::Arc<[Consolidation]> {
        self.duplicate_groups.iter()
            .flat_map(|group| &self.inventory.skills[group.skills.clone()])
            .filter_map(|skill| self.inventory.copy_for(skill).cloned())
            .collect()
    }

    pub fn sync(&mut self, ctx: &egui::Context, workspace: Option<PathBuf>) {
        let mut updated = false;
        if let Some(result) = &self.result {
            loop {
                match result.try_recv() {
                    Ok(update) => {
                        self.inventory = update.inventory;
                        updated = true;
                        if update.done {
                            self.result = None;
                            self.applying = false;
                            break;
                        }
                    }
                    Err(TryRecvError::Disconnected) => {
                        self.inventory
                            .warnings
                            .push("The skills scan did not finish.".into());
                        self.result = None;
                        self.applying = false;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                }
            }
        }
        if updated {
            self.usage_stats = None;
            self.rebuild_search_index();
            self.filter_duplicates();
        }
        if !self.applying && (!self.loaded || self.workspace != workspace) {
            self.pending = None;
            self.workspace = workspace;
            self.inventory = Inventory::default();
            self.usage_stats = None;
            self.search_haystacks.clear();
            self.filter_duplicates();
            self.refresh(ctx, false);
        }
    }

    pub fn refresh(&mut self, ctx: &egui::Context, check: bool) {
        self.start(ctx, check, None, false);
    }

    pub fn ensure_consolidations(&mut self, ctx: &egui::Context) {
        if !self.busy() && !self.inventory.consolidations_ready && !self.inventory.duplicates.is_empty() {
            self.start(ctx, false, None, true);
        }
    }

    pub fn apply(&mut self, ctx: &egui::Context, action: Action) {
        if !self.busy() {
            self.start(ctx, matches!(action, Action::Update(_)), Some(action), false);
        }
    }

    pub fn load_usage(&mut self) {
        if !self.usage_loaded {
            self.usage = crate::session::recall("skills/observed-usage").unwrap_or_default();
            self.usage_timestamps = self
                .usage
                .iter()
                .filter_map(|(path, raw)| raw.parse::<jiff::Timestamp>().ok().map(|ts| (path.clone(), ts)))
                .collect();
            self.observed_reads = crate::session::recall("skills/observed-reads-v2")
                .unwrap_or_else(|| {
                    let legacy: HashMap<PathBuf, LegacyReads> =
                        crate::session::recall("skills/observed-reads-v1").unwrap_or_default();
                    legacy.into_iter().map(|(path, reads)| {
                        let mut migrated = ObservedReads { latest: reads.latest, ..Default::default() };
                        for (agent, call) in reads.calls {
                            migrated.sessions.entry(agent).or_default().insert(call, None);
                        }
                        (path, migrated)
                    }).collect()
                });
            for (path, reads) in &self.observed_reads {
                if let Ok(at) = reads.latest.parse::<jiff::Timestamp>()
                    && self.usage_timestamps.get(path).is_none_or(|previous| at > *previous)
                {
                    self.usage_timestamps.insert(path.clone(), at);
                    self.usage.insert(path.clone(), reads.latest.clone());
                }
            }
            self.usage_loaded = true;
            self.usage_stats = None;
        }
    }

    pub fn set_usage_period(&mut self, period: UsagePeriod, now: i64) {
        let day = now.div_euclid(86_400);
        if self.usage_period != period || (period != UsagePeriod::All && self.usage_day != day) {
            self.usage_stats = None;
        }
        self.usage_period = period;
        self.usage_day = day;
    }

    pub fn stats(&mut self) -> &UsageStats {
        self.query_lower();
        self.usage_stats.get_or_insert_with(|| {
            let mut by_name = BTreeMap::<&str, SkillStats>::new();
            let query = &self.cached_query_lower;
            let mut matches = HashSet::new();
            let mut first_detailed_read = None;
            let mut last_detailed_read = None;
            let period = self.usage_period;
            let cutoff = (self.usage_day - period.days() + 1) * 86_400;
            for (index, skill) in self.inventory.skills.iter().enumerate() {
                if !query.is_empty() && self.search_haystacks[index].contains(query) {
                    matches.insert(skill.name.as_str());
                }
                let entry = by_name.entry(&skill.name).or_insert_with(|| SkillStats {
                    name: skill.name.clone(),
                    file: skill.file.clone(),
                    ..Default::default()
                });
                let last_read = self.usage_timestamps.get(&skill.file).copied();
                entry.ever_used |= last_read.is_some();
                entry.last_read = entry.last_read.max(last_read);
                let mut counted = 0;
                if let Some(reads) = self.observed_reads.get(&skill.file) {
                    for (agent, calls) in &reads.sessions {
                        let mut session_reads = 0;
                        for (call, detail) in calls {
                            if let Some(detail) = detail {
                                first_detailed_read = Some(first_detailed_read
                                    .map_or(detail.at, |at: i64| at.min(detail.at)));
                                last_detailed_read = last_detailed_read.max(Some(detail.at));
                                if matches!(period, UsagePeriod::All | UsagePeriod::Dormant)
                                    || detail.at >= cutoff
                                {
                                    entry.add_read(agent, call, detail);
                                    session_reads += 1;
                                }
                            } else if matches!(period, UsagePeriod::All | UsagePeriod::Dormant) {
                                session_reads += 1;
                            }
                        }
                        if session_reads > 0 {
                            entry.sessions.insert(agent.clone());
                            counted += session_reads;
                        }
                    }
                }
                entry.reads += if matches!(period, UsagePeriod::All | UsagePeriod::Dormant) {
                    counted.max(usize::from(last_read.is_some()))
                } else {
                    counted
                };
                entry.instruction_tokens = entry.instruction_tokens.max(skill.instruction_tokens);
            }
            let mut rows: Vec<_> = by_name.into_values().collect();
            let used = rows.iter().filter(|row| row.ever_used).count();
            let used_in_period = rows.iter().filter(|row| row.reads > 0).count();
            let is_dormant = |row: &SkillStats| row.last_read.is_some_and(|at| at.as_second() < cutoff);
            let dormant = if period == UsagePeriod::Dormant { rows.iter().filter(|row| is_dormant(row)).count() } else { 0 };
            let reads = rows.iter().map(|row| row.reads).sum();
            let instruction_tokens = rows.iter().filter_map(|row| row.instruction_tokens).sum();
            let unused_instruction_tokens = rows.iter()
                .filter(|row| !row.ever_used)
                .filter_map(|row| row.instruction_tokens)
                .sum();
            let sized_skills = rows.iter().filter(|row| row.instruction_tokens.is_some()).count();
            if period == UsagePeriod::Dormant {
                rows.retain(is_dormant);
            } else if period != UsagePeriod::All && self.usage_order != UsageOrder::Unused {
                rows.retain(|row| row.reads > 0);
            }
            if !query.is_empty() {
                rows.retain(|row| matches.contains(row.name.as_str()));
            }
            match self.usage_order {
                UsageOrder::MostRead => rows.sort_by_key(|row| std::cmp::Reverse(row.reads)),
                UsageOrder::Unused => {
                    rows.retain(|row| !row.ever_used);
                    rows.sort_by_key(|row| std::cmp::Reverse(row.instruction_tokens));
                }
                UsageOrder::Largest => {
                    rows.sort_by_key(|row| std::cmp::Reverse(row.instruction_tokens));
                }
                UsageOrder::Recent => rows.sort_by_key(|row| std::cmp::Reverse(row.last_read)),
            }
            let row_indices = rows.iter().enumerate().map(|(index, row)| (row.name.clone(), index)).collect();
            UsageStats {
                rows,
                used,
                used_in_period,
                dormant,
                reads,
                instruction_tokens,
                unused_instruction_tokens,
                sized_skills,
                first_detailed_read,
                last_detailed_read,
                row_indices,
            }
        })
    }

    pub fn set_usage_order(&mut self, order: UsageOrder) {
        if self.usage_order != order {
            self.usage_order = order;
            self.usage_stats = None;
        }
    }

    pub fn save_usage(&self) {
        crate::session::remember("skills/observed-reads-v2", &self.observed_reads);
    }

    pub fn observe_read(
        &mut self,
        path: &Path,
        agent: &str,
        call: &str,
        timestamp: &str,
        context: ReadContext<'_>,
    ) -> bool {
        if !path.is_absolute()
            || path.file_name().and_then(|name| name.to_str()) != Some("SKILL.md")
        {
            return false;
        }
        let (Ok(path), Ok(observed_at)) =
            (path.canonicalize(), timestamp.parse::<jiff::Timestamp>())
        else {
            return false;
        };
        self.load_usage();
        let reads = self.observed_reads.entry(path.clone()).or_default();
        let id = if call.is_empty() { timestamp } else { call };
        let calls = reads.sessions.entry(agent.to_owned()).or_default();
        let recorded = calls.entry(id.to_owned()).or_default();
        let mut detail = recorded.clone().unwrap_or_else(|| ReadDetail {
            at: observed_at.as_second(),
            project: None,
            provider: None,
            output_tokens: None,
        });
        if detail.project.is_none() {
            detail.project = context.project.filter(|value| !value.is_empty()).map(str::to_owned);
        }
        if detail.provider.is_none() {
            detail.provider = context.provider.filter(|value| !value.is_empty()).map(str::to_owned);
        }
        if detail.output_tokens.is_none() {
            detail.output_tokens = context.output_bytes.map(|bytes| (bytes as u64).div_ceil(4));
        }
        let changed = recorded.as_ref() != Some(&detail);
        if changed {
            *recorded = Some(detail);
        }
        let latest = reads.latest.parse::<jiff::Timestamp>().ok();
        let newer = latest.is_none_or(|previous| observed_at > previous);
        if newer {
            reads.latest = timestamp.to_owned();
            if self.usage_timestamps.get(&path).is_none_or(|previous| observed_at > *previous) {
                self.usage_timestamps.insert(path.clone(), observed_at);
                self.usage.insert(path, timestamp.to_owned());
            }
        }
        if changed || newer {
            self.usage_stats = None;
        }
        changed || newer
    }

    fn start(
        &mut self,
        ctx: &egui::Context,
        check: bool,
        action: Option<Action>,
        force_consolidations: bool,
    ) {
        let need_consolidations =
            force_consolidations || self.filter == Filter::Hygiene || action.is_some();
        // A local hygiene scan must not discard the last remote comparison.
        let previous: HashMap<_, _> = self.inventory.skills.iter()
            .filter(|s| !check && matches!(s.status, Status::Current | Status::Update | Status::Unavailable))
            .map(|s| (s.file.clone(), (s.source.clone(), s.status)))
            .collect();
        self.loaded = true;
        self.checking = check;
        self.applying = action.is_some();
        let workspace = self.workspace.clone();
        let ctx = ctx.clone();
        let (tx, rx) = crossbeam_channel::bounded(2);
        self.result = Some(rx);
        std::thread::spawn(move || {
            load_disk_cache_once();
            let notice = action.as_ref().map(apply_action);
            let mut inventory = scan_inner(workspace.as_deref(), need_consolidations);
            save_disk_cache_if_dirty();
            for skill in &mut inventory.skills {
                if skill.source.is_none() {
                    skill.source = provenance::local_source(&skill.directory);
                }
                if let Some((source, status)) = previous.get(&skill.file)
                    && *source == skill.source
                {
                    skill.status = *status;
                }
            }
            if check {
                check_updates(&mut inventory.skills);
            }
            inventory.recompute_stats();
            inventory.notice = notice;
            let _ = tx.send(ScanUpdate {
                inventory,
                done: true,
            });
            ctx.request_repaint();
        });
    }
}

fn apply_action(action: &Action) -> String {
    match action {
        Action::Unlink(link) => match unlink(link) {
            Ok(()) => format!("Removed broken link {}", link.path.display()),
            Err(error) => format!("Couldn’t remove {} · {error}", link.path.display()),
        },
        Action::Consolidate(copy) => match consolidate(copy) {
            Ok(()) => format!(
                "Linked {} to {}",
                copy.path.display(),
                copy.target.display()
            ),
            Err(error) => format!("Couldn’t link {} · {error}", copy.path.display()),
        },
        Action::ConsolidateAll(copies) => {
            let mut succeeded = 0;
            let mut first_failure = None;
            for copy in copies.iter() {
                match consolidate(copy) {
                    Ok(()) => succeeded += 1,
                    Err(error) => {
                        first_failure.get_or_insert_with(|| format!("{} · {error}", copy.path.display()));
                    }
                }
            }
            let summary = format!("Linked {succeeded} of {} identical copies.", copies.len());
            match first_failure {
                Some(error) => format!("{summary} Couldn’t link {error}"),
                None => summary,
            }
        }
        Action::Update(update) => run_update(update),
    }
}

fn broken_link(path: &Path) -> Option<BrokenLink> {
    let target = fs::read_link(path).ok()?;
    if fs::metadata(path).err()?.kind() != io::ErrorKind::NotFound {
        return None;
    }
    Some(BrokenLink {
        path: path.to_owned(),
        target,
        parent: path.parent()?.canonicalize().ok()?,
    })
}

fn unlink(link: &BrokenLink) -> io::Result<()> {
    let Some(current) = broken_link(&link.path) else {
        return Err(io::Error::other("The link is no longer broken."));
    };
    if current.parent != link.parent || current.target != link.target {
        return Err(io::Error::other(
            "The link changed. Rescan to review it again.",
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if fs::symlink_metadata(&link.path)?
            .file_type()
            .is_symlink_dir()
        {
            return fs::remove_dir(&link.path);
        }
    }
    fs::remove_file(&link.path)
}

fn identical_tree(left: &Path, right: &Path) -> io::Result<bool> {
    let left_tree = snapshot_tree(left, None)?;
    let right_tree = snapshot_tree(right, None)?;
    if !trees_meta_equal(&left_tree, &right_tree) {
        return Ok(false);
    }
    let mut left_path = left.to_owned();
    let mut right_path = right.to_owned();
    let mut left_buf = vec![0u8; 64 * 1024];
    let mut right_buf = vec![0u8; 64 * 1024];
    compare_tree_files(
        &mut left_path,
        &mut right_path,
        &left_tree,
        &right_tree,
        &mut left_buf,
        &mut right_buf,
    )
}

fn identical_files(
    left: &Path,
    right: &Path,
    mut remaining: u64,
    left_buf: &mut [u8],
    right_buf: &mut [u8],
) -> io::Result<bool> {
    let mut left = fs::File::open(left)?;
    let mut right = fs::File::open(right)?;
    while remaining > 0 {
        let len = remaining.min(left_buf.len() as u64) as usize;
        left.read_exact(&mut left_buf[..len])?;
        right.read_exact(&mut right_buf[..len])?;
        if left_buf[..len] != right_buf[..len] {
            return Ok(false);
        }
        remaining -= len as u64;
    }
    Ok(left.read(&mut left_buf[..1])? == 0 && right.read(&mut right_buf[..1])? == 0)
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct FileStamp {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    len: u64,
    #[cfg(unix)]
    mode: u32,
    #[cfg(not(unix))]
    readonly: bool,
    is_symlink: bool,
    mtime_secs: i64,
    mtime_nanos: u32,
    #[cfg(unix)]
    ctime_secs: i64,
    #[cfg(unix)]
    ctime_nanos: u32,
}

impl FileStamp {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        let is_symlink = metadata.file_type().is_symlink();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                dev: metadata.dev(),
                ino: metadata.ino(),
                len: metadata.len(),
                mode: metadata.mode(),
                is_symlink,
                mtime_secs: metadata.mtime(),
                mtime_nanos: metadata.mtime_nsec() as u32,
                ctime_secs: metadata.ctime(),
                ctime_nanos: metadata.ctime_nsec() as u32,
            }
        }
        #[cfg(not(unix))]
        {
            let (mtime_secs, mtime_nanos) = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or((0, 0), |duration| (duration.as_secs() as i64, duration.subsec_nanos()));
            Self {
                len: metadata.len(),
                readonly: metadata.permissions().readonly(),
                is_symlink,
                mtime_secs,
                mtime_nanos,
            }
        }
    }

    fn is_racy(self, now_secs: i64) -> bool {
        // Reject timestamps within 2s of scan time to guard against coarse FS clock ticks.
        if now_secs.saturating_sub(self.mtime_secs) < 2 || self.mtime_secs > now_secs {
            return true;
        }
        #[cfg(unix)]
        if now_secs.saturating_sub(self.ctime_secs) < 2 || self.ctime_secs > now_secs {
            return true;
        }
        false
    }
}

fn estimate_instruction_tokens(stamp: Option<FileStamp>) -> Option<u64> {
    stamp
        .filter(|stamp| !stamp.is_symlink)
        .map(|stamp| stamp.len.div_ceil(4))
}

fn stamp_path(path: &Path) -> Option<FileStamp> {
    fs::symlink_metadata(path)
        .ok()
        .as_ref()
        .map(FileStamp::from_metadata)
}

fn target_stamp_path(path: &Path) -> Option<FileStamp> {
    fs::metadata(path)
        .ok()
        .as_ref()
        .map(FileStamp::from_metadata)
}

fn now_unix_secs() -> i64 {
    crate::time::SystemTime::now()
        .duration_since(crate::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

struct TreeEntry {
    name: OsString,
    readonly: bool,
    #[cfg(unix)]
    mode: u32,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    is_dir: bool,
    is_file: bool,
    len: u64,
    stamp: FileStamp,
    children: Vec<TreeEntry>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct TreeDigest {
    h1: u64,
    h2: u64,
    entries: usize,
    total_bytes: u64,
    has_racy: bool,
}

impl TreeDigest {
    fn from_tree(root: &TreeEntry, now_secs: i64) -> Self {
        let mut digest = Self {
            h1: 0xcbf2_9ce4_8422_2325,
            h2: 0x517c_c1b7_2722_0a95,
            entries: 0,
            total_bytes: 0,
            has_racy: false,
        };
        digest.mix_entry(root, now_secs);
        digest
    }

    fn mix_u64(&mut self, value: u64) {
        self.h1 = (self.h1 ^ value).wrapping_mul(0x0100_0000_01b3);
        self.h2 = self
            .h2
            .rotate_left(5)
            .wrapping_add(value)
            .wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    fn mix_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.h1 = (self.h1 ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        }
        self.mix_u64(bytes.len() as u64);
    }

    fn mix_entry(&mut self, entry: &TreeEntry, now_secs: i64) {
        self.entries += 1;
        self.total_bytes = self.total_bytes.wrapping_add(entry.len);
        self.has_racy |= entry.stamp.is_racy(now_secs);
        self.mix_bytes(entry.name.as_encoded_bytes());
        self.mix_u64(u64::from(entry.readonly) | (u64::from(entry.is_dir) << 1) | (u64::from(entry.is_file) << 2));
        self.mix_u64(entry.len);
        self.mix_u64(entry.stamp.mtime_secs as u64);
        self.mix_u64(u64::from(entry.stamp.mtime_nanos));
        #[cfg(unix)]
        {
            self.mix_u64(entry.dev);
            self.mix_u64(entry.ino);
            self.mix_u64(u64::from(entry.mode));
            self.mix_u64(entry.stamp.ctime_secs as u64);
            self.mix_u64(u64::from(entry.stamp.ctime_nanos));
        }
        self.mix_u64(entry.children.len() as u64);
        for child in &entry.children {
            self.mix_entry(child, now_secs);
        }
    }
}

fn snapshot_tree(
    dir: &Path,
    mut watcher: Option<&mut DirWatcher>,
) -> io::Result<TreeEntry> {
    let md = fs::symlink_metadata(dir)?;
    let is_dir = md.is_dir();
    let mut children = Vec::new();
    if is_dir {
        if let Some(watcher) = watcher.as_deref_mut() {
            watcher.watch(dir);
        }
        let mut path = dir.to_owned();
        read_tree_children(&mut path, &mut children, watcher)?;
    }
    Ok(entry_from_metadata(OsString::new(), &md, is_dir, children))
}

fn entry_from_metadata(
    name: OsString,
    md: &fs::Metadata,
    is_dir: bool,
    children: Vec<TreeEntry>,
) -> TreeEntry {
    #[cfg(unix)]
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    TreeEntry {
        name,
        readonly: md.permissions().readonly(),
        #[cfg(unix)]
        mode: md.permissions().mode(),
        #[cfg(unix)]
        dev: md.dev(),
        #[cfg(unix)]
        ino: md.ino(),
        is_dir,
        is_file: md.is_file(),
        len: md.len(),
        stamp: FileStamp::from_metadata(md),
        children,
    }
}

fn read_tree_children(
    dir: &mut PathBuf,
    out: &mut Vec<TreeEntry>,
    mut watcher: Option<&mut DirWatcher>,
) -> io::Result<()> {
    for item in fs::read_dir(&*dir)? {
        let item = item?;
        let name = item.file_name();
        dir.push(&name);
        let result = (|| -> io::Result<TreeEntry> {
            let md = fs::symlink_metadata(&*dir)?;
            let is_dir = md.is_dir();
            let mut children = Vec::new();
            if is_dir {
                if let Some(watcher) = watcher.as_deref_mut() {
                    watcher.watch(dir);
                }
                read_tree_children(dir, &mut children, watcher.as_deref_mut())?;
            }
            Ok(entry_from_metadata(name, &md, is_dir, children))
        })();
        dir.pop();
        out.push(result?);
    }
    out.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok(())
}

fn trees_meta_equal(left: &TreeEntry, right: &TreeEntry) -> bool {
    if left.readonly != right.readonly || left.is_dir != right.is_dir || left.is_file != right.is_file
    {
        return false;
    }
    #[cfg(unix)]
    if left.mode != right.mode {
        return false;
    }
    if left.is_dir {
        left.children.len() == right.children.len()
            && left
                .children
                .iter()
                .zip(&right.children)
                .all(|(a, b)| a.name == b.name && trees_meta_equal(a, b))
    } else if left.is_file {
        left.len == right.len
    } else {
        false
    }
}

fn compare_tree_files(
    left_path: &mut PathBuf,
    right_path: &mut PathBuf,
    left: &TreeEntry,
    right: &TreeEntry,
    left_buf: &mut [u8],
    right_buf: &mut [u8],
) -> io::Result<bool> {
    if !left.is_dir {
        return Ok(true);
    }
    for (a, b) in left.children.iter().zip(&right.children) {
        left_path.push(&a.name);
        right_path.push(&b.name);
        let same = if a.is_dir {
            compare_tree_files(left_path, right_path, a, b, left_buf, right_buf)?
        } else if a.is_file {
            #[cfg(unix)]
            let same_inode = a.dev == b.dev && a.ino == b.ino;
            #[cfg(not(unix))]
            let same_inode = false;
            if same_inode {
                true
            } else {
                identical_files(left_path, right_path, a.len, left_buf, right_buf)?
            }
        } else {
            false
        };
        left_path.pop();
        right_path.pop();
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(target_os = "linux")]
enum WatchEvents {
    None,
    Scoped {
        skill_files: HashSet<PathBuf>,
        dup_groups: HashSet<usize>,
    },
    Full,
}

#[cfg(target_os = "linux")]
struct DirWatcher {
    fd: i32,
    wd_to_dir: HashMap<i32, PathBuf>,
    dir_to_wd: HashMap<PathBuf, i32>,
    complete: bool,
}

#[cfg(target_os = "linux")]
impl DirWatcher {
    fn new() -> Option<Self> {
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        (fd >= 0).then(|| Self {
            fd,
            wd_to_dir: HashMap::new(),
            dir_to_wd: HashMap::new(),
            complete: true,
        })
    }

    fn watch(&mut self, dir: &Path) {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        if !self.complete || self.dir_to_wd.contains_key(dir) {
            return;
        }
        let Ok(path) = CString::new(dir.as_os_str().as_bytes()) else {
            self.complete = false;
            return;
        };
        const MASK: u32 = libc::IN_MODIFY
            | libc::IN_ATTRIB
            | libc::IN_CLOSE_WRITE
            | libc::IN_MOVED_FROM
            | libc::IN_MOVED_TO
            | libc::IN_CREATE
            | libc::IN_DELETE
            | libc::IN_DELETE_SELF
            | libc::IN_MOVE_SELF;
        let wd = unsafe { libc::inotify_add_watch(self.fd, path.as_ptr(), MASK) };
        if wd < 0 {
            self.complete = false;
        } else {
            let owned = dir.to_owned();
            self.dir_to_wd.insert(owned.clone(), wd);
            self.wd_to_dir.insert(wd, owned);
        }
    }

    fn has_events(&self) -> bool {
        let mut buf = [0u8; 4096];
        loop {
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n >= 0 {
                return true;
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return err.kind() != io::ErrorKind::WouldBlock;
        }
    }

    fn poll_events(
        &self,
        skill_md_parents: &HashMap<PathBuf, Vec<PathBuf>>,
        dup_dir_to_groups: &HashMap<PathBuf, Vec<usize>>,
    ) -> WatchEvents {
        const HEADER_LEN: usize = 16;
        const STRUCTURAL: u32 = libc::IN_Q_OVERFLOW
            | libc::IN_UNMOUNT
            | libc::IN_IGNORED
            | libc::IN_DELETE_SELF
            | libc::IN_MOVE_SELF
            | libc::IN_MOVED_FROM
            | libc::IN_MOVED_TO
            | libc::IN_CREATE
            | libc::IN_DELETE;
        let mut buf = [0u8; 16 * 1024];
        let mut skill_files = HashSet::new();
        let mut dup_groups = HashSet::new();
        loop {
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if err.kind() == io::ErrorKind::WouldBlock {
                    break;
                }
                return WatchEvents::Full;
            }
            if n == 0 {
                return WatchEvents::Full;
            }
            let len = n as usize;
            let mut offset = 0usize;
            while offset + HEADER_LEN <= len {
                let wd = i32::from_ne_bytes([
                    buf[offset],
                    buf[offset + 1],
                    buf[offset + 2],
                    buf[offset + 3],
                ]);
                let mask = u32::from_ne_bytes([
                    buf[offset + 4],
                    buf[offset + 5],
                    buf[offset + 6],
                    buf[offset + 7],
                ]);
                let name_len = u32::from_ne_bytes([
                    buf[offset + 12],
                    buf[offset + 13],
                    buf[offset + 14],
                    buf[offset + 15],
                ]) as usize;
                let next = offset + HEADER_LEN + name_len;
                if next > len {
                    return WatchEvents::Full;
                }
                if mask & STRUCTURAL != 0 || mask & libc::IN_ISDIR != 0 {
                    return WatchEvents::Full;
                }
                let Some(dir) = self.wd_to_dir.get(&wd) else {
                    return WatchEvents::Full;
                };
                let raw_name = &buf[offset + HEADER_LEN..next];
                let name_end = raw_name
                    .iter()
                    .position(|&byte| byte == 0)
                    .unwrap_or(raw_name.len());
                let name = &raw_name[..name_end];
                if name.is_empty() {
                    return WatchEvents::Full;
                }
                if name == b"SKILL.md"
                    && let Some(files) = skill_md_parents.get(dir)
                {
                    for file in files {
                        skill_files.insert(file.clone());
                    }
                }
                if let Some(groups) = dup_dir_to_groups.get(dir) {
                    for &group in groups {
                        dup_groups.insert(group);
                    }
                }
                offset = next;
            }
        }
        if skill_files.is_empty() && dup_groups.is_empty() {
            WatchEvents::None
        } else {
            WatchEvents::Scoped {
                skill_files,
                dup_groups,
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for DirWatcher {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.fd);
        }
    }
}

#[cfg(not(target_os = "linux"))]
struct DirWatcher {
    complete: bool,
    dir_stamps: Vec<(PathBuf, Option<FileStamp>)>,
    seen: HashSet<PathBuf>,
}

#[cfg(not(target_os = "linux"))]
impl DirWatcher {
    fn new() -> Option<Self> {
        Some(Self {
            complete: true,
            dir_stamps: Vec::new(),
            seen: HashSet::new(),
        })
    }

    fn watch(&mut self, dir: &Path) {
        if self.seen.insert(dir.to_owned()) {
            self.dir_stamps.push((dir.to_owned(), stamp_path(dir)));
        }
    }

    fn has_events(&self) -> bool {
        self.dir_stamps
            .iter()
            .any(|(path, stamp)| stamp_path(path) != *stamp)
    }
}

#[derive(Clone, PartialEq, Eq)]
struct CacheKey {
    home: Option<PathBuf>,
    codex: Option<PathBuf>,
    xdg_config: Option<PathBuf>,
    global_lock: Option<PathBuf>,
    workspace: Option<PathBuf>,
}

struct CachedScan {
    key: CacheKey,
    inventory: Inventory,
    root_stamps: Vec<(PathBuf, Option<FileStamp>, Option<FileStamp>)>,
    lock_stamps: Vec<(PathBuf, Option<FileStamp>)>,
    broken_stamps: Vec<(PathBuf, Option<FileStamp>)>,
    consolidation_groups: Vec<(PathBuf, Vec<PathBuf>)>,
    #[cfg(target_os = "linux")]
    skill_md_parents: HashMap<PathBuf, Vec<PathBuf>>,
    #[cfg(target_os = "linux")]
    dup_dir_to_groups: HashMap<PathBuf, Vec<usize>>,
    watcher: DirWatcher,
    #[cfg(not(target_os = "linux"))]
    file_stamps: Vec<(PathBuf, Option<FileStamp>)>,
    #[cfg(not(target_os = "linux"))]
    cached_at_secs: i64,
}

impl CachedScan {
    fn stamps_match(&self) -> bool {
        #[cfg(not(target_os = "linux"))]
        {
            if self
                .root_stamps
                .iter()
                .any(|(_, stamp, _)| stamp.is_some_and(|s| s.is_racy(self.cached_at_secs)))
                || self
                    .lock_stamps
                    .iter()
                    .any(|(_, stamp)| stamp.is_some_and(|s| s.is_racy(self.cached_at_secs)))
                || self
                    .watcher
                    .dir_stamps
                    .iter()
                    .any(|(_, stamp)| stamp.is_some_and(|s| s.is_racy(self.cached_at_secs)))
                || self.file_stamps.iter().any(|(path, stamp)| {
                    stamp.is_some_and(|s| s.is_racy(self.cached_at_secs))
                        || stamp_path(path) != *stamp
                })
            {
                return false;
            }
        }
        for (path, stamp, target_stamp) in &self.root_stamps {
            if stamp_path(path) != *stamp {
                return false;
            }
            if target_stamp.is_some() && target_stamp_path(path) != *target_stamp {
                return false;
            }
        }
        if self
            .lock_stamps
            .iter()
            .any(|(path, stamp)| stamp_path(path) != *stamp)
        {
            return false;
        }
        if self
            .broken_stamps
            .iter()
            .any(|(path, stamp)| target_stamp_path(path) != *stamp)
        {
            return false;
        }
        true
    }

    #[cfg(not(target_os = "linux"))]
    fn is_valid(&self, key: &CacheKey) -> bool {
        self.key == *key
            && self.watcher.complete
            && !self.watcher.has_events()
            && self.stamps_match()
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Frontmatter {
    name: String,
    description: String,
    version: String,
}

#[derive(Clone)]
struct CachedFrontmatter {
    stamp: FileStamp,
    fm: Frontmatter,
    last_used: u64,
}

#[derive(Clone)]
struct CachedTreeEqual {
    left: TreeDigest,
    right: TreeDigest,
    equal: bool,
    last_used: u64,
}

#[derive(Default)]
struct ScanCache {
    scans: Vec<CachedScan>,
    locks: HashMap<PathBuf, (FileStamp, HashMap<String, Source>)>,
    frontmatter: HashMap<PathBuf, CachedFrontmatter>,
    tree_equal: HashMap<(PathBuf, PathBuf), CachedTreeEqual>,
    etags: HashMap<String, (String, Value)>,
    generation: u64,
    disk_loaded: bool,
    dirty: bool,
}

impl ScanCache {
    fn next_gen(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    fn insert_frontmatter(&mut self, file: PathBuf, stamp: FileStamp, fm: Frontmatter) {
        let stamp_gen = self.next_gen();
        if self.frontmatter.len() >= MAX_CACHED_ENTRIES && !self.frontmatter.contains_key(&file) {
            self.frontmatter.retain(|path, _| path.exists());
            if self.frontmatter.len() >= MAX_CACHED_ENTRIES {
                let mut gens: Vec<u64> = self.frontmatter.values().map(|e| e.last_used).collect();
                gens.sort_unstable();
                let cutoff = gens[gens.len() / 2];
                self.frontmatter.retain(|_, e| e.last_used > cutoff);
            }
        }
        self.frontmatter.insert(
            file,
            CachedFrontmatter {
                stamp,
                fm,
                last_used: stamp_gen,
            },
        );
        self.dirty = true;
    }

    fn insert_tree_equal(
        &mut self,
        pair: (PathBuf, PathBuf),
        left: TreeDigest,
        right: TreeDigest,
        equal: bool,
    ) {
        let stamp_gen = self.next_gen();
        if self.tree_equal.len() >= MAX_CACHED_ENTRIES && !self.tree_equal.contains_key(&pair) {
            self.tree_equal
                .retain(|(left, right), _| left.exists() && right.exists());
            if self.tree_equal.len() >= MAX_CACHED_ENTRIES {
                let mut gens: Vec<u64> = self.tree_equal.values().map(|e| e.last_used).collect();
                gens.sort_unstable();
                let cutoff = gens[gens.len() / 2];
                self.tree_equal.retain(|_, e| e.last_used > cutoff);
            }
        }
        self.tree_equal.insert(
            pair,
            CachedTreeEqual {
                left,
                right,
                equal,
                last_used: stamp_gen,
            },
        );
        self.dirty = true;
    }
}

const MAX_CACHED_SCANS: usize = 4;
const MAX_CACHED_LOCKS: usize = 16;
const MAX_CACHED_ETAGS: usize = 128;
const MAX_CACHED_ENTRIES: usize = 2048;
const DISK_CACHE_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct DiskCache {
    v: u32,
    frontmatter: Vec<(PathBuf, FileStamp, Frontmatter)>,
    tree_equal: Vec<(PathBuf, PathBuf, TreeDigest, TreeDigest, bool)>,
}

fn disk_cache_path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let dir = crate::config::AppConfig::aot_cache_dir()
        .parent()
        .map(Path::to_owned)?;
    Some(dir.join("skills-cache.json"))
}

fn load_disk_cache_once() {
    let should_load = with_cache(|cache| {
        if cache.disk_loaded {
            false
        } else {
            cache.disk_loaded = true;
            true
        }
    });
    if !should_load {
        return;
    }
    let Some(path) = disk_cache_path() else {
        return;
    };
    let Ok(bytes) = fs::read(&path) else {
        return;
    };
    let Ok(disk) = serde_json::from_slice::<DiskCache>(&bytes) else {
        return;
    };
    if disk.v != DISK_CACHE_VERSION {
        return;
    }
    with_cache(|cache| {
        let mut pruned = false;
        for (file, stamp, fm) in disk.frontmatter.into_iter().take(MAX_CACHED_ENTRIES) {
            if file.exists() {
                let stamp_gen = cache.next_gen();
                cache
                    .frontmatter
                    .entry(file)
                    .or_insert(CachedFrontmatter {
                        stamp,
                        fm,
                        last_used: stamp_gen,
                    });
            } else {
                pruned = true;
            }
        }
        for (left, right, ld, rd, equal) in disk.tree_equal.into_iter().take(MAX_CACHED_ENTRIES) {
            if left.exists() && right.exists() {
                let stamp_gen = cache.next_gen();
                cache.tree_equal.entry((left, right)).or_insert(CachedTreeEqual {
                    left: ld,
                    right: rd,
                    equal,
                    last_used: stamp_gen,
                });
            } else {
                pruned = true;
            }
        }
        if pruned {
            cache.dirty = true;
        }
    });
}

fn save_disk_cache_if_dirty() {
    let Some(path) = disk_cache_path() else {
        return;
    };
    let payload = with_cache(|cache| {
        if !cache.dirty {
            return None;
        }
        cache.dirty = false;
        let frontmatter = cache
            .frontmatter
            .iter()
            .take(MAX_CACHED_ENTRIES)
            .map(|(file, entry)| (file.clone(), entry.stamp, entry.fm.clone()))
            .collect();
        let tree_equal = cache
            .tree_equal
            .iter()
            .take(MAX_CACHED_ENTRIES)
            .map(|((left, right), entry)| {
                (left.clone(), right.clone(), entry.left, entry.right, entry.equal)
            })
            .collect();
        serde_json::to_vec(&DiskCache {
            v: DISK_CACHE_VERSION,
            frontmatter,
            tree_equal,
        })
        .ok()
    });
    let Some(bytes) = payload else {
        return;
    };
    if cfg!(test) {
        return;
    }
    let Some(parent) = path.parent() else {
        return;
    };
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("skills-cache.json");
    if crate::session::write_private(parent, name, &bytes).is_err() {
        with_cache(|cache| {
            cache.dirty = true;
        });
    }
}

static SCAN_CACHE: Mutex<Option<ScanCache>> = Mutex::new(None);

fn with_cache<R>(f: impl FnOnce(&mut ScanCache) -> R) -> R {
    let mut guard = SCAN_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(ScanCache::default))
}

fn can_consolidate(copy: &Consolidation) -> bool {
    let path = &copy.path;
    let target = &copy.target;
    path != target
        && !path.starts_with(target)
        && !target.starts_with(path)
        && path
            .canonicalize()
            .as_ref()
            .is_ok_and(|resolved| resolved == path)
        && target
            .canonicalize()
            .as_ref()
            .is_ok_and(|resolved| resolved == target)
        && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
        && fs::symlink_metadata(target).is_ok_and(|metadata| metadata.is_dir())
        && identical_tree(path, target).unwrap_or(false)
}

fn link_directory(target: &Path, path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, path);
    #[cfg(windows)]
    return std::os::windows::fs::symlink_dir(target, path);
    #[cfg(not(any(unix, windows)))]
    return Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Directory symlinks are unavailable.",
    ));
}

/// Swaps what two paths name, in one step.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn exchange(one: &Path, other: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt as _;
    let one = std::ffi::CString::new(one.as_os_str().as_bytes())?;
    let other = std::ffi::CString::new(other.as_os_str().as_bytes())?;
    // SAFETY: both are NUL-terminated strings that outlive the call.
    #[cfg(target_os = "linux")]
    let done = unsafe {
        libc::renameat2(libc::AT_FDCWD, one.as_ptr(), libc::AT_FDCWD, other.as_ptr(), libc::RENAME_EXCHANGE)
    };
    // SAFETY: as above.
    #[cfg(target_os = "macos")]
    let done = unsafe { libc::renamex_np(one.as_ptr(), other.as_ptr(), libc::RENAME_SWAP) };
    if done == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn exchange(_one: &Path, _other: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

fn remove_symlink_dir_or_file(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt as _;
        if let Ok(md) = fs::symlink_metadata(path)
            && md.file_type().is_symlink_dir()
        {
            return fs::remove_dir(path);
        }
    }
    fs::remove_file(path)
}

/// Recovers any interrupted fallback skill consolidation (`.hexu-ui-skill-*`) left behind by a crash
/// between moving the skill directory aside and creating the symlink.
fn recover_interrupted_consolidations(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let update = name_str.starts_with(".hexu-ui-update-bak-");
        let bundled = name_str.starts_with(".hexu-ui-backup-");
        if !update && !bundled && !name_str.starts_with(".hexu-ui-skill-") {
            continue;
        }
        let staging = entry.path();
        let meta_path = staging.join("origin.txt");
        let backup = staging.join("original");
        let _bundled_lock = if bundled {
            match fs::OpenOptions::new()
                .write(true)
                .open(staging.join("update.lock"))
            {
                Ok(lock) if lock.try_lock().is_ok() => Some(lock),
                Err(err) if err.kind() == io::ErrorKind::NotFound => None,
                _ => continue,
            }
        } else {
            None
        };
        let origin = fs::read_to_string(&meta_path).ok().or_else(|| {
            // Older bundled updates left the original and pending directories together.
            (bundled && staging.join("pending").is_dir())
                .then(|| {
                    name_str
                        .strip_prefix(".hexu-ui-backup-")?
                        .rsplit_once('-')
                        .map(|(name, _)| name.to_owned())
                })
                .flatten()
        });
        if let Some(origin_name) = origin {
            let origin_name = origin_name.trim();
            if !origin_name.is_empty()
                && !origin_name.contains('/')
                && !origin_name.contains('\\')
                && origin_name != "."
                && origin_name != ".."
            {
                let origin = root.join(origin_name);
                if update {
                    if let Err(error) = recover_update(&origin, &staging) {
                        log::warn!(
                            "Could not recover skill backup {}: {error}",
                            backup.display()
                        );
                    }
                } else if matches!(fs::symlink_metadata(&origin), Err(e) if e.kind() == io::ErrorKind::NotFound)
                    && fs::symlink_metadata(&backup).is_ok_and(|md| md.is_dir())
                    && rename_skill(&backup, &origin).is_ok()
                {
                    let _ = fs::remove_dir_all(&staging);
                }
            }
        }
    }
}

fn consolidate(copy: &Consolidation) -> io::Result<()> {
    if !can_consolidate(copy) {
        return Err(io::Error::other(
            "The folders changed. Rescan to review them again.",
        ));
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let staging = copy.path.with_file_name(format!(
        ".hexu-ui-skill-{}-{}",
        std::process::id(),
        nonce.as_nanos()
    ));
    fs::create_dir(&staging)?;
    if let Some(origin_name) = copy.path.file_name().and_then(|n| n.to_str()) {
        let _ = fs::write(staging.join("origin.txt"), origin_name);
    }
    let backup = staging.join("original");
    // The link and the folder trade places, so that the skill is never missing. Not every system and
    // file system can do that.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let swapped = link_directory(&copy.target, &backup)
        .and_then(|()| exchange(&copy.path, &backup))
        .is_ok();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let swapped = false;
    if !swapped {
        let _ = remove_symlink_dir_or_file(&backup);
        if let Err(error) = fs::rename(&copy.path, &backup) {
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }
    }
    let result = (|| {
        let staged = Consolidation {
            path: backup.clone(),
            target: copy.target.clone(),
        };
        if !can_consolidate(&staged) {
            return Err(io::Error::other(
                "The folders changed during consolidation.",
            ));
        }
        if swapped { Ok(()) } else { link_directory(&copy.target, &copy.path) }
    })();
    if let Err(error) = result {
        if swapped && exchange(&copy.path, &backup).is_ok() {
            let _ = remove_symlink_dir_or_file(&backup);
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }
        if swapped
            && fs::read_link(&copy.path).is_ok_and(|target| target == copy.target)
            && remove_symlink_dir_or_file(&copy.path).is_ok()
            && fs::rename(&backup, &copy.path).is_ok()
        {
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }
        if fs::symlink_metadata(&copy.path).is_err_and(|err| err.kind() == io::ErrorKind::NotFound)
            && fs::rename(&backup, &copy.path).is_ok()
        {
            let _ = fs::remove_dir_all(&staging);
            return Err(error);
        }
        return Err(io::Error::other(format!(
            "{error}. Original folder saved at {}",
            backup.display()
        )));
    }
    fs::remove_dir_all(&staging).map_err(|error| {
        io::Error::other(format!(
            "Link created. Couldn’t clean up {} · {error}",
            staging.display()
        ))
    })
}

const UPDATE_CLI_TIMEOUT: Duration = Duration::from_secs(90);

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let target = dst.join(entry.file_name());
        let md = fs::symlink_metadata(&path)?;
        if md.is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else if md.is_file() {
            fs::copy(&path, &target)?;
        } else {
            return Err(io::Error::other(format!(
                "Unsupported skill entry {}",
                path.display()
            )));
        }
    }
    fs::set_permissions(dst, fs::metadata(src)?.permissions())
}

fn run_command_with_timeout(command: &mut Command, timeout: Duration) -> io::Result<std::process::Output> {
    use std::io::Read as _;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stdout_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = stderr_pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        buf
    });
    let deadline = crate::time::Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if crate::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_thread.join();
            let _ = err_thread.join();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("timed out after {}s", timeout.as_secs()),
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    Ok(std::process::Output { status, stdout, stderr })
}

fn global_lock_path(home: &Path) -> PathBuf {
    crate::host::folder("XDG_STATE_HOME")
        .map(|dir| dir.join("skills/.skill-lock.json"))
        .unwrap_or_else(|| home.join(".agents/.skill-lock.json"))
}

fn run_update(update: &Update) -> String {
    let mut warnings = Vec::new();
    let lock_path = if update.project {
        update.directory.join("skills-lock.json")
    } else {
        global_lock_path(&update.directory)
    };
    let lock = read_lock(&lock_path, &mut warnings);
    if !lock
        .get(&update.name)
        .is_some_and(|source| *source == update.tracked)
        || managed_file(&update.directory, &update.name).as_ref() != Some(&update.file)
    {
        return "The tracked source changed. Rescan before updating.".into();
    }
    let Some(dir) = update.file.parent() else {
        return "The skill directory is missing.".into();
    };
    let _update_lock = match lock_skill_update(dir) {
        Ok(lock) => lock,
        Err(error) => return format!("Could not lock {}: {error}", dir.display()),
    };
    let (stage, _lock) = match backup_update(dir) {
        Ok(backup) => backup,
        Err(error) => return format!("Could not back up {}: {error}", dir.display()),
    };
    let scope = if update.project {
        "--project"
    } else {
        "--global"
    };
    let args = ["update", scope, "--yes", "--json", &update.name];
    let run = |command: &mut Command| {
        command.args(args).current_dir(&update.directory);
        run_command_with_timeout(command, UPDATE_CLI_TIMEOUT)
    };
    let output = if crate::host::find("skills").is_some() {
        run(&mut crate::host::command("skills", &[]))
    } else {
        #[cfg(windows)]
        let executable = "npx.cmd";
        #[cfg(not(windows))]
        let executable = "npx";
        let package = format!("--package=skills@{CLI_VERSION}");
        run(crate::host::command(executable, &[]).args(["--yes", &package, "--", "skills"]))
    };
    let (confirmed, result) = match output {
        Ok(output) => {
            let report = serde_json::from_slice::<Vec<Value>>(&output.stdout).unwrap_or_default();
            let row = report
                .iter()
                .find(|row| row["name"].as_str() == Some(&update.name));
            match row.and_then(|row| row["status"].as_str()) {
                Some("updated") if output.status.success() => {
                    (true, format!("Updated {}", update.name))
                }
                Some("up_to_date") if output.status.success() => {
                    (true, format!("{} is up to date", update.name))
                }
                _ => {
                    let detail = row
                        .and_then(|row| row["error"].as_str().or(row["reason"].as_str()))
                        .map(str::to_owned)
                        .unwrap_or_else(|| String::from_utf8_lossy(&output.stderr).into_owned());
                    let detail: String = detail.trim().chars().take(500).collect();
                    let message = if detail.is_empty() {
                        format!(
                            "No update was reported for {} ({})",
                            update.name, output.status
                        )
                    } else {
                        format!("{} · {detail}", update.name)
                    };
                    (false, message)
                }
            }
        }
        Err(error) => (false, format!("Couldn’t run the skills manager · {error}")),
    };
    let cleanup = if confirmed {
        commit_update(&stage)
    } else {
        restore_update(dir, &stage)
    };
    match cleanup {
        Ok(()) => result,
        Err(error) => format!(
            "{result}. Skill recovery data at {}: {error}",
            stage.display()
        ),
    }
}

fn rename_skill(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return crate::releases::rename_scanned(from, to);
    #[cfg(not(windows))]
    fs::rename(from, to)
}

fn lock_skill_update(dir: &Path) -> io::Result<fs::File> {
    let mut name = std::ffi::OsString::from(".hexu-ui-update-lock-");
    name.push(
        dir.file_name()
            .ok_or_else(|| io::Error::other("skill has no name"))?,
    );
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let lock = options.open(dir.with_file_name(name))?;
    lock.try_lock()
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(lock)
}

fn backup_update(dir: &Path) -> io::Result<(PathBuf, fs::File)> {
    let parent = dir
        .parent()
        .ok_or_else(|| io::Error::other("skill has no parent"))?;
    let name = dir
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("unsupported skill directory name"))?;
    let nonce = crate::client::next_req_id("skill-update");
    let stage = parent.join(format!(".hexu-ui-update-bak-{nonce}"));
    fs::create_dir(&stage)?;
    let prepared = (|| {
        let lock = crate::session::lock_private(&stage, "update.lock")?;
        let original = stage.join("original");
        copy_dir_recursive(dir, &original)?;
        if !identical_tree(dir, &original)? {
            return Err(io::Error::other("skill changed during backup"));
        }
        #[cfg(unix)]
        {
            crate::releases::sync_tree(&original)?;
            crate::session::write_private(&stage, "backup-id", backup_id(&original)?.as_bytes())?;
            fs::File::open(parent)?.sync_all()?;
        }
        crate::session::write_private(&stage, "origin.txt", name.as_bytes())?;
        Ok(lock)
    })();
    match prepared {
        Ok(lock) => Ok((stage, lock)),
        Err(error) => {
            let _ = fs::remove_dir_all(&stage);
            Err(error)
        }
    }
}

#[cfg(unix)]
fn backup_id(path: &Path) -> io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path)?;
    Ok(format!("{}:{}", meta.dev(), meta.ino()))
}

fn commit_update(stage: &Path) -> io::Result<()> {
    fs::remove_file(stage.join("origin.txt"))?;
    #[cfg(unix)]
    fs::File::open(stage)?.sync_all()?;
    let _ = fs::remove_dir_all(stage);
    Ok(())
}

fn recover_update(dir: &Path, stage: &Path) -> io::Result<()> {
    let _update_lock = lock_skill_update(dir)?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .open(stage.join("update.lock"))?;
    if lock.try_lock().is_err() || !stage.join("origin.txt").try_exists()? {
        return Ok(());
    }
    restore_update(dir, stage)
}

fn restore_update(dir: &Path, stage: &Path) -> io::Result<()> {
    let backup = stage.join("original");
    #[cfg(unix)]
    {
        let expected = fs::read_to_string(stage.join("backup-id"))?;
        if backup_id(dir).is_ok_and(|id| id == expected) {
            return commit_update(stage);
        }
        if backup_id(&backup)? != expected {
            return Err(io::Error::other("unexpected skill backup identity"));
        }
    }
    #[cfg(not(unix))]
    if !backup.try_exists()? && dir.try_exists()? {
        return commit_update(stage);
    }
    if exchange(dir, &backup).is_err() {
        if dir.symlink_metadata().is_ok() {
            rename_skill(dir, &stage.join("discard"))?;
        }
        rename_skill(&backup, dir)?;
    }
    #[cfg(unix)]
    fs::File::open(dir.parent().unwrap())?.sync_all()?;
    commit_update(stage)
}

fn read_limited(path: &Path, bytes: u64) -> io::Result<String> {
    let mut text = String::new();
    fs::File::open(path)?
        .take(bytes)
        .read_to_string(&mut text)?;
    Ok(text)
}

fn read_lock(path: &Path, warnings: &mut Vec<String>) -> HashMap<String, Source> {
    #[derive(Deserialize)]
    struct Lock {
        skills: HashMap<String, Value>,
    }
    let raw = match read_limited(path, 4 * 1024 * 1024) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return HashMap::new(),
        Err(error) => {
            warnings.push(format!("{} · {error}", path.display()));
            return HashMap::new();
        }
    };
    match serde_json::from_str::<Lock>(&raw) {
        Ok(lock) => lock
            .skills
            .into_iter()
            .filter_map(|(name, value)| {
                serde_json::from_value(value)
                    .ok()
                    .map(|source| (name, source))
            })
            .collect(),
        Err(error) => {
            warnings.push(format!("{} · {error}", path.display()));
            HashMap::new()
        }
    }
}

fn managed_file(directory: &Path, name: &str) -> Option<PathBuf> {
    directory
        .join(".agents/skills")
        .join(name)
        .join("SKILL.md")
        .canonicalize()
        .ok()
}

fn absolute_location(path: &Path) -> io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    #[cfg(windows)]
    if let Some(root) = path.ancestors().last()
        && let Ok(tail) = path.strip_prefix(root)
    {
        return Ok(root.canonicalize()?.join(tail));
    }
    Ok(path)
}

fn read_lock_cached(path: &Path, warnings: &mut Vec<String>, now_secs: i64) -> HashMap<String, Source> {
    let stamp = stamp_path(path);
    if let Some(stamp) = stamp
        && !stamp.is_racy(now_secs)
    {
        let cached = with_cache(|cache| {
            cache
                .locks
                .get(path)
                .filter(|(saved, _)| *saved == stamp)
                .map(|(_, data)| data.clone())
        });
        if let Some(data) = cached {
            return data;
        }
    }
    let before = warnings.len();
    let data = read_lock(path, warnings);
    if warnings.len() == before
        && let Some(stamp) = stamp
        && !stamp.is_racy(now_secs)
    {
        with_cache(|cache| {
            if cache.locks.len() >= MAX_CACHED_LOCKS && !cache.locks.contains_key(path) {
                cache.locks.clear();
            }
            cache.locks.insert(path.to_owned(), (stamp, data.clone()));
        });
    }
    data
}

fn find_frontmatter_end(buf: &[u8]) -> Option<usize> {
    let mut slice = buf;
    if slice.starts_with(b"\xef\xbb\xbf") {
        slice = &slice[3..];
    }
    let offset = buf.len() - slice.len();
    let trimmed = slice.trim_ascii_start();
    if trimmed.len() >= 3 && !trimmed.starts_with(b"---") {
        return Some(buf.len());
    }
    let nl = slice.iter().position(|&byte| byte == b'\n')?;
    if slice[..nl].trim_ascii() != b"---" {
        return Some(offset + nl + 1);
    }
    let mut pos = nl + 1;
    while pos < slice.len() {
        let rel = slice[pos..].iter().position(|&byte| byte == b'\n')?;
        let end = pos + rel;
        if slice[pos..end].trim_ascii() == b"---" {
            return Some(offset + end + 1);
        }
        pos = end + 1;
    }
    None
}

fn read_frontmatter(path: &Path, buf: &mut Vec<u8>) -> Frontmatter {
    const INITIAL_READ: usize = 1024;
    const MAX_READ: usize = 32 * 1024;
    buf.clear();
    let Ok(mut file) = fs::File::open(path) else {
        return Frontmatter::default();
    };
    let mut chunk = [0u8; 4096];
    let mut first = true;
    while buf.len() < MAX_READ {
        let limit = if first { INITIAL_READ } else { chunk.len() }.min(MAX_READ - buf.len());
        first = false;
        match file.read(&mut chunk[..limit]) {
            Ok(0) => break,
            Ok(read) => {
                buf.extend_from_slice(&chunk[..read]);
                if let Some(end) = find_frontmatter_end(buf) {
                    buf.truncate(end);
                    break;
                }
            }
            Err(_) => return Frontmatter::default(),
        }
    }
    let Ok(text) = std::str::from_utf8(buf) else {
        return Frontmatter::default();
    };
    parse_frontmatter(text)
}

fn parse_frontmatter(text: &str) -> Frontmatter {
    let catalog::Frontmatter { name, description, version } = catalog::parse_frontmatter(text);
    Frontmatter { name, description, version }
}

struct DiscoveredSkill {
    location: PathBuf,
    directory: PathBuf,
    file: PathBuf,
    file_stamp: Option<FileStamp>,
    project: bool,
    linked: bool,
    is_system: bool,
}

fn scan(workspace: Option<&Path>) -> Inventory {
    scan_inner(workspace, true)
}

fn compare_group_consolidations(
    target: &Path,
    candidates: &[PathBuf],
    group_index: usize,
    watcher: Option<&mut DirWatcher>,
    now_secs: i64,
    #[cfg(target_os = "linux")] dup_dir_to_groups: &mut HashMap<PathBuf, Vec<usize>>,
    #[cfg(not(target_os = "linux"))] file_stamps: &mut Vec<(PathBuf, Option<FileStamp>)>,
) -> Vec<Consolidation> {
    let mut watcher = watcher;
    let Ok(target_tree) = snapshot_tree(target, watcher.as_deref_mut()) else {
        return Vec::new();
    };
    if !target_tree.is_dir {
        return Vec::new();
    }
    #[cfg(target_os = "linux")]
    record_dup_dirs(target, &target_tree, group_index, dup_dir_to_groups);
    #[cfg(not(target_os = "linux"))]
    collect_tree_file_stamps(target, &target_tree, file_stamps);

    let target_digest = TreeDigest::from_tree(&target_tree, now_secs);
    let mut matched = Vec::new();
    let mut pending: Vec<(PathBuf, TreeEntry, TreeDigest)> = Vec::new();

    for path in candidates {
        if path == target || path.starts_with(target) || target.starts_with(path) {
            continue;
        }
        let Ok(path_tree) = snapshot_tree(path, watcher.as_deref_mut()) else {
            continue;
        };
        if !path_tree.is_dir {
            continue;
        }
        #[cfg(target_os = "linux")]
        record_dup_dirs(path, &path_tree, group_index, dup_dir_to_groups);
        #[cfg(not(target_os = "linux"))]
        collect_tree_file_stamps(path, &path_tree, file_stamps);

        let path_digest = TreeDigest::from_tree(&path_tree, now_secs);
        let cache_pair = (path.clone(), target.to_owned());
        let cached_equal = if !path_digest.has_racy && !target_digest.has_racy {
            with_cache(|cache| {
                if let Some(entry) = cache
                    .tree_equal
                    .get_mut(&cache_pair)
                    .filter(|entry| entry.left == path_digest && entry.right == target_digest)
                {
                    let equal = entry.equal;
                    cache.generation = cache.generation.wrapping_add(1);
                    entry.last_used = cache.generation;
                    Some(equal)
                } else {
                    None
                }
            })
        } else {
            None
        };
        if let Some(equal) = cached_equal {
            if equal {
                matched.push(Consolidation {
                    path: path.clone(),
                    target: target.to_owned(),
                });
            }
            continue;
        }
        if !trees_meta_equal(&path_tree, &target_tree) {
            if !path_digest.has_racy && !target_digest.has_racy {
                with_cache(|cache| {
                    cache.insert_tree_equal(cache_pair, path_digest, target_digest, false);
                });
            }
            continue;
        }
        pending.push((path.clone(), path_tree, path_digest));
    }

    // Compare batches of up to 8 copies in lockstep so each target file is read once per batch.
    const BATCH: usize = 8;
    let mut target_buf = vec![0u8; 64 * 1024];
    let mut target_path = target.to_owned();
    let mut copy_paths: Vec<PathBuf> = Vec::with_capacity(BATCH);
    let mut copy_bufs: Vec<Vec<u8>> = Vec::with_capacity(BATCH);
    for chunk in pending.chunks(BATCH) {
        let mut active: Vec<bool> = vec![true; chunk.len()];
        copy_paths.clear();
        copy_paths.extend(chunk.iter().map(|(path, _, _)| path.clone()));
        while copy_bufs.len() < chunk.len() {
            copy_bufs.push(vec![0u8; 64 * 1024]);
        }
        let trees: Vec<&TreeEntry> = chunk.iter().map(|(_, tree, _)| tree).collect();
        compare_tree_files_lockstep(
            &mut target_path,
            &target_tree,
            &mut copy_paths,
            &trees,
            &mut active,
            &mut target_buf,
            &mut copy_bufs[..chunk.len()],
        );
        for ((path, _, path_digest), same) in chunk.iter().zip(active) {
            if !path_digest.has_racy && !target_digest.has_racy {
                with_cache(|cache| {
                    cache.insert_tree_equal(
                        (path.clone(), target.to_owned()),
                        *path_digest,
                        target_digest,
                        same,
                    );
                });
            }
            if same {
                matched.push(Consolidation {
                    path: path.clone(),
                    target: target.to_owned(),
                });
            }
        }
    }
    matched
}

#[cfg(target_os = "linux")]
fn record_dup_dirs(
    dir: &Path,
    entry: &TreeEntry,
    group_index: usize,
    out: &mut HashMap<PathBuf, Vec<usize>>,
) {
    let groups = out.entry(dir.to_owned()).or_default();
    if groups.last() != Some(&group_index) {
        groups.push(group_index);
    }
    let mut path = dir.to_owned();
    for child in &entry.children {
        if child.is_dir {
            path.push(&child.name);
            record_dup_dirs(&path, child, group_index, out);
            path.pop();
        }
    }
}

fn compare_tree_files_lockstep(
    target_path: &mut PathBuf,
    target: &TreeEntry,
    copy_paths: &mut [PathBuf],
    copies: &[&TreeEntry],
    active: &mut [bool],
    target_buf: &mut [u8],
    copy_bufs: &mut [Vec<u8>],
) {
    if !target.is_dir || !active.iter().any(|&a| a) {
        return;
    }
    for (idx, t_child) in target.children.iter().enumerate() {
        if !active.iter().any(|&a| a) {
            return;
        }
        target_path.push(&t_child.name);
        let mut pushed = [false; 8];
        for (slot, copy_path) in copy_paths.iter_mut().enumerate() {
            if active[slot] {
                copy_path.push(&t_child.name);
                pushed[slot] = true;
            }
        }
        if t_child.is_dir {
            let mut sub_copies: Vec<&TreeEntry> = Vec::with_capacity(copies.len());
            for copy in copies {
                sub_copies.push(&copy.children[idx]);
            }
            compare_tree_files_lockstep(
                target_path,
                t_child,
                copy_paths,
                &sub_copies,
                active,
                target_buf,
                copy_bufs,
            );
        } else if t_child.is_file {
            let mut need_indices: Vec<usize> = Vec::with_capacity(active.len());
            for slot in 0..active.len() {
                if !active[slot] {
                    continue;
                }
                let c_child = &copies[slot].children[idx];
                #[cfg(unix)]
                let same_inode = t_child.dev == c_child.dev && t_child.ino == c_child.ino;
                #[cfg(not(unix))]
                let same_inode = false;
                if !same_inode {
                    need_indices.push(slot);
                }
            }
            if !need_indices.is_empty() {
                let Ok(mut tf) = fs::File::open(&*target_path) else {
                    for slot in need_indices {
                        active[slot] = false;
                    }
                    target_path.pop();
                    for (slot, copy_path) in copy_paths.iter_mut().enumerate() {
                        if pushed[slot] {
                            copy_path.pop();
                        }
                    }
                    continue;
                };
                let mut open_files: Vec<(usize, fs::File)> = Vec::with_capacity(need_indices.len());
                for slot in need_indices {
                    match fs::File::open(&*copy_paths[slot]) {
                        Ok(file) => open_files.push((slot, file)),
                        Err(_) => active[slot] = false,
                    }
                }
                let mut remaining = t_child.len;
                while remaining > 0 && !open_files.is_empty() {
                    let len = remaining.min(target_buf.len() as u64) as usize;
                    if tf.read_exact(&mut target_buf[..len]).is_err() {
                        for (slot, _) in open_files.drain(..) {
                            active[slot] = false;
                        }
                        break;
                    }
                    let t_slice = &target_buf[..len];
                    open_files.retain_mut(|(slot, file)| {
                        let buf = &mut copy_bufs[*slot][..len];
                        if file.read_exact(buf).is_err() || buf != t_slice {
                            active[*slot] = false;
                            false
                        } else {
                            true
                        }
                    });
                    remaining -= len as u64;
                }
                if !open_files.is_empty() {
                    let target_eof = tf.read(&mut target_buf[..1]).is_ok_and(|n| n == 0);
                    for (slot, mut file) in open_files {
                        if !target_eof || !file.read(&mut copy_bufs[slot][..1]).is_ok_and(|n| n == 0) {
                            active[slot] = false;
                        }
                    }
                }
            }
        } else {
            for a in active.iter_mut() {
                *a = false;
            }
        }
        target_path.pop();
        for (slot, copy_path) in copy_paths.iter_mut().enumerate() {
            if pushed[slot] {
                copy_path.pop();
            }
        }
    }
}

fn scan_inner(workspace: Option<&Path>, need_consolidations: bool) -> Inventory {
    let home = std::env::home_dir();
    let codex = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|home| home.join(".codex")));
    let xdg_config = crate::host::folder("XDG_CONFIG_HOME");
    let key = CacheKey {
        home: home.clone(),
        codex: codex.clone(),
        xdg_config: xdg_config.clone(),
        global_lock: home.as_deref().map(global_lock_path),
        workspace: workspace.map(Path::to_owned),
    };

    let now_secs = now_unix_secs();

    enum CacheHit {
        Ready(Inventory),
        NeedConsolidations,
        #[cfg(target_os = "linux")]
        Scoped {
            skill_files: HashSet<PathBuf>,
            dup_groups: HashSet<usize>,
        },
        Miss,
    }

    let hit = with_cache(|cache| {
        let Some(index) = cache.scans.iter().position(|entry| entry.key == key) else {
            return CacheHit::Miss;
        };
        if index > 0 {
            let entry = cache.scans.remove(index);
            cache.scans.insert(0, entry);
        }
        let entry = &cache.scans[0];
        if !entry.watcher.complete || !entry.stamps_match() {
            return CacheHit::Miss;
        }
        #[cfg(target_os = "linux")]
        {
            match entry
                .watcher
                .poll_events(&entry.skill_md_parents, &entry.dup_dir_to_groups)
            {
                WatchEvents::Full => CacheHit::Miss,
                WatchEvents::None => {
                    if need_consolidations && !entry.inventory.consolidations_ready {
                        CacheHit::NeedConsolidations
                    } else {
                        CacheHit::Ready(entry.inventory.clone())
                    }
                }
                WatchEvents::Scoped {
                    skill_files,
                    dup_groups,
                } => CacheHit::Scoped {
                    skill_files,
                    dup_groups,
                },
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            if entry.is_valid(&key) {
                if need_consolidations && !entry.inventory.consolidations_ready {
                    CacheHit::NeedConsolidations
                } else {
                    CacheHit::Ready(entry.inventory.clone())
                }
            } else {
                CacheHit::Miss
            }
        }
    });

    match hit {
        CacheHit::Ready(inventory) => return inventory,
        CacheHit::NeedConsolidations => {
            if let Some(inventory) = compute_consolidations_on_cached(&key, now_secs) {
                return inventory;
            }
        }
        #[cfg(target_os = "linux")]
        CacheHit::Scoped {
            skill_files,
            dup_groups,
        } => {
            if let Some(inventory) = apply_scoped_events(
                &key,
                skill_files,
                dup_groups,
                need_consolidations,
                now_secs,
            ) {
                return inventory;
            }
        }
        CacheHit::Miss => {}
    }

    let mut inventory = Inventory::default();
    let mut lock_stamps = Vec::with_capacity(2);
    let user_lock = home
        .as_ref()
        .map(|home| {
            let path = global_lock_path(home);
            lock_stamps.push((path.clone(), stamp_path(&path)));
            read_lock_cached(&path, &mut inventory.warnings, now_secs)
        })
        .unwrap_or_default();
    let project_lock = workspace
        .map(|dir| {
            let path = dir.join("skills-lock.json");
            lock_stamps.push((path.clone(), stamp_path(&path)));
            read_lock_cached(&path, &mut inventory.warnings, now_secs)
        })
        .unwrap_or_default();

    let mut roots = BTreeMap::new();
    for (base, project) in home
        .as_deref()
        .map(|home| (home, false))
        .into_iter()
        .chain(workspace.map(|dir| (dir, true)))
    {
        for root in ROOTS {
            roots.insert(base.join(root), project);
        }
    }
    if let Some(home) = &home {
        for root in HOME_ROOTS {
            roots.insert(home.join(root), false);
        }
    }
    if let Some(codex) = codex {
        roots.insert(codex.join("skills"), false);
        roots.insert(codex.join("skills/.system"), false);
    }
    for root in roots.keys() {
        recover_interrupted_consolidations(root);
    }
    if let Some(config) = xdg_config {
        roots.insert(config.join("opencode/skills"), false);
        roots.insert(config.join("opencode/skill"), false);
    }

    let user_agents_root = home.as_ref().map(|home| home.join(".agents/skills"));
    let project_agents_root = workspace.map(|dir| dir.join(".agents/skills"));
    let mut managed_user: HashMap<String, (PathBuf, PathBuf)> = HashMap::new();
    let mut managed_project: HashMap<String, (PathBuf, PathBuf)> = HashMap::new();

    let mut watcher = DirWatcher::new();
    let mut root_stamps = Vec::with_capacity(roots.len());
    let mut discovered = Vec::new();
    for (root, project) in roots {
        let stamp = stamp_path(&root);
        let is_symlink_root = stamp.is_some_and(|s| s.is_symlink);
        let target_stamp = is_symlink_root.then(|| target_stamp_path(&root)).flatten();
        root_stamps.push((root.clone(), stamp, target_stamp));
        if stamp.is_none() {
            continue;
        }
        let is_system = root.ends_with("skills/.system");
        let is_agents_root = if project {
            project_agents_root.as_deref() == Some(root.as_path())
        } else {
            user_agents_root.as_deref() == Some(root.as_path())
        };
        skill_files(
            &root,
            project,
            is_system,
            is_agents_root,
            watcher.as_mut(),
            &mut discovered,
            if project {
                &mut managed_project
            } else {
                &mut managed_user
            },
            &mut inventory,
        );
    }

    let mut installed: BTreeMap<PathBuf, Skill> = BTreeMap::new();
    let mut seen = HashSet::new();
    let mut copies = BTreeMap::<_, Vec<_>>::new();
    let mut fm_buf = Vec::with_capacity(4096);
    #[cfg(not(target_os = "linux"))]
    let mut file_stamps = Vec::new();
    #[cfg(target_os = "linux")]
    let mut skill_md_parents: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();

    for entry in discovered {
        let id = entry
            .location
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let lock = if entry.project {
            &project_lock
        } else {
            &user_lock
        };
        let source = lock.get(&id);
        let directory = entry.directory;
        let file = entry.file;
        let file_stamp = entry.file_stamp;
        let linked = entry.linked;
        let skill = installed.entry(directory.clone()).or_insert_with(|| {
            let stamp = file_stamp.or_else(|| stamp_path(&file));
            #[cfg(not(target_os = "linux"))]
            file_stamps.push((file.clone(), stamp));
            #[cfg(target_os = "linux")]
            if let Some(parent) = file.parent() {
                skill_md_parents
                    .entry(parent.to_owned())
                    .or_default()
                    .push(file.clone());
            }
            let metadata = stamp
                .filter(|s| !s.is_racy(now_secs))
                .and_then(|s| {
                    with_cache(|cache| {
                        if let Some(saved) = cache
                            .frontmatter
                            .get_mut(&file)
                            .filter(|saved| saved.stamp == s)
                        {
                            let fm = saved.fm.clone();
                            cache.generation = cache.generation.wrapping_add(1);
                            saved.last_used = cache.generation;
                            Some(fm)
                        } else {
                            None
                        }
                    })
                })
                .unwrap_or_else(|| {
                    let fm = read_frontmatter(&file, &mut fm_buf);
                    if let Some(s) = stamp
                        && !s.is_racy(now_secs)
                    {
                        with_cache(|cache| {
                            cache.insert_frontmatter(file.clone(), s, fm.clone());
                        });
                    }
                    fm
                });
            Skill {
                name: if metadata.name.is_empty() {
                    id.clone()
                } else {
                    metadata.name
                },
                description: metadata.description,
                version: metadata.version,
                instruction_tokens: estimate_instruction_tokens(stamp),
                file,
                directory: directory.clone(),
                locations: Vec::new(),
                source: None,
                status: Status::Local,
                update: None,
            }
        });
        if !linked && !entry.is_system {
            let agents_root = if entry.project {
                project_agents_root.as_deref()
            } else {
                user_agents_root.as_deref()
            };
            let preferred = agents_root.is_some_and(|base| entry.location.starts_with(base));
            copies
                .entry((entry.project, skill.name.clone()))
                .or_default()
                .push((!preferred, directory));
        }
        skill.locations.push(Location {
            path: entry.location,
            project: entry.project,
            linked,
        });
        if let Some(source) = source {
            let base = if entry.project {
                workspace
            } else {
                home.as_deref()
            };
            let managed = if entry.project {
                &managed_project
            } else {
                &managed_user
            };
            if skill.update.is_none()
                && let Some(base) = base
                && !id.starts_with('-')
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
                && !source.source.is_empty()
                && matches_managed(base, &id, managed, &skill.directory, &skill.file)
            {
                seen.insert((entry.project, id.clone()));
                skill.update = Some(Update {
                    name: id,
                    tracked: source.clone(),
                    directory: base.to_owned(),
                    file: skill.file.clone(),
                    project: entry.project,
                });
                skill.source = Some(source.clone());
            }
        }
    }

    for (remaining, project, path) in [
        (user_lock, false, key.global_lock.clone()),
        (project_lock, true, workspace.map(|root| root.join("skills-lock.json"))),
    ] {
        if let Some(path) = path {
            inventory.unmatched.extend(
                remaining
                    .into_keys()
                    .filter(|name| !seen.contains(&(project, name.clone())))
                    .map(|name| (name, path.clone())),
            );
        }
    }

    inventory.unmatched.sort();
    inventory.broken_links.sort_by(|a, b| a.path.cmp(&b.path));
    inventory.broken_links.dedup_by(|a, b| a.path == b.path);
    inventory.skills = installed.into_values().collect();
    for skill in &mut inventory.skills {
        skill.status = match skill.source.as_ref() {
            None => Status::Local,
            Some(source) if target(source).is_some() => Status::Unchecked,
            Some(_) => Status::Unsupported,
        };
    }
    inventory.skills.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.directory.cmp(&b.directory))
    });
    for pair in inventory.skills.windows(2) {
        if pair[0].name == pair[1].name && inventory.duplicates.last() != Some(&pair[0].name) {
            inventory.duplicates.push(pair[0].name.clone());
        }
    }

    let mut consolidation_groups: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for mut locations in copies.into_values() {
        locations.sort();
        locations.dedup();
        if let Some(((_, target), others)) = locations.split_first() {
            let candidates: Vec<PathBuf> = others
                .iter()
                .filter_map(|(fallback, path)| {
                    (*fallback
                        && path != target
                        && !path.starts_with(target)
                        && !target.starts_with(path))
                    .then(|| path.clone())
                })
                .collect();
            if !candidates.is_empty() {
                consolidation_groups.push((target.clone(), candidates));
            }
        }
    }

    #[cfg(target_os = "linux")]
    let mut dup_dir_to_groups: HashMap<PathBuf, Vec<usize>> = HashMap::new();
    if need_consolidations || consolidation_groups.is_empty() {
        for (group_index, (target, candidates)) in consolidation_groups.iter().enumerate() {
            let matched = compare_group_consolidations(
                target,
                candidates,
                group_index,
                watcher.as_mut(),
                now_secs,
                #[cfg(target_os = "linux")]
                &mut dup_dir_to_groups,
                #[cfg(not(target_os = "linux"))]
                &mut file_stamps,
            );
            inventory.consolidations.extend(matched);
        }
        inventory.consolidations.sort_by(|a, b| a.path.cmp(&b.path));
        inventory.consolidations.dedup_by(|a, b| a.path == b.path);
        inventory.consolidations_ready = true;
    } else {
        inventory.consolidations_ready = false;
    }
    inventory.recompute_stats();

    if let Some(watcher) = watcher
        && watcher.complete
        && !watcher.has_events()
    {
        let broken_stamps = inventory
            .broken_links
            .iter()
            .map(|link| (link.path.clone(), target_stamp_path(&link.path)))
            .collect();
        let entry = CachedScan {
            key,
            inventory: inventory.clone(),
            root_stamps,
            lock_stamps,
            broken_stamps,
            consolidation_groups,
            #[cfg(target_os = "linux")]
            skill_md_parents,
            #[cfg(target_os = "linux")]
            dup_dir_to_groups,
            watcher,
            #[cfg(not(target_os = "linux"))]
            file_stamps,
            #[cfg(not(target_os = "linux"))]
            cached_at_secs: now_secs,
        };
        with_cache(|cache| {
            cache.scans.retain(|saved| saved.key != entry.key);
            if cache.scans.len() >= MAX_CACHED_SCANS {
                cache.scans.pop();
            }
            cache.scans.insert(0, entry);
        });
    }
    inventory
}

fn compute_consolidations_on_cached(key: &CacheKey, now_secs: i64) -> Option<Inventory> {
    let groups = with_cache(|cache| {
        let entry = cache.scans.iter().find(|e| e.key == *key)?;
        Some(entry.consolidation_groups.clone())
    })?;
    let mut watcher_dirs: Vec<(PathBuf, Vec<usize>)> = Vec::new();
    let mut all_consolidations = Vec::new();
    #[cfg(target_os = "linux")]
    let mut dup_dir_to_groups: HashMap<PathBuf, Vec<usize>> = HashMap::new();
    #[cfg(not(target_os = "linux"))]
    let mut file_stamps: Vec<(PathBuf, Option<FileStamp>)> = Vec::new();

    for (group_index, (target, candidates)) in groups.iter().enumerate() {
        let matched = compare_group_consolidations(
            target,
            candidates,
            group_index,
            None,
            now_secs,
            #[cfg(target_os = "linux")]
            &mut dup_dir_to_groups,
            #[cfg(not(target_os = "linux"))]
            &mut file_stamps,
        );
        all_consolidations.extend(matched);
    }
    all_consolidations.sort_by(|a, b| a.path.cmp(&b.path));
    all_consolidations.dedup_by(|a, b| a.path == b.path);

    #[cfg(target_os = "linux")]
    for (dir, idxs) in &dup_dir_to_groups {
        watcher_dirs.push((dir.clone(), idxs.clone()));
    }
    let _ = &mut watcher_dirs;

    with_cache(|cache| {
        let entry = cache.scans.iter_mut().find(|e| e.key == *key)?;
        #[cfg(target_os = "linux")]
        {
            for (dir, idxs) in watcher_dirs {
                entry.watcher.watch(&dir);
                entry.dup_dir_to_groups.insert(dir, idxs);
            }
            if !entry.watcher.complete || entry.watcher.has_events() {
                return None;
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            entry.file_stamps.extend(file_stamps);
        }
        entry.inventory.consolidations = all_consolidations;
        entry.inventory.consolidations_ready = true;
        Some(entry.inventory.clone())
    })
}

#[cfg(target_os = "linux")]
fn apply_scoped_events(
    key: &CacheKey,
    changed_skill_files: HashSet<PathBuf>,
    changed_dup_groups: HashSet<usize>,
    need_consolidations: bool,
    now_secs: i64,
) -> Option<Inventory> {
    let mut fm_buf = Vec::with_capacity(4096);
    let mut updated_fms: Vec<(PathBuf, Option<FileStamp>, Frontmatter)> = Vec::new();
    for file in &changed_skill_files {
        let stamp = stamp_path(file);
        let fm = read_frontmatter(file, &mut fm_buf);
        updated_fms.push((file.clone(), stamp, fm));
    }

    let (groups_to_check, consolidations_ready) = with_cache(|cache| {
        {
            let entry = cache.scans.iter_mut().find(|e| e.key == *key)?;
            for (file, stamp, fm) in &updated_fms {
                if let Some(skill) = entry.inventory.skills.iter_mut().find(|s| s.file == *file) {
                    let id = skill
                        .locations
                        .first()
                        .and_then(|l| l.path.file_name())
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let next_name = if fm.name.is_empty() {
                        id
                    } else {
                        fm.name.clone()
                    };
                    // A renamed skill changes duplicate grouping and sort order; fall back to a full rescan.
                    if next_name != skill.name {
                        return None;
                    }
                    skill.description = fm.description.clone();
                    skill.version = fm.version.clone();
                    skill.instruction_tokens = estimate_instruction_tokens(*stamp);
                }
            }
        }
        for (file, stamp, fm) in &updated_fms {
            if let Some(s) = *stamp
                && !s.is_racy(now_secs)
            {
                cache.insert_frontmatter(file.clone(), s, fm.clone());
            }
        }
        let entry = cache.scans.iter().find(|e| e.key == *key)?;
        let ready = entry.inventory.consolidations_ready;
        let to_check: Vec<(usize, PathBuf, Vec<PathBuf>)> = if ready {
            changed_dup_groups
                .iter()
                .filter_map(|&idx| {
                    let (target, cands) = entry.consolidation_groups.get(idx)?;
                    Some((idx, target.clone(), cands.clone()))
                })
                .collect()
        } else {
            Vec::new()
        };
        Some((to_check, ready))
    })?;

    if !consolidations_ready && need_consolidations {
        return compute_consolidations_on_cached(key, now_secs);
    }

    if !groups_to_check.is_empty() {
        let mut updates: Vec<(usize, PathBuf, Vec<Consolidation>, HashMap<PathBuf, Vec<usize>>)> =
            Vec::with_capacity(groups_to_check.len());
        for (idx, target, cands) in groups_to_check {
            let mut local_dup_dirs: HashMap<PathBuf, Vec<usize>> = HashMap::new();
            let matched = compare_group_consolidations(
                &target,
                &cands,
                idx,
                None,
                now_secs,
                &mut local_dup_dirs,
            );
            updates.push((idx, target, matched, local_dup_dirs));
        }
        with_cache(|cache| {
            let entry = cache.scans.iter_mut().find(|e| e.key == *key)?;
            for (idx, target, matched, local_dup_dirs) in updates {
                entry
                    .inventory
                    .consolidations
                    .retain(|c| c.target != target);
                entry.inventory.consolidations.extend(matched);
                for (dir, idxs) in local_dup_dirs {
                    entry.watcher.watch(&dir);
                    let list = entry.dup_dir_to_groups.entry(dir).or_default();
                    for g in idxs {
                        if !list.contains(&g) {
                            list.push(g);
                        }
                    }
                    let _ = idx;
                }
            }
            if !entry.watcher.complete || entry.watcher.has_events() {
                return None;
            }
            entry
                .inventory
                .consolidations
                .sort_by(|a, b| a.path.cmp(&b.path));
            entry
                .inventory
                .consolidations
                .dedup_by(|a, b| a.path == b.path);
            Some(entry.inventory.clone())
        })
    } else {
        with_cache(|cache| {
            let entry = cache.scans.iter().find(|e| e.key == *key)?;
            Some(entry.inventory.clone())
        })
    }
}

pub fn bench_cli(workspace: Option<&Path>) {
    use crate::time::Instant;
    load_disk_cache_once();
    let t0 = Instant::now();
    let inv = scan_inner(workspace, true);
    let cold_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut warm_total = Duration::ZERO;
    const WARM_ITERS: usize = 500;
    for i in 0..WARM_ITERS {
        let t = Instant::now();
        let r = scan_inner(workspace, true);
        std::hint::black_box(&r);
        if i >= 50 {
            warm_total += t.elapsed();
        }
    }
    let warm_us = warm_total.as_secs_f64() * 1_000_000.0 / (WARM_ITERS - 50) as f64;

    with_cache(|cache| cache.scans.clear());
    let t1 = Instant::now();
    let p1 = scan_inner(workspace, false);
    let phase1_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let t2 = Instant::now();
    let p2 = scan_inner(workspace, true);
    let lazy_consol_ms = t2.elapsed().as_secs_f64() * 1000.0;

    println!(
        "skills={} unique={} consol={} dups={} broken={}",
        inv.skills.len(),
        inv.unique_name_count,
        inv.consolidations.len(),
        inv.duplicates.len(),
        inv.broken_links.len(),
    );
    println!("cold full scan       : {:8.3} ms", cold_ms);
    println!("phase1 (no consol)   : {:8.3} ms", phase1_ms);
    println!("lazy consol (cached) : {:8.3} ms", lazy_consol_ms);
    println!("warm inotify hit     : {:8.4} ms ({:.2} us)", warm_us / 1000.0, warm_us);
    assert_eq!(p1.skills.len(), inv.skills.len());
    assert_eq!(p2.consolidations.len(), inv.consolidations.len());
}

#[cfg(not(target_os = "linux"))]
fn collect_tree_file_stamps(
    base: &Path,
    entry: &TreeEntry,
    out: &mut Vec<(PathBuf, Option<FileStamp>)>,
) {
    for child in &entry.children {
        let path = base.join(&child.name);
        if child.is_dir {
            collect_tree_file_stamps(&path, child, out);
        } else {
            out.push((path, Some(child.stamp)));
        }
    }
}

fn matches_managed(
    base: &Path,
    id: &str,
    managed: &HashMap<String, (PathBuf, PathBuf)>,
    directory: &Path,
    file: &Path,
) -> bool {
    if let Some((managed_dir, managed_file)) = managed.get(id) {
        return managed_dir == directory && managed_file == file;
    }
    base.join(".agents/skills")
        .join(id)
        .canonicalize()
        .is_ok_and(|path| path == directory)
        && managed_file(base, id).as_deref() == Some(file)
}

#[allow(clippy::too_many_arguments)]
fn skill_files(
    root: &Path,
    project: bool,
    is_system: bool,
    is_agents_root: bool,
    mut watcher: Option<&mut DirWatcher>,
    files: &mut Vec<DiscoveredSkill>,
    managed: &mut HashMap<String, (PathBuf, PathBuf)>,
    inventory: &mut Inventory,
) {
    let root_canon = match root.canonicalize() {
        Ok(canon) => canon,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if let Some(link) = broken_link(root) {
                inventory.broken_links.push(link);
            }
            return;
        }
        Err(error) => {
            inventory
                .warnings
                .push(format!("{} · {error}", root.display()));
            return;
        }
    };
    let root_linked = absolute_location(root).map_or(true, |path| path != root_canon);
    if let Some(watcher) = watcher.as_deref_mut() {
        watcher.watch(&root_canon);
    }
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if let Some(link) = broken_link(root) {
                inventory.broken_links.push(link);
            }
            return;
        }
        Err(error) => {
            inventory
                .warnings
                .push(format!("{} · {error}", root.display()));
            return;
        }
    };
    let mut stack = vec![(root.to_owned(), root_canon, root_linked, 6u8, entries)];
    let mut loc_buf = PathBuf::new();
    while let Some((dir, dir_canon, dir_linked, depth, entries)) = stack.pop() {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let file_type = entry.file_type().ok();
            if file_type.is_some_and(|kind| kind.is_file()) {
                continue;
            }
            loc_buf.clone_from(&dir);
            loc_buf.push(&name);
            loc_buf.push("SKILL.md");
            if file_type.is_some_and(|kind| kind.is_dir()) {
                match fs::symlink_metadata(&loc_buf) {
                    Ok(metadata) if metadata.file_type().is_file() => {
                        let file_stamp = Some(FileStamp::from_metadata(&metadata));
                        let mut canon = dir_canon.clone();
                        canon.push(&name);
                        if let Some(watcher) = watcher.as_deref_mut() {
                            watcher.watch(&canon);
                        }
                        let mut file = canon.clone();
                        file.push("SKILL.md");
                        loc_buf.pop();
                        if is_agents_root && depth == 6 {
                            managed.insert(
                                name.to_string_lossy().into_owned(),
                                (canon.clone(), file.clone()),
                            );
                        }
                        files.push(DiscoveredSkill {
                            location: loc_buf.clone(),
                            directory: canon,
                            file,
                            file_stamp,
                            project,
                            linked: dir_linked,
                            is_system,
                        });
                    }
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        if let Ok(file) = loc_buf.canonicalize()
                            && file.is_file()
                        {
                            let file_stamp = stamp_path(&file);
                            let mut canon = dir_canon.clone();
                            canon.push(&name);
                            if let Some(watcher) = watcher.as_deref_mut() {
                                watcher.watch(&canon);
                                if let Some(parent) = file.parent() {
                                    watcher.watch(parent);
                                }
                            }
                            let linked = dir_linked || canon.join("SKILL.md") != file;
                            loc_buf.pop();
                            if is_agents_root && depth == 6 {
                                managed.insert(
                                    name.to_string_lossy().into_owned(),
                                    (canon.clone(), file.clone()),
                                );
                            }
                            files.push(DiscoveredSkill {
                                location: loc_buf.clone(),
                                directory: canon,
                                file,
                                file_stamp,
                                project,
                                linked,
                                is_system,
                            });
                        } else if depth > 0 {
                            loc_buf.pop();
                            let mut canon = dir_canon.clone();
                            canon.push(&name);
                            if let Some(watcher) = watcher.as_deref_mut() {
                                watcher.watch(&canon);
                            }
                            if let Ok(sub) = fs::read_dir(&loc_buf) {
                                stack.push((loc_buf.clone(), canon, dir_linked, depth - 1, sub));
                            }
                        }
                    }
                    _ if depth > 0 => {
                        loc_buf.pop();
                        let mut canon = dir_canon.clone();
                        canon.push(&name);
                        if let Some(watcher) = watcher.as_deref_mut() {
                            watcher.watch(&canon);
                        }
                        if let Ok(sub) = fs::read_dir(&loc_buf) {
                            stack.push((loc_buf.clone(), canon, dir_linked, depth - 1, sub));
                        }
                    }
                    _ => {}
                }
            } else if file_type.is_none_or(|kind| kind.is_symlink()) {
                if let Ok(file) = loc_buf.canonicalize()
                    && file.is_file()
                {
                    loc_buf.pop();
                    if let Ok(canon) = loc_buf.canonicalize() {
                        let file_stamp = stamp_path(&file);
                        if let Some(watcher) = watcher.as_deref_mut() {
                            watcher.watch(&canon);
                            if let Some(parent) = file.parent() {
                                watcher.watch(parent);
                            }
                        }
                        let linked = file_type.is_some_and(|kind| kind.is_symlink())
                            || absolute_location(&loc_buf).map_or(true, |path| path != canon)
                            || canon.join("SKILL.md") != file;
                        if is_agents_root && depth == 6 {
                            managed.insert(
                                name.to_string_lossy().into_owned(),
                                (canon.clone(), file.clone()),
                            );
                        }
                        files.push(DiscoveredSkill {
                            location: loc_buf.clone(),
                            directory: canon,
                            file,
                            file_stamp,
                            project,
                            linked,
                            is_system,
                        });
                    }
                } else {
                    loc_buf.pop();
                    if let Some(link) = broken_link(&loc_buf) {
                        inventory.broken_links.push(link);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
fn frontmatter(text: &str) -> HashMap<&str, String> {
    let mut fields = HashMap::new();
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next().map(str::trim) != Some("---") {
        return fields;
    }
    let mut current = None;
    let mut metadata = false;
    for line in lines.take_while(|line| line.trim() != "---") {
        if line.starts_with(char::is_whitespace) {
            if let Some(value) = current.and_then(|key| fields.get_mut(key)) {
                let value: &mut String = value;
                if !value.is_empty() {
                    value.push(' ');
                }
                value.push_str(line.trim());
            } else if metadata && let Some(version) = line.trim().strip_prefix("version:") {
                fields
                    .entry("version")
                    .or_insert_with(|| version.trim().trim_matches(['"', '\'']).to_owned());
            }
            continue;
        }
        current = None;
        metadata = line.trim_end() == "metadata:";
        if let Some((key, value)) = line.split_once(':')
            && matches!(key, "name" | "description" | "version")
        {
            let value = value.trim();
            let block = matches!(value, ">" | ">-" | ">+" | "|" | "|-" | "|+");
            fields.insert(
                key,
                if block {
                    String::new()
                } else {
                    value.trim_matches(['"', '\'']).to_owned()
                },
            );
            if block || value.is_empty() {
                current = Some(key);
            }
        }
    }
    fields
}

fn https_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none())
    .then_some(url)
}

fn is_hex(value: &str, length: usize) -> bool {
    value.len() == length && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

enum Target<'a> {
    Github {
        endpoint: String,
        folder: &'a str,
        installed: &'a str,
        pinned_tree: Option<String>,
    },
    Index {
        base: Url,
        installed: &'a str,
    },
}

fn target(source: &Source) -> Option<Target<'_>> {
    match source.source_type.as_str() {
        "github" if is_hex(&source.skill_folder_hash, 40) || is_hex(&source.commit, 40) => {
            let (owner, repo) = source.source.split_once('/')?;
            let valid = |part: &str| {
                !part.is_empty()
                    && part != "."
                    && part != ".."
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
            };
            if !valid(owner) || !valid(repo) {
                return None;
            }
            let (folder, file) = source
                .skill_path
                .rsplit_once('/')
                .unwrap_or(("", &source.skill_path));
            if !file.eq_ignore_ascii_case("SKILL.md") {
                return None;
            }
            let mut endpoint = Url::parse(&format!(
                "https://api.github.com/repos/{owner}/{repo}/git/trees/"
            ))
            .ok()?;
            endpoint.path_segments_mut().ok()?.pop_if_empty().push(
                if source.source_ref.is_empty() {
                    "HEAD"
                } else {
                    &source.source_ref
                },
            );
            endpoint.set_query(Some("recursive=1"));
            // Project locks record the commit plus a content hash, not a Git tree ID.
            let pinned_tree = (!is_hex(&source.skill_folder_hash, 40)).then(|| {
                format!("https://api.github.com/repos/{owner}/{repo}/git/trees/{}?recursive=1", source.commit)
            });
            Some(Target::Github {
                pinned_tree,
                endpoint: endpoint.into(),
                folder,
                installed: &source.skill_folder_hash,
            })
        }
        "well-known" if valid_digest(&source.well_known_digest) => {
            let base = https_url(if source.source_base_url.is_empty() {
                &source.source_url
            } else {
                &source.source_base_url
            })?;
            Some(Target::Index {
                base,
                installed: &source.well_known_digest,
            })
        }
        _ => None,
    }
}

fn valid_digest(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .is_some_and(|hex| is_hex(hex, 64))
}

#[cfg(not(target_arch = "wasm32"))]
fn fetch_json(agent: &ureq::Agent, url: &str) -> Option<Value> {
    let cached = with_cache(|cache| cache.etags.get(url).cloned());
    let mut request = agent.get(url);
    if let Some((etag, _)) = &cached {
        request = request.header("If-None-Match", etag.as_str());
    }
    let mut response = request.call().ok()?;
    let status = response.status().as_u16();
    if matches!(status, 403 | 429)
        && let Some(path) = url.strip_prefix("https://api.github.com/repos/")
        && path.contains("/git/trees/")
        && let Some(gh) = crate::host::find("gh")
    {
        // Public API requests share a small per-IP quota. Let gh use its normal
        // GitHub account without reading or forwarding credentials ourselves.
        let mut command = crate::host::command(gh, &[("GH_PROMPT_DISABLED", "1")]);
        command.args(["api", "--hostname", "github.com", &format!("repos/{path}")]);
        let out = run_command_with_timeout(&mut command, Duration::from_secs(12)).ok()?;
        if out.status.success() && out.stdout.len() <= 12_000_000 {
            return serde_json::from_slice(&out.stdout).ok();
        }
    }
    if status == 304 {
        return cached.map(|(_, value)| value);
    }
    if !response.status().is_success() {
        return None;
    }
    let etag = response
        .headers()
        .get("etag")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let bytes = response
        .body_mut()
        .with_config()
        .limit(12_000_000)
        .read_to_vec()
        .ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    if let Some(etag) = etag {
        with_cache(|cache| {
            if cache.etags.len() >= MAX_CACHED_ETAGS && !cache.etags.contains_key(url) {
                cache.etags.clear();
            }
            cache.etags.insert(url.to_owned(), (etag, value.clone()));
        });
    }
    Some(value)
}

fn tree_revision<'a>(tree: &'a Value, folder: &str) -> Option<&'a str> {
    let revision = if folder.is_empty() {
        tree["sha"].as_str()
    } else {
        tree["tree"].as_array()?.iter().find(|entry| {
            entry["type"].as_str() == Some("tree") && entry["path"].as_str() == Some(folder)
        })?["sha"]
            .as_str()
    }?;
    is_hex(revision, 40).then_some(revision)
}

fn index_revision<'a>(
    index: &'a Value,
    name: &str,
    raw_url: &str,
    index_url: &Url,
) -> Option<&'a str> {
    let expected = https_url(raw_url)?;
    let entries = index["skills"].as_array()?;
    let matched = entries
        .iter()
        .find(|entry| {
            entry["url"]
                .as_str()
                .and_then(|url| index_url.join(url).ok())
                .as_ref()
                == Some(&expected)
        })
        .or_else(|| {
            let mut matches = entries
                .iter()
                .filter(|entry| entry["name"].as_str() == Some(name));
            let first = matches.next()?;
            matches.next().is_none().then_some(first)
        })?;
    let revision = matched["digest"].as_str()?;
    valid_digest(revision).then_some(revision)
}

#[cfg(target_arch = "wasm32")]
fn check_updates(_skills: &mut [Skill]) {}

#[cfg(not(target_arch = "wasm32"))]
fn check_updates(skills: &mut [Skill]) {
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(8)))
            .build(),
    );
    let mut unique_urls: Vec<String> = Vec::new();
    let mut seen_urls: HashSet<String> = HashSet::new();
    let mut push_url = |url: String| {
        if seen_urls.insert(url.clone()) {
            unique_urls.push(url);
        }
    };
    for skill in skills.iter() {
        let Some(source) = skill.source.as_ref() else {
            continue;
        };
        match target(source) {
            Some(Target::Github { endpoint, pinned_tree, .. }) => {
                push_url(endpoint);
                if let Some(url) = pinned_tree { push_url(url); }
            }
            Some(Target::Index { base, .. }) => {
                let root = base.as_str().trim_end_matches('/');
                push_url(format!("{root}/.well-known/agent-skills/index.json"));
                push_url(format!("{root}/.well-known/skills/index.json"));
            }
            None => {}
        }
    }

    let responses: HashMap<_, _> = parallel(&unique_urls, |url| {
        (url.clone(), fetch_json(&agent, url))
    }).into_iter().map(|(_, result)| result).collect();

    let results = parallel(skills, |skill| {
        let source = skill.source.as_ref()?;
        match target(source)? {
            Target::Github { endpoint, folder, installed, pinned_tree } => {
                let revision = |url: &str| tree_revision(responses.get(url)?.as_ref()?, folder);
                let installed = match pinned_tree {
                    Some(url) => match revision(&url) {
                        Some(tree) => tree,
                        None => return Some(Status::Unavailable),
                    },
                    None => installed,
                };
                Some(compare(revision(&endpoint), installed))
            }
            Target::Index { base, installed } => {
                let root = base.as_str().trim_end_matches('/');
                let name = if source.skill_name.is_empty() {
                    skill.update.as_ref().map_or(skill.name.as_str(), |update| &update.name)
                } else { &source.skill_name };
                let latest = ["agent-skills", "skills"].into_iter().find_map(|path| {
                    let endpoint = format!("{root}/.well-known/{path}/index.json");
                    let url = Url::parse(&endpoint).ok()?;
                    let index = responses.get(&endpoint)?.as_ref()?;
                    index_revision(index, name, &source.source_url, &url).map(str::to_owned)
                        .or_else(|| legacy_index::revision(&agent, index, name, &url))
                });
                Some(compare(latest.as_deref(), installed))
            }
        }
    });
    for (i, status) in results {
        if let Some(status) = status {
            skills[i].status = status;
        }
    }
}

// Limit both index requests and legacy per-skill comparisons to six workers.
#[cfg(not(target_arch = "wasm32"))]
fn parallel<T: Sync, R: Send>(items: &[T], run: impl Fn(&T) -> R + Sync) -> Vec<(usize, R)> {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..items.len().min(6)).map(|_| scope.spawn(|| {
            let mut out = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(item) = items.get(i) else { break };
                out.push((i, run(item)));
            }
            out
        })).collect();
        handles.into_iter().flat_map(|worker| worker.join().expect("skill check")).collect()
    })
}

fn compare(latest: Option<&str>, installed: &str) -> Status {
    match latest {
        Some(latest) if latest.eq_ignore_ascii_case(installed) => Status::Current,
        Some(_) => Status::Update,
        None => Status::Unavailable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn is_release_skill_accepts_hexu_and_paseo_and_rejects_unrelated() {
        for accepted in [
            "hexu",
            "hexu-advisor",
            "hexu-committee",
            "hexu-handoff",
            "hexu-help",
            "hexu-plugin",
            "hexu-tidy",
            "hexu-ui",
            "hexu-ui-plugin",
            "paseo",
            "paseo-advisor",
            "paseo-tidy",
            "paseo-board",
        ] {
            assert!(catalog::is_release_skill(accepted), "should accept {accepted}");
        }
        for rejected in [
            "",
            "other",
            "hexu2",
            "paseo2",
            "my-hexu",
            "my-paseo",
            "hexu_plugin",
            "paseo_plugin",
        ] {
            assert!(!catalog::is_release_skill(rejected), "should reject {rejected}");
        }
    }

    #[test]
    fn bundled_skills_update_hexu_manifest_and_legacy_paseo_tidy() {
        let home = std::env::temp_dir().join(format!(
            "hexu-ui-bundled-compat-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&home);
        let bundle = home.join("release/skills");
        let advisor_src = bundle.join("hexu-advisor");
        let hexu_ui = home.join(".agents/skills/hexu-ui");
        let advisor = home.join(".agents/skills/hexu-advisor");
        let legacy_tidy = home.join(".claude/skills/paseo-tidy");
        let unrelated = home.join(".agents/skills/custom-third-party");
        for dir in [&advisor_src, &hexu_ui, &advisor, &legacy_tidy, &unrelated] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(advisor_src.join("SKILL.md"), "current advisor").unwrap();
        fs::write(hexu_ui.join("SKILL.md"), "old hexu-ui").unwrap();
        fs::write(
            hexu_ui.join(".hexu-managed-files.json"),
            r#"{"version":1,"files":{"SKILL.md":"old"}}"#,
        )
        .unwrap();
        fs::write(advisor.join("SKILL.md"), "old advisor").unwrap();
        fs::write(
            advisor.join(".hexu-managed-files.json"),
            r#"{"version":1,"files":{"SKILL.md":"old"}}"#,
        )
        .unwrap();
        fs::write(legacy_tidy.join("SKILL.md"), "old paseo-tidy").unwrap();
        fs::write(legacy_tidy.join("notes.txt"), "keep").unwrap();
        fs::write(
            legacy_tidy.join(".paseo-managed-files.json"),
            r#"{"version":1,"files":{"SKILL.md":"old"}}"#,
        )
        .unwrap();
        fs::write(unrelated.join("SKILL.md"), "third party").unwrap();

        let check = bundled::Check::scan(&home, &bundle);
        assert_eq!(check.installed, 3);
        assert_eq!(check.outdated_count(), 3);
        let after = check.update();
        assert!(after.errors.is_empty(), "{:?}", after.errors);
        assert_eq!(after.updated, 3);
        assert!(after.outdated.is_empty());

        assert_eq!(
            fs::read(hexu_ui.join("SKILL.md")).unwrap(),
            include_bytes!("../skills/hexu-ui/SKILL.md")
        );
        let hexu_ui_manifest: Value =
            serde_json::from_slice(&fs::read(hexu_ui.join(".hexu-managed-files.json")).unwrap())
                .unwrap();
        assert_eq!(
            hexu_ui_manifest["files"]["SKILL.md"].as_str().unwrap().len(),
            64
        );

        assert_eq!(fs::read(advisor.join("SKILL.md")).unwrap(), b"current advisor");
        let advisor_manifest: Value =
            serde_json::from_slice(&fs::read(advisor.join(".hexu-managed-files.json")).unwrap())
                .unwrap();
        assert_eq!(
            advisor_manifest["files"]["SKILL.md"].as_str().unwrap().len(),
            64
        );

        assert_eq!(
            fs::read(legacy_tidy.join("SKILL.md")).unwrap(),
            include_bytes!("../skills/hexu-tidy/SKILL.md")
        );
        assert_eq!(
            fs::read(legacy_tidy.join("scripts/tidy.ts")).unwrap(),
            include_bytes!("../skills/hexu-tidy/scripts/tidy.ts")
        );
        assert_eq!(fs::read(legacy_tidy.join("notes.txt")).unwrap(), b"keep");
        let legacy_manifest: Value = serde_json::from_slice(
            &fs::read(legacy_tidy.join(".paseo-managed-files.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            legacy_manifest["files"]["SKILL.md"].as_str().unwrap().len(),
            64
        );
        assert_eq!(
            legacy_manifest["files"]["scripts/tidy.ts"]
                .as_str()
                .unwrap()
                .len(),
            64
        );
        assert_eq!(fs::read(unrelated.join("SKILL.md")).unwrap(), b"third party");
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn bundled_skills_compare_contents_and_update_whole_directories() {
        let home = std::env::temp_dir().join(format!("hexu-ui-bundled-{}", std::process::id()));
        let bundle = home.join("release/skills");
        let source = bundle.join("paseo");
        let paseo = home.join(".gemini/config/skills/paseo");
        let plugin = home.join(".claude/skills/hexu-ui-plugin");
        for dir in [&source, &paseo, &plugin] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(source.join("SKILL.md"), "current").unwrap();
        fs::write(paseo.join("SKILL.md"), "current").unwrap();
        fs::write(plugin.join("SKILL.md"), include_bytes!("../skills/hexu-ui-plugin/SKILL.md")).unwrap();
        let check = bundled::Check::scan(&home, &bundle);
        let outdated = |folder: &str, skill: &str| bundled::Outdated { folder: folder.into(), skills: vec![skill.into()] };
        assert_eq!(check.outdated, [outdated("~/.claude/skills", "hexu-ui-plugin")]);
        assert_eq!(check.installed, 2);
        fs::write(paseo.join("SKILL.md"), "old").unwrap();
        fs::write(paseo.join("notes"), "mine").unwrap();
        fs::write(paseo.join(".paseo-managed-files.json"), r#"{"version":1,"files":{"SKILL.md":"old"}}"#).unwrap();
        let before = check.recheck();
        let both = [outdated("~/.claude/skills", "hexu-ui-plugin"), outdated("~/.gemini/config/skills", "paseo")];
        assert_eq!(before.outdated, both);
        let old = home.join("previous");
        fs::hard_link(paseo.join("SKILL.md"), &old).unwrap();
        let after = before.update();
        assert!(after.errors.is_empty(), "{:?}", after.errors);
        assert_eq!(after.updated, 2);
        assert!(after.outdated.is_empty() && !after.can_update());
        assert_eq!(fs::read(old).unwrap(), b"old");
        let backup = fs::read_dir(paseo.parent().unwrap()).unwrap().flatten()
            .find(|entry| entry.file_name().to_string_lossy().starts_with(".hexu-ui-backup-paseo-")).unwrap();
        assert_eq!(fs::read(backup.path().join("original/SKILL.md")).unwrap(), b"old");
        let manifest: Value = serde_json::from_slice(&fs::read(paseo.join(".paseo-managed-files.json")).unwrap()).unwrap();
        assert_eq!(manifest["files"]["SKILL.md"].as_str().unwrap().len(), 64);
        assert_eq!(fs::read(paseo.join("notes")).unwrap(), b"mine");
        assert_eq!(fs::read(paseo.join("SKILL.md")).unwrap(), b"current");
        assert_eq!(fs::read(plugin.join("scripts/preview.ts")).unwrap(), include_bytes!("../skills/hexu-ui-plugin/scripts/preview.ts"));
        assert!(!home.join(".codex").exists());
        fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn bundled_skills_preserve_edits_after_scan_and_restore_failed_swap() {
        let home = std::env::temp_dir().join(format!("hexu-ui-skill-swap-{}", std::process::id()));
        let skill = home.join(".codex/skills/hexu-ui-tabbar");
        fs::create_dir_all(&skill).unwrap();
        let file = skill.join("SKILL.md");
        fs::write(&file, "old").unwrap();
        let check = bundled::Check::scan(&home, &home.join("no-release"));
        fs::write(&file, "edited").unwrap();
        let result = check.update();
        assert!(result.can_update() && !result.errors.is_empty());
        let backup = home.join("backup");
        assert!(bundled::replace_with_backup(&skill, &home.join("missing"), &backup).is_err());
        assert!(!backup.exists());
        assert_eq!(fs::read(file).unwrap(), b"edited");
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn bundled_skills_deduplicate_aliases_and_refuse_external_links() {
        let home = std::env::temp_dir().join(format!("hexu-ui-skill-links-{}", std::process::id()));
        let skill = home.join(".agents/skills/hexu-ui-tabbar");
        let alias = home.join(".codex/skills/hexu-ui-tabbar");
        let external = home.join("other");
        fs::create_dir_all(&skill).unwrap();
        fs::create_dir_all(alias.parent().unwrap()).unwrap();
        fs::write(skill.join("SKILL.md"), "old").unwrap();
        link_directory(&skill, &alias).unwrap();
        let check = bundled::Check::scan(&home, &home.join("no-release"));
        assert_eq!((check.outdated_count(), check.installed), (1, 1));
        fs::rename(&skill, &external).unwrap();
        link_directory(&external, &skill).unwrap();
        let result = check.update();
        assert!(!result.can_update() && !result.errors.is_empty());
        assert_eq!(fs::read(external.join("SKILL.md")).unwrap(), b"old");
        fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_rechecks_that_the_selected_link_is_still_broken() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let root = std::env::temp_dir().join(format!(
            "hexu-ui-skills-{}-{}",
            std::process::id(),
            nonce.as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let link = root.join("skill");
        let target = root.join("target");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let candidate = broken_link(&link).unwrap();
        fs::create_dir(&target).unwrap();
        assert!(unlink(&candidate).is_err());
        assert!(link.is_dir());
        fs::remove_dir(&target).unwrap();
        unlink(&candidate).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
        fs::remove_dir(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn scan_distinguishes_skill_copies_from_directory_aliases() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "hexu-ui-skill-copies-{}-{}",
            std::process::id(),
            nonce.as_nanos()
        ));
        let name = format!("hexu-ui-test-{}", nonce.as_nanos());
        let target = root.join(".agents/skills").join(&name);
        let copy = root.join(".claude/skills").join(&name);
        let alias = root.join(".codex/skills").join(&name);
        let partial = root.join(".cursor/skills").join(&name);
        let alias_root = root.join(".gemini/skills");
        for folder in [&target, &copy, &partial] {
            fs::create_dir_all(folder.join("scripts")).unwrap();
            fs::write(folder.join("scripts/run"), "echo hello").unwrap();
        }
        for folder in [&target, &copy] {
            fs::write(folder.join("SKILL.md"), format!("---\nname: {name}\n---\n")).unwrap();
        }
        fs::create_dir_all(alias.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&target, &alias).unwrap();
        fs::create_dir_all(alias_root.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target.parent().unwrap(), &alias_root).unwrap();
        std::os::unix::fs::symlink(target.join("SKILL.md"), partial.join("SKILL.md")).unwrap();

        let inventory = scan(Some(&root));
        let installations = inventory.skills.iter().filter(|skill| skill.name == name);
        assert_eq!(installations.count(), 3);
        let canonical = inventory
            .skills
            .iter()
            .find(|skill| skill.directory == target)
            .unwrap();
        for path in [alias, alias_root.join(&name)] {
            assert!(
                canonical
                    .locations
                    .iter()
                    .any(|location| location.path == path && location.linked)
            );
        }
        let candidates: Vec<_> = inventory
            .consolidations
            .iter()
            .filter(|candidate| candidate.path.starts_with(&root))
            .collect();
        assert_eq!(candidates.len(), 1);
        let candidate = candidates[0];
        assert_eq!(candidate.path, copy);
        assert_eq!(candidate.target, target);

        fs::write(copy.join("scripts/run"), "echo edits").unwrap();
        assert!(consolidate(candidate).is_err());
        assert_eq!(
            fs::read_to_string(copy.join("scripts/run")).unwrap(),
            "echo edits"
        );
        fs::write(copy.join("scripts/run"), "echo hello").unwrap();
        consolidate(candidate).unwrap();
        assert_eq!(fs::read_link(&copy).unwrap(), target);
        let inventory = scan(Some(&root));
        assert_eq!(
            inventory
                .skills
                .iter()
                .filter(|skill| skill.name == name)
                .count(),
            2
        );
        assert!(
            !inventory
                .consolidations
                .iter()
                .any(|candidate| candidate.path.starts_with(&root))
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_and_a_link_trade_places() {
        let root = std::env::temp_dir().join(format!("hexu-ui-exchange-{}", std::process::id()));
        let (folder, link) = (root.join("folder"), root.join("link"));
        fs::create_dir_all(&folder).unwrap();
        link_directory(Path::new("/target"), &link).unwrap();
        exchange(&folder, &link).unwrap();
        assert_eq!(fs::read_link(&folder).unwrap(), Path::new("/target"));
        assert!(fs::symlink_metadata(&link).unwrap().is_dir());
        assert!(exchange(&folder, &root.join("missing")).is_err());
        assert!(fs::read_link(&folder).is_ok());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn bulk_links_only_reviewed_matches_and_keeps_changed_copies() {
        let root = std::env::temp_dir().canonicalize().unwrap()
            .join(crate::client::next_req_id("bulk-skills"));
        for name in ["one", "two", "other"] {
            for agent in [".agents", ".claude", ".codex"] {
                let dir = root.join(agent).join("skills").join(name);
                fs::create_dir_all(&dir).unwrap();
                fs::write(dir.join("SKILL.md"), format!("---\nname: test-bulk-{name}\n---\n")).unwrap();
            }
        }
        let mut library = Library { inventory: scan(Some(&root)), ..Default::default() };
        library.rebuild_search_index();
        library.duplicate_query = "test-bulk-o".into();
        library.filter_duplicates();
        assert_eq!(library.matching_copies, 4);
        let reviewed = library.matching_links();
        assert!(reviewed.iter().all(|copy| copy.path.starts_with(&root)));
        let changed = root.join(".codex/skills/one");
        fs::write(changed.join("edit"), "new work").unwrap();
        let result = apply_action(&Action::ConsolidateAll(reviewed));
        assert!(result.contains("Linked 3 of 4"), "{result}");
        assert_eq!(fs::read_to_string(changed.join("edit")).unwrap(), "new work");
        assert_eq!(fs::read_link(root.join(".claude/skills/one")).unwrap(), root.join(".agents/skills/one"));
        assert!(!root.join(".codex/skills/two").is_symlink());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn project_locks_compare_the_pinned_tree_and_only_claim_managed_installs() {
        let root = std::env::temp_dir().canonicalize().unwrap()
            .join(crate::client::next_req_id("lock-skills"));
        let commit = "a".repeat(40);
        let entry = json!({
            "source": "org/repo", "sourceType": "github", "commit": commit,
            "skillPath": "skills/demo/SKILL.md", "computedHash": "b".repeat(64),
            "ref": "next", "installedAt": "2026-02-01"
        });
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("skills-lock.json"), json!({"skills":{"demo":entry}}).to_string()).unwrap();
        for dir in [".agents/skills/demo", ".codex/skills/demo"] {
            fs::create_dir_all(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("SKILL.md"), "demo").unwrap();
        }
        let inventory = scan(Some(&root));
        let selected = |dir: &str| inventory.skills.iter().find(|s| s.directory == root.join(dir)).unwrap();
        let managed = selected(".agents/skills/demo");
        assert!(managed.update.is_some());
        let source = managed.source.as_ref().unwrap();
        assert_eq!(source.revision(), Some(("Commit", commit.as_str())));
        assert!(source.url().unwrap().path().ends_with("/skills/demo/SKILL.md"));
        let Some(Target::Github { endpoint, pinned_tree: Some(pinned), .. }) = target(source) else { panic!() };
        assert!(endpoint.contains("/trees/next?"));
        assert!(pinned.contains(&commit));
        assert!(selected(".codex/skills/demo").source.is_none());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn github_revision_tracks_the_skill_folder() {
        let installed = "a".repeat(40);
        let latest = "b".repeat(40);
        let tree = json!({
            "sha": latest,
            "tree": [
                { "path": "skills/example", "type": "tree", "sha": installed },
                { "path": "skills/other", "type": "tree", "sha": latest },
            ],
        });
        assert!(compare(tree_revision(&tree, "skills/example"), &installed) == Status::Current);
        assert!(compare(tree_revision(&tree, "skills/other"), &installed) == Status::Update);
        assert!(compare(tree_revision(&tree, "skills/missing"), &installed) == Status::Unavailable);
        assert_eq!(tree_revision(&tree, ""), Some(latest.as_str()));
    }

    #[test]
    fn well_known_revision_can_match_a_renamed_installation() {
        let index_url = Url::parse("https://example.com/.well-known/skills/index.json").unwrap();
        let digest = format!("sha256:{}", "a".repeat(64));
        let index = json!({ "skills": [
            { "name": "original", "url": "original/SKILL.md", "digest": digest },
        ] });
        assert_eq!(
            index_revision(
                &index,
                "renamed",
                "https://example.com/.well-known/skills/original/SKILL.md",
                &index_url,
            ),
            Some(digest.as_str()),
        );
    }

    #[test]
    fn metadata_supports_folded_descriptions_and_nested_versions() {
        let fields = frontmatter(
            "---\nname: example\ndescription: >-\n  First line\n  second line\nmetadata:\n  version: 2.0\n---\nInstructions",
        );
        assert_eq!(fields["name"], "example");
        assert_eq!(fields["description"], "First line second line");
        assert_eq!(fields["version"], "2.0");
    }

    #[test]
    fn frontmatter_prefix_stops_at_closing_fence_and_handles_edge_cases() {
        let text = "\u{feff}---\r\nname: demo\r\ndescription: hello\r\n---\r\nbody ignored";
        let fm = parse_frontmatter(text);
        assert_eq!(fm.name, "demo");
        assert_eq!(fm.description, "hello");
        assert!(find_frontmatter_end(text.as_bytes()).is_some_and(|end| end < text.len()));

        let no_fm = b"# Title\nNo frontmatter here\n";
        assert!(find_frontmatter_end(no_fm).is_some());

        let no_eof_nl = "---\nname: eof\n---";
        assert_eq!(parse_frontmatter(no_eof_nl).name, "eof");
        assert_eq!(find_frontmatter_end(no_eof_nl.as_bytes()), None);

        let long_desc = "a".repeat(1500);
        let long_fm = format!("---\nname: long\ndescription: {long_desc}\n---\nbody");
        assert_eq!(
            find_frontmatter_end(&long_fm.as_bytes()[..1024]),
            None
        );
        assert!(find_frontmatter_end(long_fm.as_bytes()).is_some_and(|end| end < long_fm.len()));
    }

    #[cfg(unix)]
    #[test]
    fn cached_scan_invalidates_on_skill_copy_and_root_changes() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "hexu-ui-skill-cache-{}-{}",
            std::process::id(),
            nonce.as_nanos()
        ));
        let name = format!("hexu-ui-cache-test-{}", nonce.as_nanos());
        let primary = root.join(".agents/skills").join(&name);
        let copy = root.join(".claude/skills").join(&name);
        let missing_root = root.join(".cursor/skills");
        let extra = missing_root.join(format!("{name}-extra"));
        let broken = root.join(".codex/skills").join(format!("{name}-broken"));
        let broken_target = root.join("deferred-target");

        fs::create_dir_all(primary.join("scripts")).unwrap();
        fs::create_dir_all(copy.join("scripts")).unwrap();
        fs::create_dir_all(broken.parent().unwrap()).unwrap();
        fs::write(primary.join("SKILL.md"), format!("---\nname: {name}\ndescription: v1\n---\n")).unwrap();
        fs::write(copy.join("SKILL.md"), format!("---\nname: {name}\ndescription: v1\n---\n")).unwrap();
        fs::write(primary.join("scripts/run"), "same").unwrap();
        fs::write(copy.join("scripts/run"), "same").unwrap();
        std::os::unix::fs::symlink(&broken_target, &broken).unwrap();

        // Warm scan populates cache.
        let first = scan(Some(&root));
        assert_eq!(first.skills.iter().find(|s| s.directory == primary).unwrap().description, "v1");
        assert!(first.consolidations.iter().any(|c| c.path == copy && c.target == primary));
        assert!(first.broken_links.iter().any(|l| l.path == broken));

        // Second scan hits cache and returns identical results.
        let second = scan(Some(&root));
        assert_eq!(second.skills.len(), first.skills.len());
        assert_eq!(second.consolidations.len(), first.consolidations.len());
        assert_eq!(second.broken_links.len(), first.broken_links.len());

        // In-place edit to SKILL.md invalidates cache immediately.
        fs::write(primary.join("SKILL.md"), format!("---\nname: {name}\ndescription: v2\n---\n")).unwrap();
        let third = scan(Some(&root));
        assert_eq!(third.skills.iter().find(|s| s.directory == primary).unwrap().description, "v2");
        assert!(!third.consolidations.iter().any(|c| c.path == copy));

        // Restoring SKILL.md and editing nested copy file updates consolidations.
        fs::write(copy.join("SKILL.md"), format!("---\nname: {name}\ndescription: v2\n---\n")).unwrap();
        let fourth = scan(Some(&root));
        assert!(fourth.consolidations.iter().any(|c| c.path == copy && c.target == primary));
        fs::write(copy.join("scripts/run"), "diff").unwrap();
        let fifth = scan(Some(&root));
        assert!(!fifth.consolidations.iter().any(|c| c.path == copy));

        // Creating a previously missing root discovers its skills.
        fs::create_dir_all(&extra).unwrap();
        fs::write(extra.join("SKILL.md"), format!("---\nname: {name}-extra\n---\n")).unwrap();
        let sixth = scan(Some(&root));
        assert!(sixth.skills.iter().any(|s| s.name == format!("{name}-extra")));

        // Creating target of a broken symlink clears broken link and discovers skill.
        fs::create_dir_all(&broken_target).unwrap();
        fs::write(broken_target.join("SKILL.md"), format!("---\nname: {name}-broken\n---\n")).unwrap();
        let seventh = scan(Some(&root));
        assert!(!seventh.broken_links.iter().any(|l| l.path == broken));
        assert!(seventh.skills.iter().any(|s| s.name == format!("{name}-broken")));

        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scoped_inotify_update_reuses_watcher_and_handles_unrelated_and_copy_edits() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "hexu-ui-skill-scoped-{}-{}",
            std::process::id(),
            nonce.as_nanos()
        ));
        let name = format!("hexu-ui-scoped-{}", nonce.as_nanos());
        let primary = root.join(".agents/skills").join(&name);
        let copy1 = root.join(".claude/skills").join(&name);
        let copy2 = root.join(".codex/skills").join(&name);
        for dir in [&primary, &copy1, &copy2] {
            fs::create_dir_all(dir.join("scripts")).unwrap();
            fs::write(
                dir.join("SKILL.md"),
                format!("---\nname: {name}\ndescription: v1\n---\n"),
            )
            .unwrap();
            fs::write(dir.join("scripts/run"), "same").unwrap();
        }
        let solo = root.join(".cursor/skills/solo");
        fs::create_dir_all(&solo).unwrap();
        fs::write(solo.join("SKILL.md"), "---\nname: solo\n---\n").unwrap();
        fs::write(solo.join("notes.txt"), "a").unwrap();

        let first = scan(Some(&root));
        // The scan also covers the skills in the home folder of the user.
        let own = first.consolidations.iter().filter(|c| c.path.starts_with(&root)).count();
        assert_eq!(own, 2);
        let fd_before = with_cache(|cache| {
            cache
                .scans
                .iter()
                .find(|entry| entry.key.workspace.as_deref() == Some(root.as_path()))
                .unwrap()
                .watcher
                .fd
        });

        // Unrelated file edit inside non-duplicate skill keeps the same watcher fd.
        fs::write(solo.join("notes.txt"), "b").unwrap();
        let _ = scan(Some(&root));
        let fd_after_unrelated = with_cache(|cache| {
            cache
                .scans
                .iter()
                .find(|entry| entry.key.workspace.as_deref() == Some(root.as_path()))
                .unwrap()
                .watcher
                .fd
        });
        assert_eq!(fd_before, fd_after_unrelated);

        // Editing SKILL.md description in place updates via scoped path without rebuilding fd.
        let mut f = fs::OpenOptions::new().write(true).open(solo.join("SKILL.md")).unwrap();
        use std::io::Write;
        f.write_all(b"---\nname: solo\ndescription: updated\n---\n").unwrap();
        drop(f);
        let after_desc = scan(Some(&root));
        let fd_after_desc = with_cache(|cache| {
            cache
                .scans
                .iter()
                .find(|entry| entry.key.workspace.as_deref() == Some(root.as_path()))
                .unwrap()
                .watcher
                .fd
        });
        assert_eq!(fd_before, fd_after_desc);
        assert_eq!(
            after_desc
                .skills
                .iter()
                .find(|s| s.directory == solo)
                .unwrap()
                .description,
            "updated"
        );

        // Modifying one of two copies drops only that copy while keeping the other identical copy.
        fs::write(copy2.join("scripts/run"), "diff").unwrap();
        let after_copy = scan(Some(&root));
        assert!(after_copy.consolidations.iter().any(|c| c.path == copy1 && c.target == primary));
        assert!(!after_copy.consolidations.iter().any(|c| c.path == copy2));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn observed_read_counts_survive_replay_and_out_of_order_history() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills/hexu-ui-tabbar/SKILL.md");
        let mut library = Library {
            usage_loaded: true,
            ..Library::default()
        };
        let recent = "2026-04-02T00:00:00Z";
        let older = "2026-04-01T00:00:00Z";
        assert!(library.observe_read(&path, "agent-a", "call-2", recent, ReadContext::default()));
        assert!(library.observe_read(&path, "agent-a", "call-2", recent, ReadContext {
            project: Some("hexu"),
            provider: Some("codex"),
            output_bytes: Some(129),
        }));
        assert!(library.observe_read(&path, "agent-a", "call-1", older, ReadContext::default()));
        assert!(library.observe_read(&path, "agent-b", "call-1", older, ReadContext::default()));
        assert!(!library.observe_read(&path, "agent-a", "call-1", older, ReadContext::default()));

        let json = serde_json::to_string(&library.observed_reads).unwrap();
        library.observed_reads = serde_json::from_str(&json).unwrap();
        assert!(!library.observe_read(&path, "agent-a", "call-2", recent, ReadContext::default()));
        let canonical = path.canonicalize().unwrap();
        assert_eq!(library.observed_reads[&canonical].sessions.values().map(HashMap::len).sum::<usize>(), 3);
        assert_eq!(library.usage[&canonical], recent);
        library.inventory.skills.push(Skill {
            name: "tabbar".into(),
            description: String::new(),
            version: String::new(),
            file: canonical,
            directory: path.parent().unwrap().to_owned(),
            instruction_tokens: Some(100),
            locations: Vec::new(),
            source: None,
            status: Status::Local,
            update: None,
        });
        let row = library.stats().skill("tabbar").unwrap();
        assert_eq!(row.reads, 3);
        assert_eq!(row.session_count(), 2);
        assert_eq!(row.projects["hexu"], 1);
        assert_eq!(row.providers["codex"], 1);
        assert_eq!(row.recent[0].agent, "agent-a");
        assert_eq!(row.recent[0].output_tokens, Some(33));
        assert_eq!(row.output_tokens, 33);
        assert_eq!(row.reads_with_output, 1);

        let recent = recent.parse::<jiff::Timestamp>().unwrap().as_second();
        library.set_usage_period(UsagePeriod::Days7, recent + 6 * 86_400);
        assert_eq!(library.stats().skill("tabbar").unwrap().reads, 1);
        library.set_usage_period(UsagePeriod::Days7, recent + 7 * 86_400);
        assert!(library.stats().rows.is_empty());
        library.set_usage_period(UsagePeriod::Dormant, recent + 29 * 86_400);
        assert!(library.stats().rows.is_empty());
        library.set_usage_period(UsagePeriod::Dormant, recent + 30 * 86_400);
        assert_eq!(library.stats().skill("tabbar").unwrap().reads, 3);
    }

    #[test]
    fn inventory_stats_and_query_cache_avoid_rework() {
        let mut lib = Library::default();
        lib.inventory.skills = vec![
            Skill {
                name: "alpha".into(),
                description: "First".into(),
                version: String::new(),
                file: "/a/SKILL.md".into(),
                directory: "/a".into(),
                locations: Vec::new(),
                instruction_tokens: None,
                source: None,
                status: Status::Update,
                update: None,
            },
            Skill {
                name: "alpha".into(),
                description: "Duplicate".into(),
                version: String::new(),
                file: "/b/SKILL.md".into(),
                directory: "/b".into(),
                locations: Vec::new(),
                instruction_tokens: None,
                source: None,
                status: Status::Unavailable,
                update: None,
            },
            Skill {
                name: "beta".into(),
                description: "Second".into(),
                version: String::new(),
                file: "/c/SKILL.md".into(),
                directory: "/c".into(),
                locations: Vec::new(),
                instruction_tokens: None,
                source: None,
                status: Status::Current,
                update: None,
            },
        ];
        lib.inventory.recompute_stats();
        lib.rebuild_search_index();
        assert_eq!(lib.inventory.unique_name_count, 2);
        assert_eq!(lib.inventory.update_count(), 1);
        assert_eq!(lib.inventory.unavailable_count, 1);
        lib.query = "  DUPLICATE ".into();
        let q = lib.query_lower().to_owned();
        assert_eq!(q, "duplicate");
        assert!(lib.search_haystack(1).contains(&q));
        assert!(!lib.search_haystack(0).contains(&q));

        lib.inventory.skills[0].instruction_tokens = Some(100);
        lib.inventory.skills[1].instruction_tokens = Some(120);
        lib.inventory.skills[2].instruction_tokens = Some(50);
        lib.query.clear();
        let at = "2026-04-02T00:00:00Z".parse().unwrap();
        lib.usage_timestamps.insert("/b/SKILL.md".into(), at);
        let stats = lib.stats();
        assert_eq!(stats.used, 1);
        assert_eq!(stats.rows[0].reads, 1);
        assert_eq!(stats.rows[0].last_read, Some(at));
        assert_eq!(stats.rows[0].instruction_tokens, Some(120));
        assert_eq!(stats.instruction_tokens, 170);
        assert_eq!(stats.unused_instruction_tokens, 50);
        lib.query = "first".into();
        let stats = lib.stats();
        assert_eq!(stats.rows.len(), 1);
        assert_eq!(stats.rows[0].reads, 1);
        assert_eq!(stats.rows[0].instruction_tokens, Some(120));
        assert_eq!(stats.instruction_tokens, 170);
        lib.query.clear();
        lib.set_usage_order(UsageOrder::Unused);
        let stats = lib.stats();
        assert_eq!(stats.rows.len(), 1);
        assert_eq!(stats.rows[0].name, "beta");
    }

    #[test]
    fn microagent_skills_root_is_registered() {
        assert!(ROOTS.contains(&".microagent/skills"));
    }

    #[test]
    fn failed_skill_restore_keeps_the_backup_for_recovery() {
        let root = std::env::temp_dir().join(crate::client::next_req_id("test-skill-restore"));
        let skill = root.join("skill");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "original").unwrap();
        let (stage, lock) = backup_update(&skill).unwrap();
        fs::remove_dir_all(&skill).unwrap();
        let impossible = root.join("missing-parent").join("skill");
        assert!(restore_update(&impossible, &stage).is_err());
        assert_eq!(
            fs::read_to_string(stage.join("original/SKILL.md")).unwrap(),
            "original"
        );
        drop(lock);
        // A process another test starts keeps a copy of the lock until its program runs.
        for _ in 0..200 {
            recover_interrupted_consolidations(&root);
            if skill.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            fs::read_to_string(skill.join("SKILL.md")).unwrap(),
            "original"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn unsupported_symlink_prevents_skill_update_backup() {
        let root = std::env::temp_dir().join(crate::client::next_req_id("test-skill-symlink"));
        let skill = root.join("skill");
        fs::create_dir_all(&skill).unwrap();
        fs::write(skill.join("SKILL.md"), "original").unwrap();
        std::os::unix::fs::symlink("SKILL.md", skill.join("link")).unwrap();
        assert!(backup_update(&skill).is_err());
        assert!(skill.join("link").is_symlink());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recover_interrupted_consolidations_restores_stranded_skill_directory() {
        let root = std::env::temp_dir().join(format!(
            "hexu-ui-skill-recover-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let staging = root.join(".hexu-ui-skill-999-1");
        let backup = staging.join("original");
        fs::create_dir_all(&backup).unwrap();
        fs::write(staging.join("origin.txt"), "my-skill").unwrap();
        fs::write(backup.join("SKILL.md"), "# Recovered skill\n").unwrap();

        recover_interrupted_consolidations(&root);
        assert!(root.join("my-skill/SKILL.md").is_file());
        assert!(!staging.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn run_command_with_timeout_kills_hung_process() {
        let mut cmd = Command::new("sleep");
        cmd.arg("30");
        let err = run_command_with_timeout(&mut cmd, Duration::from_millis(120))
            .expect_err("hung process must time out");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    }
}
