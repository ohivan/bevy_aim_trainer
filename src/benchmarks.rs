use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

pub const DEFAULT_BENCHMARKS_DIR: &str = "benchmarks";
pub const UNRANKED_NAME: &str = "Unranked";
pub const UNRANKED_COLOR: &str = "#71717a";

/// Plugin that loads local benchmark JSON packs from `benchmarks/` into the
/// [`BenchmarkRegistry`] resource on startup.
pub struct BenchmarksPlugin {
    dir: PathBuf,
}

impl Default for BenchmarksPlugin {
    fn default() -> Self {
        Self {
            dir: PathBuf::from(DEFAULT_BENCHMARKS_DIR),
        }
    }
}

#[allow(dead_code)]
impl BenchmarksPlugin {
    pub fn from_dir(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }
}

impl Plugin for BenchmarksPlugin {
    fn build(&self, app: &mut App) {
        let registry = BenchmarkRegistry::load_from_dir(&self.dir);
        info!(
            "Loaded {} local benchmark pack(s) from {}",
            registry.packs.len(),
            self.dir.display()
        );
        app.insert_resource(registry);
    }
}

/// Rank calculation rule stored in each benchmark JSON pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RankCalculation {
    /// Subcategory rank = best scenario in each subcategory; overall rank = minimum subcategory rank.
    #[default]
    Basic,
    /// Every scenario in the difficulty must meet the rank threshold (minimum across all scenarios).
    Complete,
    /// Harmonic mean of per-subcategory best scenario energies compared against rank energy thresholds.
    Harmonic,
    /// Arithmetic mean of scenario energies compared against rank energy thresholds.
    Energy,
    /// Overall rank determined by the top-N highest ranked scenarios.
    TopN,
}

impl<'de> Deserialize<'de> for RankCalculation {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        let normalized = raw.trim().to_ascii_lowercase();
        let rule = match normalized.as_str() {
            "basic" => Self::Basic,
            "complete" => Self::Complete,
            "harmonic"
            | "vt-energy"
            | "generic-energy"
            | "generic-energy-uncapped"
            | "val-energy"
            | "grit-energy"
            | "realm-energy"
            | "good-energy" => Self::Harmonic,
            "energy" | "generic-energy-alt" => Self::Energy,
            "top_n" | "top-n" | "selectable-top-n" => Self::TopN,
            _ => Self::Basic,
        };
        Ok(rule)
    }
}

fn default_schema_version() -> u32 {
    1
}

/// Full definition of a benchmark pack loaded from `benchmarks/<id>.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkPack {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub abbreviation: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub spreadsheet_url: Option<String>,
    #[serde(default)]
    pub date_added: Option<String>,
    #[serde(default)]
    pub last_updated: Option<String>,
    #[serde(default)]
    pub rank_calculation: RankCalculation,
    #[serde(default)]
    pub source_rank_calculation: Option<String>,
    #[serde(default)]
    pub difficulties: Vec<BenchmarkDifficulty>,
}

/// One difficulty tab inside a [`BenchmarkPack`] (e.g. Easier / Medium / Hard / Expert,
/// or Novice / Intermediate / Advanced).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkDifficulty {
    pub name: String,
    #[serde(default)]
    pub kovaaks_benchmark_id: Option<u64>,
    #[serde(default)]
    pub sharecode: Option<String>,
    #[serde(default)]
    pub ranks: Vec<RankTier>,
    #[serde(default)]
    pub energy_lower_offset: Option<f32>,
    #[serde(default)]
    pub uncapped_energy: bool,
    #[serde(default)]
    pub scenario_selection: Option<ScenarioSelectionConfig>,
    #[serde(default)]
    pub categories: Vec<BenchmarkCategory>,
}

/// A rank tier column header (name, hex color, and optional energy threshold).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankTier {
    pub name: String,
    pub color: String,
    #[serde(default)]
    pub energy_threshold: Option<f32>,
}

/// Optional top-N scenario selection rules (e.g. `selectable-top-n` packs).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScenarioSelectionConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub select_count: usize,
    #[serde(default)]
    pub base_rank_score_count: usize,
    #[serde(default)]
    pub full_pool_rank_score_count: Option<usize>,
    #[serde(default)]
    pub min_per_category: usize,
    #[serde(default)]
    pub min_per_subcategory: usize,
}

/// High-level benchmark category (e.g. Clicking, Tracking, Switching, Control Tracking).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkCategory {
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub subcategories: Vec<BenchmarkSubcategory>,
}

/// Subcategory grouping scenarios within a [`BenchmarkCategory`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkSubcategory {
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub scenarios: Vec<BenchmarkScenario>,
}

/// Individual benchmark scenario entry and its ordered score thresholds per rank tier.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkScenario {
    pub name: String,
    #[serde(default)]
    pub leaderboard_id: Option<u64>,
    #[serde(default)]
    pub thresholds: Vec<f32>,
}

/// Loaded collection of all local benchmark JSON packs.
#[derive(Resource, Debug, Default, Clone)]
pub struct BenchmarkRegistry {
    packs: Vec<BenchmarkPack>,
}

#[allow(dead_code)]
impl BenchmarkRegistry {
    /// Loads every valid `*.json` benchmark pack from `dir` (skipping `index.json` and
    /// `example.json`). Missing or empty directories return an empty registry without panicking.
    pub fn load_from_dir(dir: &Path) -> Self {
        let Ok(entries) = fs::read_dir(dir) else {
            return Self::default();
        };

        let mut json_paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .filter(|path| {
                let file_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                !file_name.eq_ignore_ascii_case("index.json")
                    && !file_name.eq_ignore_ascii_case("example.json")
            })
            .collect();

        json_paths.sort();

        let mut packs = Vec::with_capacity(json_paths.len());
        for path in json_paths {
            match BenchmarkPack::load_from_file(&path) {
                Ok(pack) => packs.push(pack),
                Err(err) => {
                    warn!("Skipping invalid benchmark pack {}: {err}", path.display());
                }
            }
        }

        packs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        Self { packs }
    }

    pub fn from_packs(packs: Vec<BenchmarkPack>) -> Self {
        Self { packs }
    }

    pub fn packs(&self) -> &[BenchmarkPack] {
        &self.packs
    }

    pub fn is_empty(&self) -> bool {
        self.packs.is_empty()
    }

    pub fn len(&self) -> usize {
        self.packs.len()
    }

    pub fn get_by_id(&self, id: &str) -> Option<&BenchmarkPack> {
        self.packs.iter().find(|p| p.id == id)
    }

    pub fn get_by_name(&self, name: &str) -> Option<&BenchmarkPack> {
        self.packs
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
    }
}

#[allow(dead_code)]
impl BenchmarkPack {
    pub fn load_from_file(path: &Path) -> Result<Self, String> {
        let contents = fs::read_to_string(path)
            .map_err(|e| format!("failed reading {}: {e}", path.display()))?;
        Self::from_json_str(&contents)
    }

    pub fn from_json_str(json: &str) -> Result<Self, String> {
        serde_json::from_str(json).map_err(|e| format!("JSON parse error: {e}"))
    }

    pub fn difficulty(&self, name: &str) -> Option<&BenchmarkDifficulty> {
        self.difficulties
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case(name))
    }

    /// Evaluates player personal bests against a specific difficulty tab using this
    /// pack's configured [`RankCalculation`] rule.
    pub fn evaluate_difficulty(
        &self,
        difficulty: &BenchmarkDifficulty,
        personal_bests: &HashMap<String, f32>,
    ) -> DifficultyEvaluation {
        evaluate_difficulty(self.rank_calculation, difficulty, personal_bests)
    }
}

#[allow(dead_code)]
impl BenchmarkDifficulty {
    /// Returns the ordered energy threshold for each rank tier (`100.0, 200.0, ...` fallback).
    pub fn rank_energy_thresholds(&self) -> Vec<f32> {
        self.ranks
            .iter()
            .enumerate()
            .map(|(i, tier)| tier.energy_threshold.unwrap_or((i as f32 + 1.0) * 100.0))
            .collect()
    }

    /// Lower energy offset below rank 1 (`0.0` for Novice/single-tier, `100.0` for higher tiers).
    pub fn resolved_energy_lower_offset(&self) -> f32 {
        if let Some(offset) = self.energy_lower_offset {
            return offset;
        }
        let first = self
            .ranks
            .first()
            .and_then(|r| r.energy_threshold)
            .unwrap_or(100.0);
        if first > 100.0 { 100.0 } else { 0.0 }
    }

    /// Total scenario count across all categories and subcategories in this difficulty.
    pub fn total_scenarios(&self) -> usize {
        self.categories
            .iter()
            .flat_map(|c| c.subcategories.iter())
            .map(|s| s.scenarios.len())
            .sum()
    }
}

/// Interpolated progress for a single scenario across its rank threshold columns.
#[derive(Debug, Clone, PartialEq)]
pub struct ScenarioProgress {
    pub scenario_name: String,
    pub score: f32,
    /// `0` = Unranked, `1..=thresholds.len()` = achieved rank tier.
    pub base_rank: usize,
    pub rank_name: String,
    pub rank_color: String,
    /// Continuous rank index (`0.0..=thresholds.len()` when capped, or above when over-maxed).
    pub precise_rank: f32,
    /// Fractional progress (`0.0..=1.0`) toward the next rank threshold (`1.0` when maxed).
    pub progress_to_next: f32,
    /// Per-column fractional fill (`0.0..=1.0`) for each rank threshold column.
    pub column_fills: Vec<f32>,
    /// Computed scenario energy on the difficulty's energy scale.
    pub energy: f32,
}

/// Evaluated progress for a single subcategory.
#[derive(Debug, Clone, PartialEq)]
pub struct SubcategoryEvaluation {
    pub name: String,
    pub best_rank: usize,
    pub best_precise_rank: f32,
    pub energy: f32,
    pub scenarios: Vec<ScenarioProgress>,
}

/// Evaluated progress for a single category.
#[derive(Debug, Clone, PartialEq)]
pub struct CategoryEvaluation {
    pub name: String,
    pub subcategories: Vec<SubcategoryEvaluation>,
}

/// Complete local evaluation of a player's PBs for one [`BenchmarkDifficulty`].
#[derive(Debug, Clone, PartialEq)]
pub struct DifficultyEvaluation {
    pub difficulty_name: String,
    pub calculation: RankCalculation,
    /// `0` = Unranked, `1..=ranks.len()` = achieved overall rank.
    pub overall_rank: usize,
    pub overall_rank_name: String,
    pub overall_rank_color: String,
    /// Overall energy score (populated for `Harmonic` and `Energy` calculations).
    pub energy: Option<f32>,
    /// Fractional progress (`0.0..=1.0`) toward the next overall rank.
    pub progress_to_next_rank: f32,
    pub categories: Vec<CategoryEvaluation>,
}

/// Computes fractional progress fills (`0.0..=1.0`) for each rank threshold column.
///
/// - Column `0` interpolates from `0.0` to `thresholds[0]`.
/// - Column `i > 0` interpolates from `thresholds[i - 1]` to `thresholds[i]`.
pub fn interpolate_threshold_columns(score: f32, thresholds: &[f32]) -> Vec<f32> {
    if thresholds.is_empty() {
        return Vec::new();
    }
    let clamped_score = if score.is_finite() && score > 0.0 {
        score
    } else {
        0.0
    };

    let mut fills = Vec::with_capacity(thresholds.len());
    let mut prev = 0.0_f32;
    for &threshold in thresholds {
        let span = threshold - prev;
        let fill = if !threshold.is_finite() || span <= 0.0 {
            if clamped_score >= threshold && threshold > 0.0 {
                1.0
            } else {
                0.0
            }
        } else {
            ((clamped_score - prev) / span).clamp(0.0, 1.0)
        };
        fills.push(fill);
        prev = threshold;
    }
    fills
}

/// Evaluates a single scenario's score against ordered `thresholds` and rank tiers.
pub fn evaluate_scenario(
    scenario_name: &str,
    score: f32,
    thresholds: &[f32],
    ranks: &[RankTier],
    energy_thresholds: &[f32],
    energy_lower_offset: f32,
    uncapped_energy: bool,
) -> ScenarioProgress {
    let valid_score = if score.is_finite() && score > 0.0 {
        score
    } else {
        0.0
    };

    let column_fills = interpolate_threshold_columns(valid_score, thresholds);

    if thresholds.is_empty() || valid_score <= 0.0 {
        return ScenarioProgress {
            scenario_name: scenario_name.to_string(),
            score: valid_score,
            base_rank: 0,
            rank_name: UNRANKED_NAME.to_string(),
            rank_color: UNRANKED_COLOR.to_string(),
            precise_rank: 0.0,
            progress_to_next: 0.0,
            column_fills,
            energy: 0.0,
        };
    }

    let mut base_rank = 0usize;
    for (idx, &threshold) in thresholds.iter().enumerate().rev() {
        if valid_score >= threshold {
            base_rank = idx + 1;
            break;
        }
    }

    let (precise_rank, progress_to_next) = if base_rank == 0 {
        let first = thresholds[0];
        let frac = if first > 0.0 {
            (valid_score / first).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (frac, frac)
    } else if base_rank >= thresholds.len() {
        let last = thresholds[thresholds.len() - 1];
        let prev = if thresholds.len() > 1 {
            thresholds[thresholds.len() - 2]
        } else {
            0.0
        };
        let step = (last - prev).abs().max(1.0);
        let over = ((valid_score - last) / step).max(0.0);
        (base_rank as f32 + over, 1.0)
    } else {
        let lower = thresholds[base_rank - 1];
        let upper = thresholds[base_rank];
        let span = upper - lower;
        let frac = if span > 0.0 {
            ((valid_score - lower) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (base_rank as f32 + frac, frac)
    };

    let energy = compute_scenario_energy(
        valid_score,
        base_rank,
        precise_rank,
        thresholds,
        energy_thresholds,
        energy_lower_offset,
        uncapped_energy,
    );

    let (rank_name, rank_color) = rank_display(base_rank, ranks);

    ScenarioProgress {
        scenario_name: scenario_name.to_string(),
        score: valid_score,
        base_rank,
        rank_name,
        rank_color,
        precise_rank,
        progress_to_next,
        column_fills,
        energy,
    }
}

fn compute_scenario_energy(
    score: f32,
    base_rank: usize,
    precise_rank: f32,
    thresholds: &[f32],
    energy_thresholds: &[f32],
    lower_offset: f32,
    uncapped: bool,
) -> f32 {
    if score <= 0.0 || thresholds.is_empty() || energy_thresholds.is_empty() {
        return 0.0;
    }

    let count = energy_thresholds.len();
    let e_first = energy_thresholds[0];
    let e_floor = (e_first - lower_offset).max(0.0);
    let e_last = energy_thresholds[count - 1];
    let e_step = if count >= 2 {
        (e_last - energy_thresholds[count - 2]).abs().max(1.0)
    } else {
        100.0
    };

    let raw_energy = if base_rank == 0 {
        // Below first rank threshold: interpolate from 0 -> e_floor -> e_first matching evxl.app
        if thresholds.len() >= 2 && lower_offset > 0.0 {
            let t0 = thresholds[0];
            let step = (thresholds[1] - t0).abs();
            let virtual_floor = (t0 - step).max(0.0);
            if virtual_floor > 0.0 && score < virtual_floor {
                (score / virtual_floor) * e_floor
            } else if t0 > virtual_floor {
                e_floor + ((score - virtual_floor) / (t0 - virtual_floor)) * (e_first - e_floor)
            } else {
                e_first * (score / t0.max(1.0)).clamp(0.0, 1.0)
            }
        } else {
            let t0 = thresholds[0];
            if t0 > 0.0 {
                (score / t0).clamp(0.0, 1.0) * e_first
            } else {
                0.0
            }
        }
    } else if base_rank < count {
        let lower_e = energy_thresholds[base_rank - 1];
        let upper_e = energy_thresholds[base_rank];
        let frac = (precise_rank - base_rank as f32).clamp(0.0, 1.0);
        lower_e + frac * (upper_e - lower_e)
    } else {
        // At or above highest rank threshold
        let over_ranks = (precise_rank - count as f32).max(0.0);
        let capped_over = if uncapped {
            over_ranks
        } else {
            over_ranks.min(1.0)
        };
        e_last + capped_over * e_step
    };

    raw_energy.max(0.0).trunc()
}

fn rank_display(rank_index: usize, ranks: &[RankTier]) -> (String, String) {
    if rank_index == 0 {
        return (UNRANKED_NAME.to_string(), UNRANKED_COLOR.to_string());
    }
    if let Some(tier) = ranks.get(rank_index - 1) {
        (tier.name.clone(), tier.color.clone())
    } else if let Some(last) = ranks.last() {
        (last.name.clone(), last.color.clone())
    } else {
        (format!("Rank {rank_index}"), UNRANKED_COLOR.to_string())
    }
}

fn rank_and_progress_from_energy(energy: f32, energy_thresholds: &[f32]) -> (usize, f32) {
    if energy_thresholds.is_empty() || energy <= 0.0 {
        return (0, 0.0);
    }

    let mut rank = 0usize;
    for (idx, &threshold) in energy_thresholds.iter().enumerate().rev() {
        if energy >= threshold {
            rank = idx + 1;
            break;
        }
    }

    let progress = if rank == 0 {
        let first = energy_thresholds[0];
        if first > 0.0 {
            (energy / first).clamp(0.0, 1.0)
        } else {
            0.0
        }
    } else if rank >= energy_thresholds.len() {
        1.0
    } else {
        let lower = energy_thresholds[rank - 1];
        let upper = energy_thresholds[rank];
        let span = upper - lower;
        if span > 0.0 {
            ((energy - lower) / span).clamp(0.0, 1.0)
        } else {
            0.0
        }
    };

    (rank, progress)
}

/// Evaluates all scenarios, subcategories, and overall rank for a [`BenchmarkDifficulty`].
pub fn evaluate_difficulty(
    calculation: RankCalculation,
    difficulty: &BenchmarkDifficulty,
    personal_bests: &HashMap<String, f32>,
) -> DifficultyEvaluation {
    let energy_thresholds = difficulty.rank_energy_thresholds();
    let lower_offset = difficulty.resolved_energy_lower_offset();

    let mut category_evals = Vec::with_capacity(difficulty.categories.len());
    let mut all_scenarios: Vec<ScenarioProgress> = Vec::new();
    let mut all_subcategories: Vec<(usize, f32, f32)> = Vec::new();

    for category in &difficulty.categories {
        let mut sub_evals = Vec::with_capacity(category.subcategories.len());
        for sub in &category.subcategories {
            let mut scen_evals = Vec::with_capacity(sub.scenarios.len());
            let mut best_rank = 0usize;
            let mut best_precise = 0.0_f32;
            let mut best_energy = 0.0_f32;

            for scen in &sub.scenarios {
                let score = personal_bests.get(&scen.name).copied().unwrap_or(0.0);
                let progress = evaluate_scenario(
                    &scen.name,
                    score,
                    &scen.thresholds,
                    &difficulty.ranks,
                    &energy_thresholds,
                    lower_offset,
                    difficulty.uncapped_energy,
                );
                if progress.base_rank > best_rank
                    || (progress.base_rank == best_rank && progress.precise_rank > best_precise)
                {
                    best_rank = progress.base_rank;
                    best_precise = progress.precise_rank;
                }
                if progress.energy > best_energy {
                    best_energy = progress.energy;
                }
                all_scenarios.push(progress.clone());
                scen_evals.push(progress);
            }

            if !sub.scenarios.is_empty() {
                all_subcategories.push((best_rank, best_precise, best_energy));
            }

            sub_evals.push(SubcategoryEvaluation {
                name: sub.name.clone(),
                best_rank,
                best_precise_rank: best_precise,
                energy: best_energy,
                scenarios: scen_evals,
            });
        }

        category_evals.push(CategoryEvaluation {
            name: category.name.clone(),
            subcategories: sub_evals,
        });
    }

    let max_ranks = difficulty.ranks.len();

    let (overall_rank, energy, progress_to_next_rank) = match calculation {
        RankCalculation::Basic => {
            if all_subcategories.is_empty() {
                (0, None, 0.0)
            } else {
                let min_rank = all_subcategories
                    .iter()
                    .map(|(r, _, _)| *r)
                    .min()
                    .unwrap_or(0);
                let progress = if max_ranks > 0 && min_rank >= max_ranks {
                    1.0
                } else {
                    let target_lower = min_rank as f32;
                    let sum: f32 = all_subcategories
                        .iter()
                        .map(|(_, precise, _)| (*precise - target_lower).clamp(0.0, 1.0))
                        .sum();
                    (sum / all_subcategories.len() as f32).clamp(0.0, 1.0)
                };
                (min_rank, None, progress)
            }
        }
        RankCalculation::Complete => {
            if all_scenarios.is_empty() {
                (0, None, 0.0)
            } else {
                let min_rank = all_scenarios.iter().map(|s| s.base_rank).min().unwrap_or(0);
                let progress = if max_ranks > 0 && min_rank >= max_ranks {
                    1.0
                } else {
                    let target_lower = min_rank as f32;
                    let sum: f32 = all_scenarios
                        .iter()
                        .map(|s| (s.precise_rank - target_lower).clamp(0.0, 1.0))
                        .sum();
                    (sum / all_scenarios.len() as f32).clamp(0.0, 1.0)
                };
                (min_rank, None, progress)
            }
        }
        RankCalculation::Harmonic => {
            // Harmonic mean across subcategory best energies (0.0 if any subcategory is 0.0).
            let count = all_subcategories.len();
            let harmonic = if count == 0 || all_subcategories.iter().any(|(_, _, e)| *e <= 0.0) {
                0.0
            } else {
                let reciprocal_sum: f32 = all_subcategories.iter().map(|(_, _, e)| 1.0 / *e).sum();
                let raw = count as f32 / reciprocal_sum;
                (raw * 10.0).round() / 10.0
            };
            let (rank, progress) = rank_and_progress_from_energy(harmonic, &energy_thresholds);
            (rank, Some(harmonic), progress)
        }
        RankCalculation::Energy => {
            // Arithmetic mean across all scenario energies.
            let count = all_scenarios.len();
            let mean = if count == 0 {
                0.0
            } else {
                let raw = all_scenarios.iter().map(|s| s.energy).sum::<f32>() / count as f32;
                (raw * 10.0).round() / 10.0
            };
            let (rank, progress) = rank_and_progress_from_energy(mean, &energy_thresholds);
            (rank, Some(mean), progress)
        }
        RankCalculation::TopN => {
            let required = difficulty
                .scenario_selection
                .as_ref()
                .map(|s| s.base_rank_score_count)
                .filter(|&n| n > 0)
                .unwrap_or_else(|| all_scenarios.len().div_ceil(2).max(1));

            let mut scored: Vec<&ScenarioProgress> =
                all_scenarios.iter().filter(|s| s.score > 0.0).collect();
            scored.sort_by(|a, b| {
                b.precise_rank
                    .partial_cmp(&a.precise_rank)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

            if scored.len() < required {
                let progress = (scored.len() as f32 / required as f32).clamp(0.0, 1.0);
                (0, None, progress)
            } else {
                let top_n = &scored[..required];
                let rank = top_n[required - 1].base_rank;
                let progress = if max_ranks > 0 && rank >= max_ranks {
                    1.0
                } else {
                    let target_lower = rank as f32;
                    let sum: f32 = top_n
                        .iter()
                        .map(|s| (s.precise_rank - target_lower).clamp(0.0, 1.0))
                        .sum();
                    (sum / required as f32).clamp(0.0, 1.0)
                };
                (rank, None, progress)
            }
        }
    };

    let (overall_rank_name, overall_rank_color) = rank_display(overall_rank, &difficulty.ranks);

    DifficultyEvaluation {
        difficulty_name: difficulty.name.clone(),
        calculation,
        overall_rank,
        overall_rank_name,
        overall_rank_color,
        energy,
        progress_to_next_rank,
        categories: category_evals,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SYNTHETIC_PACK_JSON: &str = r##"{
        "schema_version": 1,
        "id": "synthetic_test_pack",
        "name": "Synthetic Test Pack",
        "abbreviation": "ST",
        "color": "#44aaff",
        "rank_calculation": "basic",
        "source_rank_calculation": "basic",
        "difficulties": [
            {
                "name": "Standard",
                "kovaaks_benchmark_id": 9999,
                "sharecode": "KovaaKsTestSharecode",
                "ranks": [
                    { "name": "Bronze", "color": "#cd7f32", "energy_threshold": 100.0 },
                    { "name": "Silver", "color": "#c0c0c0", "energy_threshold": 200.0 },
                    { "name": "Gold", "color": "#ffd700", "energy_threshold": 300.0 }
                ],
                "energy_lower_offset": 0.0,
                "uncapped_energy": false,
                "scenario_selection": {
                    "enabled": true,
                    "select_count": 3,
                    "base_rank_score_count": 2,
                    "full_pool_rank_score_count": 3,
                    "min_per_category": 1,
                    "min_per_subcategory": 1
                },
                "categories": [
                    {
                        "name": "Clicking",
                        "color": "#cc0000",
                        "subcategories": [
                            {
                                "name": "Static",
                                "color": "#e06666",
                                "scenarios": [
                                    { "name": "Scen A1", "leaderboard_id": 1, "thresholds": [100.0, 200.0, 300.0] },
                                    { "name": "Scen A2", "leaderboard_id": 2, "thresholds": [100.0, 200.0, 300.0] }
                                ]
                            }
                        ]
                    },
                    {
                        "name": "Tracking",
                        "color": "#1155cc",
                        "subcategories": [
                            {
                                "name": "Smooth",
                                "color": "#3c78d8",
                                "scenarios": [
                                    { "name": "Scen B1", "leaderboard_id": 3, "thresholds": [1000.0, 2000.0, 3000.0] }
                                ]
                            }
                        ]
                    }
                ]
            }
        ]
    }"##;

    fn synthetic_pack() -> BenchmarkPack {
        BenchmarkPack::from_json_str(SYNTHETIC_PACK_JSON).expect("synthetic fixture must parse")
    }

    #[test]
    fn missing_or_empty_benchmarks_dir_loads_gracefully() {
        let missing = PathBuf::from("nonexistent_benchmarks_dir_for_test_12345");
        let reg = BenchmarkRegistry::load_from_dir(&missing);
        assert!(reg.is_empty());
        assert_eq!(reg.len(), 0);
    }

    #[test]
    fn committed_example_json_deserializes_cleanly() {
        let path = PathBuf::from(DEFAULT_BENCHMARKS_DIR).join("example.json");
        let pack = BenchmarkPack::load_from_file(&path)
            .expect("benchmarks/example.json should always deserialize cleanly");
        assert_eq!(pack.id, "example_benchmark");
        assert_eq!(pack.difficulties.len(), 1);
        assert_eq!(pack.difficulties[0].total_scenarios(), 3);
    }

    #[test]
    fn fractional_column_interpolation_covers_all_brackets() {
        let thresholds = [100.0, 200.0, 300.0];

        assert_eq!(
            interpolate_threshold_columns(0.0, &thresholds),
            vec![0.0, 0.0, 0.0]
        );
        assert_eq!(
            interpolate_threshold_columns(50.0, &thresholds),
            vec![0.5, 0.0, 0.0]
        );
        assert_eq!(
            interpolate_threshold_columns(100.0, &thresholds),
            vec![1.0, 0.0, 0.0]
        );
        assert_eq!(
            interpolate_threshold_columns(150.0, &thresholds),
            vec![1.0, 0.5, 0.0]
        );
        assert_eq!(
            interpolate_threshold_columns(275.0, &thresholds),
            vec![1.0, 1.0, 0.75]
        );
        assert_eq!(
            interpolate_threshold_columns(450.0, &thresholds),
            vec![1.0, 1.0, 1.0]
        );
    }

    #[test]
    fn basic_rank_calculation_uses_subcategory_max_then_global_min() {
        let pack = synthetic_pack();
        let diff = &pack.difficulties[0];

        // Scen A1 = 250 (Silver + 0.5), Scen A2 = 0 (ignored since A1 is higher in Static!)
        // Scen B1 = 1500 (Bronze + 0.5)
        let mut pbs = HashMap::new();
        pbs.insert("Scen A1".to_string(), 250.0);
        pbs.insert("Scen B1".to_string(), 1500.0);

        let eval = evaluate_difficulty(RankCalculation::Basic, diff, &pbs);
        assert_eq!(eval.overall_rank, 1);
        assert_eq!(eval.overall_rank_name, "Bronze");
        assert_eq!(eval.overall_rank_color, "#cd7f32");
        // Subcategory 1 has precise_rank=2.5 (clamped to 1.0 toward rank 2), Subcategory 2 has 1.5 (0.5 toward rank 2)
        assert!((eval.progress_to_next_rank - 0.75).abs() < 1e-5);
    }

    #[test]
    fn complete_rank_calculation_requires_every_scenario() {
        let pack = synthetic_pack();
        let diff = &pack.difficulties[0];

        // Missing Scen A2 -> Unranked under Complete
        let mut pbs = HashMap::new();
        pbs.insert("Scen A1".to_string(), 300.0);
        pbs.insert("Scen B1".to_string(), 3000.0);
        let eval_incomplete = evaluate_difficulty(RankCalculation::Complete, diff, &pbs);
        assert_eq!(eval_incomplete.overall_rank, 0);
        assert_eq!(eval_incomplete.overall_rank_name, UNRANKED_NAME);

        // Add Scen A2 at Silver -> overall rank = Silver (2)
        pbs.insert("Scen A2".to_string(), 200.0);
        let eval_complete = evaluate_difficulty(RankCalculation::Complete, diff, &pbs);
        assert_eq!(eval_complete.overall_rank, 2);
        assert_eq!(eval_complete.overall_rank_name, "Silver");
    }

    #[test]
    fn harmonic_energy_calculation_matches_harmonic_mean() {
        let pack = synthetic_pack();
        let diff = &pack.difficulties[0];

        // Subcategory Static best = 300.0 energy (Gold); Subcategory Smooth best = 200.0 energy (Silver)
        // Harmonic mean = 2 / (1/300 + 1/200) = 240.0 -> Silver (rank 2), progress = (240 - 200) / (300 - 200) = 0.4
        let mut pbs = HashMap::new();
        pbs.insert("Scen A1".to_string(), 300.0);
        pbs.insert("Scen B1".to_string(), 2000.0);

        let eval = evaluate_difficulty(RankCalculation::Harmonic, diff, &pbs);
        assert_eq!(eval.overall_rank, 2);
        assert_eq!(eval.overall_rank_name, "Silver");
        assert!((eval.energy.unwrap() - 240.0).abs() < 0.15);
        assert!((eval.progress_to_next_rank - 0.4).abs() < 1e-3);
    }

    #[test]
    fn energy_arithmetic_mean_calculation_averages_all_scenarios() {
        let pack = synthetic_pack();
        let diff = &pack.difficulties[0];

        // Energies: A1=300, A2=150, B1=150 -> mean = 200.0 -> Silver (rank 2)
        let mut pbs = HashMap::new();
        pbs.insert("Scen A1".to_string(), 300.0);
        pbs.insert("Scen A2".to_string(), 150.0);
        pbs.insert("Scen B1".to_string(), 1500.0);

        let eval = evaluate_difficulty(RankCalculation::Energy, diff, &pbs);
        assert_eq!(eval.overall_rank, 2);
        assert_eq!(eval.overall_rank_name, "Silver");
        assert!((eval.energy.unwrap() - 200.0).abs() < 0.1);
    }

    #[test]
    fn top_n_calculation_picks_best_n_scenarios() {
        let pack = synthetic_pack();
        let diff = &pack.difficulties[0];

        // scenario_selection.base_rank_score_count = 2
        // Top 2 scenarios: A1=Gold (3), B1=Silver (2), A2=0 -> 2nd best is Silver (2)
        let mut pbs = HashMap::new();
        pbs.insert("Scen A1".to_string(), 300.0);
        pbs.insert("Scen B1".to_string(), 2000.0);

        let eval = evaluate_difficulty(RankCalculation::TopN, diff, &pbs);
        assert_eq!(eval.overall_rank, 2);
        assert_eq!(eval.overall_rank_name, "Silver");
    }

    #[test]
    fn rank_calculation_serde_aliases_parse_without_error() {
        for (raw, expected) in [
            ("\"basic\"", RankCalculation::Basic),
            ("\"complete\"", RankCalculation::Complete),
            ("\"harmonic\"", RankCalculation::Harmonic),
            ("\"vt-energy\"", RankCalculation::Harmonic),
            ("\"generic-energy\"", RankCalculation::Harmonic),
            ("\"energy\"", RankCalculation::Energy),
            ("\"top_n\"", RankCalculation::TopN),
            ("\"selectable-top-n\"", RankCalculation::TopN),
            ("\"future_unknown_rule\"", RankCalculation::Basic),
        ] {
            let parsed: RankCalculation = serde_json::from_str(raw).unwrap();
            assert_eq!(parsed, expected, "failed for {raw}");
        }
    }

    #[test]
    fn synced_benchmarks_dir_deserializes_and_evaluates_gracefully() {
        let dir = PathBuf::from(DEFAULT_BENCHMARKS_DIR);
        let reg = BenchmarkRegistry::load_from_dir(&dir);

        // If the user has synced local benchmark packs, verify every file parses and evaluates cleanly.
        let empty_pbs = HashMap::new();
        for pack in reg.packs() {
            assert!(!pack.name.is_empty());
            assert!(!pack.difficulties.is_empty(), "pack {} has no difficulties", pack.name);
            for diff in &pack.difficulties {
                let eval = pack.evaluate_difficulty(diff, &empty_pbs);
                assert_eq!(eval.overall_rank, 0);
                assert!((0.0..=1.0).contains(&eval.progress_to_next_rank));
            }
        }

        if let Some(viscose_s2) = reg.get_by_id("viscose_benchmarks_s2") {
            assert_eq!(viscose_s2.name, "Viscose Benchmarks S2");
            assert_eq!(viscose_s2.rank_calculation, RankCalculation::Basic);
            let easier = viscose_s2
                .difficulty("Easier")
                .expect("Viscose Benchmarks S2 should include Easier difficulty");
            assert_eq!(easier.ranks.len(), 9);
            assert!(easier.total_scenarios() >= 30);
        }
    }
}
