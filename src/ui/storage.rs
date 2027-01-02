use crate::ask::DatabaseCompactMode;
use crate::clipboard::write_clipboard_text;
use crate::display::{format_duration_secs, home_relative, plural, relative_time};
use crate::fs_stats::format_duration_ms;
use crate::icons::Icon;
use crate::processes::PERF_HISTORY_LEN;
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_mono, ui_px, ui_row};
use crate::timeline_cache::{MAX_CACHED_TIMELINES, ReadStats};
use crate::ui::fs_stats::{
    GraphSeries, GraphWindow, KpiCell, format_scrub_age, paint_area_graph_scrubbable, paint_kpi_strip,
};
use crate::ui::plugins::list_card;
use crate::ui::processes::{ResourceMode, format_memory};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, IconButton, TextButton, Tone, badge, cached_no_wrap_galley, card,
    confirm_dialog, copy_icon, hairline, hover_fill, mark_copied, muted, neutral_fill, notice,
    paint_focus_ring, paint_icon, paint_meter, paint_spinner, paint_truncated_text, row_galley_top,
    segmented_control, text_tooltip, tooltip, tooltip_text, truncated_galley,
};
use crossbeam_channel::{Receiver, bounded};
use egui::emath::GuiRounding as _;
use egui::{Color32, CornerRadius, Pos2, Rect, Role, Sense, Stroke, Ui, Vec2, WidgetInfo};
use fastframe_fonts::Weight;
#[cfg(not(target_arch = "wasm32"))]
use rusqlite::{Connection, OpenFlags};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use crate::time::{Duration, Instant};

const OPEN_INTERVAL: Duration = Duration::from_secs(5);
const CLOSED_INTERVAL: Duration = Duration::from_secs(15);
const SAMPLE_INTERVAL: Duration = Duration::from_secs(2);
const MAX_TABLE_SCAN: usize = 64;
/// Minimum reclaimable free bytes before flagging fragmentation.
const FRAGMENTED_MIN_FREE_BYTES: u64 = 1024 * 1024;
const FRAGMENTED_MIN_FREE_PCT: f32 = 20.0;
/// Absolute WAL size threshold, aligned with the daemon's 64 MiB `journal_size_limit`.
const WAL_LARGE_ABS_BYTES: u64 = 64 * 1024 * 1024;
/// Minimum WAL size before the WAL-vs-main ratio check can flag `Large WAL`.
const WAL_LARGE_RATIO_MIN_BYTES: u64 = 4 * 1024 * 1024;
/// Free-page threshold above which full `VACUUM` is offered instead of bounded incremental vacuum.
const DAEMON_INCREMENTAL_VACUUM_BUDGET_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum QuerySort {
    #[default]
    Max,
    Avg,
    Total,
    Calls,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct DbPerfSample {
    pub total_bytes: u64,
    pub hits_delta: u64,
    pub misses_delta: u64,
}

pub(super) struct DatabaseTileData {
    pub value: String,
    pub detail: String,
    pub foot_text: Option<String>,
    pub foot_meter: Option<(f32, Color32)>,
    pub primary: Vec<f32>,
    pub primary_color: Color32,
    pub secondary: Option<(Vec<f32>, Color32)>,
    pub y_max: f32,
    pub scrub_is_activity: bool,
    pub scrub_base: u64,
    pub tooltip: String,
}

#[derive(Clone, Debug, Default)]
struct CachedActivitySeries {
    rev: u64,
    len: usize,
    hits: Vec<f32>,
    misses: Vec<f32>,
    y_max: f32,
    has_activity: bool,
    #[cfg(test)]
    rebuilds: u64,
}

#[derive(Clone, Debug, Default)]
pub(super) struct StoragePage {
    server: Option<String>,
    snapshot: Option<Snapshot>,
    job: Option<Receiver<JobOutcome>>,
    sampled: Option<Instant>,
    sampled_at_secs: Option<i64>,
    last_history_at: Option<Instant>,
    last_counts: Option<(u64, u64)>,
    history: VecDeque<DbPerfSample>,
    cached_activity: CachedActivitySeries,
    confirmation: Option<ConfirmCompact>,
    compacting: bool,
    daemon_compacting: bool,
    daemon_compact_mode: Option<DatabaseCompactMode>,
    last_daemon_compact_seq: u64,
    scanning_db: Option<PathBuf>,
    was_open: bool,
    query_sort: QuerySort,
    table_scans: HashMap<PathBuf, Result<TableScan, String>>,
    dir_files_open: HashSet<String>,
    largest_entries_open: HashSet<String>,
    rev: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ConfirmCompact {
    Cache {
        path: PathBuf,
        before_bytes: u64,
        wal_before_bytes: u64,
    },
    DaemonVacuum {
        total_bytes: u64,
        free_bytes: u64,
        free_pct_tenths: u32,
    },
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct DetailOutcome {
    pub close: bool,
    pub daemon_compact: Option<DatabaseCompactMode>,
}

enum JobKind {
    Refresh,
    Compact {
        path: PathBuf,
        before_bytes: u64,
        wal_before_bytes: u64,
    },
    ScanTables { path: PathBuf },
}

struct JobOutcome {
    snapshot: Option<Snapshot>,
    table_scan: Option<(PathBuf, Result<TableScan, String>)>,
}

#[derive(Clone, Debug, Default)]
struct Snapshot {
    groups: Vec<StorageGroup>,
    maintenance: Option<CompactResult>,
}

#[derive(Clone, Debug)]
enum CompactResult {
    Ok {
        target: &'static str,
        wal_truncated: bool,
        before_bytes: u64,
        after_bytes: u64,
        wal_before_bytes: u64,
        wal_after_bytes: u64,
        duration_ms: Option<u64>,
    },
    Err {
        target: &'static str,
        error: String,
    },
}

#[derive(Clone, Debug)]
struct StorageGroup {
    title: &'static str,
    root: PathBuf,
    files: Result<Vec<(String, u64)>, String>,
    database: PathBuf,
    db_bytes: u64,
    wal_bytes: u64,
    shm_bytes: u64,
    sqlite: Option<Result<SqliteStats, String>>,
    writable_cache: bool,
}

impl StorageGroup {
    fn total_db_bytes(&self) -> u64 {
        self.db_bytes
            .saturating_add(self.wal_bytes)
            .saturating_add(self.shm_bytes)
    }

    fn free_bytes(&self) -> u64 {
        match &self.sqlite {
            Some(Ok(db)) => db.free.max(0).saturating_mul(db.page_size.max(0)) as u64,
            _ => 0,
        }
    }

    fn free_pct(&self) -> f32 {
        match &self.sqlite {
            Some(Ok(db)) if db.pages > 0 => (db.free.max(0) as f64 / db.pages as f64 * 100.0) as f32,
            _ => 0.0,
        }
    }

    fn is_fragmented(&self) -> bool {
        self.free_pct() >= FRAGMENTED_MIN_FREE_PCT && self.free_bytes() >= FRAGMENTED_MIN_FREE_BYTES
    }

    fn wal_is_large(&self) -> bool {
        self.wal_bytes >= WAL_LARGE_ABS_BYTES
            || (self.wal_bytes >= WAL_LARGE_RATIO_MIN_BYTES
                && self.db_bytes > 0
                && self.wal_bytes > self.db_bytes)
    }

    fn needs_compaction(&self) -> bool {
        self.is_fragmented() || self.wal_is_large()
    }

    fn can_compact(&self, daemon_supported: bool) -> bool {
        matches!(self.sqlite, Some(Ok(_))) && (self.writable_cache || daemon_supported)
    }

    fn daemon_compact_mode(&self) -> DatabaseCompactMode {
        let incremental_auto_vacuum = matches!(&self.sqlite, Some(Ok(db)) if db.auto_vacuum == 2);
        if self.is_fragmented()
            && (!incremental_auto_vacuum || self.free_bytes() > DAEMON_INCREMENTAL_VACUUM_BUDGET_BYTES)
        {
            DatabaseCompactMode::Vacuum
        } else {
            DatabaseCompactMode::Checkpoint
        }
    }
}

#[derive(Clone, Debug)]
struct SqliteStats {
    sqlite_version: String,
    page_size: i64,
    pages: i64,
    free: i64,
    journal: String,
    auto_vacuum: i64,
    synchronous: i64,
    encoding: String,
    cache_size: i64,
    mmap_size: i64,
    secure_delete: i64,
    wal_autocheckpoint: i64,
    user_version: i64,
    data_version: i64,
    tables: i64,
    indexes: i64,
    views: i64,
    triggers: i64,
    schema_versions: Vec<(String, i64)>,
    cache: Option<CacheDbDetails>,
}

#[derive(Clone, Debug)]
struct CacheDbDetails {
    entries: i64,
    hosts: i64,
    payload_bytes: i64,
    min_bytes: i64,
    avg_bytes: i64,
    max_bytes: i64,
    oldest_ms: i64,
    newest_ms: i64,
    namespaces: Vec<NamespaceStat>,
    largest: Vec<CachedEntryStat>,
}

#[derive(Clone, Debug)]
struct NamespaceStat {
    server_key: String,
    entries: i64,
    bytes: i64,
    latest_ms: i64,
}

#[derive(Clone, Debug)]
struct CachedEntryStat {
    server_key: String,
    agent_id: String,
    bytes: i64,
    updated_ms: i64,
}

#[derive(Clone, Debug)]
enum TableScan {
    DbStat(Vec<TableSizeRow>),
    RowCounts(Vec<TableCountRow>),
}

#[derive(Clone, Debug)]
struct TableSizeRow {
    name: String,
    kind: String,
    bytes: u64,
    pages: u64,
}

#[derive(Clone, Debug)]
struct TableCountRow {
    name: String,
    rows: u64,
}

fn auto_vacuum_label(code: i64) -> &'static str {
    match code {
        0 => "none",
        1 => "full",
        2 => "incremental",
        _ => "unknown",
    }
}

fn synchronous_label(code: i64) -> &'static str {
    match code {
        0 => "off",
        1 => "normal",
        2 => "full",
        3 => "extra",
        _ => "unknown",
    }
}

fn secure_delete_label(code: i64) -> &'static str {
    match code {
        0 => "off",
        1 => "on",
        2 => "fast",
        _ => "unknown",
    }
}

fn format_cache_size(raw: i64, page_size: i64) -> String {
    if raw < 0 {
        format_memory((raw.unsigned_abs()).saturating_mul(1024))
    } else if page_size > 0 {
        format_memory((raw as u64).saturating_mul(page_size as u64))
    } else {
        format!("{raw} pages")
    }
}

fn db_file_footprint(path: &Path) -> (u64, u64) {
    let main = std::fs::metadata(path).map_or(0, |m| m.len());
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let wal = path
        .with_file_name(format!("{name}-wal"))
        .metadata()
        .map_or(0, |m| m.len());
    let shm = path
        .with_file_name(format!("{name}-shm"))
        .metadata()
        .map_or(0, |m| m.len());
    (main.saturating_add(wal).saturating_add(shm), wal)
}

#[cfg(not(target_arch = "wasm32"))]
fn read_schema_versions(conn: &rusqlite::Transaction<'_>) -> Vec<(String, i64)> {
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'schema_versions')",
            [],
            |row| row.get(0),
        )
        .unwrap_or(false);
    if !exists {
        return Vec::new();
    }
    let mut cols = Vec::new();
    if let Ok(mut stmt) = conn.prepare("PRAGMA table_info(schema_versions)")
        && let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(1))
    {
        for col in rows.flatten() {
            cols.push(col);
        }
    }
    let module_col = cols
        .iter()
        .find(|c| c.eq_ignore_ascii_case("module"))
        .or_else(|| cols.first());
    let ver_col = cols
        .iter()
        .find(|c| c.eq_ignore_ascii_case("min_reader_version"))
        .or_else(|| cols.iter().find(|c| c.eq_ignore_ascii_case("version")))
        .or_else(|| cols.get(1));
    let (Some(module_col), Some(ver_col)) = (module_col, ver_col) else {
        return Vec::new();
    };
    let sql = format!(
        "SELECT \"{}\", \"{}\" FROM schema_versions ORDER BY 1 LIMIT 64",
        module_col.replace('"', "\"\""),
        ver_col.replace('"', "\"\""),
    );
    let mut out = Vec::new();
    if let Ok(mut stmt) = conn.prepare(&sql)
        && let Ok(rows) = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))
    {
        for item in rows.flatten() {
            out.push(item);
        }
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
fn read_cache_details(conn: &rusqlite::Transaction<'_>) -> rusqlite::Result<CacheDbDetails> {
    let has_payload_bytes = conn
        .prepare("PRAGMA table_info(cached_timelines)")
        .ok()
        .and_then(|mut stmt| {
            stmt.query_map([], |row| row.get::<_, String>(1))
                .ok()
                .map(|rows| rows.flatten().any(|col| col == "payload_bytes"))
        })
        .unwrap_or(false);
    let size_expr = if has_payload_bytes {
        "payload_bytes"
    } else {
        "length(payload)"
    };
    let summary_sql = format!(
        "SELECT count(*),
                count(DISTINCT server_key),
                coalesce(sum({size_expr}), 0),
                coalesce(min({size_expr}), 0),
                coalesce(cast(avg({size_expr}) AS INTEGER), 0),
                coalesce(max({size_expr}), 0),
                coalesce(min(updated_ms), 0),
                coalesce(max(updated_ms), 0)
         FROM cached_timelines"
    );
    let (entries, hosts, payload_bytes, min_bytes, avg_bytes, max_bytes, oldest_ms, newest_ms) =
        conn.query_row(&summary_sql, [], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ))
        })?;

    let mut namespaces = Vec::new();
    let ns_sql = format!(
        "SELECT server_key, count(*), coalesce(sum({size_expr}), 0), coalesce(max(updated_ms), 0)
         FROM cached_timelines
         GROUP BY server_key
         ORDER BY 3 DESC, 2 DESC
         LIMIT 12"
    );
    if let Ok(mut stmt) = conn.prepare(&ns_sql)
        && let Ok(rows) = stmt.query_map([], |row| {
            Ok(NamespaceStat {
                server_key: row.get(0)?,
                entries: row.get(1)?,
                bytes: row.get(2)?,
                latest_ms: row.get(3)?,
            })
        })
    {
        for item in rows.flatten() {
            namespaces.push(item);
        }
    }

    let mut largest = Vec::new();
    let largest_sql = format!(
        "SELECT server_key, agent_id, coalesce({size_expr}, 0), coalesce(updated_ms, 0)
         FROM cached_timelines
         ORDER BY {size_expr} DESC
         LIMIT 8"
    );
    if let Ok(mut stmt) = conn.prepare(&largest_sql)
        && let Ok(rows) = stmt.query_map([], |row| {
            Ok(CachedEntryStat {
                server_key: row.get(0)?,
                agent_id: row.get(1)?,
                bytes: row.get(2)?,
                updated_ms: row.get(3)?,
            })
        })
    {
        for item in rows.flatten() {
            largest.push(item);
        }
    }

    Ok(CacheDbDetails {
        entries,
        hosts,
        payload_bytes,
        min_bytes,
        avg_bytes,
        max_bytes,
        oldest_ms,
        newest_ms,
        namespaces,
        largest,
    })
}

#[cfg(target_arch = "wasm32")]
fn sqlite_stats(_path: &Path, _cache: bool) -> Result<SqliteStats, String> {
    Err("Local SQLite storage stats are unavailable in the browser.".to_owned())
}

#[cfg(not(target_arch = "wasm32"))]
fn sqlite_stats(path: &Path, cache: bool) -> rusqlite::Result<SqliteStats> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_millis(50))?;
    let tx = conn.unchecked_transaction()?;
    let pragma_i64 = |name| tx.pragma_query_value(None, name, |row| row.get::<_, i64>(0));
    let pragma_str = |name| tx.pragma_query_value(None, name, |row| row.get::<_, String>(0));
    let sqlite_version = tx.query_row("SELECT sqlite_version()", [], |row| row.get(0))?;
    let count_kind = |kind: &str| {
        tx.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE type = ?1 AND name NOT GLOB 'sqlite_*'",
            [kind],
            |row| row.get::<_, i64>(0),
        )
    };
    let schema_versions = read_schema_versions(&tx);
    let cache = if cache {
        Some(read_cache_details(&tx)?)
    } else {
        None
    };
    Ok(SqliteStats {
        sqlite_version,
        page_size: pragma_i64("page_size")?,
        pages: pragma_i64("page_count")?,
        free: pragma_i64("freelist_count")?,
        journal: pragma_str("journal_mode")?,
        auto_vacuum: pragma_i64("auto_vacuum").unwrap_or(0),
        synchronous: pragma_i64("synchronous").unwrap_or(0),
        encoding: pragma_str("encoding").unwrap_or_else(|_| "UTF-8".to_owned()),
        cache_size: pragma_i64("cache_size").unwrap_or(0),
        mmap_size: pragma_i64("mmap_size").unwrap_or(0),
        secure_delete: pragma_i64("secure_delete").unwrap_or(0),
        wal_autocheckpoint: pragma_i64("wal_autocheckpoint").unwrap_or(0),
        user_version: pragma_i64("user_version").unwrap_or(0),
        data_version: pragma_i64("data_version").unwrap_or(0),
        tables: count_kind("table")?,
        indexes: count_kind("index")?,
        views: count_kind("view")?,
        triggers: count_kind("trigger")?,
        schema_versions,
        cache,
    })
}

#[cfg(target_arch = "wasm32")]
fn scan_tables(_path: &Path) -> Result<TableScan, String> {
    Err("Local SQLite table scans are unavailable in the browser.".to_owned())
}

#[cfg(not(target_arch = "wasm32"))]
fn scan_tables(path: &Path) -> rusqlite::Result<TableScan> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(Duration::from_millis(500))?;
    crate::timeline_cache::configure_read_only_db(&conn, 65_536, true);
    let tx = conn.unchecked_transaction()?;

    let mut kinds: HashMap<String, String> = HashMap::new();
    let mut table_names = Vec::new();
    if let Ok(mut stmt) = tx.prepare(
        "SELECT name, type FROM sqlite_schema WHERE type IN ('table', 'index') AND name NOT GLOB 'sqlite_*' ORDER BY name",
    ) && let Ok(rows) = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
    {
        for (name, kind) in rows.flatten() {
            if kind == "table" {
                table_names.push(name.clone());
            }
            kinds.insert(name, kind);
        }
    }

    // `dbstat` aggregate mode returns one pre-aggregated row per object without per-page VDBE rows.
    for dbstat_sql in [
        "SELECT name, coalesce(pgsize, 0), coalesce(pageno, 0)
         FROM dbstat
         WHERE aggregate = TRUE
         ORDER BY 2 DESC, 1 ASC
         LIMIT ?1",
        "SELECT name, coalesce(sum(pgsize), 0), count(*)
         FROM dbstat
         GROUP BY name
         ORDER BY 2 DESC, 1 ASC
         LIMIT ?1",
    ] {
        if let Ok(mut stmt) = tx.prepare(dbstat_sql)
            && let Ok(rows) = stmt.query_map([MAX_TABLE_SCAN as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
        {
            let mut out = Vec::new();
            let mut failed = false;
            for row in rows {
                match row {
                    Ok((name, bytes, pages)) => {
                        let kind = kinds
                            .get(&name)
                            .cloned()
                            .unwrap_or_else(|| {
                                if name.starts_with("sqlite_") {
                                    "internal"
                                } else {
                                    "object"
                                }
                                .to_owned()
                            });
                        out.push(TableSizeRow {
                            name,
                            kind,
                            bytes: bytes.max(0) as u64,
                            pages: pages.max(0) as u64,
                        });
                    }
                    Err(_) => {
                        failed = true;
                        break;
                    }
                }
            }
            if !failed && !out.is_empty() {
                return Ok(TableScan::DbStat(out));
            }
        }
    }

    let mut counts = Vec::new();
    for name in table_names.into_iter().take(MAX_TABLE_SCAN) {
        let sql = format!("SELECT count(*) FROM \"{}\"", name.replace('"', "\"\""));
        let rows: i64 = tx.query_row(&sql, [], |row| row.get(0))?;
        counts.push(TableCountRow {
            name,
            rows: rows.max(0) as u64,
        });
    }
    counts.sort_by(|a, b| b.rows.cmp(&a.rows).then_with(|| a.name.cmp(&b.name)));
    Ok(TableScan::RowCounts(counts))
}

fn files_in(root: &Path) -> io::Result<Vec<(String, u64)>> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let metadata = entry.metadata()?;
        if metadata.is_file() {
            files.push((
                entry.file_name().to_string_lossy().into_owned(),
                metadata.len(),
            ));
        }
    }
    files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(files)
}

fn group(title: &'static str, root: PathBuf, name: &str, writable_cache: bool) -> StorageGroup {
    let database = root.join(name);
    let sqlite = match database.metadata() {
        Ok(_) => Some(sqlite_stats(&database, writable_cache).map_err(|err| err.to_string())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        Err(err) => Some(Err(err.to_string())),
    };
    let mut files = files_in(&root).map_err(|err| err.to_string());
    if writable_cache
        && let Ok(list) = &mut files
    {
        let blobs_dir = crate::timeline_cache::cache_blobs_dir(&database);
        if let Ok(entries) = std::fs::read_dir(&blobs_dir) {
            let mut total = 0u64;
            for entry in entries.flatten() {
                if let Ok(meta) = entry.metadata()
                    && meta.is_file()
                {
                    total = total.saturating_add(meta.len());
                }
            }
            if total > 0 {
                let label = blobs_dir
                    .file_name()
                    .map(|n| format!("{}/", n.to_string_lossy()))
                    .unwrap_or_else(|| "timeline-cache-blobs/".to_owned());
                list.push((label, total));
                list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            }
        }
    }
    let (db_bytes, wal_bytes, shm_bytes) = match &files {
        Ok(list) => {
            let size_of = |part: &str| {
                list.iter()
                    .find(|(file, _)| file == part)
                    .map_or(0, |(_, size)| *size)
            };
            (
                size_of(name),
                size_of(&format!("{name}-wal")),
                size_of(&format!("{name}-shm")),
            )
        }
        Err(_) => (0, 0, 0),
    };
    StorageGroup {
        title,
        files,
        root,
        database,
        db_bytes,
        wal_bytes,
        shm_bytes,
        sqlite,
        writable_cache,
    }
}

#[cfg(target_arch = "wasm32")]
fn compact_cache(_path: &Path) -> Result<bool, String> {
    Err("Local SQLite compaction is unavailable in the browser.".to_owned())
}

#[cfg(not(target_arch = "wasm32"))]
fn compact_cache(path: &Path) -> rusqlite::Result<bool> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.busy_timeout(Duration::from_secs(2))?;
    conn.execute_batch("VACUUM; PRAGMA optimize;")?;
    let ok = conn
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            row.get::<_, i64>(0)
        })
        .is_ok_and(|busy| busy == 0);
    // Sweep orphaned flat blob files no longer referenced in `cached_timelines`.
    if let Ok(mut stmt) = conn.prepare("SELECT blob_file FROM cached_timelines")
        && let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0))
    {
        let live: std::collections::HashSet<String> = rows.flatten().collect();
        let blobs_dir = crate::timeline_cache::cache_blobs_dir(path);
        let now = std::time::SystemTime::now();
        if let Ok(entries) = std::fs::read_dir(&blobs_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                // Skip in-flight temp files and recently written blobs whose SQLite
                // row may still be committing in another writer.
                if name.ends_with(".tmp") || live.contains(&name) {
                    continue;
                }
                let is_recent = entry
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|mtime| now.duration_since(mtime).ok())
                    .is_some_and(|age| age < Duration::from_secs(60));
                if !is_recent {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }
    Ok(ok)
}

fn collect_groups(server: Option<String>) -> Vec<StorageGroup> {
    let mut groups = Vec::new();
    if let Some(root) = crate::session::state_dir() {
        groups.push(group("hexu client", root, "timeline-cache.db", true));
    }
    if let (Some(server), Some(root)) = (server, crate::places::paseo_home())
        && std::fs::read_to_string(root.join("server-id")).is_ok_and(|id| id.trim() == server)
    {
        groups.push(group("Daemon", root, "paseo.db", false));
    }
    groups
}

impl StoragePage {
    pub(super) const fn revision(&self) -> u64 {
        self.rev
    }

    pub(super) fn manager_summary(&self) -> serde_json::Value {
        let groups = self.snapshot.iter().flat_map(|s| &s.groups).map(|g| serde_json::json!({
            "name": g.title, "databaseBytes": g.db_bytes, "walBytes": g.wal_bytes,
            "sharedMemoryBytes": g.shm_bytes, "freeBytes": g.free_bytes(),
        })).collect::<Vec<_>>();
        serde_json::json!({
            "groups": groups, "totalBytes": self.total_bytes(), "freeBytes": self.total_free_bytes(),
            "loading": self.is_busy(), "sampledAt": self.sampled_at_secs,
        })
    }

    pub(super) fn is_busy(&self) -> bool {
        self.job.is_some()
            || self.compacting
            || self.daemon_compacting
            || self.scanning_db.is_some()
    }

    fn total_bytes(&self) -> u64 {
        self.snapshot
            .as_ref()
            .map_or(0, |s| s.groups.iter().map(StorageGroup::total_db_bytes).sum())
    }

    fn total_free_bytes(&self) -> u64 {
        self.snapshot
            .as_ref()
            .map_or(0, |s| s.groups.iter().map(StorageGroup::free_bytes).sum())
    }

    fn cache_group(&self) -> Option<&StorageGroup> {
        self.snapshot
            .as_ref()
            .and_then(|s| s.groups.iter().find(|g| g.writable_cache))
    }

    fn ensure_activity_series(&mut self) {
        if self.cached_activity.rev == self.rev && self.cached_activity.len == self.history.len() {
            return;
        }
        let cache = &mut self.cached_activity;
        cache.rev = self.rev;
        cache.len = self.history.len();
        cache.hits.clear();
        cache.misses.clear();
        #[cfg(test)]
        {
            cache.rebuilds += 1;
        }
        let mut peak = 0u64;
        for sample in &self.history {
            cache.hits.push(sample.hits_delta as f32);
            cache.misses.push(sample.misses_delta as f32);
            peak = peak.max(sample.hits_delta).max(sample.misses_delta);
        }
        cache.has_activity = self.history.len() >= 2 && peak > 0;
        cache.y_max = (peak.max(1) as f32 * 1.15).max(4.0);
    }

    fn daemon_group(&self) -> Option<&StorageGroup> {
        self.snapshot
            .as_ref()
            .and_then(|s| s.groups.iter().find(|g| !g.writable_cache))
    }

    fn record_history(&mut self, state: &AppState, force: bool) {
        let now = Instant::now();
        if !force && self.last_history_at.is_some_and(|at| now.duration_since(at) < SAMPLE_INTERVAL) {
            return;
        }
        let (hits, misses) = state.timeline_cache_stats().map_or((0, 0), |(stats, _)| {
            (
                stats.daemon.hits.saturating_add(stats.disk.hits),
                stats.daemon.misses.saturating_add(stats.disk.misses),
            )
        });
        let (hits_delta, misses_delta) = match self.last_counts {
            Some((prev_h, prev_m)) => (hits.saturating_sub(prev_h), misses.saturating_sub(prev_m)),
            None => (0, 0),
        };
        self.last_counts = Some((hits, misses));
        self.last_history_at = Some(now);
        if self.history.len() >= PERF_HISTORY_LEN {
            self.history.pop_front();
        }
        self.history.push_back(DbPerfSample {
            total_bytes: self.total_bytes(),
            hits_delta,
            misses_delta,
        });
        self.rev = self.rev.wrapping_add(1);
    }

    fn spawn_job(&mut self, ctx: &egui::Context, kind: JobKind) {
        let (tx, rx) = bounded(1);
        let server = self.server.clone();
        let ctx = ctx.clone();
        let is_compact = matches!(kind, JobKind::Compact { .. });
        let scanning = match &kind {
            JobKind::ScanTables { path } => Some(path.clone()),
            _ => None,
        };
        let result = std::thread::Builder::new()
            .name("hexu-ui-storage".into())
            .spawn(move || {
                let outcome = match kind {
                    JobKind::Refresh => JobOutcome {
                        snapshot: Some(Snapshot {
                            groups: collect_groups(server),
                            maintenance: None,
                        }),
                        table_scan: None,
                    },
                    JobKind::Compact {
                        path,
                        before_bytes,
                        wal_before_bytes,
                    } => {
                        let started = Instant::now();
                        let maintenance = match compact_cache(&path) {
                            Ok(wal_truncated) => {
                                let (after_bytes, wal_after_bytes) = db_file_footprint(&path);
                                CompactResult::Ok {
                                    target: "timeline cache",
                                    wal_truncated,
                                    before_bytes,
                                    after_bytes,
                                    wal_before_bytes,
                                    wal_after_bytes,
                                    duration_ms: Some(started.elapsed().as_millis() as u64),
                                }
                            }
                            Err(err) => CompactResult::Err {
                                target: "timeline cache",
                                error: err.to_string(),
                            },
                        };
                        JobOutcome {
                            snapshot: Some(Snapshot {
                                groups: collect_groups(server),
                                maintenance: Some(maintenance),
                            }),
                            table_scan: None,
                        }
                    }
                    JobKind::ScanTables { path } => {
                        let scan = scan_tables(&path).map_err(|err| err.to_string());
                        JobOutcome {
                            snapshot: None,
                            table_scan: Some((path, scan)),
                        }
                    }
                };
                let _ = tx.send(outcome);
                ctx.request_repaint();
            });
        if result.is_ok() {
            self.job = Some(rx);
            self.compacting = is_compact;
            self.scanning_db = scanning;
            self.rev = self.rev.wrapping_add(1);
        } else if let Err(err) = result {
            if is_compact {
                self.snapshot
                    .get_or_insert_with(Snapshot::default)
                    .maintenance = Some(CompactResult::Err {
                    target: "timeline cache",
                    error: format!("Could not start storage worker: {err}"),
                });
            }
            if let Some(path) = scanning {
                self.table_scans
                    .insert(path, Err(format!("Could not start table scan worker: {err}")));
            }
            self.rev = self.rev.wrapping_add(1);
        }
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context, state: &AppState, refresh: bool, open: bool) {
        let server = match &state.connection {
            ConnectionState::Connected(info) if state.sees_processes() => {
                Some(info.server_id.clone())
            }
            _ => None,
        };
        if self.server != server {
            self.server = server;
            self.sampled = None;
            self.confirmation = None;
            self.daemon_compacting = false;
            self.daemon_compact_mode = None;
            self.last_daemon_compact_seq = state.daemon_db_compact.seq;
            if let Some(snapshot) = &mut self.snapshot {
                snapshot.groups.retain(|group| group.writable_cache);
            }
            self.table_scans.retain(|path, _| {
                path.file_name()
                    .is_some_and(|n| n == "timeline-cache.db")
            });
            self.rev = self.rev.wrapping_add(1);
        }

        if self.daemon_compacting != state.daemon_db_compact.in_flight
            || self.daemon_compact_mode != state.daemon_db_compact.mode
        {
            self.daemon_compacting = state.daemon_db_compact.in_flight;
            self.daemon_compact_mode = state.daemon_db_compact.mode;
            self.rev = self.rev.wrapping_add(1);
        }

        let mut daemon_finished = false;
        if state.daemon_db_compact.seq != self.last_daemon_compact_seq {
            self.last_daemon_compact_seq = state.daemon_db_compact.seq;
            if let Some(result) = &state.daemon_db_compact.last_result {
                let maintenance = match result {
                    Ok(reply) => CompactResult::Ok {
                        target: "Daemon database",
                        wal_truncated: reply.wal_truncated,
                        before_bytes: reply.before_bytes,
                        after_bytes: reply.after_bytes,
                        wal_before_bytes: reply.wal_before_bytes,
                        wal_after_bytes: reply.wal_after_bytes,
                        duration_ms: Some(reply.duration_ms),
                    },
                    Err(error) => CompactResult::Err {
                        target: "Daemon database",
                        error: error.clone(),
                    },
                };
                self.snapshot
                    .get_or_insert_with(Snapshot::default)
                    .maintenance = Some(maintenance);
                daemon_finished = true;
                self.rev = self.rev.wrapping_add(1);
            }
        }

        if let Some(job) = &self.job {
            match job.try_recv() {
                Ok(outcome) => {
                    if let Some(mut snapshot) = outcome.snapshot {
                        if self.sampled.is_none() {
                            snapshot.groups.retain(|group| group.writable_cache);
                        }
                        if snapshot.maintenance.is_none() {
                            snapshot.maintenance = self
                                .snapshot
                                .as_mut()
                                .and_then(|previous| previous.maintenance.take());
                        }
                        self.snapshot = Some(snapshot);
                        self.sampled_at_secs = Some(state.frame_now_secs);
                        self.record_history(state, true);
                    }
                    if let Some((path, res)) = outcome.table_scan {
                        self.table_scans.insert(path, res);
                    }
                    self.job = None;
                    self.compacting = false;
                    self.scanning_db = None;
                    self.rev = self.rev.wrapping_add(1);
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.job = None;
                    self.compacting = false;
                    self.scanning_db = None;
                    self.rev = self.rev.wrapping_add(1);
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {}
            }
        }

        if open {
            self.record_history(state, false);
        }

        let interval = if open { OPEN_INTERVAL } else { CLOSED_INTERVAL };
        let just_opened = open && !self.was_open;
        self.was_open = open;
        let due = refresh
            || just_opened
            || daemon_finished
            || self.sampled.is_none_or(|at| at.elapsed() >= interval);
        if self.job.is_none() && !self.daemon_compacting && due && self.confirmation.is_none() {
            self.spawn_job(ctx, JobKind::Refresh);
            self.sampled = Some(Instant::now());
        }
        ctx.request_repaint_after(interval);
    }

    pub(super) fn tile_data(
        &self,
        p: &Palette,
        state: &AppState,
        mode: ResourceMode,
        _window: GraphWindow,
    ) -> DatabaseTileData {
        let cache_stats = state.timeline_cache_stats();
        let (hits, misses) = cache_stats.map_or((0, 0), |(s, _)| {
            (
                s.daemon.hits.saturating_add(s.disk.hits),
                s.daemon.misses.saturating_add(s.disk.misses),
            )
        });
        let lookups = hits.saturating_add(misses);
        let hit_pct = (lookups > 0).then(|| hits as f64 / lookups as f64 * 100.0);

        let value = match &self.snapshot {
            Some(s) if !s.groups.is_empty() => format_memory(self.total_bytes()),
            Some(_) => "0 B".to_owned(),
            None => "-".to_owned(),
        };

        let cache_entries = self
            .cache_group()
            .and_then(|g| g.sqlite.as_ref()?.as_ref().ok()?.cache.as_ref())
            .map(|c| c.entries);

        let detail = if let Some(pct) = hit_pct {
            format!("{pct:.0}% hit")
        } else if let Some(entries) = cache_entries {
            format!("{entries}/{MAX_CACHED_TIMELINES} cached")
        } else if let Some(s) = &self.snapshot {
            let count = s.groups.iter().filter(|g| g.sqlite.is_some()).count();
            match count {
                0 => "no DBs".to_owned(),
                1 => "1 DB".to_owned(),
                n => format!("{n} DBs"),
            }
        } else {
            String::new()
        };

        let has_graph = mode != ResourceMode::Simple && self.history.len() >= 2;
        let has_activity = self
            .history
            .iter()
            .any(|s| s.hits_delta > 0 || s.misses_delta > 0);
        let (primary, primary_color, secondary, y_max, scrub_is_activity, scrub_base) =
            if has_graph && has_activity {
                let peak = self
                    .history
                    .iter()
                    .map(|s| s.hits_delta.max(s.misses_delta))
                    .max()
                    .unwrap_or(1);
                (
                    self.history.iter().map(|s| s.hits_delta as f32).collect(),
                    Tone::Success.fill(p),
                    Some((
                        self.history.iter().map(|s| s.misses_delta as f32).collect(),
                        Tone::Warning.fill(p),
                    )),
                    (peak as f32 * 1.15).max(4.0),
                    true,
                    0,
                )
            } else if has_graph {
                let min_b = self
                    .history
                    .iter()
                    .map(|s| s.total_bytes)
                    .min()
                    .unwrap_or(0)
                    .saturating_sub(1024);
                let vals: Vec<f32> = self
                    .history
                    .iter()
                    .map(|s| s.total_bytes.saturating_sub(min_b) as f32)
                    .collect();
                let peak = vals.iter().copied().fold(0.0, f32::max);
                (
                    vals,
                    p.meter(),
                    None,
                    (peak * 1.15).max(1024.0),
                    false,
                    min_b,
                )
            } else {
                (Vec::new(), p.meter(), None, 1.0, false, 0)
            };

        let foot_text = match (self.daemon_group(), self.cache_group()) {
            (Some(d), Some(c)) => {
                format!(
                    "Daemon {} · cache {}",
                    format_memory(d.total_db_bytes()),
                    format_memory(c.total_db_bytes()),
                )
            }
            (None, Some(_)) => "Cache on this computer".to_owned(),
            (Some(d), None) => format!("Daemon {}", format_memory(d.total_db_bytes())),
            (None, None) if self.snapshot.is_some() => "No local databases".to_owned(),
            (None, None) => "Waiting for DB metadata".to_owned(),
        };

        let mut tip_lines = vec!["SQLite databases & timeline cache".to_owned()];
        if let Some(s) = &self.snapshot {
            for g in &s.groups {
                let free = g.free_pct();
                let name = g.database.file_name().unwrap_or_default().to_string_lossy();
                if g.sqlite.is_some() {
                    tip_lines.push(format!(
                        "{name}: {} (WAL {}, {free:.1}% free)",
                        format_memory(g.total_db_bytes()),
                        format_memory(g.wal_bytes),
                    ));
                } else {
                    tip_lines.push(format!("{name}: not created"));
                }
            }
        }
        if let Some(pct) = hit_pct {
            tip_lines.push(format!(
                "Lookups: {}, {} ({pct:.1}%)",
                plural(hits as usize, "hit"),
                plural(misses as usize, "miss"),
            ));
        }
        if let Some((_, [urgent, warm, writes, evictions])) = cache_stats {
            let q = urgent + warm + writes + evictions;
            if q > 0 {
                tip_lines.push(format!("Queued: {urgent} urgent · {warm} prefetch · {writes} write · {evictions} evict"));
            }
        }

        DatabaseTileData {
            value,
            detail,
            foot_text: Some(foot_text),
            foot_meter: None,
            primary,
            primary_color,
            secondary,
            y_max,
            scrub_is_activity,
            scrub_base,
            tooltip: tip_lines.join("\n"),
        }
    }

    pub(super) fn show_detail(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        state: &AppState,
        window: GraphWindow,
    ) -> DetailOutcome {
        let mut close = false;
        let mut request_refresh = false;
        let mut compact_req: Option<(PathBuf, u64, u64)> = None;
        let mut daemon_compact: Option<DatabaseCompactMode> = None;
        let mut scan_req: Option<PathBuf> = None;

        let daemon_compact_supported = state.features().database_compaction;
        let any_err = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.groups.iter().any(|g| matches!(g.sqlite, Some(Err(_)))));
        let any_actionable_warn = self.snapshot.as_ref().is_some_and(|s| {
            s.groups
                .iter()
                .any(|g| g.needs_compaction() && g.can_compact(daemon_compact_supported))
        });
        let any_unactionable_warn = !any_actionable_warn
            && self.snapshot.as_ref().is_some_and(|s| {
                s.groups
                    .iter()
                    .any(|g| g.needs_compaction() && !g.can_compact(daemon_compact_supported))
            });

        card(ui, p, |ui| {
                // Header bar
                ui.horizontal(|ui| {
                    ui.set_min_height(ui_row(24.0));
                    super::processes::detail_heading(ui, p, Icon::Database, "Database details");
                    if any_err {
                        badge(ui, p, Tone::Danger, "Error");
                    } else if any_actionable_warn {
                        badge(ui, p, Tone::Warning, "Needs compaction");
                    } else if any_unactionable_warn {
                        let resp = badge(ui, p, Tone::Warning, "Compaction unavailable");
                        tooltip(
                            resp,
                            p,
                            "This daemon cannot compact paseo.db. Use hexu with database compaction support.",
                            None,
                        );
                    } else if self.snapshot.is_some() {
                        badge(ui, p, Tone::Success, "Healthy");
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close = IconButton::new(Icon::X, "Close database details")
                            .small()
                            .show(ui, p)
                            .clicked();
                        if IconButton::new(Icon::RefreshCw, "Refresh database statistics")
                            .small()
                            .show(ui, p)
                            .clicked()
                        {
                            request_refresh = true;
                        }
                        if self.is_busy() {
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                            paint_spinner(ui.painter(), r.center(), 5.0, p.foreground_muted, state.anim_time());
                            ui.ctx().request_repaint();
                        } else if let Some(at) = self.sampled_at_secs {
                            let ago = relative_time(at, state.frame_now_secs);
                            ui.label(
                                egui::RichText::new(format!("Updated {ago}"))
                                    .font(ui_font(Weight::Regular, 11.5))
                                    .color(p.foreground_muted),
                            );
                        }
                    });
                });

                ui.add_space(10.0);

                self.show_hero_kpis(ui, p, state);
                ui.add_space(10.0);

                // Maintenance status banner
                if self.compacting {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                        paint_spinner(ui.painter(), r.center(), 5.0, p.accent_bright, state.anim_time());
                        ui.ctx().request_repaint();
                        ui.label(muted(p, "Compacting the timeline cache"));
                    });
                    ui.add_space(8.0);
                } else if self.daemon_compacting {
                    let msg = match self.daemon_compact_mode {
                        Some(DatabaseCompactMode::Vacuum) => {
                            "Rewriting the daemon database"
                        }
                        _ => "Compacting the daemon database",
                    };
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                        paint_spinner(ui.painter(), r.center(), 5.0, p.accent_bright, state.anim_time());
                        ui.ctx().request_repaint();
                        ui.label(muted(p, msg));
                    });
                    ui.add_space(8.0);
                } else if let Some(result) = self.snapshot.as_ref().and_then(|s| s.maintenance.as_ref()) {
                    show_maintenance_banner(ui, p, result);
                    ui.add_space(8.0);
                }

                self.show_cache_activity_card(ui, p, state, window);
                ui.add_space(10.0);

                // Per-database cards
                let Some(snapshot) = &self.snapshot else {
                    list_card(ui, p, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(16, 10))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.set_min_height(ui_row(24.0));
                                    let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                    paint_spinner(ui.painter(), r.center(), 5.0, p.foreground_muted, state.anim_time());
                                    ui.ctx().request_repaint();
                                    ui.label(muted(p, "Reading local SQLite databases"));
                                });
                            });
                    });
                    return;
                };

                let idle = !self.is_busy() && self.confirmation.is_none();
                if snapshot.groups.is_empty() {
                    list_card(ui, p, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(16, 10))
                            .show(ui, |ui| {
                                ui.label(muted(p, "No local SQLite databases found."));
                            });
                    });
                    ui.add_space(10.0);
                }
                let mut toggled_rev = false;
                for group in &snapshot.groups {
                    let scan = self.table_scans.get(&group.database);
                    let scanning = self.scanning_db.as_ref() == Some(&group.database);
                    let group_compacting = if group.writable_cache {
                        self.compacting
                    } else {
                        self.daemon_compacting
                    };
                    let action = show_group_card(
                        ui,
                        p,
                        state.frame_now_secs,
                        state.anim_time(),
                        group,
                        scan,
                        scanning,
                        daemon_compact_supported,
                        group_compacting,
                        idle,
                        &mut self.dir_files_open,
                        &mut self.largest_entries_open,
                        &mut toggled_rev,
                    );
                    match action {
                        GroupAction::RequestCacheCompact => {
                            self.confirmation = Some(ConfirmCompact::Cache {
                                path: group.database.clone(),
                                before_bytes: group.total_db_bytes(),
                                wal_before_bytes: group.wal_bytes,
                            });
                            self.rev = self.rev.wrapping_add(1);
                        }
                        GroupAction::RequestDaemonCompact => {
                            let mode = group.daemon_compact_mode();
                            if mode == DatabaseCompactMode::Vacuum {
                                self.confirmation = Some(ConfirmCompact::DaemonVacuum {
                                    total_bytes: group.total_db_bytes(),
                                    free_bytes: group.free_bytes(),
                                    free_pct_tenths: (group.free_pct() * 10.0).round().max(0.0) as u32,
                                });
                                self.rev = self.rev.wrapping_add(1);
                            } else {
                                daemon_compact = Some(DatabaseCompactMode::Checkpoint);
                            }
                        }
                        GroupAction::ScanTables => {
                            scan_req = Some(group.database.clone());
                        }
                        GroupAction::None => {}
                    }
                    ui.add_space(10.0);
                }
                if toggled_rev {
                    self.rev = self.rev.wrapping_add(1);
                }

                if !snapshot.groups.iter().any(|g| !g.writable_cache) {
                    ui.label(muted(
                        p,
                        "Daemon database details require the connected daemon’s local data directory.",
                    ));
                    ui.add_space(10.0);
                }

                self.show_query_stats_card(ui, p, state);
            });

        if let Some(pending) = self.confirmation.clone() {
            match pending {
                ConfirmCompact::Cache {
                    path,
                    before_bytes,
                    wal_before_bytes,
                } => {
                    let confirm = TextButton::new(ButtonKind::Primary, "Compact cache");
                    if let Some(answer) = confirm_dialog(
                        ui.ctx(),
                        p,
                        "storage_compact_cache_confirm",
                        420.0,
                        "Compact the timeline cache?",
                        |ui| {
                            ui.label(
                                egui::RichText::new(
                                    "This rewrites timeline-cache.db with VACUUM, removes parts that nothing uses and empties its write-ahead log. Writes to the cache may wait a moment.",
                                )
                                .font(ui_font(Weight::Regular, 13.0))
                                .color(p.foreground_muted),
                            );
                        },
                        confirm,
                    ) {
                        self.confirmation = None;
                        self.rev = self.rev.wrapping_add(1);
                        if answer {
                            compact_req = Some((path, before_bytes, wal_before_bytes));
                        }
                    }
                }
                ConfirmCompact::DaemonVacuum {
                    total_bytes,
                    free_bytes,
                    free_pct_tenths,
                } => {
                    let confirm = TextButton::new(ButtonKind::Danger, "Rewrite database");
                    let pct = free_pct_tenths as f32 / 10.0;
                    let total_label = format_memory(total_bytes);
                    let free_label = format_memory(free_bytes);
                    if let Some(answer) = confirm_dialog(
                        ui.ctx(),
                        p,
                        "storage_compact_daemon_confirm",
                        440.0,
                        "Rewrite the daemon database?",
                        |ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "paseo.db has {total_label}, and {free_label} ({pct:.1}%) of that is free. VACUUM rewrites the whole database in the daemon. It needs free disk space for a copy, and requests to the daemon wait while it runs."
                                ))
                                .font(ui_font(Weight::Regular, 13.0))
                                .color(p.foreground_muted),
                            );
                        },
                        confirm,
                    ) {
                        self.confirmation = None;
                        self.rev = self.rev.wrapping_add(1);
                        if answer {
                            daemon_compact = Some(DatabaseCompactMode::Vacuum);
                        }
                    }
                }
            }
        }

        if request_refresh && self.job.is_none() && !self.daemon_compacting {
            self.spawn_job(ui.ctx(), JobKind::Refresh);
            self.sampled = Some(Instant::now());
        } else if let Some((path, before_bytes, wal_before_bytes)) = compact_req {
            if let Some(snapshot) = &mut self.snapshot {
                snapshot.maintenance = None;
            }
            self.spawn_job(
                ui.ctx(),
                JobKind::Compact {
                    path,
                    before_bytes,
                    wal_before_bytes,
                },
            );
            self.sampled = Some(Instant::now());
        } else if daemon_compact.is_some() {
            if let Some(snapshot) = &mut self.snapshot {
                snapshot.maintenance = None;
            }
            self.rev = self.rev.wrapping_add(1);
        } else if let Some(path) = scan_req {
            self.spawn_job(ui.ctx(), JobKind::ScanTables { path });
        }

        DetailOutcome {
            close,
            daemon_compact,
        }
    }

    fn show_hero_kpis(&self, ui: &mut Ui, p: &Palette, state: &AppState) {
        let total = self.total_bytes();
        let total_str = if self.snapshot.is_some() {
            format_memory(total)
        } else {
            "-".to_owned()
        };

        let cache_stats = state.timeline_cache_stats();
        let (hits, misses, errors) = cache_stats.map_or((0, 0, 0), |(s, _)| {
            (
                s.daemon.hits.saturating_add(s.disk.hits),
                s.daemon.misses.saturating_add(s.disk.misses),
                s.daemon.errors.saturating_add(s.disk.errors),
            )
        });
        let lookups = hits.saturating_add(misses);
        let (hit_str, hit_color) = if lookups == 0 {
            ("-".to_owned(), p.foreground_muted)
        } else {
            let pct = hits as f64 / lookups as f64 * 100.0;
            let color = if pct >= 80.0 {
                Tone::Success.color(p)
            } else if pct >= 50.0 {
                Tone::Warning.color(p)
            } else {
                Tone::Danger.color(p)
            };
            (format!("{pct:.1}%"), color)
        };

        let fill_str = self
            .cache_group()
            .and_then(|g| g.sqlite.as_ref()?.as_ref().ok()?.cache.as_ref())
            .map_or("-".to_owned(), |c| format!("{} / {MAX_CACHED_TIMELINES}", c.entries));

        let free_bytes = self.total_free_bytes();
        let free_str = if self.snapshot.is_some() {
            format_memory(free_bytes)
        } else {
            "-".to_owned()
        };
        let free_pct = if total > 0 {
            free_bytes as f64 / total as f64 * 100.0
        } else {
            0.0
        };
        let free_color =
            if free_pct >= f64::from(FRAGMENTED_MIN_FREE_PCT) && free_bytes >= FRAGMENTED_MIN_FREE_BYTES {
                Tone::Warning.color(p)
            } else {
                p.foreground
            };

        let (queue_str, queue_color) = match cache_stats {
            Some((_, [urgent, warm, writes, evictions])) => {
                let q = urgent + warm + writes + evictions;
                let color = if q >= 16 {
                    Tone::Warning.color(p)
                } else {
                    p.foreground
                };
                let text = if q == 0 {
                    "Idle".to_owned()
                } else {
                    format!("{q} pending")
                };
                (text, color)
            }
            None => ("-".to_owned(), p.foreground_muted),
        };
        let queue_tip = cache_stats.map(|(_, [urgent, warm, writes, evictions])| {
            format!("Urgent: {urgent}\nPrefetch: {warm}\nWrites: {writes}\nEvictions: {evictions}")
        });
        let hit_tip = format!(
            "{} · {} · {}",
            plural(hits as usize, "hit"),
            plural(misses as usize, "miss"),
            plural(errors as usize, "error"),
        );
        let free_tip = format!("Reclaimable freelist pages across tracked DBs ({free_pct:.1}%)");

        list_card(ui, p, |ui| {
            paint_kpi_strip(
                ui,
                p,
                &[
                    KpiCell {
                        label: "Total size",
                        value: &total_str,
                        color: p.foreground,
                        tip: Some("Combined main DB, WAL, and SHM file sizes"),
                    },
                    KpiCell {
                        label: "Hit rate",
                        value: &hit_str,
                        color: hit_color,
                        tip: Some(&hit_tip),
                    },
                    KpiCell {
                        label: "Cache entries",
                        value: &fill_str,
                        color: p.foreground,
                        tip: Some("Compressed conversations cached on disk vs LRU cap"),
                    },
                    KpiCell {
                        label: "Reclaimable",
                        value: &free_str,
                        color: free_color,
                        tip: Some(&free_tip),
                    },
                    KpiCell {
                        label: "Worker queue",
                        value: &queue_str,
                        color: queue_color,
                        tip: queue_tip.as_deref(),
                    },
                ],
            );
        });
    }

    fn show_cache_activity_card(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        state: &AppState,
        _window: GraphWindow,
    ) {
        self.ensure_activity_series();
        list_card(ui, p, |ui| {
            let (rect, _) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), ui_row(38.0)),
                Sense::hover(),
            );
            let cy = rect.center().y;
            let x = rect.left() + 16.0;
            let subtitle = "Counters since client start";
            let subtitle_font = ui_font(Weight::Regular, 11.5);
            let subtitle_w =
                cached_no_wrap_galley(ui.painter(), subtitle, subtitle_font.clone(), p.foreground_muted)
                    .size()
                    .x;
            let show_subtitle = rect.width() >= subtitle_w + ui_row(180.0);
            let title_room = if show_subtitle {
                (rect.width() - subtitle_w - 44.0).max(0.0)
            } else {
                (rect.width() - 32.0).max(0.0)
            };
            paint_truncated_text(
                ui.painter(),
                x,
                cy,
                title_room,
                "Timeline cache activity",
                ui_font(Weight::SemiBold, 13.0),
                p.foreground,
            );
            if show_subtitle {
                right_text(
                    ui.painter(),
                    rect.right() - 16.0,
                    cy,
                    subtitle,
                    subtitle_font,
                    p.foreground_muted,
                );
            }

            hairline(ui, p);
            let Some((stats, [urgent, warm, writes, evictions])) = state.timeline_cache_stats()
            else {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 10))
                    .show(ui, |ui| {
                        ui.label(muted(p, "The timeline cache worker has not started."));
                    });
                return;
            };

            // Live hit/miss sparkline when activity exists
            if self.cached_activity.has_activity {
                let hits_v = &self.cached_activity.hits;
                let miss_v = &self.cached_activity.misses;
                let y_max = self.cached_activity.y_max;
                let (_, box_rect) =
                    ui.allocate_space(Vec2::new(ui.available_width(), ui_row(82.0)));
                let plot = Rect::from_min_max(
                    box_rect.min + Vec2::new(16.0, ui_row(25.0)),
                    box_rect.max - Vec2::new(16.0, 8.0),
                );
                crate::render_cache::record_scrub_rect(plot);
                let painter = ui.painter_at(box_rect);
                let series = [
                    GraphSeries {
                        values: hits_v,
                        color: Tone::Success.fill(p),
                        fill_alpha: 0.18,
                    },
                    GraphSeries {
                        values: miss_v,
                        color: Tone::Warning.fill(p),
                        fill_alpha: 0.15,
                    },
                ];
                let hit = paint_area_graph_scrubbable(
                    &painter,
                    p,
                    plot,
                    PERF_HISTORY_LEN,
                    y_max,
                    &series,
                    &[],
                    ui.ctx().pointer_hover_pos(),
                );
                let idx = hit.map_or(hits_v.len() - 1, |h| {
                    hits_v.len().saturating_sub(1 + h.samples_ago)
                });
                let legend_y = box_rect.top() + ui_row(14.0);
                let right_lbl = if let Some(h) = hit {
                    // `self.history` always samples at `SAMPLE_INTERVAL` (2 s).
                    format_scrub_age(h.samples_ago, GraphWindow::TwoMin)
                } else {
                    plural(hits_v.len(), "sample")
                };
                let right_w = right_text(
                    &painter,
                    plot.right(),
                    legend_y,
                    &right_lbl,
                    ui_mono(10.5),
                    if hit.is_some() { p.foreground } else { p.foreground_muted },
                );
                let mut lx = box_rect.left() + 16.0;
                let font = ui_font(Weight::Medium, 11.5);
                let max_x = (plot.right() - right_w - 12.0).max(lx);
                for (color, label) in [
                    (Tone::Success.fill(p), format!("Hits {}", hits_v[idx] as u64)),
                    (Tone::Warning.fill(p), format!("Misses {}", miss_v[idx] as u64)),
                ] {
                    if lx + 16.0 > max_x {
                        break;
                    }
                    painter.circle_filled(Pos2::new(lx + 3.0, legend_y), 3.0, color);
                    lx += 11.0;
                    lx += paint_truncated_text(
                        &painter,
                        lx,
                        legend_y,
                        (max_x - lx).max(0.0),
                        &label,
                        font.clone(),
                        p.foreground,
                    ) + 14.0;
                }
                hairline(ui, p);
            }

            // Lookup source comparison rows with hit-rate bars
            let combined = ReadStats {
                hits: stats.daemon.hits.saturating_add(stats.disk.hits),
                misses: stats.daemon.misses.saturating_add(stats.disk.misses),
                errors: stats.daemon.errors.saturating_add(stats.disk.errors),
                unavailable: stats
                    .daemon
                    .unavailable
                    .saturating_add(stats.disk.unavailable),
            };
            paint_read_source_header(ui, p);
            for (label, row) in [
                ("Daemon SQLite", stats.daemon),
                ("Timeline disk cache", stats.disk),
                ("Combined", combined),
            ] {
                hairline(ui, p);
                paint_read_source_row(ui, p, label, row, label == "Combined");
            }

            hairline(ui, p);
            let writes_s = stats.writes.to_string();
            let write_err_s = stats.write_errors.to_string();
            let removed_s = stats.removed.to_string();
            let rem_err_s = stats.removal_errors.to_string();
            let queue_s = format!("{urgent} / {warm} / {writes} / {evictions}");
            paint_kpi_strip(
                ui,
                p,
                &[
                    KpiCell {
                        label: "Writes",
                        value: &writes_s,
                        color: p.foreground,
                        tip: Some("Total timeline pages persisted to timeline-cache.db"),
                    },
                    KpiCell {
                        label: "Write errors",
                        value: &write_err_s,
                        color: if stats.write_errors > 0 {
                            Tone::Danger.color(p)
                        } else {
                            p.foreground_muted
                        },
                        tip: None,
                    },
                    KpiCell {
                        label: "Rows evicted",
                        value: &removed_s,
                        color: p.foreground,
                        tip: Some("Entries pruned by LRU cap or archive/delete eviction"),
                    },
                    KpiCell {
                        label: "Eviction errors",
                        value: &rem_err_s,
                        color: if stats.removal_errors > 0 {
                            Tone::Danger.color(p)
                        } else {
                            p.foreground_muted
                        },
                        tip: None,
                    },
                    KpiCell {
                        label: "Queued work",
                        value: &queue_s,
                        color: p.foreground,
                        tip: Some("Urgent reads / prefetches / writes / evictions"),
                    },
                ],
            );
        });
    }

    fn show_query_stats_card(&mut self, ui: &mut Ui, p: &Palette, state: &AppState) {
        let mut queries: Vec<_> = state.timeline_query_stats().into_iter().collect();
        let sort = self.query_sort;
        queries.sort_by(|(ak, a), (bk, b)| {
            let ord = match sort {
                QuerySort::Max => b.longest.cmp(&a.longest),
                QuerySort::Avg => {
                    let aa = a.total.as_nanos() / u128::from(a.calls.max(1));
                    let ba = b.total.as_nanos() / u128::from(b.calls.max(1));
                    ba.cmp(&aa)
                }
                QuerySort::Total => b.total.cmp(&a.total),
                QuerySort::Calls => b.calls.cmp(&a.calls),
            };
            ord.then_with(|| ak.cmp(bk))
        });

        list_card(ui, p, |ui| {
            let (hdr_rect, _) = ui.allocate_exact_size(
                Vec2::new(ui.available_width(), ui_row(CONTROL_HEIGHT) + 10.0),
                Sense::hover(),
            );
            let opts = [
                (QuerySort::Max, "Max"),
                (QuerySort::Avg, "Avg"),
                (QuerySort::Total, "Total"),
                (QuerySort::Calls, "Calls"),
            ];
            let end_rect = hdr_rect.shrink2(Vec2::new(16.0, 0.0));
            let mut end = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(end_rect)
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
            );
            if let Some(picked) = segmented_control(&mut end, p, &opts, self.query_sort) {
                self.query_sort = picked;
                self.rev = self.rev.wrapping_add(1);
            }
            let cy = hdr_rect.center().y;
            let title_x = hdr_rect.left() + 16.0;
            let count_str = queries.len().to_string();
            let count_font = ui_font(Weight::Regular, 13.0);
            let count_w = cached_no_wrap_galley(ui.painter(), &count_str, count_font.clone(), p.foreground_muted)
                .size()
                .x;
            let avail_left = (end.min_rect().left() - 12.0 - title_x).max(0.0);
            let title_room = (avail_left - count_w - 8.0).max(0.0);
            let title_w = paint_truncated_text(
                ui.painter(),
                title_x,
                cy,
                title_room,
                "Slowest SQLite statements",
                ui_font(Weight::SemiBold, 13.0),
                p.foreground,
            );
            if avail_left >= title_w + 6.0 + count_w {
                paint_truncated_text(
                    ui.painter(),
                    title_x + title_w + 6.0,
                    cy,
                    count_w + 2.0,
                    &count_str,
                    count_font,
                    p.foreground_muted,
                );
            }
            hairline(ui, p);

            if queries.is_empty() {
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 10))
                    .show(ui, |ui| {
                        ui.label(muted(p, "No statements recorded yet."));
                    });
                return;
            }

            let total_queries = queries.len();
            let max_metric = queries
                .iter()
                .map(|(_, t)| match sort {
                    QuerySort::Max => t.longest.as_secs_f64() * 1000.0,
                    QuerySort::Avg => t.total.as_secs_f64() * 1000.0 / t.calls.max(1) as f64,
                    QuerySort::Total => t.total.as_secs_f64() * 1000.0,
                    QuerySort::Calls => t.calls as f64,
                })
                .fold(0.001_f64, f64::max);

            for (idx, ((source, sql), timing)) in queries.into_iter().take(14).enumerate() {
                if idx > 0 {
                    hairline(ui, p);
                }
                let collapsed = sql.split_whitespace().collect::<Vec<_>>().join(" ");
                let avg_ms = timing.total.as_secs_f64() * 1000.0 / timing.calls.max(1) as f64;
                let max_ms = timing.longest.as_secs_f64() * 1000.0;
                let total_ms = timing.total.as_secs_f64() * 1000.0;
                let metric = match sort {
                    QuerySort::Max => max_ms,
                    QuerySort::Avg => avg_ms,
                    QuerySort::Total => total_ms,
                    QuerySort::Calls => timing.calls as f64,
                };
                let frac = (metric / max_metric).clamp(0.02, 1.0) as f32;
                let bar_color = if sort != QuerySort::Calls && max_ms >= 25.0 {
                    Tone::Danger.fill(p)
                } else if sort != QuerySort::Calls && max_ms >= 5.0 {
                    Tone::Warning.fill(p)
                } else {
                    p.meter()
                };

                let (row, slot) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), ui_row(48.0)),
                    Sense::hover(),
                );
                if !ui.is_rect_visible(row) {
                    continue;
                }
                if ui.rect_contains_pointer(row) {
                    ui.painter().rect_filled(row, CornerRadius::ZERO, hover_fill(p));
                }
                let left = row.left() + 16.0;
                let right = row.right() - 16.0;
                let top_y = row.top() + ui_row(15.0);
                let bot_y = row.top() + ui_row(34.0);

                let src_tone = if source.contains("daemon") || source.contains("paseo") {
                    Tone::Info
                } else {
                    Tone::Neutral
                };
                let pill_w = paint_mini_badge(ui.painter(), p, left, top_y, src_tone, source);
                let metrics_text = format!(
                    "{} · avg {avg_ms:.2} ms · max {max_ms:.2} ms · total {total_ms:.1} ms",
                    plural(timing.calls as usize, "call"),
                );
                let metrics_right = right - 28.0;
                let max_metrics_w = (metrics_right - (left + pill_w + 10.0)).max(0.0);
                let m_galley = truncated_galley(
                    ui.painter(),
                    &metrics_text,
                    ui_mono(11.0),
                    p.foreground,
                    max_metrics_w,
                );
                let m_x = (metrics_right - m_galley.size().x).max(left + pill_w + 10.0);
                ui.painter().galley(
                    Pos2::new(m_x, row_galley_top(ui.painter(), top_y, &m_galley)),
                    m_galley,
                    p.foreground,
                );

                // Relative metric bar
                let bar_left = left + pill_w + 10.0;
                // The bars of all statements end at the same place, whatever the figures say.
                let bar_right = m_x.min(right - ui_row(364.0)) - 10.0;
                if bar_right - bar_left >= 28.0 {
                    let bar_rect = Rect::from_min_size(
                        Pos2::new(bar_left, (top_y - 2.0).round_to_pixels(ui.pixels_per_point())),
                        Vec2::new(bar_right - bar_left, 4.0),
                    );
                    paint_meter(ui, p, bar_rect, frac, bar_color);
                }

                // Copy SQL button
                let copy_id = slot.id.with(("copy_sql", idx));
                if copy_icon(ui, copy_id, "Copy SQL")
                    .small()
                    .show_at(ui, p, Pos2::new(right - 12.0, top_y), copy_id.with("btn"))
                    .clicked()
                {
                    write_clipboard_text(ui.ctx(), &collapsed);
                    mark_copied(ui, copy_id);
                }

                // SQL line
                let sql_max = (right - left).max(40.0);
                paint_truncated_text(
                    ui.painter(),
                    left,
                    bot_y,
                    sql_max,
                    &collapsed,
                    ui_mono(11.0),
                    p.foreground_muted,
                );

                let tip_resp = ui.interact(
                    Rect::from_min_max(
                        Pos2::new(left, row.top() + ui_row(24.0)),
                        Pos2::new(right, row.bottom()),
                    ),
                    slot.id.with(("sql_tip", idx)),
                    Sense::hover(),
                );
                text_tooltip(tip_resp, p, &collapsed, ui_mono(11.0));
            }
            if total_queries > 14 {
                hairline(ui, p);
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 6))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "+{}",
                                plural(total_queries - 14, "more statement")
                            ))
                            .font(ui_mono(11.0))
                            .color(p.foreground_extra_muted),
                        );
                    });
            }
        });
    }
}

enum GroupAction {
    None,
    RequestCacheCompact,
    RequestDaemonCompact,
    ScanTables,
}

#[expect(clippy::too_many_arguments)]
fn show_group_card(
    ui: &mut Ui,
    p: &Palette,
    now_secs: i64,
    anim_time: f64,
    group: &StorageGroup,
    scan: Option<&Result<TableScan, String>>,
    scanning: bool,
    daemon_compact_supported: bool,
    compacting_group: bool,
    idle: bool,
    dir_files_open: &mut HashSet<String>,
    largest_entries_open: &mut HashSet<String>,
    toggled_rev: &mut bool,
) -> GroupAction {
    let mut action = GroupAction::None;
    let file_name = group
        .database
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();

    list_card(ui, p, |ui| {
        // Card header
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(16, 8))
            .show(ui, |ui| {
                let inner_w = ui.available_width();
                let left_max = (inner_w - ui_row(210.0)).max(140.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.set_max_width(left_max);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new(group.title)
                                    .font(ui_font(Weight::SemiBold, 13.5))
                                    .color(p.foreground),
                            );
                            badge(ui, p, Tone::Neutral, file_name.as_ref());
                            if group.writable_cache {
                                badge(ui, p, Tone::Info, "Cache");
                            } else {
                                let ro = badge(ui, p, Tone::Neutral, "Read-only");
                                tooltip(
                                    ro,
                                    p,
                                    "Inspected read-only by hexu; compaction runs in the daemon",
                                    None,
                                );
                            }
                            if group.is_fragmented() {
                                badge(ui, p, Tone::Warning, &format!("{:.0}% free", group.free_pct()));
                            } else if group.wal_is_large() {
                                badge(ui, p, Tone::Warning, "Large WAL");
                            }
                        });
                        let (path_row, path_slot) = ui.allocate_exact_size(
                            Vec2::new(left_max.min(ui.available_width()), ui_row(24.0)),
                            Sense::hover(),
                        );
                        let cy = path_row.center().y;
                        let path_str = home_relative(&group.root);
                        let text_room = (path_row.width() - 28.0).max(24.0);
                        let drawn_w = paint_truncated_text(
                            ui.painter(),
                            path_row.left(),
                            cy,
                            text_room,
                            &path_str,
                            ui_mono(11.0),
                            p.foreground_muted,
                        );
                        let text_rect = Rect::from_min_max(
                            path_row.min,
                            Pos2::new(
                                (path_row.left() + drawn_w)
                                    .min(path_row.right() - 24.0)
                                    .max(path_row.left()),
                                path_row.bottom(),
                            ),
                        );
                        let text_resp = ui.interact(
                            text_rect,
                            path_slot.id.with(("db_path_tip", group.title)),
                            Sense::hover(),
                        );
                        let full_db_path = home_relative(&group.database);
                        text_tooltip(text_resp, p, &full_db_path, ui_mono(11.0));
                        let copy_id = path_slot.id.with(("copy_db_path", group.title));
                        let copy_center = Pos2::new(
                            (path_row.left() + drawn_w + 16.0).min(path_row.right() - 12.0),
                            cy,
                        );
                        if copy_icon(ui, copy_id, "Copy database path")
                            .small()
                            .show_at(ui, p, copy_center, copy_id.with("btn"))
                            .clicked()
                        {
                            write_clipboard_text(ui.ctx(), &group.database.to_string_lossy());
                            mark_copied(ui, copy_id);
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if matches!(group.sqlite, Some(Ok(_))) {
                            if compacting_group {
                                let resp = ui
                                    .add_enabled_ui(false, |ui| {
                                        TextButton::new(ButtonKind::Secondary, "Compacting")
                                            .busy()
                                            .show(ui, p)
                                    })
                                    .inner;
                                let msg = if group.writable_cache {
                                    "Compacting the timeline cache"
                                } else {
                                    "The daemon is compacting its database"
                                };
                                resp.on_disabled_hover_ui(|ui| {
                                    tooltip_text(ui, p, msg, None);
                                });
                            } else if group.writable_cache {
                                let resp = TextButton::new(ButtonKind::Secondary, "Compact")
                                    .enabled(idle)
                                    .show(ui, p);
                                if tooltip(
                                    resp,
                                    p,
                                    "Reclaim unused space and truncate the write-ahead log. Asks first.",
                                    None,
                                )
                                .clicked()
                                {
                                    action = GroupAction::RequestCacheCompact;
                                }
                            } else if daemon_compact_supported {
                                let mode = group.daemon_compact_mode();
                                let tip = match mode {
                                    DatabaseCompactMode::Vacuum => {
                                        "Rewrite the whole database in the daemon with VACUUM. Asks first."
                                    }
                                    DatabaseCompactMode::Checkpoint => {
                                        "Give free pages back and empty the write-ahead log."
                                    }
                                };
                                let resp = TextButton::new(ButtonKind::Secondary, "Compact")
                                    .enabled(idle)
                                    .show(ui, p);
                                if tooltip(resp, p, tip, None).clicked() {
                                    action = GroupAction::RequestDaemonCompact;
                                }
                            } else {
                                let resp = ui
                                    .add_enabled_ui(false, |ui| {
                                        TextButton::new(ButtonKind::Secondary, "Compact").show(ui, p)
                                    })
                                    .inner;
                                resp.on_disabled_hover_ui(|ui| {
                                    tooltip_text(
                                        ui,
                                        p,
                                        "Daemon database compaction requires hexu with compaction support.",
                                        None,
                                    );
                                });
                            }

                            if scanning {
                                let (r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                                paint_spinner(ui.painter(), r.center(), 5.0, p.foreground_muted, anim_time);
                                ui.ctx().request_repaint();
                            } else {
                                let label = if scan.is_some() {
                                    "Rescan tables"
                                } else {
                                    "Measure tables"
                                };
                                let resp = TextButton::new(ButtonKind::Ghost, label)
                                    .enabled(idle)
                                    .show(ui, p);
                                if tooltip(
                                    resp,
                                    p,
                                    "Inspect per-table and per-index SQLite storage breakdown.",
                                    None,
                                )
                                .clicked()
                                {
                                    action = GroupAction::ScanTables;
                                }
                            }
                        }
                    });
                });
            });

        // File footprint segmented bar
        if group.sqlite.is_some() {
            let total = group.total_db_bytes();
            let (db_f, wal_f, shm_f) = if total > 0 {
                (
                    group.db_bytes as f32 / total as f32,
                    group.wal_bytes as f32 / total as f32,
                    group.shm_bytes as f32 / total as f32,
                )
            } else {
                (0.0, 0.0, 0.0)
            };
            hairline(ui, p);
            paint_segmented_bar(
                ui,
                p,
                "Disk footprint",
                &format_memory(total),
                &[
                    (db_f, Tone::Info.fill(p), &format!("Main {}", format_memory(group.db_bytes))),
                    (wal_f, Tone::Warning.fill(p), &format!("WAL {}", format_memory(group.wal_bytes))),
                    (shm_f, p.foreground_muted, &format!("SHM {}", format_memory(group.shm_bytes))),
                ],
                "",
            );
        }

        match &group.sqlite {
            Some(Ok(db)) => {
                // Page allocation segmented bar
                let page_bytes = db.page_size.max(0) as u64;
                let total_pages = db.pages.max(0) as u64;
                let free_pages = db.free.max(0) as u64;
                let live_pages = total_pages.saturating_sub(free_pages);
                let live_bytes = live_pages.saturating_mul(page_bytes);
                let free_bytes = free_pages.saturating_mul(page_bytes);
                let (live_f, free_f) = if total_pages > 0 {
                    (
                        live_pages as f32 / total_pages as f32,
                        free_pages as f32 / total_pages as f32,
                    )
                } else {
                    (0.0, 0.0)
                };
                let used_pct = live_f * 100.0;
                hairline(ui, p);
                paint_segmented_bar(
                    ui,
                    p,
                    "Page allocation",
                    &format!("{used_pct:.1}% live"),
                    &[
                        (live_f, Tone::Success.fill(p), &format!("{live_pages} live ({})", format_memory(live_bytes))),
                        (free_f, Tone::Warning.fill(p), &format!("{free_pages} free ({})", format_memory(free_bytes))),
                    ],
                    &format!("{} pages", format_memory(page_bytes)),
                );

                // Engine & schema KPIs (2 rows)
                hairline(ui, p);
                let journal_up = db.journal.to_uppercase();
                let page_s = format_memory(page_bytes);
                let auto_vac = auto_vacuum_label(db.auto_vacuum);
                let sync_s = synchronous_label(db.synchronous);
                paint_kpi_strip(
                    ui,
                    p,
                    &[
                        KpiCell {
                            label: "Journal mode",
                            value: &journal_up,
                            color: if journal_up == "WAL" {
                                Tone::Success.color(p)
                            } else {
                                p.foreground
                            },
                            tip: Some("SQLite journaling mode"),
                        },
                        KpiCell {
                            label: "Page size",
                            value: &page_s,
                            color: p.foreground,
                            tip: Some("Size of each SQLite B-tree page"),
                        },
                        KpiCell {
                            label: "Auto vacuum",
                            value: auto_vac,
                            color: p.foreground,
                            tip: Some("Automatic space reclamation mode"),
                        },
                        KpiCell {
                            label: "Synchronous",
                            value: sync_s,
                            color: p.foreground,
                            tip: Some("fsync durability setting for commits"),
                        },
                    ],
                );
                hairline(ui, p);
                let tables_s = db.tables.to_string();
                let indexes_s = db.indexes.to_string();
                let tv_s = format!("{} · {}", db.triggers, db.views);
                let ver_s = db.user_version.to_string();
                let extra_tip = format!(
                    "SQLite {}\nEncoding: {}\nCache size: {}\nmmap size: {}\nSecure delete: {}\nWAL autocheckpoint: {} pages\nData version: {}",
                    db.sqlite_version,
                    db.encoding,
                    format_cache_size(db.cache_size, db.page_size),
                    format_memory(db.mmap_size.max(0) as u64),
                    secure_delete_label(db.secure_delete),
                    db.wal_autocheckpoint,
                    db.data_version,
                );
                paint_kpi_strip(
                    ui,
                    p,
                    &[
                        KpiCell {
                            label: "Tables",
                            value: &tables_s,
                            color: p.foreground,
                            tip: Some(&extra_tip),
                        },
                        KpiCell {
                            label: "Indexes",
                            value: &indexes_s,
                            color: p.foreground,
                            tip: Some(&extra_tip),
                        },
                        KpiCell {
                            label: "Triggers · Views",
                            value: &tv_s,
                            color: p.foreground,
                            tip: Some(&extra_tip),
                        },
                        KpiCell {
                            label: "Schema version",
                            value: &ver_s,
                            color: p.foreground,
                            tip: Some(&extra_tip),
                        },
                    ],
                );

                // Compact engine detail line
                hairline(ui, p);
                let wal_ckpt = if db.wal_autocheckpoint <= 0 {
                    "off".to_owned()
                } else {
                    plural(db.wal_autocheckpoint as usize, "page")
                };
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 6))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                egui::RichText::new(format!(
                                    "SQLite {} · {} · cache {} · WAL checkpoint {} · secure delete {}",
                                    db.sqlite_version,
                                    db.encoding,
                                    format_cache_size(db.cache_size, db.page_size),
                                    wal_ckpt,
                                    secure_delete_label(db.secure_delete),
                                ))
                                .font(ui_mono(10.5))
                                .color(p.foreground_muted),
                            );
                        });
                    });

                // Schema module versions (paseo.db)
                if !db.schema_versions.is_empty() {
                    hairline(ui, p);
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(16, 6))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    egui::RichText::new("Schema modules")
                                        .font(ui_font(Weight::Medium, 11.5))
                                        .color(p.foreground_muted),
                                );
                                for (module, ver) in &db.schema_versions {
                                    badge(ui, p, Tone::Neutral, &format!("{module} v{ver}"));
                                }
                            });
                        });
                }

                // Cache-specific stats & namespaces breakdown
                if let Some(cache) = &db.cache {
                    let has_below = scan.is_some()
                        || matches!(&group.files, Ok(f) if !f.is_empty())
                        || matches!(&group.files, Err(_));
                    show_cache_db_details(
                        ui,
                        p,
                        now_secs,
                        group.title,
                        cache,
                        has_below,
                        largest_entries_open,
                        toggled_rev,
                    );
                }
            }
            Some(Err(err)) => {
                hairline(ui, p);
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 8))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(format!("SQLite statistics unavailable: {err}"))
                                .color(Tone::Danger.color(p)),
                        );
                    });
            }
            None => {
                hairline(ui, p);
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 8))
                    .show(ui, |ui| {
                        ui.label(muted(p, "Database file has not been created yet."));
                    });
            }
        }

        // On-demand table size/row breakdown
        if let Some(scan) = scan {
            hairline(ui, p);
            show_table_scan(ui, p, group.title, scan);
        }

        // Collapsible directory file breakdown with proportional bars
        match &group.files {
            Ok(files) if !files.is_empty() => {
                hairline(ui, p);
                let total_dir: u64 = files.iter().map(|(_, size)| *size).sum();
                let max_file = files.iter().map(|(_, size)| *size).max().unwrap_or(1).max(1);
                let title = format!(
                    "Directory files · {} · {}",
                    plural(files.len(), "file"),
                    format_memory(total_dir)
                );
                let open = dir_files_open.contains(group.title);
                if paint_disclosure_row(ui, p, ("storage_dir_files_hdr", group.title), &title, open, true) {
                    if !dir_files_open.remove(group.title) {
                        dir_files_open.insert(group.title.to_owned());
                    }
                    *toggled_rev = true;
                }
                if open {
                    hairline(ui, p);
                    ui.add_space(2.0);
                    let row_h = ui_row(26.0);
                    if files.len() > 16 {
                        egui::ScrollArea::vertical()
                            .id_salt(("storage_dir_files", group.title))
                            .max_height(row_h * 12.0)
                            .show_rows(ui, row_h, files.len(), |ui, range| {
                                for (name, size) in &files[range] {
                                    paint_bar_list_row(
                                        ui,
                                        p,
                                        name,
                                        None,
                                        *size as f32 / max_file as f32,
                                        p.meter(),
                                        &format_memory(*size),
                                        None,
                                    );
                                }
                            });
                    } else {
                        for (name, size) in files {
                            paint_bar_list_row(
                                ui,
                                p,
                                name,
                                None,
                                *size as f32 / max_file as f32,
                                p.meter(),
                                &format_memory(*size),
                                None,
                            );
                        }
                    }
                    ui.add_space(4.0);
                }
            }
            Ok(_) => {}
            Err(err) => {
                hairline(ui, p);
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(16, 6))
                    .show(ui, |ui| {
                        ui.label(muted(p, format!("Directory listing unavailable: {err}")));
                    });
            }
        }
    });

    action
}

#[expect(clippy::too_many_arguments)]
fn show_cache_db_details(
    ui: &mut Ui,
    p: &Palette,
    now_secs: i64,
    group_title: &str,
    cache: &CacheDbDetails,
    has_below: bool,
    largest_entries_open: &mut HashSet<String>,
    toggled_rev: &mut bool,
) {
    hairline(ui, p);
    let fill_frac = (cache.entries.max(0) as f32 / MAX_CACHED_TIMELINES as f32).clamp(0.0, 1.0);
    let fill_color = if fill_frac >= 0.9 {
        Tone::Warning.fill(p)
    } else {
        Tone::Info.fill(p)
    };
    paint_segmented_bar(
        ui,
        p,
        "LRU cache capacity",
        &format!("{} / {MAX_CACHED_TIMELINES}", cache.entries),
        &[(fill_frac, fill_color, "")],
        &format!(
            "{} · {} compressed payload · avg {} · max {}",
            plural(cache.hosts.max(0) as usize, "namespace"),
            format_memory(cache.payload_bytes.max(0) as u64),
            format_memory(cache.avg_bytes.max(0) as u64),
            format_memory(cache.max_bytes.max(0) as u64),
        ),
    );

    if cache.oldest_ms > 0 || cache.newest_ms > 0 {
        hairline(ui, p);
        let min_s = format_memory(cache.min_bytes.max(0) as u64);
        let avg_s = format_memory(cache.avg_bytes.max(0) as u64);
        let max_s = format_memory(cache.max_bytes.max(0) as u64);
        let span_s = if cache.oldest_ms > 0 && cache.newest_ms >= cache.oldest_ms {
            format_duration_secs((cache.newest_ms - cache.oldest_ms) / 1000)
        } else {
            "-".to_owned()
        };
        let newest_s = if cache.newest_ms > 0 {
            relative_time(cache.newest_ms / 1000, now_secs)
        } else {
            "-".to_owned()
        };
        paint_kpi_strip(
            ui,
            p,
            &[
                KpiCell {
                    label: "Min / Avg / Max",
                    value: &format!("{min_s} / {avg_s} / {max_s}"),
                    color: p.foreground,
                    tip: Some("Compressed payload size range across cached conversations"),
                },
                KpiCell {
                    label: "Age span",
                    value: &span_s,
                    color: p.foreground,
                    tip: Some("Time between oldest and newest cached entry"),
                },
                KpiCell {
                    label: "Latest write",
                    value: &newest_s,
                    color: p.foreground,
                    tip: None,
                },
            ],
        );
    }

    if !cache.namespaces.is_empty() {
        hairline(ui, p);
        let max_bytes = cache
            .namespaces
            .iter()
            .map(|n| n.bytes.max(0))
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        egui::Frame::new()
            .inner_margin(egui::Margin { left: 16, right: 16, top: 6, bottom: 2 })
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new("Namespaces")
                        .font(ui_font(Weight::Medium, 11.5))
                        .color(p.foreground_muted),
                );
            });
        for ns in &cache.namespaces {
            let mut right = format!(
                "{} · {}",
                plural(ns.entries.max(0) as usize, "timeline"),
                format_memory(ns.bytes.max(0) as u64)
            );
            if ns.latest_ms > 0 {
                right += " · ";
                right += &relative_time(ns.latest_ms / 1000, now_secs);
            }
            paint_bar_list_row(
                ui,
                p,
                &ns.server_key,
                None,
                ns.bytes.max(0) as f32 / max_bytes,
                Tone::Info.fill(p),
                &right,
                Some(&ns.server_key),
            );
        }
        ui.add_space(2.0);
    }

    if !cache.largest.is_empty() {
        hairline(ui, p);
        let max_bytes = cache
            .largest
            .iter()
            .map(|e| e.bytes.max(0))
            .max()
            .unwrap_or(1)
            .max(1) as f32;
        let title = format!("Largest cached entries · top {}", cache.largest.len());
        let open = largest_entries_open.contains(group_title);
        if paint_disclosure_row(ui, p, ("storage_largest_hdr", group_title), &title, open, !has_below) {
            if !largest_entries_open.remove(group_title) {
                largest_entries_open.insert(group_title.to_owned());
            }
            *toggled_rev = true;
        }
        if open {
            hairline(ui, p);
            ui.add_space(2.0);
            for entry in &cache.largest {
                let short_id: String = entry.agent_id.chars().take(12).collect();
                let age = (entry.updated_ms > 0)
                    .then(|| relative_time(entry.updated_ms / 1000, now_secs));
                let right = match age {
                    Some(age) => {
                        format!("{} ({age})", format_memory(entry.bytes.max(0) as u64))
                    }
                    None => format_memory(entry.bytes.max(0) as u64),
                };
                let tip = format!(
                    "Agent: {}\nNamespace: {}\nCompressed: {}",
                    entry.agent_id,
                    entry.server_key,
                    format_memory(entry.bytes.max(0) as u64),
                );
                paint_bar_list_row(
                    ui,
                    p,
                    &short_id,
                    None,
                    entry.bytes.max(0) as f32 / max_bytes,
                    p.accent_bright,
                    &right,
                    Some(&tip),
                );
            }
            ui.add_space(4.0);
        }
    }
}

fn show_table_scan(ui: &mut Ui, p: &Palette, group_title: &str, scan: &Result<TableScan, String>) {
    ui.add_space(4.0);
    let row_h = ui_row(26.0);
    match scan {
        Ok(TableScan::DbStat(rows)) => {
            let max_bytes = rows.iter().map(|r| r.bytes).max().unwrap_or(1).max(1) as f32;
            let total_bytes: u64 = rows.iter().map(|r| r.bytes).sum();
            egui::Frame::new()
                .inner_margin(egui::Margin { left: 16, right: 16, top: 2, bottom: 2 })
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "Object sizes (dbstat) · {} · {}",
                            plural(rows.len(), "object"),
                            format_memory(total_bytes),
                        ))
                        .font(ui_font(Weight::Medium, 11.5))
                        .color(p.foreground_muted),
                    );
                });
            let paint_row = |ui: &mut Ui, row: &TableSizeRow| {
                let color = if row.kind == "index" {
                    Tone::Info.fill(p)
                } else {
                    Tone::Success.fill(p)
                };
                let right = format!("{} · {} pg", format_memory(row.bytes), row.pages);
                paint_bar_list_row(
                    ui,
                    p,
                    &row.name,
                    Some(&row.kind),
                    row.bytes as f32 / max_bytes,
                    color,
                    &right,
                    Some(&format!(
                        "{} ({})\n{} across {}",
                        row.name,
                        row.kind,
                        format_memory(row.bytes),
                        plural(row.pages as usize, "page"),
                    )),
                );
            };
            if rows.len() > 16 {
                egui::ScrollArea::vertical()
                    .id_salt(("storage_table_scan_dbstat", group_title))
                    .max_height(row_h * 12.0)
                    .show_rows(ui, row_h, rows.len(), |ui, range| {
                        for row in &rows[range] {
                            paint_row(ui, row);
                        }
                    });
            } else {
                for row in rows {
                    paint_row(ui, row);
                }
            }
        }
        Ok(TableScan::RowCounts(rows)) => {
            let max_rows = rows.iter().map(|r| r.rows).max().unwrap_or(1).max(1) as f32;
            egui::Frame::new()
                .inner_margin(egui::Margin { left: 16, right: 16, top: 2, bottom: 2 })
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "Table row counts · {}",
                            plural(rows.len(), "table"),
                        ))
                        .font(ui_font(Weight::Medium, 11.5))
                        .color(p.foreground_muted),
                    );
                });
            let paint_row = |ui: &mut Ui, row: &TableCountRow| {
                paint_bar_list_row(
                    ui,
                    p,
                    &row.name,
                    Some("table"),
                    row.rows as f32 / max_rows,
                    Tone::Success.fill(p),
                    &plural(row.rows as usize, "row"),
                    None,
                );
            };
            if rows.len() > 16 {
                egui::ScrollArea::vertical()
                    .id_salt(("storage_table_scan_rows", group_title))
                    .max_height(row_h * 12.0)
                    .show_rows(ui, row_h, rows.len(), |ui, range| {
                        for row in &rows[range] {
                            paint_row(ui, row);
                        }
                    });
            } else {
                for row in rows {
                    paint_row(ui, row);
                }
            }
        }
        Err(err) => {
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(16, 4))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(format!("Table scan failed: {err}"))
                            .color(Tone::Danger.color(p)),
                    );
                });
        }
    }
    ui.add_space(4.0);
}

fn show_maintenance_banner(ui: &mut Ui, p: &Palette, result: &CompactResult) {
    let (tone, text) = maintenance_text(result);
    let icon = match tone {
        Tone::Danger => Icon::CircleAlert,
        Tone::Warning => Icon::TriangleAlert,
        _ => Icon::CircleCheck,
    };
    notice(ui, p, icon, tone, &text);
}

/// What came of compacting a database, in a sentence or three.
fn maintenance_text(result: &CompactResult) -> (Tone, String) {
    let (target, wal_truncated, sizes, wal_sizes, duration_ms) = match result {
        CompactResult::Ok {
            target,
            wal_truncated,
            before_bytes,
            after_bytes,
            wal_before_bytes,
            wal_after_bytes,
            duration_ms,
        } => (target, *wal_truncated, (*before_bytes, *after_bytes), (*wal_before_bytes, *wal_after_bytes), duration_ms),
        CompactResult::Err { target, error } => {
            return (Tone::Danger, format!("Could not compact the {target}: {error}"));
        }
    };
    let time = duration_ms.map(|ms| format!(" in {}", format_duration_ms(ms))).unwrap_or_default();
    let change = |(before, after): (u64, u64)| {
        let after_text = format_memory(after);
        if after < before {
            format!("went from {} to {after_text}", format_memory(before))
        } else {
            format!("has {after_text}")
        }
    };
    let text = format!("Compacted the {target}{time}. It {}", change(sizes));
    if wal_truncated {
        (Tone::Success, format!("{text}, and its write-ahead log {}.", change(wal_sizes)))
    } else {
        (Tone::Warning, format!("{text}. Something still read its write-ahead log, so that was not emptied."))
    }
}

/// A labelled bar of `segments`, each a share, its colour and its name. The names stand below the bar
/// beside a dot of their colour, before the `note`.
fn paint_segmented_bar(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    right_label: &str,
    segments: &[(f32, Color32, &str)],
    note: &str,
) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(62.0)), Sense::hover());
    let x = rect.left() + 16.0;
    let right = rect.right() - 16.0;
    let y1 = rect.top() + ui_row(17.0);
    let painter = ui.painter();
    let taken = right_text(painter, right, y1, right_label, ui_mono(11.5), p.foreground);
    paint_truncated_text(
        painter,
        x,
        y1,
        (right - x - taken - 12.0).max(0.0),
        label,
        ui_font(Weight::Medium, 12.0),
        p.foreground,
    );

    let bar_top = (rect.top() + ui_row(29.0)).round_to_pixels(ui.pixels_per_point());
    let bar = Rect::from_min_size(Pos2::new(x, bar_top), Vec2::new((right - x).max(1.0), 6.0));
    let square = p.win2k || p.macos9 || p.nextstep;
    if let &[(frac, color, _)] = segments {
        paint_meter(ui, p, bar, frac.clamp(0.0, 1.0), color);
    } else {
        painter.rect_filled(
            bar,
            if square { CornerRadius::ZERO } else { CornerRadius::same(3) },
            neutral_fill(p),
        );
        let mut cursor = bar.left();
        let mut cum_frac = 0.0_f32;
        for &(frac, color, _) in segments {
            let f = frac.clamp(0.0, 1.0);
            if f <= 0.0 || cursor >= bar.right() {
                continue;
            }
            cum_frac = (cum_frac + f).min(1.0);
            let next_x = (bar.left() + bar.width() * cum_frac)
                .round_to_pixels(ui.pixels_per_point())
                .min(bar.right());
            if next_x - cursor >= 1.0 {
                let seg = Rect::from_min_max(
                    Pos2::new(cursor, bar.top()),
                    Pos2::new(next_x, bar.bottom()),
                );
                painter.rect_filled(
                    seg,
                    if square { CornerRadius::ZERO } else { CornerRadius::same(2) },
                    color,
                );
                cursor = seg.right();
            }
        }
    }

    let y2 = rect.top() + ui_row(48.0);
    let mut left = x;
    let text = |left: f32, text: &str| {
        let room = (right - left).max(0.0);
        paint_truncated_text(painter, left, y2, room, text, ui_mono(10.5), p.foreground_muted)
    };
    for &(_, color, name) in segments.iter().filter(|(.., name)| !name.is_empty()) {
        if left + 16.0 > right {
            break;
        }
        painter.circle_filled(Pos2::new(left + 3.0, y2), 3.0, color);
        left += 11.0;
        left += text(left, name) + 14.0;
    }
    if !note.is_empty() && right - left >= 24.0 {
        text(left, note);
    }
}

/// Paints `text` in a row around `cy` so that it ends at `right`. Returns its width.
fn right_text(painter: &egui::Painter, right: f32, cy: f32, text: &str, font: egui::FontId, color: Color32) -> f32 {
    let galley = cached_no_wrap_galley(painter, text, font, color);
    let width = galley.size().x;
    painter.galley(Pos2::new(right - width, row_galley_top(painter, cy, &galley)), galley, color);
    width
}

fn read_source_cols(width: f32) -> (bool, f32, f32, f32, f32) {
    let show_unavail = width >= ui_row(420.0);
    let col_err = if show_unavail { ui_row(84.0) } else { 0.0 };
    let col_miss = col_err + ui_row(64.0);
    let col_hits = col_miss + ui_row(64.0);
    let col_rate = col_hits + ui_row(68.0);
    (show_unavail, col_err, col_miss, col_hits, col_rate)
}

fn paint_read_source_header(ui: &mut Ui, p: &Palette) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(26.0)), Sense::hover());
    let cy = rect.center().y;
    let left = rect.left() + 16.0;
    let right = rect.right() - 16.0;
    let (show_unavail, col_err, col_miss, col_hits, col_rate) = read_source_cols(right - left);
    let font = ui_font(Weight::Medium, 11.0);
    let painter = ui.painter();
    if show_unavail {
        right_text(painter, right, cy, "Unavailable", font.clone(), p.foreground_muted);
    }
    right_text(painter, right - col_err, cy, "Errors", font.clone(), p.foreground_muted);
    right_text(painter, right - col_miss, cy, "Misses", font.clone(), p.foreground_muted);
    right_text(painter, right - col_hits, cy, "Hits", font.clone(), p.foreground_muted);
    let rate_w = right_text(painter, right - col_rate, cy, "Hit rate", font.clone(), p.foreground_muted);
    let name_room = (right - col_rate - rate_w - 12.0 - left).max(0.0);
    paint_truncated_text(painter, left, cy, name_room, "Lookup source", font, p.foreground_muted);
}

fn paint_read_source_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    row: ReadStats,
    bold: bool,
) {
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(30.0)), Sense::hover());
    let cy = rect.center().y;
    let left = rect.left() + 16.0;
    let right = rect.right() - 16.0;
    let (show_unavail, col_err, col_miss, col_hits, col_rate) = read_source_cols(right - left);
    let painter = ui.painter();
    if bold {
        painter.rect_filled(rect, CornerRadius::ZERO, neutral_fill(p).gamma_multiply(0.55));
    }
    let name_font = ui_font(if bold { Weight::SemiBold } else { Weight::Regular }, 12.0);
    let num_font = ui_mono(11.5);
    let total = row.hits.saturating_add(row.misses);
    let hit_frac = if total == 0 {
        0.0
    } else {
        (row.hits as f64 / total as f64) as f32
    };
    let (rate_str, rate_color, rate_fill) = if total == 0 {
        ("-".to_owned(), p.foreground_muted, p.foreground_muted)
    } else {
        let pct = hit_frac * 100.0;
        let tone = if pct >= 80.0 {
            Tone::Success
        } else if pct >= 50.0 {
            Tone::Warning
        } else {
            Tone::Danger
        };
        (format!("{pct:.1}%"), tone.color(p), tone.fill(p))
    };

    let rate_w = right_text(painter, right - col_rate, cy, &rate_str, num_font.clone(), rate_color);
    right_text(painter, right - col_hits, cy, &row.hits.to_string(), num_font.clone(), p.foreground);
    right_text(painter, right - col_miss, cy, &row.misses.to_string(), num_font.clone(), p.foreground_muted);
    let errors = if row.errors > 0 { Tone::Danger.color(p) } else { p.foreground_muted };
    right_text(painter, right - col_err, cy, &row.errors.to_string(), num_font.clone(), errors);
    if show_unavail {
        right_text(painter, right, cy, &row.unavailable.to_string(), num_font, p.foreground_muted);
    }

    // Hit rate bar between name and numeric columns
    let rate_left = right - col_rate - rate_w.max(ui_row(48.0));
    let bar_right = rate_left - 12.0;
    let bar_left = left + ui_row(156.0);
    let name_room = if bar_right - bar_left >= 40.0 {
        let bar = Rect::from_min_size(
            Pos2::new(bar_left, (cy - 2.5).round_to_pixels(ui.pixels_per_point())),
            Vec2::new(bar_right - bar_left, 5.0),
        );
        paint_meter(ui, p, bar, hit_frac, rate_fill);
        (bar_left - left - 10.0).max(0.0)
    } else {
        (rate_left - left - 10.0).max(0.0)
    };
    paint_truncated_text(painter, left, cy, name_room, label, name_font, p.foreground);
}

#[expect(clippy::too_many_arguments)]
fn paint_bar_list_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    kind_tag: Option<&str>,
    frac: f32,
    color: Color32,
    right_label: &str,
    tip: Option<&str>,
) {
    let (rect, slot) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(26.0)), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    if tip.is_some() && ui.rect_contains_pointer(rect) {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, hover_fill(p));
    }
    let cy = rect.center().y;
    let left = rect.left() + 16.0;
    let right = rect.right() - 16.0;
    let painter = ui.painter();

    let r_w = right_text(painter, right, cy, right_label, ui_mono(11.0), p.foreground);
    let r_x = right - r_w;

    let bar_w = ((right - left) * 0.24).clamp(40.0, 120.0);
    // Short figures leave the bars of a list in one column.
    let bar_right = r_x.min(right - ui_row(140.0)) - 10.0;
    let bar_left = bar_right - bar_w;
    let name_limit = if bar_left - left >= 90.0 {
        let bar = Rect::from_min_size(
            Pos2::new(bar_left, (cy - 2.0).round_to_pixels(ui.pixels_per_point())),
            Vec2::new(bar_w, 4.0),
        );
        paint_meter(ui, p, bar, frac.clamp(0.0, 1.0), color);
        bar_left - left - 10.0
    } else {
        (r_x - left - 10.0).max(0.0)
    };

    let mut x = left;
    if let Some(tag) = kind_tag {
        let tone = if tag == "index" {
            Tone::Info
        } else {
            Tone::Neutral
        };
        let w = paint_mini_badge(painter, p, x, cy, tone, tag);
        x += w + 6.0;
    }
    paint_truncated_text(
        painter,
        x,
        cy,
        (name_limit - (x - left)).max(0.0),
        label,
        ui_mono(11.0),
        p.foreground,
    );
    if let Some(tip) = tip {
        text_tooltip(slot, p, tip, ui_mono(11.0));
    }
}

fn paint_disclosure_row(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash,
    title: &str,
    open: bool,
    at_card_bottom: bool,
) -> bool {
    let (_, rect) = ui.allocate_space(Vec2::new(ui.available_width(), ui_row(30.0)));
    let slot = ui
        .interact(rect, ui.scope_id().with(id_salt), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    crate::pane::zone(rect);
    if slot.hovered() {
        let bottom = if open || !at_card_bottom || p.win2k || p.macos9 || p.nextstep {
            0
        } else if p.winxp {
            3
        } else {
            7
        };
        ui.painter().rect_filled(
            rect,
            CornerRadius { nw: 0, ne: 0, sw: bottom, se: bottom },
            hover_fill(p),
        );
    }
    paint_focus_ring(ui, p, rect, &slot);
    slot.widget_info(|| WidgetInfo::selected(Role::DisclosureTriangle, true, open, title));
    let cy = rect.center().y;
    paint_truncated_text(
        ui.painter(),
        rect.left() + 16.0,
        cy,
        (rect.width() - 52.0).max(0.0),
        title,
        ui_font(Weight::Medium, 11.5),
        p.foreground_muted,
    );
    let chev = if open { Icon::ChevronDown } else { Icon::ChevronRight };
    paint_icon(ui, chev, Pos2::new(rect.right() - 20.0, cy), 14.0, p.foreground_muted);
    slot.clicked()
}

fn paint_mini_badge(
    painter: &egui::Painter,
    p: &Palette,
    x: f32,
    cy: f32,
    tone: Tone,
    text: &str,
) -> f32 {
    let fill = tone.badge_fill(p);
    let color = p.status_text(tone.color(p), p.surface1.blend(fill));
    let galley = truncated_galley(painter, text, ui_font(Weight::Medium, 10.0), color, ui_px(120.0));
    let w = (galley.size().x + 10.0).ceil();
    let h = ui_row(16.0);
    let rect = Rect::from_min_size(
        Pos2::new(x, (cy - h * 0.5).round_to_pixels(painter.pixels_per_point())),
        Vec2::new(w, h),
    );
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(4)
    };
    painter.rect_filled(rect, radius, fill);
    let top = row_galley_top(painter, cy, &galley);
    painter.galley(
        Pos2::new(
            (rect.center().x - galley.size().x * 0.5).round_to_pixels(painter.pixels_per_point()),
            top,
        ),
        galley,
        color,
    );
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "hexu-ui-storage-{tag}-{}-{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
        ))
    }

    #[test]
    fn compaction_reclaims_free_pages_and_preserves_cached_entries() {
        let path = temp_db("compact");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE cached_timelines (server_key TEXT, agent_id TEXT, payload BLOB, updated_ms INTEGER);
             INSERT INTO cached_timelines VALUES ('current', 'a1', x'010203', 1000), ('old', 'a2', zeroblob(1048576), 500);
             DELETE FROM cached_timelines WHERE server_key = 'old';",
        )
        .unwrap();

        let before = sqlite_stats(&path, true).unwrap();
        assert!(before.free > 0);
        assert!(compact_cache(&path).unwrap());
        let after = sqlite_stats(&path, true).unwrap();
        let wal = path.with_extension("db-wal");
        assert_eq!(wal.metadata().unwrap().len(), 0);
        drop(conn);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(wal);
        let _ = std::fs::remove_file(path.with_extension("db-shm"));
        assert_eq!(after.free, 0);
        assert!(after.pages < before.pages);
        let cache = after.cache.unwrap();
        assert_eq!((cache.entries, cache.hosts, cache.payload_bytes), (1, 1, 3));
        assert_eq!(cache.namespaces.len(), 1);
        assert_eq!(cache.largest.len(), 1);
        assert_eq!(cache.largest[0].agent_id, "a1");
    }

    #[test]
    fn sqlite_stats_collects_schema_objects_and_versions() {
        let path = temp_db("stats");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "PRAGMA user_version = 7;
             CREATE TABLE schema_versions (module TEXT PRIMARY KEY, min_reader_version INTEGER NOT NULL);
             INSERT INTO schema_versions VALUES ('timeline', 8), ('agent', 4);
             CREATE TABLE items (id INTEGER PRIMARY KEY, val TEXT);
             CREATE INDEX items_val_idx ON items(val);
             INSERT INTO items (val) VALUES ('a'), ('b'), ('c');",
        )
        .unwrap();
        drop(conn);

        let stats = sqlite_stats(&path, false).unwrap();
        assert_eq!(stats.user_version, 7);
        assert_eq!(stats.tables, 2);
        assert_eq!(stats.indexes, 1);
        assert_eq!(
            stats.schema_versions,
            vec![("agent".to_owned(), 4), ("timeline".to_owned(), 8)]
        );
        let scan = scan_tables(&path).unwrap();
        match scan {
            TableScan::DbStat(rows) => assert!(!rows.is_empty()),
            TableScan::RowCounts(rows) => {
                assert_eq!(rows[0].name, "items");
                assert_eq!(rows[0].rows, 3);
            }
        }
        let _ = std::fs::remove_file(&path);
    }

    fn synthetic_group(
        writable_cache: bool,
        db_bytes: u64,
        wal_bytes: u64,
        pages: i64,
        free: i64,
        page_size: i64,
        auto_vacuum: i64,
    ) -> StorageGroup {
        StorageGroup {
            title: if writable_cache { "hexu client" } else { "Daemon" },
            root: PathBuf::from("/tmp"),
            files: Ok(Vec::new()),
            database: PathBuf::from(if writable_cache {
                "/tmp/timeline-cache.db"
            } else {
                "/tmp/paseo.db"
            }),
            db_bytes,
            wal_bytes,
            shm_bytes: 32 * 1024,
            sqlite: Some(Ok(SqliteStats {
                sqlite_version: "3.55.0".to_owned(),
                page_size,
                pages,
                free,
                journal: "wal".to_owned(),
                auto_vacuum,
                synchronous: 1,
                encoding: "UTF-8".to_owned(),
                cache_size: -65536,
                mmap_size: 0,
                secure_delete: 0,
                wal_autocheckpoint: 1000,
                user_version: 4,
                data_version: 1,
                tables: 1,
                indexes: 0,
                views: 0,
                triggers: 0,
                schema_versions: Vec::new(),
                cache: None,
            })),
            writable_cache,
        }
    }

    #[test]
    fn wal_large_requires_minimum_byte_floor_and_sensible_absolute_threshold() {
        // Tiny 32 KB timeline-cache.db with 32 KB+ WAL must never trigger Large WAL.
        let tiny_cache = synthetic_group(true, 32 * 1024, 32 * 1024 + 512, 2, 0, 16_384, 0);
        assert!(!tiny_cache.wal_is_large());
        assert!(!tiny_cache.needs_compaction());

        // Under 4 MiB floor, ratio > 1x still does not trigger.
        let small_cache = synthetic_group(true, 1024 * 1024, 3 * 1024 * 1024, 64, 0, 16_384, 0);
        assert!(!small_cache.wal_is_large());

        // >= 4 MiB WAL and larger than main DB triggers Large WAL.
        let bloated_cache = synthetic_group(true, 2 * 1024 * 1024, 5 * 1024 * 1024, 128, 0, 16_384, 0);
        assert!(bloated_cache.wal_is_large());
        assert!(bloated_cache.needs_compaction());

        // 7.8 GB paseo.db with 32 MiB WAL (below 64 MiB journal_size_limit) is healthy.
        let steady_daemon = synthetic_group(
            false,
            7_800_000_000,
            32 * 1024 * 1024,
            476_074,
            0,
            16_384,
            2,
        );
        assert!(!steady_daemon.wal_is_large());
        assert!(!steady_daemon.needs_compaction());

        // >= 64 MiB WAL on paseo.db triggers Large WAL.
        let bloated_daemon = synthetic_group(
            false,
            7_800_000_000,
            64 * 1024 * 1024,
            476_074,
            0,
            16_384,
            2,
        );
        assert!(bloated_daemon.wal_is_large());
        assert!(bloated_daemon.needs_compaction());
    }

    #[test]
    fn fragmentation_and_daemon_compact_mode_selection() {
        // 50% free of 512 KiB (256 KiB free) is below 1 MiB floor.
        let tiny_frag = synthetic_group(true, 512 * 1024, 0, 32, 16, 16_384, 0);
        assert!(!tiny_frag.is_fragmented());

        // 25% free of 8 MiB (2 MiB free) triggers fragmentation.
        let real_frag = synthetic_group(true, 8 * 1024 * 1024, 0, 512, 128, 16_384, 0);
        assert!(real_frag.is_fragmented());

        // Daemon with Large WAL and 0 free pages uses fast Checkpoint mode.
        let wal_only = synthetic_group(false, 7_800_000_000, 80 * 1024 * 1024, 476_074, 0, 16_384, 2);
        assert_eq!(wal_only.daemon_compact_mode(), DatabaseCompactMode::Checkpoint);

        // Daemon with incremental auto_vacuum and <= 64 MiB free pages uses Checkpoint (incremental_vacuum).
        let inc_small = synthetic_group(false, 100 * 1024 * 1024, 0, 6400, 2000, 16_384, 2);
        assert!(inc_small.is_fragmented());
        assert_eq!(inc_small.daemon_compact_mode(), DatabaseCompactMode::Checkpoint);

        // Daemon with incremental auto_vacuum and > 64 MiB free pages offers full Vacuum.
        let inc_huge = synthetic_group(false, 500 * 1024 * 1024, 0, 32_000, 10_000, 16_384, 2);
        assert!(inc_huge.is_fragmented());
        assert_eq!(inc_huge.daemon_compact_mode(), DatabaseCompactMode::Vacuum);

        // Daemon with auto_vacuum = none and fragmented pages offers full Vacuum.
        let no_autovac = synthetic_group(false, 100 * 1024 * 1024, 0, 6400, 2000, 16_384, 0);
        assert!(no_autovac.is_fragmented());
        assert_eq!(no_autovac.daemon_compact_mode(), DatabaseCompactMode::Vacuum);

        // Feature gate: older daemon cannot compact paseo.db, newer daemon can.
        assert!(!wal_only.can_compact(false));
        assert!(wal_only.can_compact(true));
        assert!(real_frag.can_compact(false));
    }

    #[test]
    fn the_result_of_compacting_is_told_in_sentences() {
        const MB: u64 = 1024 * 1024;
        let done = |after_bytes, wal_truncated| CompactResult::Ok {
            target: "timeline cache",
            wal_truncated,
            before_bytes: 12 * MB,
            after_bytes,
            wal_before_bytes: 4 * MB,
            wal_after_bytes: 0,
            duration_ms: Some(1200),
        };
        let (tone, text) = maintenance_text(&done(8 * MB, true));
        assert!(matches!(tone, Tone::Success));
        assert_eq!(
            text,
            "Compacted the timeline cache in 1.20s. It went from 12 MB to 8 MB, and its write-ahead log went from 4 MB to 0 KB."
        );
        let (tone, text) = maintenance_text(&done(12 * MB, false));
        assert!(matches!(tone, Tone::Warning));
        assert!(text.contains("It has 12 MB. Something still read"), "{text}");
    }

    #[test]
    fn activity_series_cache_hits_on_unchanged_inputs_and_invalidates_on_change() {
        let mut page = StoragePage::default();
        page.history.push_back(DbPerfSample { total_bytes: 1024, hits_delta: 4, misses_delta: 1 });
        page.history.push_back(DbPerfSample { total_bytes: 1024, hits_delta: 8, misses_delta: 2 });
        page.rev = 1;

        page.ensure_activity_series();
        assert_eq!(page.cached_activity.rebuilds, 1);
        assert!(page.cached_activity.has_activity);
        assert_eq!(page.cached_activity.hits, vec![4.0, 8.0]);

        // Unchanged revision and history length must hit the cache.
        page.ensure_activity_series();
        assert_eq!(page.cached_activity.rebuilds, 1);

        // New sample with bumped revision invalidates and rebuilds.
        page.history.push_back(DbPerfSample { total_bytes: 2048, hits_delta: 12, misses_delta: 0 });
        page.rev = 2;
        page.ensure_activity_series();
        assert_eq!(page.cached_activity.rebuilds, 2);
        assert_eq!(page.cached_activity.hits, vec![4.0, 8.0, 12.0]);
    }
}
