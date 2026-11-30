use std::time::{SystemTime, UNIX_EPOCH};

use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};

use crate::player_camera::{rotate_camera, toggle_cursor_lock};

pub const TARGET_COUNT: usize = 6;
pub const TARGET_RADIUS: f32 = 0.45;
pub const TARGET_MAX_HEALTH: f32 = 100.0;
pub const SHOT_DAMAGE: f32 = 100.0;
pub const KILL_SCORE: u32 = 100;
pub const RUN_DURATION_SECS: f32 = 60.0;

pub const TARGET_PLANE_Z: f32 = -10.5;
pub const SPAWN_X_MIN: f32 = -5.0;
pub const SPAWN_X_MAX: f32 = 5.0;
pub const SPAWN_Y_MIN: f32 = 1.0;
pub const SPAWN_Y_MAX: f32 = 5.5;
pub const MIN_TARGET_SPACING_MULTIPLIER: f32 = 2.5;

const MAX_SPAWN_ATTEMPTS: usize = 256;

/// Static clicking aim-training mode: spawns target spheres, performs analytic
/// hitscan ray-sphere checks, tracks run statistics, and renders the HUD.
pub struct StaticClickingPlugin;

impl Plugin for StaticClickingPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<RunStats>()
            .init_resource::<TargetRng>()
            .add_systems(Startup, (setup_targets, setup_hud))
            .add_systems(
                Update,
                (tick_run_timer, handle_shooting, handle_reset, update_hud)
                    .chain()
                    .after(rotate_camera)
                    .before(toggle_cursor_lock),
            );
    }
}

/// Shootable static sphere target.
#[derive(Component, Debug, Clone, Copy)]
pub struct Target {
    pub health: f32,
    pub max_health: f32,
    pub radius: f32,
}

impl Target {
    pub fn new(max_health: f32, radius: f32) -> Self {
        Self {
            health: max_health,
            max_health,
            radius,
        }
    }
}

/// Active run state and performance metrics.
#[derive(Resource, Debug, Clone, Copy)]
pub struct RunStats {
    pub score: u32,
    pub shots_fired: u32,
    pub shots_hit: u32,
    pub time_remaining: f32,
    pub finished: bool,
}

impl Default for RunStats {
    fn default() -> Self {
        Self {
            score: 0,
            shots_fired: 0,
            shots_hit: 0,
            time_remaining: RUN_DURATION_SECS,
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

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Shared mesh and material handles for spawning static targets without reallocating assets.
#[derive(Resource)]
struct TargetAssets {
    mesh: Handle<Mesh>,
    material: Handle<StandardMaterial>,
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

    /// Returns a uniform `f32` in `[min, max)`.
    pub fn range_f32(&mut self, min: f32, max: f32) -> f32 {
        min + self.next_f32() * (max - min)
    }
}

#[derive(Component)]
struct ScoreHudText;

#[derive(Component)]
struct AccuracyHudText;

#[derive(Component)]
struct TimeHudText;

#[derive(Component)]
struct FinishedBanner;

/// Exact analytic ray-sphere intersection.
///
/// Returns the closest positive hit distance `t > 0.0` along `ray`, or `None` if
/// the ray misses or the sphere lies entirely behind the ray origin.
pub fn ray_sphere_intersection(ray: Ray3d, center: Vec3, radius: f32) -> Option<f32> {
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
    let t_near = -b - sqrt_discriminant;
    if t_near > 0.0 {
        return Some(t_near);
    }

    let t_far = -b + sqrt_discriminant;
    if t_far > 0.0 {
        return Some(t_far);
    }

    None
}

/// Tests `ray` against a sequence of `(id, center, radius)` target spheres and
/// returns the closest positive hit `(id, distance)`.
pub fn find_closest_hit<T: Copy>(
    ray: Ray3d,
    candidates: impl IntoIterator<Item = (T, Vec3, f32)>,
) -> Option<(T, f32)> {
    let mut closest: Option<(T, f32)> = None;

    for (id, center, radius) in candidates {
        if let Some(t) = ray_sphere_intersection(ray, center, radius)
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

/// Samples a random target position in the front-wall spawn volume whose center
/// is at least `radius * 2.5` away from every position in `existing`.
pub fn sample_non_overlapping_position(
    existing: &[Vec3],
    radius: f32,
    rng: &mut TargetRng,
) -> Vec3 {
    let min_distance = radius * MIN_TARGET_SPACING_MULTIPLIER;

    for _ in 0..MAX_SPAWN_ATTEMPTS {
        let candidate = Vec3::new(
            rng.range_f32(SPAWN_X_MIN, SPAWN_X_MAX),
            rng.range_f32(SPAWN_Y_MIN, SPAWN_Y_MAX),
            TARGET_PLANE_Z,
        );
        if is_valid_spawn_position(candidate, existing, min_distance) {
            return candidate;
        }
    }

    // Deterministic grid fallback maximizing clearance to existing targets.
    let grid_x = 20;
    let grid_y = 10;
    let mut best_pos = Vec3::new(
        (SPAWN_X_MIN + SPAWN_X_MAX) * 0.5,
        (SPAWN_Y_MIN + SPAWN_Y_MAX) * 0.5,
        TARGET_PLANE_Z,
    );
    let mut best_min_dist = -1.0_f32;

    for ix in 0..=grid_x {
        let tx = ix as f32 / grid_x as f32;
        let x = SPAWN_X_MIN + tx * (SPAWN_X_MAX - SPAWN_X_MIN);
        for iy in 0..=grid_y {
            let ty = iy as f32 / grid_y as f32;
            let y = SPAWN_Y_MIN + ty * (SPAWN_Y_MAX - SPAWN_Y_MIN);
            let candidate = Vec3::new(x, y, TARGET_PLANE_Z);
            let nearest = existing
                .iter()
                .map(|&other| candidate.distance(other))
                .fold(f32::INFINITY, f32::min);
            if nearest > best_min_dist {
                best_min_dist = nearest;
                best_pos = candidate;
            }
        }
    }

    best_pos
}

fn spawn_target(commands: &mut Commands, assets: &TargetAssets, position: Vec3) {
    commands.spawn((
        Name::new("Target"),
        Target::new(TARGET_MAX_HEALTH, TARGET_RADIUS),
        Mesh3d(assets.mesh.clone()),
        MeshMaterial3d(assets.material.clone()),
        Transform::from_translation(position),
    ));
}

fn spawn_target_batch(commands: &mut Commands, assets: &TargetAssets, rng: &mut TargetRng) {
    let mut placed = Vec::with_capacity(TARGET_COUNT);
    for _ in 0..TARGET_COUNT {
        let pos = sample_non_overlapping_position(&placed, TARGET_RADIUS, rng);
        placed.push(pos);
        spawn_target(commands, assets, pos);
    }
}

fn setup_targets(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut rng: ResMut<TargetRng>,
) {
    let assets = TargetAssets {
        mesh: meshes.add(Sphere::new(TARGET_RADIUS)),
        material: materials.add(StandardMaterial {
            base_color: Color::srgb(0.92, 0.22, 0.22),
            perceptual_roughness: 0.35,
            ..default()
        }),
    };

    spawn_target_batch(&mut commands, &assets, &mut rng);
    commands.insert_resource(assets);
}

fn setup_hud(mut commands: Commands) {
    // Crisp 4x4 px centered white crosshair dot
    commands.spawn((
        Name::new("Crosshair Overlay"),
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
        children![(
            Name::new("Crosshair Dot"),
            Node {
                width: Val::Px(4.0),
                height: Val::Px(4.0),
                ..default()
            },
            BackgroundColor(Color::WHITE),
        )],
    ));

    // Top-center HUD bar displaying Score, Accuracy, and Time remaining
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
                column_gap: Val::Px(32.0),
                padding: UiRect::axes(Val::Px(24.0), Val::Px(10.0)),
                border_radius: BorderRadius::all(Val::Px(8.0)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.05, 0.07, 0.10, 0.78)),
            children![
                (
                    Name::new("Score HUD"),
                    ScoreHudText,
                    Text::new("Score: 0"),
                    TextFont {
                        font_size: FontSize::Px(22.0),
                        ..default()
                    },
                    TextColor(Color::WHITE),
                ),
                (
                    Name::new("Accuracy HUD"),
                    AccuracyHudText,
                    Text::new("Accuracy: 100.0%"),
                    TextFont {
                        font_size: FontSize::Px(22.0),
                        ..default()
                    },
                    TextColor(Color::WHITE),
                ),
                (
                    Name::new("Time HUD"),
                    TimeHudText,
                    Text::new("Time: 60.0s"),
                    TextFont {
                        font_size: FontSize::Px(22.0),
                        ..default()
                    },
                    TextColor(Color::WHITE),
                ),
            ],
        )],
    ));

    // Finished run banner (hidden until time reaches 0.0)
    commands.spawn((
        Name::new("Finished Banner Container"),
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
                Text::new("Time's Up - Press R to Restart"),
                TextFont {
                    font_size: FontSize::Px(28.0),
                    ..default()
                },
                TextColor(Color::srgb(1.0, 0.85, 0.30)),
            )],
        )],
    ));
}

fn tick_run_timer(
    time: Res<Time>,
    cursor_options: Single<&CursorOptions, With<PrimaryWindow>>,
    mut run_stats: ResMut<RunStats>,
) {
    if cursor_options.grab_mode != CursorGrabMode::Locked || run_stats.finished {
        return;
    }

    run_stats.time_remaining = (run_stats.time_remaining - time.delta_secs()).max(0.0);
    if run_stats.time_remaining <= 0.0 {
        run_stats.time_remaining = 0.0;
        run_stats.finished = true;
    }
}

/// Processes hitscan left-click shots.
///
/// Runs `.after(rotate_camera).before(toggle_cursor_lock)` so same-frame mouse
/// rotation is already reflected on the root camera `Transform` and clicking an
/// unlocked window to re-lock the cursor never fires a stray shot.
#[allow(clippy::too_many_arguments)]
fn handle_shooting(
    mut commands: Commands,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    cursor_options: Single<&CursorOptions, With<PrimaryWindow>>,
    camera_transform: Single<&Transform, With<Camera3d>>,
    mut run_stats: ResMut<RunStats>,
    mut rng: ResMut<TargetRng>,
    target_assets: Res<TargetAssets>,
    mut targets: Query<(Entity, &Transform, &mut Target)>,
) {
    if !mouse_buttons.just_pressed(MouseButton::Left) {
        return;
    }
    if cursor_options.grab_mode != CursorGrabMode::Locked || run_stats.finished {
        return;
    }

    run_stats.shots_fired += 1;

    let ray = Ray3d::new(camera_transform.translation, camera_transform.forward());
    let hit = find_closest_hit(
        ray,
        targets
            .iter()
            .map(|(entity, transform, target)| (entity, transform.translation, target.radius)),
    );

    let Some((hit_entity, _distance)) = hit else {
        return;
    };

    run_stats.shots_hit += 1;

    let mut killed = false;
    if let Ok((_, _, mut target)) = targets.get_mut(hit_entity) {
        target.health = (target.health - SHOT_DAMAGE).clamp(0.0, target.max_health);
        if target.health <= 0.0 {
            killed = true;
        }
    }

    if killed {
        run_stats.score += KILL_SCORE;

        let occupied: Vec<Vec3> = targets
            .iter()
            .map(|(_, transform, _)| transform.translation)
            .collect();

        commands.entity(hit_entity).despawn();

        let replacement_pos = sample_non_overlapping_position(&occupied, TARGET_RADIUS, &mut rng);
        spawn_target(&mut commands, &target_assets, replacement_pos);
    }
}

fn handle_reset(
    mut commands: Commands,
    keys: Res<ButtonInput<KeyCode>>,
    mut run_stats: ResMut<RunStats>,
    mut rng: ResMut<TargetRng>,
    target_assets: Res<TargetAssets>,
    targets: Query<Entity, With<Target>>,
) {
    if !keys.just_pressed(KeyCode::KeyR) {
        return;
    }

    run_stats.reset();

    for entity in &targets {
        commands.entity(entity).despawn();
    }

    spawn_target_batch(&mut commands, &target_assets, &mut rng);
}

#[allow(clippy::type_complexity)]
fn update_hud(
    run_stats: Res<RunStats>,
    mut score_text: Single<
        &mut Text,
        (
            With<ScoreHudText>,
            Without<AccuracyHudText>,
            Without<TimeHudText>,
        ),
    >,
    mut accuracy_text: Single<
        &mut Text,
        (
            With<AccuracyHudText>,
            Without<ScoreHudText>,
            Without<TimeHudText>,
        ),
    >,
    mut time_text: Single<
        &mut Text,
        (
            With<TimeHudText>,
            Without<ScoreHudText>,
            Without<AccuracyHudText>,
        ),
    >,
    mut banner_visibility: Single<&mut Visibility, With<FinishedBanner>>,
) {
    if !run_stats.is_changed() {
        return;
    }

    score_text.0 = format!("Score: {}", run_stats.score);
    accuracy_text.0 = format!("Accuracy: {:.1}%", run_stats.accuracy_percent());
    time_text.0 = format!("Time: {:.1}s", run_stats.time_remaining);

    **banner_visibility = if run_stats.finished {
        Visibility::Visible
    } else {
        Visibility::Hidden
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ray_sphere_direct_hit() {
        let ray = Ray3d::new(Vec3::new(0.0, 1.7, 0.0), Dir3::NEG_Z);
        let center = Vec3::new(0.0, 1.7, -10.5);

        let hit = ray_sphere_intersection(ray, center, TARGET_RADIUS);
        let expected = 10.5 - TARGET_RADIUS;

        assert!(hit.is_some(), "expected direct hit on target sphere");
        let dist = hit.unwrap();
        assert!(
            (dist - expected).abs() < 1e-5,
            "expected hit distance {expected}, got {dist}"
        );

        // Off-center hit still within radius
        let offset_center = Vec3::new(0.3, 1.7, -10.5);
        let expected_offset = 10.5 - (TARGET_RADIUS * TARGET_RADIUS - 0.3_f32 * 0.3).sqrt();
        let offset_hit = ray_sphere_intersection(ray, offset_center, TARGET_RADIUS)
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
        assert!(ray_sphere_intersection(ray, Vec3::new(2.0, 1.7, -10.5), TARGET_RADIUS).is_none());

        // Narrow miss just outside sphere radius
        assert!(
            ray_sphere_intersection(
                ray,
                Vec3::new(TARGET_RADIUS + 0.01, 1.7, -10.5),
                TARGET_RADIUS
            )
            .is_none()
        );
    }

    #[test]
    fn ray_sphere_rejects_behind_camera() {
        let ray = Ray3d::new(Vec3::new(0.0, 1.7, 0.0), Dir3::NEG_Z);

        // Directly behind the camera along +Z
        assert!(ray_sphere_intersection(ray, Vec3::new(0.0, 1.7, 10.5), TARGET_RADIUS).is_none());

        // Just behind the ray origin without enclosing it
        assert!(
            ray_sphere_intersection(
                ray,
                Vec3::new(0.0, 1.7, TARGET_RADIUS + 0.05),
                TARGET_RADIUS
            )
            .is_none()
        );
    }

    #[test]
    fn closest_target_selection_picks_nearest_positive_hit() {
        let ray = Ray3d::new(Vec3::new(0.0, 1.7, 0.0), Dir3::NEG_Z);
        let candidates = [
            (1u32, Vec3::new(0.0, 1.7, 6.0), TARGET_RADIUS), // behind camera
            (2u32, Vec3::new(0.0, 1.7, -15.0), TARGET_RADIUS), // far hit
            (3u32, Vec3::new(3.0, 1.7, -4.0), TARGET_RADIUS), // off-axis miss
            (4u32, Vec3::new(0.0, 1.7, -8.0), TARGET_RADIUS), // closest hit
            (5u32, Vec3::new(0.0, 1.7, -10.5), TARGET_RADIUS), // middle hit
        ];

        let (hit_id, dist) = find_closest_hit(ray, candidates).expect("expected a closest hit");
        assert_eq!(hit_id, 4u32);
        let expected = 8.0 - TARGET_RADIUS;
        assert!(
            (dist - expected).abs() < 1e-5,
            "expected closest distance {expected}, got {dist}"
        );
    }

    #[test]
    fn non_overlapping_target_spawn_placement() {
        let min_distance = TARGET_RADIUS * MIN_TARGET_SPACING_MULTIPLIER;

        for seed in 0..25u64 {
            let mut rng = TargetRng::from_seed(seed);
            let mut active = Vec::with_capacity(TARGET_COUNT);

            // Initial 6-target spawn batch
            for _ in 0..TARGET_COUNT {
                let pos = sample_non_overlapping_position(&active, TARGET_RADIUS, &mut rng);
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
                let victim = kill_idx % TARGET_COUNT;
                let replacement = sample_non_overlapping_position(&active, TARGET_RADIUS, &mut rng);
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
        assert!((stats.time_remaining - RUN_DURATION_SECS).abs() < 1e-6);
        assert!(!stats.finished);

        stats.shots_fired = 4;
        stats.shots_hit = 3;
        stats.score = 300;
        stats.time_remaining = 0.0;
        stats.finished = true;

        assert!((stats.accuracy_percent() - 75.0).abs() < 1e-5);

        stats.reset();
        assert_eq!(stats.score, 0);
        assert_eq!(stats.shots_fired, 0);
        assert_eq!(stats.shots_hit, 0);
        assert!((stats.time_remaining - RUN_DURATION_SECS).abs() < 1e-6);
        assert!(!stats.finished);
        assert!((stats.accuracy_percent() - 100.0).abs() < 1e-6);
    }
}
