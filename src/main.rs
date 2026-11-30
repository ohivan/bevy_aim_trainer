mod bot_movement;
mod player_camera;
mod sce_parser;
mod scenario_runtime;
mod scenario_selector;

use std::num::NonZero;

use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, MonitorSelection, PresentMode, WindowMode};

use bot_movement::BotMovementPlugin;
use player_camera::PlayerCameraPlugin;
use scenario_runtime::ScenarioRuntimePlugin;
use scenario_selector::ScenarioSelectorPlugin;

pub(crate) const ARENA_WIDTH: f32 = 24.0;
pub(crate) const ARENA_DEPTH: f32 = 24.0;
pub(crate) const WALL_HEIGHT: f32 = 8.0;
const WALL_THICKNESS: f32 = 0.5;

fn main() {
    App::new()
        .add_plugins((
            DefaultPlugins.set(WindowPlugin {
                primary_window: Some(Window {
                    title: "Bevy Aim Trainer".into(),
                    present_mode: PresentMode::AutoNoVsync,
                    desired_maximum_frame_latency: NonZero::new(1),
                    mode: WindowMode::BorderlessFullscreen(MonitorSelection::Current),
                    ..default()
                }),
                primary_cursor_options: Some(CursorOptions {
                    grab_mode: CursorGrabMode::Locked,
                    visible: false,
                    ..default()
                }),
                ..default()
            }),
            PlayerCameraPlugin,
            BotMovementPlugin,
            ScenarioSelectorPlugin,
            ScenarioRuntimePlugin,
        ))
        .add_systems(Startup, setup_scene)
        .run();
}

fn setup_scene(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let floor_material = materials.add(StandardMaterial {
        base_color: Color::srgb(0.28, 0.30, 0.33),
        perceptual_roughness: 0.9,
        ..default()
    });
    let wall_material = materials.add(StandardMaterial {
        base_color: Color::srgb(0.55, 0.58, 0.62),
        perceptual_roughness: 0.85,
        ..default()
    });
    let front_wall_material = materials.add(StandardMaterial {
        base_color: Color::srgb(0.45, 0.52, 0.60),
        perceptual_roughness: 0.85,
        ..default()
    });

    // Plane floor
    commands.spawn((
        Name::new("Floor"),
        Mesh3d(meshes.add(Plane3d::default().mesh().size(ARENA_WIDTH, ARENA_DEPTH))),
        MeshMaterial3d(floor_material),
        Transform::IDENTITY,
    ));

    // Four enclosing walls (flush corners, no overlapping faces)
    let half_w = ARENA_WIDTH * 0.5;
    let half_d = ARENA_DEPTH * 0.5;
    let half_h = WALL_HEIGHT * 0.5;
    let half_t = WALL_THICKNESS * 0.5;

    let ns_wall_mesh = meshes.add(Cuboid::new(
        ARENA_WIDTH + WALL_THICKNESS * 2.0,
        WALL_HEIGHT,
        WALL_THICKNESS,
    ));
    let ew_wall_mesh = meshes.add(Cuboid::new(WALL_THICKNESS, WALL_HEIGHT, ARENA_DEPTH));

    // North (front, -Z)
    commands.spawn((
        Name::new("Wall North"),
        Mesh3d(ns_wall_mesh.clone()),
        MeshMaterial3d(front_wall_material),
        Transform::from_xyz(0.0, half_h, -(half_d + half_t)),
    ));

    // South (back, +Z)
    commands.spawn((
        Name::new("Wall South"),
        Mesh3d(ns_wall_mesh),
        MeshMaterial3d(wall_material.clone()),
        Transform::from_xyz(0.0, half_h, half_d + half_t),
    ));

    // West (left, -X)
    commands.spawn((
        Name::new("Wall West"),
        Mesh3d(ew_wall_mesh.clone()),
        MeshMaterial3d(wall_material.clone()),
        Transform::from_xyz(-(half_w + half_t), half_h, 0.0),
    ));

    // East (right, +X)
    commands.spawn((
        Name::new("Wall East"),
        Mesh3d(ew_wall_mesh),
        MeshMaterial3d(wall_material),
        Transform::from_xyz(half_w + half_t, half_h, 0.0),
    ));

    // Directional light
    commands.spawn((
        Name::new("Directional Light"),
        DirectionalLight {
            illuminance: light_consts::lux::AMBIENT_DAYLIGHT,
            shadow_maps_enabled: true,
            ..default()
        },
        Transform::from_xyz(6.0, 12.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::input::mouse::AccumulatedMouseMotion;
    use bevy::time::TimeUpdateStrategy;
    use bevy::window::PrimaryWindow;

    use super::*;
    use crate::bot_movement::{InterpolatedTranslation, UeCharacterMovement};
    use crate::sce_parser::{LoadedScenario, WeaponCategory};
    use crate::scenario_runtime::{RunStats, Target};
    use crate::scenario_selector::{ScenarioChanged, ScenarioSelectorState};

    fn build_headless_game_app() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            PlayerCameraPlugin,
            BotMovementPlugin,
            ScenarioSelectorPlugin,
            ScenarioRuntimePlugin,
        ))
        .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
            1.0 / 60.0,
        )))
        .init_resource::<Assets<Mesh>>()
        .init_resource::<Assets<StandardMaterial>>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .add_systems(Startup, setup_scene);

        // Spawn a primary window with locked cursor so cursor-gated systems execute.
        app.world_mut().spawn((
            PrimaryWindow,
            Window::default(),
            CursorOptions {
                grab_mode: CursorGrabMode::Locked,
                visible: false,
                ..default()
            },
        ));

        app
    }

    #[test]
    fn headless_app_schedule_has_no_query_conflicts() {
        let mut app = build_headless_game_app();

        // Run Startup + Update + FixedUpdate schedules to validate all system queries (catching B0001).
        app.update();
        app.world_mut().run_schedule(FixedUpdate);

        // Verify startup spawned all expected targets for the active LoadedScenario.
        let expected_bots = app.world().resource::<LoadedScenario>().bot_count;
        let mut target_query = app
            .world_mut()
            .query::<(&Target, &UeCharacterMovement, &InterpolatedTranslation)>();
        assert_eq!(target_query.iter(app.world()).count(), expected_bots);

        // Toggle scenario selector overlay open with Tab and verify cursor unlocks cleanly.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Tab);
        app.update();
        assert!(app.world().resource::<ScenarioSelectorState>().open);
        let cursor = app
            .world_mut()
            .query_filtered::<&CursorOptions, With<PrimaryWindow>>()
            .single(app.world())
            .expect("expected primary window cursor options");
        assert_eq!(cursor.grab_mode, CursorGrabMode::None);
        assert!(cursor.visible);

        // Toggle scenario selector closed with Tab and verify cursor re-locks.
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::Tab);
            keys.release(KeyCode::Tab);
            keys.press(KeyCode::Tab);
        }
        app.update();
        assert!(!app.world().resource::<ScenarioSelectorState>().open);
        let cursor = app
            .world_mut()
            .query_filtered::<&CursorOptions, With<PrimaryWindow>>()
            .single(app.world())
            .expect("expected primary window cursor options");
        assert_eq!(cursor.grab_mode, CursorGrabMode::Locked);
        assert!(!cursor.visible);
    }

    #[test]
    fn fully_auto_invincible_tracking_scores_per_damage() {
        let mut app = build_headless_game_app();
        app.update();

        // Switch to an invincible single-target FullyAuto tracking scenario.
        let mut tracking = LoadedScenario::default_fallback();
        tracking.name = "Synthetic Tracking".into();
        tracking.bot_count = 1;
        tracking.weapon.category = WeaponCategory::FullyAuto;
        tracking.weapon.time_between_shots = 0.05;
        tracking.weapon.damage_per_shot = 6.0;
        tracking.scoring.score_per_damage = 3.0;
        tracking.scoring.score_per_hit = 1.0;
        tracking.scoring.score_per_kill = 0.0;
        tracking.target.invincible = true;
        tracking.target.floating = true;

        *app.world_mut().resource_mut::<LoadedScenario>() = tracking;
        app.world_mut().write_message(ScenarioChanged);
        app.update();

        // Place the single target directly along the camera's forward ray (-Z at eye height 1.7).
        {
            let pos = Vec3::new(0.0, 1.7, -8.0);
            let mut q = app
                .world_mut()
                .query_filtered::<(&mut Transform, &mut InterpolatedTranslation), With<Target>>();
            for (mut tf, mut interp) in q.iter_mut(app.world_mut()) {
                tf.translation = pos;
                *interp = InterpolatedTranslation::new(pos);
            }
        }

        // Hold left mouse button across 10 frames (~0.167 s -> multiple FullyAuto shots).
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        for _ in 0..10 {
            app.update();
            app.world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .clear_just_pressed(MouseButton::Left);
        }

        let stats = *app.world().resource::<RunStats>();
        assert!(
            stats.shots_fired >= 3,
            "expected multiple FullyAuto shots while held, got {}",
            stats.shots_fired
        );
        assert_eq!(stats.shots_hit, stats.shots_fired);
        let expected_score = stats.shots_hit as f32 * (3.0 * 6.0 + 1.0);
        assert!(
            (stats.score - expected_score).abs() < 1e-4,
            "expected score {expected_score}, got {}",
            stats.score
        );

        // Target must remain alive because InvincibleBots=true.
        let mut q = app.world_mut().query::<&Target>();
        assert_eq!(q.iter(app.world()).count(), 1);
    }

    #[test]
    fn health_regen_and_negative_reflex_decay_behave_accurately() {
        let mut app = build_headless_game_app();
        app.update();

        // 1. Positive health regen after delay
        let mut regen_scenario = LoadedScenario::default_fallback();
        regen_scenario.bot_count = 1;
        regen_scenario.target.max_health = 100.0;
        regen_scenario.target.health_regen_per_sec = 50.0;
        regen_scenario.target.health_regen_delay = 0.05;
        regen_scenario.target.floating = true;

        *app.world_mut().resource_mut::<LoadedScenario>() = regen_scenario;
        app.world_mut().write_message(ScenarioChanged);
        app.update();

        {
            let mut q = app.world_mut().query::<&mut Target>();
            let mut target = q.single_mut(app.world_mut()).expect("single target");
            target.health = 40.0;
            target.time_since_last_hit = 0.0;
        }

        // First 2 frames (~0.033s < 0.05s delay): no regen yet.
        app.update();
        app.update();
        {
            let mut q = app.world_mut().query::<&Target>();
            let target = q.single(app.world()).expect("single target");
            assert!(
                (target.health - 40.0).abs() < 1e-4,
                "regened too early: {}",
                target.health
            );
        }

        // Next 6 frames (~0.10s past delay): should regenerate significantly.
        for _ in 0..6 {
            app.update();
        }
        {
            let mut q = app.world_mut().query::<&Target>();
            let target = q.single(app.world()).expect("single target");
            assert!(
                target.health > 42.0,
                "expected health regen, got {}",
                target.health
            );
        }

        // 2. Negative health regen (reflex target decays & respawns without granting kill score)
        let mut decay_scenario = LoadedScenario::default_fallback();
        decay_scenario.bot_count = 1;
        decay_scenario.scoring.score_per_kill = 100.0;
        decay_scenario.target.max_health = 10.0;
        decay_scenario.target.health_regen_per_sec = -100.0;
        decay_scenario.target.floating = true;

        *app.world_mut().resource_mut::<LoadedScenario>() = decay_scenario;
        app.world_mut().write_message(ScenarioChanged);
        app.update();

        let original_entity = {
            let mut q = app.world_mut().query_filtered::<Entity, With<Target>>();
            q.single(app.world()).expect("single reflex target")
        };

        // Run ~12 frames (0.2s -> -20 hp, enough to expire 10 hp target and respawn replacement).
        for _ in 0..12 {
            app.update();
        }

        let current_entity = {
            let mut q = app.world_mut().query_filtered::<Entity, With<Target>>();
            q.single(app.world()).expect("replacement reflex target")
        };
        assert_ne!(
            original_entity, current_entity,
            "expected expired reflex target to respawn"
        );
        assert!(
            app.world().resource::<RunStats>().score.abs() < 1e-5,
            "expired reflex target must not award kill score"
        );
    }
}
