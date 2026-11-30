use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use bevy::ecs::system::SystemParam;
use bevy::picking::Pickable;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};

use crate::benchmark_ui::BenchmarkUiState;
use crate::bot_movement::{BotDodgeRng, CM_TO_METERS, InterpolatedTranslation, init_dodge_state};
use crate::crosshair::{CrosshairConfig, CrosshairImage};
use crate::map_loader::{ActiveMapBounds, MapCollider};
use crate::player_camera::{rotate_camera, toggle_cursor_lock};
use crate::settings_ui::SettingsUiState;
use crate::sound::{PlaySoundEvent, SoundSlot};
use crate::sce_parser::{
    DEFAULT_SCENARIOS_DIR, HitboxShape, LoadedScenario, SceParseError, TargetBotConfig,
    WeaponCategory, WeaponConfig, load_scenario_from_file,
};
use crate::steam_workshop::{
    discover_steam_scenario_dirs, find_sce_files_in_dir, normalize_scenario_key,
};
use crate::{ARENA_DEPTH, ARENA_WIDTH, WALL_HEIGHT};

pub const DEFAULT_RUN_DURATION_SECS: f32 = 60.0;
pub const HIT_FLASH_DURATION_SECS: f32 = 0.06;

pub const TARGET_PLANE_Z: f32 = -10.5;
pub const SPAWN_X_MIN: f32 = -5.0;
pub const SPAWN_X_MAX: f32 = 5.0;
pub const SPAWN_Y_MIN: f32 = 1.0;
pub const SPAWN_Y_MAX: f32 = 5.5;
pub const MOVING_SPAWN_X_MIN: f32 = -5.5;
pub const MOVING_SPAWN_X_MAX: f32 = 5.5;
pub const MIN_TARGET_SPACING_MULTIPLIER: f32 = 2.5;

const MAX_SPAWN_ATTEMPTS: usize = 256;
const MAX_AUTO_SHOTS_PER_FRAME: usize = 8;

pub(crate) const TARGET_BASE_COLOR: Color = Color::srgb(0.92, 0.22, 0.22);
pub(crate) const TARGET_HIT_FLASH_COLOR: Color = Color::srgb(1.0, 0.96, 0.45);
pub(crate) const CROSSHAIR_BASE_COLOR: Color = Color::WHITE;
pub(crate) const CROSSHAIR_HIT_FLASH_COLOR: Color = Color::srgb(1.0, 0.92, 0.25);

/// Gameplay runtime plugin: scenario-driven target spawning, multi-mode weapon firing
/// (`SemiAuto` & `FullyAuto`), ray-sphere/ray-capsule hitscan, hit confirmation flash,
/// health regen/decay, scoring, and HUD.
pub struct ScenarioRuntimePlugin;

/// Message emitted whenever the active scenario changes and map/targets/stats must reload.
#[derive(Message, Debug, Clone, Copy)]
pub struct ScenarioChanged;

/// Fast local `.sce` path index spanning `test_scenarios/` plus discovered Steam Workshop
/// (`824270`) and KovaaK's install folders on Linux, Windows, and macOS.
#[derive(Resource, Debug, Clone, Default)]
pub struct ScenarioCatalog {
    paths_by_key: HashMap<String, PathBuf>,
}

impl ScenarioCatalog {
    /// Auto-scans `test_scenarios/` and any locally installed Steam Workshop / KovaaK's
    /// scenario folders, indexing `.sce` files by normalized name without eagerly parsing them.
    pub fn discover_local() -> Self {
        let mut dirs = vec![PathBuf::from(DEFAULT_SCENARIOS_DIR)];
        dirs.extend(discover_steam_scenario_dirs());
        Self::from_dirs(&dirs)
    }

    /// Indexes all `.sce` files found across `dirs` (earlier directories take priority).
    pub fn from_dirs(dirs: &[PathBuf]) -> Self {
        let mut catalog = Self::default();
        for dir in dirs {
            if !dir.is_dir() {
                continue;
            }
            let mut files = find_sce_files_in_dir(dir, 3);
            files.sort();
            for path in files {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    let key = normalize_scenario_key(stem);
                    catalog.paths_by_key.entry(key).or_insert(path);
                }
            }
        }
        catalog
    }

    /// Registers or updates a `.sce` path for `scenario_name` (and its filename stem).
    pub fn register_path(&mut self, scenario_name: &str, path: PathBuf) {
        let key = normalize_scenario_key(scenario_name);
        if !key.is_empty() {
            self.paths_by_key.insert(key, path.clone());
        }
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
            let stem_key = normalize_scenario_key(stem);
            if !stem_key.is_empty() {
                self.paths_by_key.entry(stem_key).or_insert(path);
            }
        }
    }

    /// Returns the local `.sce` file path matching `scenario_name`, if installed.
    pub fn get_path(&self, scenario_name: &str) -> Option<&PathBuf> {
        let key = normalize_scenario_key(scenario_name);
        self.paths_by_key.get(&key)
    }

    /// Returns `true` if a local `.sce` file matching `scenario_name` is indexed.
    pub fn contains(&self, scenario_name: &str) -> bool {
        self.get_path(scenario_name).is_some()
    }

    /// Parses and returns the [`LoadedScenario`] for `scenario_name` from disk.
    pub fn load_by_name(&self, scenario_name: &str) -> Result<LoadedScenario, SceParseError> {
        let path = self.get_path(scenario_name).ok_or_else(|| SceParseError {
            message: format!("scenario '{scenario_name}' is not installed locally"),
        })?;
        load_scenario_from_file(path)
    }

    /// Loads the first valid initial scenario from `test_scenarios/` (alphabetical),
    /// falling back to the first indexed local scenario or the built-in default fallback.
    pub fn load_initial_scenario(&self) -> LoadedScenario {
        let default_dir = Path::new(DEFAULT_SCENARIOS_DIR);
        if default_dir.is_dir() {
            let mut default_files = find_sce_files_in_dir(default_dir, 0);
            default_files.sort_by(|a, b| {
                a.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase()
                    .cmp(
                        &b.file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("")
                            .to_ascii_lowercase(),
                    )
            });
            for path in default_files {
                if let Ok(scenario) = load_scenario_from_file(&path) {
                    return scenario;
                }
            }
        }

        let mut all_paths: Vec<&PathBuf> = self.paths_by_key.values().collect();
        all_paths.sort();
        for path in all_paths {
            if let Ok(scenario) = load_scenario_from_file(path) {
                return scenario;
            }
        }

        LoadedScenario::default_fallback()
    }
}

impl Plugin for ScenarioRuntimePlugin {
    fn build(&self, app: &mut App) {
        if !app.world().contains_resource::<ScenarioCatalog>() {
            let catalog = ScenarioCatalog::discover_local();
            if !app.world().contains_resource::<LoadedScenario>() {
                let initial = catalog.load_initial_scenario();
                app.insert_resource(initial);
            }
            app.insert_resource(catalog);
        } else if !app.world().contains_resource::<LoadedScenario>() {
            let initial = app
                .world()
                .resource::<ScenarioCatalog>()
                .load_initial_scenario();
            app.insert_resource(initial);
        }

        app.add_message::<ScenarioChanged>()
            .add_message::<RunCompleted>()
            .add_message::<PlaySoundEvent>()
            .init_resource::<RunStats>()
            .init_resource::<WeaponState>()
            .init_resource::<CrosshairHitFlash>()
            .init_resource::<TargetRng>()
            .add_systems(Startup, (setup_targets, setup_hud))
            .add_systems(
                Update,
                (
                    tick_run_timer,
                    tick_target_health,
                    tick_hit_feedback,
                    handle_shooting,
                )
                    .chain()
                    .after(rotate_camera)
                    .before(toggle_cursor_lock),
            )
            .add_systems(
                Update,
                (handle_reset, update_hud)
                    .chain()
                    .after(handle_shooting)
                    .before(toggle_cursor_lock),
            );
    }
}

/// Shootable target component supporting both spheres and vertical capsules,
/// invincibility, hit-confirmation flash timing, and positive/negative health regeneration.
#[derive(Component, Debug, Clone, Copy)]
pub struct Target {
    pub health: f32,
    pub max_health: f32,
    pub shape: HitboxShape,
    pub invincible: bool,
    pub health_regen_per_sec: f32,
    pub health_regen_delay: f32,
    pub time_since_last_hit: f32,
    /// Remaining duration (in seconds) of the brief material flash on non-lethal hits.
    pub hit_flash_timer: f32,
}

impl Target {
    pub fn from_config(cfg: &TargetBotConfig) -> Self {
        Self {
            health: cfg.max_health,
            max_health: cfg.max_health,
            shape: cfg.hitbox,
            invincible: cfg.invincible,
            health_regen_per_sec: cfg.health_regen_per_sec,
            health_regen_delay: cfg.health_regen_delay,
            time_since_last_hit: 0.0,
            hit_flash_timer: 0.0,
        }
    }

    pub fn radius(&self) -> f32 {
        self.shape.radius()
    }

    pub fn half_height(&self) -> f32 {
        self.shape.half_height()
    }
}

/// Message emitted once when a scenario run finishes (`time_remaining` reaches `0.0`).
#[derive(Message, Debug, Clone)]
pub struct RunCompleted {
    pub scenario_name: String,
    pub score: f32,
    pub accuracy: f32,
    pub shots_fired: u32,
    pub shots_hit: u32,
}

/// Active run state and performance metrics.
#[derive(Resource, Debug, Clone, Copy)]
pub struct RunStats {
    pub score: f32,
    pub shots_fired: u32,
    pub shots_hit: u32,
    pub time_remaining: f32,
    pub finished: bool,
}

impl Default for RunStats {
    fn default() -> Self {
        Self {
            score: 0.0,
            shots_fired: 0,
            shots_hit: 0,
            time_remaining: DEFAULT_RUN_DURATION_SECS,
            finished: false,
        }
    }
}

impl RunStats {
    pub fn accuracy_percent(&self) -> f32 {
        if self.shots_fired == 0 {
            100.0
        } else {
            (self.shots_hit as f32 / self.shots_fired as f32) * 100.0
        }
    }

    pub fn reset_for_scenario(&mut self, scenario: &LoadedScenario) {
        *self = Self {
            score: 0.0,
            shots_fired: 0,
            shots_hit: 0,
            time_remaining: scenario.time_limit,
            finished: false,
        };
    }
}

/// Runtime player weapon cooldown, magazine count, and reload state.
#[derive(Resource, Debug, Default, Clone, Copy)]
pub struct WeaponState {
    pub shot_cooldown: f32,
    pub ammo: u32,
    pub reload_timer: f32,
}

impl WeaponState {
    pub fn reset_for_weapon(&mut self, weapon: &WeaponConfig) {
        self.shot_cooldown = 0.0;
        self.ammo = weapon.magazine_max;
        self.reload_timer = 0.0;
    }

    pub fn is_reloading(&self) -> bool {
        self.reload_timer > 0.0
    }
}

/// Tracks the brief crosshair dot hit-confirmation flash timer.
#[derive(Resource, Debug, Default, Clone, Copy)]
pub struct CrosshairHitFlash {
    pub remaining: f32,
}

/// Shared mesh and material handles for spawning targets without reallocating per shot or kill.
#[derive(Resource)]
pub(crate) struct TargetAssets {
    pub(crate) shape: HitboxShape,
    pub(crate) mesh: Handle<Mesh>,
    pub(crate) base_material: Handle<StandardMaterial>,
    pub(crate) look_at_material: Handle<StandardMaterial>,
    pub(crate) hit_flash_material: Handle<StandardMaterial>,
}

/// Builds a Bevy primitive mesh whose exact geometry matches `shape` 1:1 at `Transform::scale == Vec3::ONE`.
pub(crate) fn build_target_mesh(meshes: &mut Assets<Mesh>, shape: HitboxShape) -> Handle<Mesh> {
    match shape {
        HitboxShape::Sphere { radius } => meshes.add(Sphere::new(radius)),
        HitboxShape::Capsule {
            radius,
            half_length,
        } => meshes.add(Capsule3d::new(radius, half_length * 2.0)),
    }
}

/// Lightweight deterministic SplitMix64 PRNG for non-overlapping target placement.
#[derive(Resource, Debug, Clone)]
pub struct TargetRng {
    state: u64,
}

impl Default for TargetRng {
    fn default() -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Self::from_seed(seed)
    }
}

impl TargetRng {
    pub fn from_seed(seed: u64) -> Self {
        Self {
            state: seed ^ 0x9E37_79B9_7F4A_7C15,
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Returns a uniform `f32` in `[0.0, 1.0)`.
    fn next_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / ((1u32 << 24) as f32)
    }

    /// Returns a uniform index in `0..len` (returns `0` when `len == 0`).
    fn gen_index(&mut self, len: usize) -> usize {
        if len <= 1 {
            0
        } else {
            (self.next_u64() as usize) % len
        }
    }

    /// Returns a uniform `f32` in `[min, max)` (safely returns `min` when `max <= min`).
    pub fn range_f32(&mut self, min: f32, max: f32) -> f32 {
        if max <= min {
            min
        } else {
            min + self.next_f32() * (max - min)
        }
    }
}

#[derive(Component)]
pub(crate) struct CrosshairDot;

#[derive(Component)]
pub(crate) struct ScenarioHudText;

#[derive(Component)]
pub(crate) struct ScoreHudText;

#[derive(Component)]
pub(crate) struct AccuracyHudText;

#[derive(Component)]
pub(crate) struct TimeHudText;

#[derive(Component)]
struct FinishedBanner;

fn sphere_intersection_roots(ray: Ray3d, center: Vec3, radius: f32) -> Option<(f32, f32)> {
    if radius <= 0.0 {
        return None;
    }

    let oc = ray.origin - center;
    let b = oc.dot(*ray.direction);
    let c = oc.length_squared() - radius * radius;
    let discriminant = b * b - c;

    if discriminant < 0.0 {
        return None;
    }

    let sqrt_discriminant = discriminant.sqrt();
    Some((-b - sqrt_discriminant, -b + sqrt_discriminant))
}

/// Exact analytic ray-sphere intersection.
///
/// Returns the closest positive hit distance `t > 0.0` along `ray`, or `None` if
/// the ray misses or the sphere lies entirely behind the ray origin.
pub fn ray_sphere_intersection(ray: Ray3d, center: Vec3, radius: f32) -> Option<f32> {
    let (t_near, t_far) = sphere_intersection_roots(ray, center, radius)?;
    if t_near > 0.0 {
        return Some(t_near);
    }
    if t_far > 0.0 {
        return Some(t_far);
    }
    None
}

/// Exact analytic intersection between `ray` and a vertical Y-axis capsule centered at `center`
/// with radius `radius` and cylinder half-length `half_length` (total height `2 * (half_length + radius)`).
///
/// Returns the closest positive hit distance `t > 0.0`, or `None` if the ray misses or the
/// capsule lies entirely behind the ray origin.
pub fn ray_capsule_intersection(
    ray: Ray3d,
    center: Vec3,
    radius: f32,
    half_length: f32,
) -> Option<f32> {
    if radius <= 0.0 {
        return None;
    }
    if half_length <= 1e-6 {
        return ray_sphere_intersection(ray, center, radius);
    }

    let y_min = center.y - half_length;
    let y_max = center.y + half_length;
    let cap_bottom = Vec3::new(center.x, y_min, center.z);
    let cap_top = Vec3::new(center.x, y_max, center.z);

    let closest_axis_point = Vec3::new(center.x, ray.origin.y.clamp(y_min, y_max), center.z);
    let origin_inside = ray.origin.distance_squared(closest_axis_point) <= radius * radius;

    let ox = ray.origin.x - center.x;
    let oz = ray.origin.z - center.z;
    let dx = ray.direction.x;
    let dz = ray.direction.z;
    let a = dx * dx + dz * dz;

    let cyl_roots = if a > 1e-10 {
        let b = ox * dx + oz * dz;
        let c = ox * ox + oz * oz - radius * radius;
        let disc = b * b - a * c;
        if disc >= 0.0 {
            let sqrt_d = disc.sqrt();
            Some(((-b - sqrt_d) / a, (-b + sqrt_d) / a))
        } else {
            None
        }
    } else {
        None
    };

    let bottom_roots = sphere_intersection_roots(ray, cap_bottom, radius);
    let top_roots = sphere_intersection_roots(ray, cap_top, radius);

    let mut best_t: Option<f32> = None;
    let mut consider = |t: f32| {
        if t <= 0.0 {
            return;
        }
        best_t = match best_t {
            None => Some(t),
            Some(prev) => {
                if origin_inside {
                    Some(prev.max(t))
                } else {
                    Some(prev.min(t))
                }
            }
        };
    };

    if let Some((t_near, t_far)) = cyl_roots {
        let t_cand = if origin_inside { t_far } else { t_near };
        if t_cand > 0.0 {
            let hit_y = ray.origin.y + t_cand * ray.direction.y;
            if (y_min..=y_max).contains(&hit_y) {
                consider(t_cand);
            }
        }
    }

    if let Some((t_near, t_far)) = bottom_roots {
        consider(if origin_inside { t_far } else { t_near });
    }
    if let Some((t_near, t_far)) = top_roots {
        consider(if origin_inside { t_far } else { t_near });
    }

    best_t
}

/// Exact analytic intersection between `ray` and a [`HitboxShape`] centered at `center`.
pub fn ray_hitbox_intersection(ray: Ray3d, center: Vec3, shape: HitboxShape) -> Option<f32> {
    match shape {
        HitboxShape::Sphere { radius } => ray_sphere_intersection(ray, center, radius),
        HitboxShape::Capsule {
            radius,
            half_length,
        } => ray_capsule_intersection(ray, center, radius, half_length),
    }
}

/// Tests `ray` against a sequence of `(id, center, shape)` targets (spheres and/or capsules)
/// and returns the closest positive hit `(id, distance)`.
pub fn find_closest_hitbox_hit<T: Copy>(
    ray: Ray3d,
    candidates: impl IntoIterator<Item = (T, Vec3, HitboxShape)>,
) -> Option<(T, f32)> {
    let mut closest: Option<(T, f32)> = None;

    for (id, center, shape) in candidates {
        if let Some(t) = ray_hitbox_intersection(ray, center, shape)
            && closest.is_none_or(|(_, best_t)| t < best_t)
        {
            closest = Some((id, t));
        }
    }

    closest
}

fn is_valid_spawn_position(candidate: Vec3, existing: &[Vec3], min_distance: f32) -> bool {
    existing
        .iter()
        .all(|&other| candidate.distance(other) >= min_distance)
}

fn nearest_distance(candidate: Vec3, existing: &[Vec3]) -> f32 {
    existing
        .iter()
        .map(|&other| candidate.distance(other))
        .fold(f32::INFINITY, f32::min)
}

fn sample_position_in_box(
    existing: &[Vec3],
    radius: f32,
    min_bound: Vec3,
    max_bound: Vec3,
    rng: &mut TargetRng,
) -> Vec3 {
    let min_distance = radius * MIN_TARGET_SPACING_MULTIPLIER;

    for _ in 0..MAX_SPAWN_ATTEMPTS {
        let candidate = Vec3::new(
            rng.range_f32(min_bound.x, max_bound.x),
            rng.range_f32(min_bound.y, max_bound.y),
            rng.range_f32(min_bound.z, max_bound.z),
        );
        if is_valid_spawn_position(candidate, existing, min_distance) {
            return candidate;
        }
    }

    // Deterministic grid fallback maximizing clearance to existing targets.
    let grid_x = 16usize;
    let grid_y = if (max_bound.y - min_bound.y).abs() > 1e-4 {
        8usize
    } else {
        0usize
    };
    let grid_z = if (max_bound.z - min_bound.z).abs() > 1e-4 {
        6usize
    } else {
        0usize
    };

    let mut best_pos = (min_bound + max_bound) * 0.5;
    let mut best_min_dist = -1.0_f32;

    for ix in 0..=grid_x {
        let tx = ix as f32 / grid_x as f32;
        let x = min_bound.x + tx * (max_bound.x - min_bound.x);
        for iy in 0..=grid_y {
            let y = if grid_y == 0 {
                min_bound.y
            } else {
                min_bound.y + (iy as f32 / grid_y as f32) * (max_bound.y - min_bound.y)
            };
            for iz in 0..=grid_z {
                let z = if grid_z == 0 {
                    min_bound.z
                } else {
                    min_bound.z + (iz as f32 / grid_z as f32) * (max_bound.z - min_bound.z)
                };
                let candidate = Vec3::new(x, y, z);
                let nearest = nearest_distance(candidate, existing);
                if nearest > best_min_dist {
                    best_min_dist = nearest;
                    best_pos = candidate;
                }
            }
        }
    }

    best_pos
}

fn clamp_spawn_candidate_to_map(
    mut pos: Vec3,
    safe_min: Vec3,
    safe_max: Vec3,
    radius: f32,
    half_h: f32,
    map_bounds: &ActiveMapBounds,
) -> Vec3 {
    pos = pos.clamp(safe_min, safe_max);

    let bot_y_min = pos.y - half_h + 0.05;
    let bot_y_max = pos.y + half_h - 0.05;

    for collider in &map_bounds.movement_colliders {
        match *collider {
            MapCollider::HollowCylinder {
                center_xz,
                inner_radius,
                outer_radius,
                y_min,
                y_max,
                kind,
            } => {
                if !kind.blocks_movement() || y_max < bot_y_min || y_min > bot_y_max {
                    continue;
                }
                let p_xz = Vec2::new(pos.x, pos.z);
                let offset = p_xz - center_xz;
                let dist = offset.length();
                if dist <= 1e-4 {
                    continue;
                }
                let radial = offset / dist;
                let mid_r = (inner_radius + outer_radius) * 0.5;
                if dist < mid_r {
                    let max_r = (inner_radius - radius).max(0.0);
                    if dist > max_r {
                        let clamped = center_xz + radial * max_r;
                        pos.x = clamped.x;
                        pos.z = clamped.y;
                    }
                } else {
                    let min_r = outer_radius + radius;
                    if dist < min_r {
                        let clamped = center_xz + radial * min_r;
                        pos.x = clamped.x;
                        pos.z = clamped.y;
                    }
                }
            }
            MapCollider::SolidCylinder {
                center_xz,
                radius: cyl_r,
                y_min,
                y_max,
                kind,
            } => {
                if !kind.blocks_movement() || y_max < bot_y_min || y_min > bot_y_max {
                    continue;
                }
                let p_xz = Vec2::new(pos.x, pos.z);
                let offset = p_xz - center_xz;
                let dist = offset.length();
                let min_r = cyl_r + radius;
                if dist < min_r {
                    let radial = if dist > 1e-4 { offset / dist } else { Vec2::X };
                    let clamped = center_xz + radial * min_r;
                    pos.x = clamped.x;
                    pos.z = clamped.y;
                }
            }
            MapCollider::Box { .. } => {}
        }
    }

    pos.clamp(safe_min, safe_max)
}

fn within_distance_band(
    candidate: Vec3,
    player_pos: Vec3,
    dist_min: Option<f32>,
    dist_max: Option<f32>,
) -> bool {
    let d_horiz = Vec2::new(candidate.x - player_pos.x, candidate.z - player_pos.z).length();
    if let Some(min_d) = dist_min
        && d_horiz < min_d
    {
        return false;
    }
    if let Some(max_d) = dist_max
        && d_horiz > max_d
    {
        return false;
    }
    true
}

/// Samples a non-overlapping target spawn position for `scenario` using the active embedded map's
/// bot spawn points/volumes, playable/clip bounds, and `MinTargetDistance`/`MaxTargetDistance`
/// (falling back to the classic graybox arena bounds when no embedded map is present).
pub fn sample_spawn_position_for_scenario(
    scenario: &LoadedScenario,
    map_bounds: &ActiveMapBounds,
    existing: &[Vec3],
    rng: &mut TargetRng,
) -> Vec3 {
    let cfg = &scenario.target;
    let radius = cfg.hitbox.radius();
    let half_h = cfg.hitbox.half_height();

    let configured_dist_min = cfg.spawn_distance_min_m.or_else(|| {
        (cfg.dodge.min_distance_cm > 0.0).then_some(cfg.dodge.min_distance_cm * CM_TO_METERS)
    });
    let configured_dist_max = cfg.spawn_distance_max_m.or_else(|| {
        (cfg.dodge.max_distance_cm > 0.0).then_some(cfg.dodge.max_distance_cm * CM_TO_METERS)
    });

    if map_bounds.has_embedded_map {
        let bounds = map_bounds.bot_bounds;
        let span_x = (bounds.max.x - bounds.min.x).max(0.0);
        let span_z = (bounds.max.z - bounds.min.z).max(0.0);
        let margin_x = radius.min(span_x * 0.45);
        let margin_z = radius.min(span_z * 0.45);

        let safe_min_y = map_bounds.bot_floor_y + half_h;
        let safe_max_y = (map_bounds.bot_ceiling_y - half_h).max(safe_min_y);
        let safe_min = Vec3::new(bounds.min.x + margin_x, safe_min_y, bounds.min.z + margin_z);
        let safe_max = Vec3::new(bounds.max.x - margin_x, safe_max_y, bounds.max.z - margin_z);

        let min_distance = radius * MIN_TARGET_SPACING_MULTIPLIER;
        let vol_count = map_bounds.bot_spawn_volumes.len();
        let pt_count = map_bounds.bot_spawn_points.len();
        let total_sources = vol_count + pt_count;
        let has_dist_band = configured_dist_min.is_some() || configured_dist_max.is_some();

        if total_sources > 0 {
            let mut best_pos = clamp_spawn_candidate_to_map(
                bounds.center(),
                safe_min,
                safe_max,
                radius,
                half_h,
                map_bounds,
            );
            let mut best_clearance = -1.0_f32;

            for attempt in 0..MAX_SPAWN_ATTEMPTS {
                let idx = rng.gen_index(total_sources);
                let base = if idx < vol_count {
                    map_bounds.bot_spawn_volumes[idx].sample(
                        rng.next_f32(),
                        rng.next_f32(),
                        rng.next_f32(),
                    )
                } else {
                    map_bounds.bot_spawn_points[idx - vol_count]
                };

                let offset = Vec3::new(
                    rng.range_f32(cfg.spawn_offset_min.x, cfg.spawn_offset_max.x),
                    rng.range_f32(cfg.spawn_offset_min.y, cfg.spawn_offset_max.y),
                    rng.range_f32(cfg.spawn_offset_min.z, cfg.spawn_offset_max.z),
                );
                let candidate = clamp_spawn_candidate_to_map(
                    base + offset,
                    safe_min,
                    safe_max,
                    radius,
                    half_h,
                    map_bounds,
                );

                let in_band = !has_dist_band
                    || within_distance_band(
                        candidate,
                        map_bounds.player_camera_pos,
                        configured_dist_min,
                        configured_dist_max,
                    );
                let valid_spacing = is_valid_spawn_position(candidate, existing, min_distance);

                if valid_spacing && (in_band || attempt >= MAX_SPAWN_ATTEMPTS / 2) {
                    return candidate;
                }

                let clearance = nearest_distance(candidate, existing);
                if clearance > best_clearance {
                    best_clearance = clearance;
                    best_pos = candidate;
                }
            }

            if !existing.is_empty() && best_clearance < min_distance * 0.5 {
                let fallback = sample_position_in_box(existing, radius, safe_min, safe_max, rng);
                return clamp_spawn_candidate_to_map(
                    fallback, safe_min, safe_max, radius, half_h, map_bounds,
                );
            }
            return best_pos;
        }

        // Embedded map without explicit bot spawn entities: sample inside `bot_bounds` honoring
        // `MinTargetDistance` / `MaxTargetDistance` around the player camera.
        let y_min = safe_min.y;
        let y_max = if cfg.floating { safe_max.y } else { safe_min.y };
        let box_min = Vec3::new(safe_min.x, y_min, safe_min.z);
        let box_max = Vec3::new(safe_max.x, y_max, safe_max.z);

        if has_dist_band {
            for _ in 0..(MAX_SPAWN_ATTEMPTS / 2) {
                let candidate = clamp_spawn_candidate_to_map(
                    Vec3::new(
                        rng.range_f32(box_min.x, box_max.x),
                        rng.range_f32(box_min.y, box_max.y),
                        rng.range_f32(box_min.z, box_max.z),
                    ),
                    box_min,
                    box_max,
                    radius,
                    half_h,
                    map_bounds,
                );
                if is_valid_spawn_position(candidate, existing, min_distance)
                    && within_distance_band(
                        candidate,
                        map_bounds.player_camera_pos,
                        configured_dist_min,
                        configured_dist_max,
                    )
                {
                    return candidate;
                }
            }
        }

        let fallback = sample_position_in_box(existing, radius, box_min, box_max, rng);
        return clamp_spawn_candidate_to_map(
            fallback, box_min, box_max, radius, half_h, map_bounds,
        );
    }

    // Fallback graybox spawn bounds when the scenario has no embedded map.
    let safe_x = (ARENA_WIDTH * 0.5 - radius - 0.6).max(1.0);
    let safe_z_far = -(ARENA_DEPTH * 0.5 - radius - 0.6).max(4.0);
    let safe_z_near = -3.5_f32.max(safe_z_far);
    let safe_y_min = half_h.min(WALL_HEIGHT * 0.5);
    let safe_y_max = (WALL_HEIGHT - half_h - 0.25).max(safe_y_min);

    let offset_span = cfg.spawn_offset_max - cfg.spawn_offset_min;

    if !cfg.floating {
        // Grounded moving targets: rest cleanly on floor (`y = half_h`) at preferred distance.
        let dist_min = configured_dist_min
            .map(|d| d.clamp(3.5, -safe_z_far))
            .unwrap_or_else(|| 7.0_f32.min(-safe_z_far));
        let dist_max = configured_dist_max
            .map(|d| d.clamp(dist_min, -safe_z_far))
            .unwrap_or_else(|| 9.5_f32.clamp(dist_min, -safe_z_far));

        let (x_min, x_max) = if offset_span.x > 0.5 {
            (
                cfg.spawn_offset_min.x.clamp(-safe_x, safe_x),
                cfg.spawn_offset_max.x.clamp(-safe_x, safe_x),
            )
        } else {
            (
                MOVING_SPAWN_X_MIN.max(-safe_x),
                MOVING_SPAWN_X_MAX.min(safe_x),
            )
        };

        let min_b = Vec3::new(x_min.min(x_max), safe_y_min, (-dist_max).max(safe_z_far));
        let max_b = Vec3::new(x_min.max(x_max), safe_y_min, (-dist_min).min(safe_z_near));
        return sample_position_in_box(existing, radius, min_b, max_b, rng);
    }

    // Floating 3D targets (static clicking, reflex flick, zero-gravity strafers).
    let (x_min, x_max) = if offset_span.x > 0.5 {
        (
            cfg.spawn_offset_min.x.clamp(-safe_x, safe_x),
            cfg.spawn_offset_max.x.clamp(-safe_x, safe_x),
        )
    } else {
        (SPAWN_X_MIN.max(-safe_x), SPAWN_X_MAX.min(safe_x))
    };

    let (y_min, y_max) = if offset_span.y > 0.25 {
        let base_y = 2.8;
        (
            (base_y + cfg.spawn_offset_min.y).clamp(safe_y_min, safe_y_max),
            (base_y + cfg.spawn_offset_max.y).clamp(safe_y_min, safe_y_max),
        )
    } else {
        (
            SPAWN_Y_MIN.clamp(safe_y_min, safe_y_max),
            SPAWN_Y_MAX.clamp(safe_y_min, safe_y_max),
        )
    };

    let (z_min, z_max) = if cfg.spawn_distance_min_m.is_some() || cfg.spawn_distance_max_m.is_some()
    {
        let dist_min = cfg
            .spawn_distance_min_m
            .or(cfg.spawn_distance_max_m)
            .unwrap_or(-TARGET_PLANE_Z)
            .clamp(3.5, -safe_z_far);
        let dist_max = cfg
            .spawn_distance_max_m
            .unwrap_or(dist_min)
            .clamp(dist_min, -safe_z_far);
        ((-dist_max).max(safe_z_far), (-dist_min).min(safe_z_near))
    } else if cfg.dodge.enabled {
        let dist_min = configured_dist_min
            .map(|d| d.clamp(4.0, -safe_z_far))
            .unwrap_or_else(|| 7.5_f32.min(-safe_z_far));
        let dist_max = configured_dist_max
            .map(|d| d.clamp(dist_min, -safe_z_far))
            .unwrap_or_else(|| 10.5_f32.clamp(dist_min, -safe_z_far));
        ((-dist_max).max(safe_z_far), (-dist_min).min(safe_z_near))
    } else if offset_span.z > 0.5 {
        let base_z = TARGET_PLANE_Z.max(safe_z_far);
        (
            (base_z + cfg.spawn_offset_min.z).clamp(safe_z_far, safe_z_near),
            (base_z + cfg.spawn_offset_max.z).clamp(safe_z_far, safe_z_near),
        )
    } else {
        let plane_z = TARGET_PLANE_Z.clamp(safe_z_far, safe_z_near);
        (plane_z, plane_z)
    };

    sample_position_in_box(
        existing,
        radius,
        Vec3::new(x_min.min(x_max), y_min.min(y_max), z_min.min(z_max)),
        Vec3::new(x_min.max(x_max), y_min.max(y_max), z_min.max(z_max)),
        rng,
    )
}

fn spawn_target(
    commands: &mut Commands,
    assets: &TargetAssets,
    position: Vec3,
    scenario: &LoadedScenario,
    dodge_rng: &mut BotDodgeRng,
) {
    let cfg = &scenario.target;
    let mut movement = cfg.movement;
    if cfg.jump_velocity_max > cfg.jump_velocity_min && !cfg.floating {
        movement.jump_z_velocity =
            dodge_rng.range_f32(cfg.jump_velocity_min, cfg.jump_velocity_max);
    }
    let dodge_profile = cfg.dodge;
    let dodge_state = init_dodge_state(&dodge_profile, dodge_rng);

    debug_assert_eq!(
        assets.shape, cfg.hitbox,
        "target visual mesh must match parsed Target hitbox 1:1"
    );

    commands.spawn((
        Name::new(format!("Target ({})", cfg.name)),
        Target::from_config(cfg),
        movement,
        dodge_profile,
        dodge_state,
        InterpolatedTranslation::new(position),
        Mesh3d(assets.mesh.clone()),
        MeshMaterial3d(assets.base_material.clone()),
        Transform::from_translation(position),
    ));
}

fn spawn_target_batch(
    commands: &mut Commands,
    assets: &TargetAssets,
    rng: &mut TargetRng,
    scenario: &LoadedScenario,
    map_bounds: &ActiveMapBounds,
    dodge_rng: &mut BotDodgeRng,
) {
    let count = scenario.bot_count.max(1);
    let mut placed = Vec::with_capacity(count);
    for _ in 0..count {
        let pos = sample_spawn_position_for_scenario(scenario, map_bounds, &placed, rng);
        placed.push(pos);
        spawn_target(commands, assets, pos, scenario, dodge_rng);
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn setup_targets(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut rng: ResMut<TargetRng>,
    mut dodge_rng: ResMut<BotDodgeRng>,
    mut run_stats: ResMut<RunStats>,
    mut weapon_state: ResMut<WeaponState>,
    scenario: Res<LoadedScenario>,
    map_bounds: Res<ActiveMapBounds>,
) {
    run_stats.reset_for_scenario(&scenario);
    weapon_state.reset_for_weapon(&scenario.weapon);

    let shape = scenario.target.hitbox;
    let assets = TargetAssets {
        shape,
        mesh: build_target_mesh(&mut meshes, shape),
        base_material: materials.add(StandardMaterial {
            base_color: TARGET_BASE_COLOR,
            perceptual_roughness: 0.35,
            ..default()
        }),
        look_at_material: materials.add(StandardMaterial {
            base_color: TARGET_BASE_COLOR,
            perceptual_roughness: 0.35,
            ..default()
        }),
        hit_flash_material: materials.add(StandardMaterial {
            base_color: TARGET_HIT_FLASH_COLOR,
            emissive: LinearRgba::rgb(1.8, 1.5, 0.35),
            perceptual_roughness: 0.2,
            ..default()
        }),
    };

    spawn_target_batch(
        &mut commands,
        &assets,
        &mut rng,
        &scenario,
        &map_bounds,
        &mut dodge_rng,
    );
    commands.insert_resource(assets);
}

fn format_score(score: f32) -> String {
    if (score - score.round()).abs() > 0.01 {
        format!("Score: {score:.1}")
    } else {
        format!("Score: {:.0}", score.round())
    }
}

fn setup_hud(mut commands: Commands, scenario: Res<LoadedScenario>) {
    // Crisp 4x4 px centered white crosshair dot (flashes briefly on hit confirmation)
    commands.spawn((
        Name::new("Crosshair Overlay"),
        Pickable::IGNORE,
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(0.0),
            top: Val::Px(0.0),
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            ..default()
        },
        children![
            (
                Name::new("Crosshair Dot"),
                CrosshairDot,
                Pickable::IGNORE,
                Node {
                    width: Val::Px(4.0),
                    height: Val::Px(4.0),
                    ..default()
                },
                BackgroundColor(CROSSHAIR_BASE_COLOR),
            ),
            (
                Name::new("Crosshair Image"),
                CrosshairImage,
                Pickable::IGNORE,
                Visibility::Hidden,
                Node {
                    display: Display::None,
                    width: Val::Px(32.0),
                    height: Val::Px(32.0),
                    ..default()
                },
                ImageNode::default(),
            ),
        ],
    ));

    // Top-center HUD bar displaying Active Scenario, Score, Accuracy, and Time remaining
    commands.spawn((
        Name::new("HUD Top Bar Container"),
        Node {
            position_type: PositionType::Absolute,
            top: Val::Px(16.0),
            left: Val::Px(0.0),
            width: Val::Percent(100.0),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            ..default()
        },
        children![(
            Name::new("HUD Top Bar"),
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(28.0),
                padding: UiRect::axes(Val::Px(24.0), Val::Px(10.0)),
                border_radius: BorderRadius::all(Val::Px(8.0)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.05, 0.07, 0.10, 0.78)),
            children![
                (
                    Name::new("Scenario HUD"),
                    ScenarioHudText,
                    Text::new(scenario.name.clone()),
                    TextFont {
                        font_size: FontSize::Px(20.0),
                        ..default()
                    },
                    TextColor(Color::srgb(0.45, 0.85, 1.0)),
                ),
                (
                    Name::new("Score HUD"),
                    ScoreHudText,
                    Text::new("Score: 0"),
                    TextFont {
                        font_size: FontSize::Px(20.0),
                        ..default()
                    },
                    TextColor(Color::WHITE),
                ),
                (
                    Name::new("Accuracy HUD"),
                    AccuracyHudText,
                    Text::new("Accuracy: 100.0%"),
                    TextFont {
                        font_size: FontSize::Px(20.0),
                        ..default()
                    },
                    TextColor(Color::WHITE),
                ),
                (
                    Name::new("Time HUD"),
                    TimeHudText,
                    Text::new(format!("Time: {:.1}s", scenario.time_limit)),
                    TextFont {
                        font_size: FontSize::Px(20.0),
                        ..default()
                    },
                    TextColor(Color::WHITE),
                ),
                (
                    Name::new("HUD Shortcuts Hint"),
                    Text::new("[Tab] Benchmarks"),
                    TextFont {
                        font_size: FontSize::Px(15.0),
                        ..default()
                    },
                    TextColor(Color::srgb(0.66, 0.72, 0.82)),
                ),
                (
                    Name::new("HUD Settings Hint"),
                    Text::new("[F1] Settings"),
                    TextFont {
                        font_size: FontSize::Px(15.0),
                        ..default()
                    },
                    TextColor(Color::srgb(0.66, 0.72, 0.82)),
                ),
            ],
        )],
    ));

    // Finished run banner (hidden until time reaches 0.0)
    commands.spawn((
        Name::new("Finished Banner Container"),
        Pickable::IGNORE,
        FinishedBanner,
        Visibility::Hidden,
        Node {
            position_type: PositionType::Absolute,
            top: Val::Percent(36.0),
            left: Val::Px(0.0),
            width: Val::Percent(100.0),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            ..default()
        },
        children![(
            Name::new("Finished Banner Panel"),
            Node {
                padding: UiRect::axes(Val::Px(28.0), Val::Px(14.0)),
                border_radius: BorderRadius::all(Val::Px(8.0)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.05, 0.07, 0.10, 0.88)),
            children![(
                Name::new("Finished Banner Text"),
                Text::new("Time's Up - Press R to Restart or Tab for Benchmarks"),
                TextFont {
                    font_size: FontSize::Px(26.0),
                    ..default()
                },
                TextColor(Color::srgb(1.0, 0.85, 0.30)),
            )],
        )],
    ));
}

#[derive(SystemParam)]
pub(crate) struct OverlayStates<'w> {
    benchmark_ui: Option<Res<'w, BenchmarkUiState>>,
    settings_ui: Option<Res<'w, SettingsUiState>>,
}

impl OverlayStates<'_> {
    fn any_open(&self) -> bool {
        self.benchmark_ui.as_ref().is_some_and(|b| b.open)
            || self.settings_ui.as_ref().is_some_and(|s| s.open)
    }
}

#[derive(SystemParam)]
pub(crate) struct CrosshairFeedback<'w, 's> {
    config: Option<Res<'w, CrosshairConfig>>,
    flash: ResMut<'w, CrosshairHitFlash>,
    dot: Single<'w, 's, &'static mut BackgroundColor, With<CrosshairDot>>,
    image: Option<Single<'w, 's, &'static mut ImageNode, With<CrosshairImage>>>,
}

impl CrosshairFeedback<'_, '_> {
    fn base_color(&self) -> Color {
        self.config
            .as_deref()
            .map(CrosshairConfig::tint_color)
            .unwrap_or(CROSSHAIR_BASE_COLOR)
    }

    fn trigger_flash(&mut self) {
        if self
            .config
            .as_deref()
            .is_none_or(|cfg| cfg.hit_flash_enabled)
        {
            self.flash.remaining = HIT_FLASH_DURATION_SECS;
            **self.dot = BackgroundColor(CROSSHAIR_HIT_FLASH_COLOR);
            if let Some(ref mut img) = self.image {
                img.color = CROSSHAIR_HIT_FLASH_COLOR;
            }
        }
    }

    fn reset_color(&mut self) {
        self.flash.remaining = 0.0;
        let base = self.base_color();
        **self.dot = BackgroundColor(base);
        if let Some(ref mut img) = self.image {
            img.color = base;
        }
    }
}

pub(crate) fn tick_run_timer(
    time: Res<Time>,
    cursor_options: Single<&CursorOptions, With<PrimaryWindow>>,
    overlays: OverlayStates,
    scenario: Res<LoadedScenario>,
    mut run_stats: ResMut<RunStats>,
    mut run_completed: MessageWriter<RunCompleted>,
) {
    if cursor_options.grab_mode != CursorGrabMode::Locked
        || overlays.any_open()
        || run_stats.finished
    {
        return;
    }

    run_stats.time_remaining = (run_stats.time_remaining - time.delta_secs()).max(0.0);
    if run_stats.time_remaining <= 0.0 {
        run_stats.time_remaining = 0.0;
        run_stats.finished = true;
        run_completed.write(RunCompleted {
            scenario_name: scenario.name.clone(),
            score: run_stats.score,
            accuracy: run_stats.accuracy_percent(),
            shots_fired: run_stats.shots_fired,
            shots_hit: run_stats.shots_hit,
        });
    }
}

/// Applies per-target health regeneration (`HealthRegenPerSec > 0` after `HealthRegenDelay`)
/// and timed reflex target decay (`HealthRegenPerSec < 0`), respawning expired targets.
#[allow(clippy::too_many_arguments)]
fn tick_target_health(
    mut commands: Commands,
    time: Res<Time>,
    cursor_options: Single<&CursorOptions, With<PrimaryWindow>>,
    overlays: OverlayStates,
    run_stats: Res<RunStats>,
    scenario: Res<LoadedScenario>,
    map_bounds: Res<ActiveMapBounds>,
    target_assets: Res<TargetAssets>,
    mut rng: ResMut<TargetRng>,
    mut dodge_rng: ResMut<BotDodgeRng>,
    mut targets: Query<(Entity, &Transform, &mut Target), Without<Camera3d>>,
) {
    if cursor_options.grab_mode != CursorGrabMode::Locked
        || overlays.any_open()
        || run_stats.finished
    {
        return;
    }

    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }

    let mut expired = Vec::new();

    for (entity, _transform, mut target) in &mut targets {
        target.time_since_last_hit += dt;

        if target.health_regen_per_sec > 0.0 {
            if target.time_since_last_hit >= target.health_regen_delay
                && target.health < target.max_health
            {
                target.health =
                    (target.health + target.health_regen_per_sec * dt).min(target.max_health);
            }
        } else if target.health_regen_per_sec < 0.0 && !target.invincible {
            target.health += target.health_regen_per_sec * dt;
            if target.health <= 0.0 {
                expired.push(entity);
            }
        }
    }

    if expired.is_empty() {
        return;
    }

    let mut occupied: Vec<Vec3> = targets
        .iter()
        .filter(|(e, _, _)| !expired.contains(e))
        .map(|(_, t, _)| t.translation)
        .collect();

    for entity in expired {
        commands.entity(entity).despawn();
        let pos = sample_spawn_position_for_scenario(&scenario, &map_bounds, &occupied, &mut rng);
        occupied.push(pos);
        spawn_target(
            &mut commands,
            &target_assets,
            pos,
            &scenario,
            &mut dodge_rng,
        );
    }
}

/// Decays active target material and crosshair hit-confirmation flashes.
///
/// Runs `.before(handle_shooting)` so a fresh hit triggered on frame `N` remains visible
/// for the full render of frame `N` and counts down starting on frame `N + 1`.
fn tick_hit_feedback(
    time: Res<Time>,
    target_assets: Res<TargetAssets>,
    mut crosshair: CrosshairFeedback,
    mut targets: Query<(&mut Target, &mut MeshMaterial3d<StandardMaterial>)>,
) {
    let dt = time.delta_secs();
    if dt <= 0.0 {
        return;
    }

    if crosshair.flash.remaining > 0.0 {
        crosshair.flash.remaining = (crosshair.flash.remaining - dt).max(0.0);
        if crosshair.flash.remaining <= 0.0 {
            crosshair.reset_color();
        }
    }

    for (mut target, mut material) in &mut targets {
        if target.hit_flash_timer > 0.0 {
            target.hit_flash_timer = (target.hit_flash_timer - dt).max(0.0);
            if target.hit_flash_timer <= 0.0 {
                *material = MeshMaterial3d(target_assets.base_material.clone());
            }
        }
    }
}

/// Processes hitscan weapon firing for both `SemiAuto` (single click) and `FullyAuto`
/// (hold-to-fire with `TimeBetweenShots` cadence), magazine reloading & kill-refunds,
/// ray-sphere/ray-capsule hit detection, immediate hit-confirmation flashing, and scoring.
///
/// Runs strictly `.after(rotate_camera).before(toggle_cursor_lock)` and reads the root camera's
/// `Transform` (`translation` and `forward()`) directly so flick-clicks always raycast along
/// the current frame's exact mouse rotation without 1-frame `GlobalTransform` lag.
#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_shooting(
    mut commands: Commands,
    time: Res<Time>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    cursor_options: Single<&CursorOptions, With<PrimaryWindow>>,
    overlays: OverlayStates,
    camera_transform: Single<&Transform, With<Camera3d>>,
    scenario: Res<LoadedScenario>,
    map_bounds: Res<ActiveMapBounds>,
    mut run_stats: ResMut<RunStats>,
    mut weapon_state: ResMut<WeaponState>,
    mut crosshair: CrosshairFeedback,
    mut rng: ResMut<TargetRng>,
    mut dodge_rng: ResMut<BotDodgeRng>,
    target_assets: Res<TargetAssets>,
    mut targets: Query<
        (
            Entity,
            &Transform,
            &mut Target,
            &mut MeshMaterial3d<StandardMaterial>,
        ),
        Without<Camera3d>,
    >,
    mut sound_events: MessageWriter<PlaySoundEvent>,
) {
    if cursor_options.grab_mode != CursorGrabMode::Locked
        || overlays.any_open()
        || run_stats.finished
    {
        // Clear any residual shot cooldown while paused/unlocked so returning to play never drops clicks.
        weapon_state.shot_cooldown = 0.0;
        return;
    }

    let dt = time.delta_secs();
    let weapon = &scenario.weapon;

    // Tick active reload timer.
    if weapon_state.reload_timer > 0.0 {
        weapon_state.reload_timer = (weapon_state.reload_timer - dt).max(0.0);
        if weapon_state.reload_timer <= 0.0 && weapon.magazine_max > 0 {
            weapon_state.ammo = weapon.magazine_max;
        }
    }

    // Determine how many shots to fire on this frame based on WeaponCategory.
    let mut shots_to_fire: usize = 0;
    match weapon.category {
        WeaponCategory::SemiAuto => {
            if weapon.time_between_shots > 0.0 {
                weapon_state.shot_cooldown = (weapon_state.shot_cooldown - dt).max(0.0);
            } else {
                weapon_state.shot_cooldown = 0.0;
            }

            if mouse_buttons.just_pressed(MouseButton::Left)
                && !weapon_state.is_reloading()
                && (weapon.time_between_shots <= 0.0 || weapon_state.shot_cooldown <= 0.0)
            {
                shots_to_fire = 1;
                if weapon.time_between_shots > 0.0 {
                    weapon_state.shot_cooldown = weapon.time_between_shots;
                }
            }
        }
        WeaponCategory::FullyAuto => {
            let cadence = weapon.time_between_shots.max(0.005);
            if mouse_buttons.pressed(MouseButton::Left) && !weapon_state.is_reloading() {
                if mouse_buttons.just_pressed(MouseButton::Left)
                    && weapon_state.shot_cooldown <= 0.0
                {
                    shots_to_fire = 1;
                    weapon_state.shot_cooldown = cadence;
                } else {
                    weapon_state.shot_cooldown -= dt;
                    while weapon_state.shot_cooldown <= 0.0
                        && shots_to_fire < MAX_AUTO_SHOTS_PER_FRAME
                    {
                        shots_to_fire += 1;
                        weapon_state.shot_cooldown += cadence;
                    }
                    if weapon_state.shot_cooldown < 0.0 {
                        weapon_state.shot_cooldown = 0.0;
                    }
                }
            } else {
                weapon_state.shot_cooldown = (weapon_state.shot_cooldown - dt).max(0.0);
            }
        }
    }

    if shots_to_fire == 0 {
        return;
    }

    let ray = Ray3d::new(camera_transform.translation, camera_transform.forward());
    let mut despawned_this_frame: Vec<Entity> = Vec::new();
    let mut spawned_positions_this_frame: Vec<Vec3> = Vec::new();
    let uses_magazine = weapon.magazine_max > 0 && weapon.ammo_per_shot > 0;
    let mut fired_any = false;
    let mut hit_any = false;
    let mut killed_any = false;

    for _ in 0..shots_to_fire {
        if weapon_state.is_reloading() {
            break;
        }
        if uses_magazine {
            if weapon_state.ammo == 0 {
                if weapon.reload_time > 0.0 {
                    weapon_state.reload_timer = weapon.reload_time;
                } else {
                    weapon_state.ammo = weapon.magazine_max;
                }
                break;
            }
            weapon_state.ammo = weapon_state.ammo.saturating_sub(weapon.ammo_per_shot);
        }

        run_stats.shots_fired += 1;
        fired_any = true;

        let hit = find_closest_hitbox_hit(
            ray,
            targets
                .iter()
                .filter(|(e, _, _, _)| !despawned_this_frame.contains(e))
                .map(|(entity, transform, target, _)| {
                    (entity, transform.translation, target.shape)
                }),
        );

        let mut killed = false;
        if let Some((hit_entity, _distance)) = hit {
            run_stats.shots_hit += 1;
            hit_any = true;

            // Flash the crosshair immediately on any hit (when enabled).
            crosshair.trigger_flash();

            let mut actual_damage = 0.0_f32;
            if let Ok((_, _, mut target, mut material)) = targets.get_mut(hit_entity) {
                target.time_since_last_hit = 0.0;
                if target.invincible {
                    actual_damage = weapon.damage_per_shot;
                } else {
                    actual_damage = weapon.damage_per_shot.min(target.health.max(0.0));
                    target.health = (target.health - actual_damage).clamp(0.0, target.max_health);
                    if target.health <= 0.0 {
                        killed = true;
                    }
                }

                // Immediate visual hit confirmation for non-lethal hits (tracking / multi-tap).
                if !killed {
                    target.hit_flash_timer = HIT_FLASH_DURATION_SECS;
                    *material = MeshMaterial3d(target_assets.hit_flash_material.clone());
                }
            }

            run_stats.score += scenario.scoring.score_per_damage * actual_damage;
            run_stats.score += scenario.scoring.score_per_hit;

            if killed {
                killed_any = true;
                run_stats.score += scenario.scoring.score_per_kill;
                despawned_this_frame.push(hit_entity);

                if uses_magazine && weapon.ammo_reloaded_on_kill > 0 {
                    weapon_state.ammo =
                        (weapon_state.ammo + weapon.ammo_reloaded_on_kill).min(weapon.magazine_max);
                }
                if weapon.cancel_reload_on_kill {
                    weapon_state.reload_timer = 0.0;
                }

                let mut occupied: Vec<Vec3> = targets
                    .iter()
                    .filter(|(e, _, _, _)| !despawned_this_frame.contains(e))
                    .map(|(_, transform, _, _)| transform.translation)
                    .collect();
                occupied.extend_from_slice(&spawned_positions_this_frame);

                commands.entity(hit_entity).despawn();

                let replacement_pos =
                    sample_spawn_position_for_scenario(&scenario, &map_bounds, &occupied, &mut rng);
                spawned_positions_this_frame.push(replacement_pos);
                spawn_target(
                    &mut commands,
                    &target_assets,
                    replacement_pos,
                    &scenario,
                    &mut dodge_rng,
                );
            }
        }

        // Only trigger reload after evaluating kill-refunds (critical for `AmmoReloadedOnKill` scenarios).
        if uses_magazine && weapon_state.ammo == 0 && !(killed && weapon.cancel_reload_on_kill) {
            if weapon.reload_time > 0.0 {
                weapon_state.reload_timer = weapon.reload_time;
            } else {
                weapon_state.ammo = weapon.magazine_max;
            }
        }
    }

    if fired_any {
        sound_events.write(PlaySoundEvent::slot(SoundSlot::Shoot));
    }
    if hit_any {
        sound_events.write(PlaySoundEvent::slot(SoundSlot::Hit));
    }
    if killed_any {
        sound_events.write(PlaySoundEvent::slot(SoundSlot::Kill));
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn handle_reset(
    mut commands: Commands,
    keys: Res<ButtonInput<KeyCode>>,
    overlays: OverlayStates,
    mut scenario_changed: MessageReader<ScenarioChanged>,
    scenario: Res<LoadedScenario>,
    map_bounds: Res<ActiveMapBounds>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut run_stats: ResMut<RunStats>,
    mut weapon_state: ResMut<WeaponState>,
    mut crosshair: CrosshairFeedback,
    mut rng: ResMut<TargetRng>,
    mut dodge_rng: ResMut<BotDodgeRng>,
    mut target_assets: ResMut<TargetAssets>,
    targets: Query<Entity, With<Target>>,
) {
    let switched = scenario_changed.read().count() > 0;
    let manual_reset = keys.just_pressed(KeyCode::KeyR) && !overlays.any_open();
    if !manual_reset && !switched {
        return;
    }

    run_stats.reset_for_scenario(&scenario);
    weapon_state.reset_for_weapon(&scenario.weapon);
    crosshair.reset_color();

    if switched || target_assets.shape != scenario.target.hitbox {
        target_assets.shape = scenario.target.hitbox;
        target_assets.mesh = build_target_mesh(&mut meshes, scenario.target.hitbox);
    }

    for entity in &targets {
        commands.entity(entity).despawn();
    }

    spawn_target_batch(
        &mut commands,
        &target_assets,
        &mut rng,
        &scenario,
        &map_bounds,
        &mut dodge_rng,
    );
}

#[derive(Default)]
struct HudDisplayCache {
    initialized: bool,
    scenario_name: String,
    score_bits: u32,
    shots_fired: u32,
    shots_hit: u32,
    time_tenths: u32,
    finished: bool,
}

#[allow(clippy::type_complexity)]
fn update_hud(
    run_stats: Res<RunStats>,
    scenario: Res<LoadedScenario>,
    mut cache: Local<HudDisplayCache>,
    mut hud_texts: Query<
        (
            &mut Text,
            Has<ScenarioHudText>,
            Has<ScoreHudText>,
            Has<AccuracyHudText>,
            Has<TimeHudText>,
        ),
        Or<(
            With<ScenarioHudText>,
            With<ScoreHudText>,
            With<AccuracyHudText>,
            With<TimeHudText>,
        )>,
    >,
    mut banner_visibility: Single<&mut Visibility, With<FinishedBanner>>,
) {
    if cache.initialized && !run_stats.is_changed() && !scenario.is_changed() {
        return;
    }

    let score_bits = run_stats.score.to_bits();
    let time_tenths = (run_stats.time_remaining.max(0.0) * 10.0).round() as u32;

    let scenario_dirty = !cache.initialized || cache.scenario_name != scenario.name;
    let score_dirty = !cache.initialized || cache.score_bits != score_bits;
    let accuracy_dirty = !cache.initialized
        || cache.shots_fired != run_stats.shots_fired
        || cache.shots_hit != run_stats.shots_hit;
    let time_dirty = !cache.initialized || cache.time_tenths != time_tenths;
    let finished_dirty = !cache.initialized || cache.finished != run_stats.finished;

    if !scenario_dirty && !score_dirty && !accuracy_dirty && !time_dirty && !finished_dirty {
        return;
    }

    if scenario_dirty || score_dirty || accuracy_dirty || time_dirty {
        for (mut text, is_scenario, is_score, is_accuracy, is_time) in &mut hud_texts {
            if is_scenario && scenario_dirty {
                let next = scenario.name.clone();
                if text.0 != next {
                    text.0 = next;
                }
            } else if is_score && score_dirty {
                let next = format_score(run_stats.score);
                if text.0 != next {
                    text.0 = next;
                }
            } else if is_accuracy && accuracy_dirty {
                let next = format!("Accuracy: {:.1}%", run_stats.accuracy_percent());
                if text.0 != next {
                    text.0 = next;
                }
            } else if is_time && time_dirty {
                let next = format!("Time: {:.1}s", (time_tenths as f32) * 0.1);
                if text.0 != next {
                    text.0 = next;
                }
            }
        }
    }

    if finished_dirty {
        let next_vis = if run_stats.finished {
            Visibility::Visible
        } else {
            Visibility::Hidden
        };
        if **banner_visibility != next_vis {
            **banner_visibility = next_vis;
        }
    }

    if scenario_dirty {
        cache.scenario_name.clone_from(&scenario.name);
    }
    cache.score_bits = score_bits;
    cache.shots_fired = run_stats.shots_fired;
    cache.shots_hit = run_stats.shots_hit;
    cache.time_tenths = time_tenths;
    cache.finished = run_stats.finished;
    cache.initialized = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_RADIUS: f32 = 0.45;

    #[test]
    fn ray_sphere_direct_hit() {
        let ray = Ray3d::new(Vec3::new(0.0, 1.7, 0.0), Dir3::NEG_Z);
        let center = Vec3::new(0.0, 1.7, -10.5);

        let hit = ray_sphere_intersection(ray, center, TEST_RADIUS);
        let expected = 10.5 - TEST_RADIUS;

        assert!(hit.is_some(), "expected direct hit on target sphere");
        let dist = hit.unwrap();
        assert!(
            (dist - expected).abs() < 1e-5,
            "expected hit distance {expected}, got {dist}"
        );

        // Off-center hit still within radius
        let offset_center = Vec3::new(0.3, 1.7, -10.5);
        let expected_offset = 10.5 - (TEST_RADIUS * TEST_RADIUS - 0.3_f32 * 0.3).sqrt();
        let offset_hit = ray_sphere_intersection(ray, offset_center, TEST_RADIUS)
            .expect("expected off-center hit within radius");
        assert!(
            (offset_hit - expected_offset).abs() < 1e-5,
            "expected off-center distance {expected_offset}, got {offset_hit}"
        );
    }

    #[test]
    fn ray_sphere_miss() {
        let ray = Ray3d::new(Vec3::new(0.0, 1.7, 0.0), Dir3::NEG_Z);

        // Far off-axis miss
        assert!(ray_sphere_intersection(ray, Vec3::new(2.0, 1.7, -10.5), TEST_RADIUS).is_none());

        // Narrow miss just outside sphere radius
        assert!(
            ray_sphere_intersection(ray, Vec3::new(TEST_RADIUS + 0.01, 1.7, -10.5), TEST_RADIUS)
                .is_none()
        );
    }

    #[test]
    fn ray_sphere_rejects_behind_camera() {
        let ray = Ray3d::new(Vec3::new(0.0, 1.7, 0.0), Dir3::NEG_Z);

        // Directly behind the camera along +Z
        assert!(ray_sphere_intersection(ray, Vec3::new(0.0, 1.7, 10.5), TEST_RADIUS).is_none());

        // Just behind the ray origin without enclosing it
        assert!(
            ray_sphere_intersection(ray, Vec3::new(0.0, 1.7, TEST_RADIUS + 0.05), TEST_RADIUS)
                .is_none()
        );
    }

    #[test]
    fn closest_target_selection_picks_nearest_positive_hit() {
        let ray = Ray3d::new(Vec3::new(0.0, 1.7, 0.0), Dir3::NEG_Z);
        let sphere = HitboxShape::Sphere {
            radius: TEST_RADIUS,
        };
        let candidates = [
            (1u32, Vec3::new(0.0, 1.7, 6.0), sphere),   // behind camera
            (2u32, Vec3::new(0.0, 1.7, -15.0), sphere), // far hit
            (3u32, Vec3::new(3.0, 1.7, -4.0), sphere),  // off-axis miss
            (4u32, Vec3::new(0.0, 1.7, -8.0), sphere),  // closest hit
            (5u32, Vec3::new(0.0, 1.7, -10.5), sphere), // middle hit
        ];

        let (hit_id, dist) =
            find_closest_hitbox_hit(ray, candidates).expect("expected a closest hit");
        assert_eq!(hit_id, 4u32);
        let expected = 8.0 - TEST_RADIUS;
        assert!(
            (dist - expected).abs() < 1e-5,
            "expected closest distance {expected}, got {dist}"
        );
    }

    #[test]
    fn non_overlapping_target_spawn_placement() {
        let scenario = LoadedScenario::default_fallback();
        let graybox = ActiveMapBounds::default_graybox();
        let target_count = scenario.bot_count;
        let radius = scenario.target.hitbox.radius();
        let min_distance = radius * MIN_TARGET_SPACING_MULTIPLIER;

        for seed in 0..25u64 {
            let mut rng = TargetRng::from_seed(seed);
            let mut active = Vec::with_capacity(target_count);

            // Initial target spawn batch
            for _ in 0..target_count {
                let pos =
                    sample_spawn_position_for_scenario(&scenario, &graybox, &active, &mut rng);
                assert!((SPAWN_X_MIN..=SPAWN_X_MAX).contains(&pos.x));
                assert!((SPAWN_Y_MIN..=SPAWN_Y_MAX).contains(&pos.y));
                assert!((pos.z - TARGET_PLANE_Z).abs() < 1e-6);

                for &existing in &active {
                    let dist = pos.distance(existing);
                    assert!(
                        dist >= min_distance,
                        "initial targets overlapped: distance {dist} < {min_distance}"
                    );
                }
                active.push(pos);
            }

            // Simulate 40 sequential kills and replacement spawns
            for kill_idx in 0..40 {
                let victim = kill_idx % target_count;
                let replacement =
                    sample_spawn_position_for_scenario(&scenario, &graybox, &active, &mut rng);
                assert!((SPAWN_X_MIN..=SPAWN_X_MAX).contains(&replacement.x));
                assert!((SPAWN_Y_MIN..=SPAWN_Y_MAX).contains(&replacement.y));
                assert!((replacement.z - TARGET_PLANE_Z).abs() < 1e-6);

                active.remove(victim);
                for &existing in &active {
                    let dist = replacement.distance(existing);
                    assert!(
                        dist >= min_distance,
                        "replacement target overlapped: distance {dist} < {min_distance}"
                    );
                }
                active.push(replacement);
            }
        }
    }

    #[test]
    fn run_stats_accuracy_and_reset() {
        let mut stats = RunStats::default();
        assert!((stats.accuracy_percent() - 100.0).abs() < 1e-6);
        assert!((stats.time_remaining - DEFAULT_RUN_DURATION_SECS).abs() < 1e-6);
        assert!(!stats.finished);

        stats.shots_fired = 4;
        stats.shots_hit = 3;
        stats.score = 300.0;
        stats.time_remaining = 0.0;
        stats.finished = true;

        assert!((stats.accuracy_percent() - 75.0).abs() < 1e-5);

        let mut scenario = LoadedScenario::default_fallback();
        scenario.time_limit = 45.0;
        stats.reset_for_scenario(&scenario);
        assert!((stats.score - 0.0).abs() < 1e-6);
        assert_eq!(stats.shots_fired, 0);
        assert_eq!(stats.shots_hit, 0);
        assert!((stats.time_remaining - 45.0).abs() < 1e-6);
        assert!(!stats.finished);
        assert!((stats.accuracy_percent() - 100.0).abs() < 1e-6);
    }
}
