use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use bevy::prelude::*;
use rusqlite::{Connection, params};

use crate::player_camera::MouseSensitivity;
use crate::scenario_runtime::{RunCompleted, tick_run_timer};

/// Storage target for [`ScoreDbPlugin`].
#[derive(Debug, Clone)]
enum ScoreDbStorage {
    File(PathBuf),
    InMemory,
}

/// Plugin managing local SQLite score persistence (`data/scores.db`), auto-saving
/// completed runs, detecting new Personal Bests, and keeping an in-memory PB cache.
pub struct ScoreDbPlugin {
    storage: ScoreDbStorage,
}

impl Default for ScoreDbPlugin {
    fn default() -> Self {
        Self {
            storage: ScoreDbStorage::File(default_scores_db_path()),
        }
    }
}

#[allow(dead_code)]
impl ScoreDbPlugin {
    pub fn with_path(path: impl Into<PathBuf>) -> Self {
        Self {
            storage: ScoreDbStorage::File(path.into()),
        }
    }

    pub fn in_memory() -> Self {
        Self {
            storage: ScoreDbStorage::InMemory,
        }
    }
}

impl Plugin for ScoreDbPlugin {
    fn build(&self, app: &mut App) {
        let db = match &self.storage {
            ScoreDbStorage::File(path) => match ScoreDb::open_file(path) {
                Ok(db) => {
                    info!(
                        "Opened score database at {} ({} cached PBs)",
                        path.display(),
                        db.personal_bests.len()
                    );
                    db
                }
                Err(err) => {
                    error!(
                        "Failed to open score database at {} ({err}); falling back to in-memory SQLite",
                        path.display()
                    );
                    ScoreDb::open_in_memory()
                        .expect("in-memory SQLite fallback should always initialize")
                }
            },
            ScoreDbStorage::InMemory => ScoreDb::open_in_memory()
                .expect("in-memory SQLite database should always initialize"),
        };

        app.add_message::<NewPersonalBest>()
            .insert_resource(db)
            .add_systems(Update, auto_save_completed_runs.after(tick_run_timer));
    }
}

/// Cross-platform default path for the local SQLite database (`data/scores.db`).
pub fn default_scores_db_path() -> PathBuf {
    PathBuf::from("data").join("scores.db")
}

/// Message emitted whenever a completed run beats the player's previous Personal Best.
#[derive(Message, Debug, Clone)]
#[allow(dead_code)]
pub struct NewPersonalBest {
    pub scenario_name: String,
    pub previous_pb: Option<f32>,
    pub new_pb: f32,
}

/// Input payload describing a single completed scenario run.
#[derive(Debug, Clone)]
pub struct RunRecord {
    pub scenario_name: String,
    pub score: f32,
    pub accuracy: f32,
    pub shots_fired: u32,
    pub shots_hit: u32,
    pub cm_per_360: f32,
    pub dpi: f32,
    pub played_at: Option<String>,
}

/// Persisted row returned from SQLite history queries.
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub struct StoredRun {
    pub id: i64,
    pub scenario_name: String,
    pub score: f32,
    pub accuracy: f32,
    pub shots_fired: u32,
    pub shots_hit: u32,
    pub cm_per_360: f32,
    pub dpi: f32,
    pub played_at: String,
}

/// Result returned when recording a completed run into [`ScoreDb`].
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedRunOutcome {
    pub row_id: i64,
    pub is_new_pb: bool,
    pub previous_pb: Option<f32>,
    pub new_pb: f32,
}

/// Local-first SQLite score database resource with an in-memory `HashMap<String, f32>`
/// personal-best cache for instant UI lookups.
#[derive(Resource)]
pub struct ScoreDb {
    conn: Mutex<Connection>,
    personal_bests: HashMap<String, f32>,
    last_outcome: Option<RecordedRunOutcome>,
}

#[allow(dead_code)]
impl ScoreDb {
    /// Opens or creates a SQLite score database on disk (creating parent directories if needed).
    pub fn open_file(path: &Path) -> Result<Self, rusqlite::Error> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(err) = fs::create_dir_all(parent)
        {
            warn!(
                "Could not create database directory {}: {err}",
                parent.display()
            );
        }
        let conn = Connection::open(path)?;
        // WAL mode improves concurrent read/write safety and durability for local desktop apps.
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        Self::from_connection(conn)
    }

    /// Opens an ephemeral in-memory SQLite database (`:memory:`), ideal for unit tests.
    pub fn open_in_memory() -> Result<Self, rusqlite::Error> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> Result<Self, rusqlite::Error> {
        init_schema(&conn)?;
        let personal_bests = load_personal_bests(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            personal_bests,
            last_outcome: None,
        })
    }

    /// Instant in-memory PB lookup for a scenario name.
    pub fn personal_best(&self, scenario_name: &str) -> Option<f32> {
        self.personal_bests.get(scenario_name).copied()
    }

    /// Borrow the full in-memory PB map (`scenario_name -> best_score`), ready to pass
    /// directly to [`crate::benchmarks::evaluate_difficulty`].
    pub fn personal_bests(&self) -> &HashMap<String, f32> {
        &self.personal_bests
    }

    /// Outcome of the most recently recorded run (if any).
    pub fn last_outcome(&self) -> Option<&RecordedRunOutcome> {
        self.last_outcome.as_ref()
    }

    /// Inserts a completed run into SQLite, detects whether it set a new Personal Best,
    /// and immediately refreshes the in-memory PB cache.
    pub fn record_run(
        &mut self,
        record: &RunRecord,
    ) -> Result<RecordedRunOutcome, rusqlite::Error> {
        let played_at = record
            .played_at
            .clone()
            .unwrap_or_else(utc_timestamp_now_iso8601);

        let row_id = {
            let conn = self.conn.lock().expect("score db mutex poisoned");
            conn.execute(
                "INSERT INTO runs (
                    scenario_name,
                    score,
                    accuracy,
                    shots_fired,
                    shots_hit,
                    cm_per_360,
                    dpi,
                    played_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    record.scenario_name,
                    record.score as f64,
                    record.accuracy as f64,
                    record.shots_fired as i64,
                    record.shots_hit as i64,
                    record.cm_per_360 as f64,
                    record.dpi as f64,
                    played_at,
                ],
            )?;
            conn.last_insert_rowid()
        };

        let previous_pb = self.personal_bests.get(&record.scenario_name).copied();
        let is_new_pb = match previous_pb {
            Some(prev) => record.score > prev,
            None => record.score > 0.0,
        };

        let new_pb = match previous_pb {
            Some(prev) => prev.max(record.score),
            None => record.score,
        };

        if previous_pb.is_none_or(|prev| record.score > prev) {
            self.personal_bests
                .insert(record.scenario_name.clone(), record.score);
        }

        let outcome = RecordedRunOutcome {
            row_id,
            is_new_pb,
            previous_pb,
            new_pb,
        };
        self.last_outcome = Some(outcome.clone());
        Ok(outcome)
    }

    /// Fetches up to `limit` most recent runs for `scenario_name` (newest first).
    pub fn recent_runs(
        &self,
        scenario_name: &str,
        limit: usize,
    ) -> Result<Vec<StoredRun>, rusqlite::Error> {
        let conn = self.conn.lock().expect("score db mutex poisoned");
        let mut stmt = conn.prepare(
            "SELECT id, scenario_name, score, accuracy, shots_fired, shots_hit, cm_per_360, dpi, played_at
             FROM runs
             WHERE scenario_name = ?1
             ORDER BY id DESC
             LIMIT ?2",
        )?;

        let rows = stmt.query_map(params![scenario_name, limit as i64], |row| {
            Ok(StoredRun {
                id: row.get(0)?,
                scenario_name: row.get(1)?,
                score: row.get::<_, f64>(2)? as f32,
                accuracy: row.get::<_, f64>(3)? as f32,
                shots_fired: row.get::<_, i64>(4)?.max(0) as u32,
                shots_hit: row.get::<_, i64>(5)?.max(0) as u32,
                cm_per_360: row.get::<_, f64>(6)? as f32,
                dpi: row.get::<_, f64>(7)? as f32,
                played_at: row.get(8)?,
            })
        })?;

        rows.collect()
    }

    /// Returns total number of persisted runs across all scenarios.
    pub fn total_run_count(&self) -> Result<usize, rusqlite::Error> {
        let conn = self.conn.lock().expect("score db mutex poisoned");
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM runs", [], |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }
}

fn init_schema(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS runs (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            scenario_name TEXT NOT NULL,
            score REAL NOT NULL,
            accuracy REAL NOT NULL,
            shots_fired INTEGER NOT NULL,
            shots_hit INTEGER NOT NULL,
            cm_per_360 REAL NOT NULL,
            dpi REAL NOT NULL,
            played_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_runs_scenario_score
            ON runs (scenario_name, score DESC);
        CREATE INDEX IF NOT EXISTS idx_runs_played_at
            ON runs (played_at DESC);",
    )
}

fn load_personal_bests(conn: &Connection) -> Result<HashMap<String, f32>, rusqlite::Error> {
    let mut stmt =
        conn.prepare("SELECT scenario_name, MAX(score) FROM runs GROUP BY scenario_name")?;
    let rows = stmt.query_map([], |row| {
        let name: String = row.get(0)?;
        let score: f64 = row.get(1)?;
        Ok((name, score as f32))
    })?;

    let mut map = HashMap::new();
    for entry in rows {
        let (name, score) = entry?;
        map.insert(name, score);
    }
    Ok(map)
}

/// System that listens for [`RunCompleted`] messages, persists each run to SQLite,
/// updates the in-memory PB map, and emits [`NewPersonalBest`] when beaten.
fn auto_save_completed_runs(
    mut completed_runs: MessageReader<RunCompleted>,
    sensitivity: Option<Res<MouseSensitivity>>,
    mut score_db: ResMut<ScoreDb>,
    mut pb_writer: MessageWriter<NewPersonalBest>,
) {
    let sens = sensitivity.as_deref().copied().unwrap_or_default();

    for run in completed_runs.read() {
        let record = RunRecord {
            scenario_name: run.scenario_name.clone(),
            score: run.score,
            accuracy: run.accuracy,
            shots_fired: run.shots_fired,
            shots_hit: run.shots_hit,
            cm_per_360: sens.cm_per_360,
            dpi: sens.dpi,
            played_at: None,
        };

        match score_db.record_run(&record) {
            Ok(outcome) => {
                if outcome.is_new_pb {
                    info!(
                        "New PB on '{}': {:.1} (previous: {:?})",
                        run.scenario_name, outcome.new_pb, outcome.previous_pb
                    );
                    pb_writer.write(NewPersonalBest {
                        scenario_name: run.scenario_name.clone(),
                        previous_pb: outcome.previous_pb,
                        new_pb: outcome.new_pb,
                    });
                } else {
                    info!(
                        "Saved run on '{}': score={:.1}, accuracy={:.1}% (PB: {:.1})",
                        run.scenario_name, run.score, run.accuracy, outcome.new_pb
                    );
                }
            }
            Err(err) => {
                error!(
                    "Failed to save completed run for '{}': {err}",
                    run.scenario_name
                );
            }
        }
    }
}

/// Formats the current UTC wall-clock time as an ISO-8601 / RFC-3339 string (`YYYY-MM-DDTHH:MM:SSZ`)
/// without requiring external date/time crates.
fn utc_timestamp_now_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format_unix_secs_utc(secs)
}

fn format_unix_secs_utc(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let secs_of_day = unix_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Civil-from-days algorithm (Howard Hinnant, public domain).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record(scenario: &str, score: f32) -> RunRecord {
        RunRecord {
            scenario_name: scenario.to_string(),
            score,
            accuracy: 87.5,
            shots_fired: 40,
            shots_hit: 35,
            cm_per_360: 32.0,
            dpi: 1600.0,
            played_at: Some("2026-11-30T12:00:00Z".to_string()),
        }
    }

    #[test]
    fn in_memory_score_db_records_runs_and_detects_pbs() {
        let mut db = ScoreDb::open_in_memory().expect("open :memory: sqlite");
        assert_eq!(db.personal_best("VT Pasu Novice S5"), None);
        assert_eq!(db.total_run_count().unwrap(), 0);

        // First positive score sets a new PB
        let first = db
            .record_run(&sample_record("VT Pasu Novice S5", 620.0))
            .expect("insert first run");
        assert!(first.is_new_pb);
        assert_eq!(first.previous_pb, None);
        assert!((first.new_pb - 620.0).abs() < 1e-5);
        assert_eq!(db.personal_best("VT Pasu Novice S5"), Some(620.0));

        // Lower score is saved to history but does not beat PB
        let lower = db
            .record_run(&sample_record("VT Pasu Novice S5", 590.0))
            .expect("insert lower run");
        assert!(!lower.is_new_pb);
        assert_eq!(lower.previous_pb, Some(620.0));
        assert!((lower.new_pb - 620.0).abs() < 1e-5);
        assert_eq!(db.personal_best("VT Pasu Novice S5"), Some(620.0));

        // Tied score does not count as a new PB
        let tied = db
            .record_run(&sample_record("VT Pasu Novice S5", 620.0))
            .expect("insert tied run");
        assert!(!tied.is_new_pb);

        // Higher score beats PB and updates in-memory map
        let higher = db
            .record_run(&sample_record("VT Pasu Novice S5", 715.5))
            .expect("insert higher run");
        assert!(higher.is_new_pb);
        assert_eq!(higher.previous_pb, Some(620.0));
        assert!((higher.new_pb - 715.5).abs() < 1e-5);
        assert_eq!(db.personal_best("VT Pasu Novice S5"), Some(715.5));

        // Verify all 4 runs persisted and ordered newest-first
        assert_eq!(db.total_run_count().unwrap(), 4);
        let history = db.recent_runs("VT Pasu Novice S5", 10).unwrap();
        assert_eq!(history.len(), 4);
        assert!((history[0].score - 715.5).abs() < 1e-5);
        assert_eq!(history[0].shots_fired, 40);
        assert_eq!(history[0].shots_hit, 35);
        assert!((history[0].cm_per_360 - 32.0).abs() < 1e-5);
        assert!((history[0].dpi - 1600.0).abs() < 1e-5);
        assert_eq!(history[0].played_at, "2026-11-30T12:00:00Z");
    }

    #[test]
    fn zero_score_first_run_does_not_flag_new_pb() {
        let mut db = ScoreDb::open_in_memory().unwrap();
        let outcome = db
            .record_run(&sample_record("Smoothsphere Viscose Easier", 0.0))
            .unwrap();
        assert!(!outcome.is_new_pb);
        assert_eq!(db.personal_best("Smoothsphere Viscose Easier"), Some(0.0));

        let next = db
            .record_run(&sample_record("Smoothsphere Viscose Easier", 5500.0))
            .unwrap();
        assert!(next.is_new_pb);
        assert_eq!(next.previous_pb, Some(0.0));
        assert_eq!(
            db.personal_best("Smoothsphere Viscose Easier"),
            Some(5500.0)
        );
    }

    #[test]
    fn unix_epoch_formatting_matches_rfc3339() {
        assert_eq!(format_unix_secs_utc(0), "1970-01-01T00:00:00Z");
        // 2026-11-30T00:00:00Z = 1796000000? Let's test a known exact UTC date:
        // 2024-02-29T13:45:09Z (leap day) = 1709214309
        assert_eq!(format_unix_secs_utc(1_709_214_309), "2024-02-29T13:45:09Z");
    }
}
