mod benchmark_ui;
mod benchmarks;
mod bot_movement;
mod crosshair;
mod fps_counter;
mod map_loader;
mod player_camera;
mod sce_parser;
mod scenario_runtime;
mod score_db;
mod settings_ui;
mod sound;
mod steam_workshop;
mod themes;

use std::num::NonZero;

use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, MonitorSelection, PresentMode, WindowMode};

use benchmark_ui::BenchmarkUiPlugin;
use benchmarks::BenchmarksPlugin;
use bot_movement::BotMovementPlugin;
use crosshair::CrosshairPlugin;
use fps_counter::FpsCounterPlugin;
use map_loader::MapLoaderPlugin;
use player_camera::PlayerCameraPlugin;
use scenario_runtime::ScenarioRuntimePlugin;
use score_db::ScoreDbPlugin;
use settings_ui::SettingsUiPlugin;
use sound::SoundPlugin;
use steam_workshop::SteamWorkshopPlugin;
use themes::ThemePlugin;

pub(crate) const ARENA_WIDTH: f32 = 24.0;
pub(crate) const ARENA_DEPTH: f32 = 24.0;
pub(crate) const WALL_HEIGHT: f32 = 8.0;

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
            ThemePlugin::default(),
            MapLoaderPlugin,
            ScenarioRuntimePlugin,
            SteamWorkshopPlugin::live(),
            FpsCounterPlugin,
            BenchmarksPlugin::default(),
            ScoreDbPlugin::default(),
            CrosshairPlugin::default(),
            SoundPlugin::default(),
            BenchmarkUiPlugin,
            SettingsUiPlugin::default(),
        ))
        .add_systems(Startup, setup_scene)
        .run();
}

/// Spawns a single shadowless key directional light paired with global ambient fill so both
/// open arenas and ceiling-enclosed KovaaK's maps stay crisp while minimizing PBR light cost.
fn setup_scene(mut commands: Commands) {
    commands.insert_resource(GlobalAmbientLight {
        color: Color::WHITE,
        brightness: 220.0,
        affects_lightmapped_meshes: false,
    });

    commands.spawn((
        Name::new("Key Directional Light"),
        DirectionalLight {
            illuminance: 4_000.0,
            shadow_maps_enabled: false,
            ..default()
        },
        Transform::from_xyz(8.0, 14.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
}

#[cfg(test)]
mod tests {
    use std::f32::consts::FRAC_PI_4;
    use std::path::PathBuf;
    use std::time::Duration;

    use bevy::input::mouse::AccumulatedMouseMotion;
    use bevy::mesh::VertexAttributeValues;
    use bevy::render::view::{DebandDither, Msaa, Tonemapping};
    use bevy::time::TimeUpdateStrategy;
    use bevy::window::PrimaryWindow;

    use super::*;
    use crate::bot_movement::{InterpolatedTranslation, UeCharacterMovement};
    use crate::fps_counter::{FpsCounterRoot, FpsCounterState, FpsCounterText};
    use crate::map_loader::{ActiveMapBounds, MapGeometryEntity};
    use crate::crosshair::{
        CrosshairConfig, CrosshairImage, CrosshairRegistry, DEFAULT_DOT_CROSSHAIR_ID,
    };
    use crate::player_camera::{CameraFov, MouseSensitivity};
    use bevy::audio::{AudioPlayer, AudioSource, PlaybackSettings, Volume};
    use crate::settings_ui::{
        CrosshairSelectButton, SettingsUiState, SoundSelectButton, SoundSlotSelectButton,
    };
    use crate::sound::{CombatSoundPlayback, NONE_SOUND_ID, SoundConfig, SoundRegistry, SoundSlot};
    use crate::sce_parser::{
        DEFAULT_SCENARIOS_DIR, HitboxShape, LoadedScenario, WeaponCategory, load_scenario_from_file,
    };
    use crate::benchmark_ui::{BenchmarkUiState, SteamStatusPillText, ThemeSelectorText};
    use crate::themes::{KovaakTheme, SkyDome, ThemeRegistry, ThemeVec3};
    use crate::scenario_runtime::{
        AccuracyHudText, CROSSHAIR_BASE_COLOR, CROSSHAIR_HIT_FLASH_COLOR, CrosshairDot, RunStats,
        ScenarioChanged, ScenarioHudText, ScoreHudText, Target, TargetAssets, TimeHudText,
        WeaponState,
    };
    use crate::steam_workshop::{ScenarioDownloadReady, SteamWorkshopState};

    fn build_headless_game_app() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            PlayerCameraPlugin,
            BotMovementPlugin,
            ThemePlugin::default(),
            MapLoaderPlugin,
            ScenarioRuntimePlugin,
            SteamWorkshopPlugin::offline(),
            FpsCounterPlugin,
            BenchmarksPlugin::default(),
            ScoreDbPlugin::in_memory(),
            CrosshairPlugin::default(),
            SoundPlugin::default(),
            BenchmarkUiPlugin,
            SettingsUiPlugin::in_memory(),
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

    fn mesh_half_extents(mesh: &Mesh) -> Vec3 {
        let Some(VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("expected Float32x3 vertex positions on target mesh");
        };

        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for &[x, y, z] in positions {
            let p = Vec3::new(x, y, z);
            min = min.min(p);
            max = max.max(p);
        }
        (max - min) * 0.5
    }

    #[test]
    fn headless_app_schedule_has_no_query_conflicts() {
        let mut app = build_headless_game_app();

        // Run Startup + Update + FixedUpdate schedules to validate all system queries (catching B0001).
        app.update();
        app.world_mut().run_schedule(FixedUpdate);

        // Verify map geometry spawned and camera was positioned at ActiveMapBounds.player_camera_pos.
        let map_entity_count = app
            .world_mut()
            .query_filtered::<Entity, With<MapGeometryEntity>>()
            .iter(app.world())
            .count();
        assert!(
            map_entity_count > 0,
            "expected MapLoaderPlugin to spawn map geometry entities on Startup"
        );
        let expected_cam_pos = app.world().resource::<ActiveMapBounds>().player_camera_pos;
        let cam_tf = app
            .world_mut()
            .query_filtered::<&Transform, With<Camera3d>>()
            .single(app.world())
            .expect("expected spawned Camera3d");
        assert!(
            cam_tf.translation.distance(expected_cam_pos) < 1e-4,
            "camera position {:?} != expected player spawn {:?}",
            cam_tf.translation,
            expected_cam_pos
        );

        // Verify startup spawned all expected targets for the active LoadedScenario.
        let expected_bots = app.world().resource::<LoadedScenario>().bot_count;
        let mut target_query =
            app.world_mut()
                .query::<(&Target, &UeCharacterMovement, &InterpolatedTranslation)>();
        assert_eq!(target_query.iter(app.world()).count(), expected_bots);

        // Verify offline SteamWorkshopState in headless test runs.
        assert!(!app.world().resource::<SteamWorkshopState>().is_connected());

        // Toggle Benchmark UI overlay open with Tab and verify cursor unlocks cleanly.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Tab);
        app.update();
        assert!(app.world().resource::<BenchmarkUiState>().open);
        let cursor = app
            .world_mut()
            .query_filtered::<&CursorOptions, With<PrimaryWindow>>()
            .single(app.world())
            .expect("expected primary window cursor options");
        assert_eq!(cursor.grab_mode, CursorGrabMode::None);
        assert!(cursor.visible);

        // Toggle Benchmark UI closed with Tab and verify cursor re-locks.
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::Tab);
            keys.release(KeyCode::Tab);
            keys.press(KeyCode::Tab);
        }
        app.update();
        assert!(!app.world().resource::<BenchmarkUiState>().open);
        let cursor = app
            .world_mut()
            .query_filtered::<&CursorOptions, With<PrimaryWindow>>()
            .single(app.world())
            .expect("expected primary window cursor options");
        assert_eq!(cursor.grab_mode, CursorGrabMode::Locked);
        assert!(!cursor.visible);
    }

    #[test]
    fn hud_does_not_mutate_unchanged_text_and_camera_uses_fast_render_settings() {
        let mut app = build_headless_game_app();
        app.update();

        // Verify camera opts out of 4x MSAA, LUT tonemapping, and dithering.
        let (msaa, tonemapping, dither) = app
            .world_mut()
            .query_filtered::<(&Msaa, &Tonemapping, &DebandDither), With<Camera3d>>()
            .single(app.world())
            .expect("expected player camera render settings");
        assert_eq!(*msaa, Msaa::Off);
        assert_eq!(*tonemapping, Tonemapping::None);
        assert_eq!(*dither, DebandDither::Disabled);

        // Verify scene uses a single shadowless directional light plus GlobalAmbientLight.
        let light_count = app
            .world_mut()
            .query::<&DirectionalLight>()
            .iter(app.world())
            .count();
        assert_eq!(light_count, 1);
        assert!(app.world().resource::<GlobalAmbientLight>().brightness > 0.0);

        // Set time cleanly inside a 0.1s bucket (59.94s -> next frame 59.923s, both display 59.9s).
        app.world_mut().resource_mut::<RunStats>().time_remaining = 59.94;
        app.update();

        let prev_ticks = {
            let mut q = app.world_mut().query_filtered::<Ref<Text>, Or<(
                With<ScenarioHudText>,
                With<ScoreHudText>,
                With<AccuracyHudText>,
                With<TimeHudText>,
            )>>();
            q.iter(app.world())
                .map(|r| r.last_changed())
                .collect::<Vec<_>>()
        };

        // Advance one 60 Hz frame (~0.0167s); displayed HUD strings do not change, so no Text
        // entity should be marked changed (avoiding per-frame text shaping and UI layout).
        app.update();

        let next_ticks = {
            let mut q = app.world_mut().query_filtered::<Ref<Text>, Or<(
                With<ScenarioHudText>,
                With<ScoreHudText>,
                With<AccuracyHudText>,
                With<TimeHudText>,
            )>>();
            q.iter(app.world())
                .map(|r| r.last_changed())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            prev_ticks, next_ticks,
            "HUD Text components must not be mutated on frames where displayed strings are unchanged"
        );
    }

    #[test]
    fn fps_counter_updates_readout_and_toggles_with_f3() {
        let mut app = build_headless_game_app();

        // Advance a few frames at manual 60 Hz duration so FrameTimeDiagnosticsPlugin records samples.
        for _ in 0..3 {
            app.update();
        }

        let fps_text = app
            .world_mut()
            .query_filtered::<&Text, With<FpsCounterText>>()
            .single(app.world())
            .expect("expected FPS counter text");
        assert_eq!(fps_text.0, "FPS: 60 (16.7 ms)");

        // Pressing F3 hides the FPS counter panel.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::F3);
        app.update();
        assert!(!app.world().resource::<FpsCounterState>().visible);
        let (node, vis) = app
            .world_mut()
            .query_filtered::<(&Node, &Visibility), With<FpsCounterRoot>>()
            .single(app.world())
            .expect("expected FPS counter root");
        assert_eq!(node.display, Display::None);
        assert_eq!(*vis, Visibility::Hidden);

        // Pressing F3 again restores visibility.
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::F3);
            keys.release(KeyCode::F3);
            keys.press(KeyCode::F3);
        }
        app.update();
        assert!(app.world().resource::<FpsCounterState>().visible);
        let (node, vis) = app
            .world_mut()
            .query_filtered::<(&Node, &Visibility), With<FpsCounterRoot>>()
            .single(app.world())
            .expect("expected FPS counter root");
        assert_eq!(node.display, Display::Flex);
        assert_eq!(*vis, Visibility::Visible);
    }

    #[test]
    fn embedded_pasu_map_places_camera_and_targets_at_real_scale_without_clip_meshes() {
        let mut app = build_headless_game_app();
        app.update();

        let pasu_path = PathBuf::from(DEFAULT_SCENARIOS_DIR)
            .join("1w3ts Pasu Perfected Micro Goated Larger.sce");
        let pasu = load_scenario_from_file(&pasu_path)
            .expect("expected Pasu scenario file in test_scenarios/");
        let expected_visible_tris: usize = pasu
            .embedded_map
            .as_ref()
            .expect("Pasu must have embedded map")
            .brushes
            .iter()
            .filter(|b| b.kind.is_visible())
            .map(|b| b.triangles.len())
            .sum();
        let clip_count = pasu.embedded_map.as_ref().unwrap().clip_brush_count();
        assert!(
            clip_count > 0,
            "Pasu embedded map should contain invisible clip brushes"
        );

        *app.world_mut().resource_mut::<LoadedScenario>() = pasu;
        app.world_mut().write_message(ScenarioChanged);
        app.update();
        app.world_mut().run_schedule(FixedUpdate);

        let bounds = app.world().resource::<ActiveMapBounds>().clone();
        assert!(bounds.has_embedded_map);
        assert!(
            bounds.spawn_distance_min_m > 100.0,
            "Pasu bots should spawn >100m away at MapScale=4.0, got {:.1}m",
            bounds.spawn_distance_min_m
        );

        // Camera matches embedded map PlayerSpawn + eye height.
        let cam_tf = *app
            .world_mut()
            .query_filtered::<&Transform, With<Camera3d>>()
            .single(app.world())
            .expect("camera");
        assert!(cam_tf.translation.distance(bounds.player_camera_pos) < 1e-4);

        // Rendered map geometry triangle count matches visible solid brushes only (clip brushes excluded).
        let rendered_tris: usize = {
            let mut q = app
                .world_mut()
                .query_filtered::<&Mesh3d, With<MapGeometryEntity>>();
            let handles: Vec<Handle<Mesh>> = q.iter(app.world()).map(|m| m.0.clone()).collect();
            let meshes = app.world().resource::<Assets<Mesh>>();
            handles
                .iter()
                .map(|h| {
                    meshes
                        .get(h)
                        .and_then(|m| m.indices())
                        .map(|idx| idx.len() / 3)
                        .unwrap_or(0)
                })
                .sum()
        };
        assert_eq!(
            rendered_tris, expected_visible_tris,
            "only visible brushes should be rendered (clip brushes must never produce meshes)"
        );

        // All 3 targets have 1.50m (150cm) radius and spawn in the real map volume (>80m from camera).
        let targets: Vec<(f32, Vec3)> = app
            .world_mut()
            .query::<(&Target, &Transform)>()
            .iter(app.world())
            .map(|(t, tf)| (t.radius(), tf.translation))
            .collect();
        assert_eq!(targets.len(), 3);
        for (radius, pos) in targets {
            assert!(
                (radius - 1.50).abs() < 1e-4,
                "expected 1.50m radius, got {radius}"
            );
            let dist = pos.distance(cam_tf.translation);
            assert!(
                dist > 80.0,
                "Pasu target at {pos:?} is too close ({dist:.1}m) to player {:?}",
                cam_tf.translation
            );
        }

    }

    #[test]
    fn same_frame_flick_click_has_zero_frame_lag() {
        let mut app = build_headless_game_app();
        app.update();

        let mut scenario = LoadedScenario::default_fallback();
        scenario.bot_count = 1;
        scenario.weapon.category = WeaponCategory::SemiAuto;
        scenario.weapon.time_between_shots = 0.0;
        scenario.target.floating = true;
        scenario.target.hitbox = HitboxShape::Sphere { radius: 0.35 };
        scenario.target.radius_m = 0.35;
        scenario.target.height_m = 0.70;

        *app.world_mut().resource_mut::<LoadedScenario>() = scenario;
        app.world_mut().write_message(ScenarioChanged);
        app.update();

        // Place target 45° to the right of the camera's initial -Z look direction.
        let off_axis_pos = Vec3::new(6.0, 1.7, -6.0);
        {
            let mut q = app
                .world_mut()
                .query_filtered::<(&mut Transform, &mut InterpolatedTranslation), With<Target>>();
            for (mut tf, mut interp) in q.iter_mut(app.world_mut()) {
                tf.translation = off_axis_pos;
                *interp = InterpolatedTranslation::new(off_axis_pos);
            }
        }

        // Compute exact raw mouse counts required to flick 45° right in a single frame.
        let rad_per_count = app
            .world()
            .resource::<MouseSensitivity>()
            .radians_per_count();
        let counts_right = FRAC_PI_4 / rad_per_count;

        // Inject BOTH the 45° mouse flick AND the left-click on the exact same frame.
        app.world_mut()
            .resource_mut::<AccumulatedMouseMotion>()
            .delta = Vec2::new(counts_right, 0.0);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);

        app.update();

        let stats = *app.world().resource::<RunStats>();
        assert_eq!(stats.shots_fired, 1);
        assert_eq!(
            stats.shots_hit, 1,
            "flick-click must register on the same frame as rotate_camera with zero lag"
        );
    }

    #[test]
    fn visual_mesh_dimensions_match_raycast_hitbox_1_to_1() {
        let mut app = build_headless_game_app();
        app.update();

        // 1. Capsule scenario (with VisualScale already applied to HitboxShape)
        let mut capsule_scenario = LoadedScenario::default_fallback();
        capsule_scenario.bot_count = 1;
        capsule_scenario.target.visual_scale = 1.5;
        capsule_scenario.target.hitbox = HitboxShape::from_dimensions_meters(0.60, 3.00);
        capsule_scenario.target.radius_m = capsule_scenario.target.hitbox.radius();
        capsule_scenario.target.height_m = capsule_scenario.target.hitbox.total_height();

        *app.world_mut().resource_mut::<LoadedScenario>() = capsule_scenario;
        app.world_mut().write_message(ScenarioChanged);
        app.update();

        {
            let (target, mesh_handle, tf) = app
                .world_mut()
                .query::<(&Target, &Mesh3d, &Transform)>()
                .single(app.world())
                .expect("single capsule target");
            assert_eq!(tf.scale, Vec3::ONE);
            let mesh = app
                .world()
                .resource::<Assets<Mesh>>()
                .get(&mesh_handle.0)
                .expect("capsule mesh asset");
            let half = mesh_half_extents(mesh);
            assert!(
                (half.x - target.radius()).abs() < 0.02,
                "capsule X half-extent {} != radius {}",
                half.x,
                target.radius()
            );
            assert!(
                (half.z - target.radius()).abs() < 0.02,
                "capsule Z half-extent {} != radius {}",
                half.z,
                target.radius()
            );
            assert!(
                (half.y - target.half_height()).abs() < 0.02,
                "capsule Y half-extent {} != half_height {}",
                half.y,
                target.half_height()
            );
        }

        // 2. Sphere scenario
        let mut sphere_scenario = LoadedScenario::default_fallback();
        sphere_scenario.bot_count = 1;
        sphere_scenario.target.hitbox = HitboxShape::Sphere { radius: 0.72 };
        sphere_scenario.target.radius_m = 0.72;
        sphere_scenario.target.height_m = 1.44;

        *app.world_mut().resource_mut::<LoadedScenario>() = sphere_scenario;
        app.world_mut().write_message(ScenarioChanged);
        app.update();

        {
            let (target, mesh_handle, tf) = app
                .world_mut()
                .query::<(&Target, &Mesh3d, &Transform)>()
                .single(app.world())
                .expect("single sphere target");
            assert_eq!(tf.scale, Vec3::ONE);
            let mesh = app
                .world()
                .resource::<Assets<Mesh>>()
                .get(&mesh_handle.0)
                .expect("sphere mesh asset");
            let half = mesh_half_extents(mesh);
            assert!((half.x - target.radius()).abs() < 0.02);
            assert!((half.y - target.radius()).abs() < 0.02);
            assert!((half.z - target.radius()).abs() < 0.02);
        }
    }

    #[test]
    fn semiauto_rapid_clicks_and_ammo_reloaded_on_kill_never_drop_shots() {
        let mut app = build_headless_game_app();
        app.update();

        // SemiAuto with unconfigured TimeBetweenShots (0.0) and ww4t-style 3-round mag + 3 refunded on kill.
        let mut scenario = LoadedScenario::default_fallback();
        scenario.bot_count = 1;
        scenario.weapon.category = WeaponCategory::SemiAuto;
        scenario.weapon.time_between_shots = 0.0;
        scenario.weapon.damage_per_shot = 25.0;
        scenario.weapon.magazine_max = 3;
        scenario.weapon.ammo_per_shot = 1;
        scenario.weapon.ammo_reloaded_on_kill = 3;
        scenario.weapon.cancel_reload_on_kill = true;
        scenario.weapon.reload_time = 0.7;
        scenario.target.max_health = 1.0;
        scenario.target.floating = true;

        *app.world_mut().resource_mut::<LoadedScenario>() = scenario;
        app.world_mut().write_message(ScenarioChanged);
        app.update();

        // Fire 5 consecutive single-frame clicks directly onto the target (each kills & refunds mag).
        for i in 0..5u32 {
            let pos = Vec3::new(0.0, 1.7, -8.0);
            {
                let mut q = app
                    .world_mut()
                    .query_filtered::<(&mut Transform, &mut InterpolatedTranslation), With<Target>>(
                    );
                for (mut tf, mut interp) in q.iter_mut(app.world_mut()) {
                    tf.translation = pos;
                    *interp = InterpolatedTranslation::new(pos);
                }
            }

            {
                let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
                mouse.release(MouseButton::Left);
                mouse.clear_just_pressed(MouseButton::Left);
                mouse.press(MouseButton::Left);
            }
            app.update();

            let weapon_state = *app.world().resource::<WeaponState>();
            assert!(
                !weapon_state.is_reloading(),
                "kill #{i} must refund ammo instead of entering reload lockout"
            );
            assert_eq!(weapon_state.ammo, 3);
        }

        let stats = *app.world().resource::<RunStats>();
        assert_eq!(stats.shots_fired, 5);
        assert_eq!(stats.shots_hit, 5);
    }

    #[test]
    fn non_lethal_hit_flashes_target_material_and_crosshair_then_restores() {
        let mut app = build_headless_game_app();
        app.update();

        // 3-tap SemiAuto scenario
        let mut scenario = LoadedScenario::default_fallback();
        scenario.name = "Three Tap Test".into();
        scenario.bot_count = 1;
        scenario.weapon.category = WeaponCategory::SemiAuto;
        scenario.weapon.time_between_shots = 0.0;
        scenario.weapon.damage_per_shot = 25.0;
        scenario.target.max_health = 75.0;
        scenario.target.floating = true;

        *app.world_mut().resource_mut::<LoadedScenario>() = scenario;
        app.world_mut().write_message(ScenarioChanged);
        app.update();

        // Place target on crosshair ray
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

        // Fire one non-lethal shot (75 -> 50 HP)
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        {
            let mut mouse = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            mouse.clear_just_pressed(MouseButton::Left);
            mouse.release(MouseButton::Left);
        }

        // Immediately after hit: target material is hit_flash_material and crosshair is yellow/flash color.
        {
            let hit_flash_mat = app
                .world()
                .resource::<TargetAssets>()
                .hit_flash_material
                .clone();
            let (target, mat) = app
                .world_mut()
                .query::<(&Target, &MeshMaterial3d<StandardMaterial>)>()
                .single(app.world())
                .expect("surviving hit target");
            assert!((target.health - 50.0).abs() < 1e-4);
            assert!(target.hit_flash_timer > 0.0);
            assert_eq!(mat.0, hit_flash_mat);

            let crosshair_bg = app
                .world_mut()
                .query_filtered::<&BackgroundColor, With<CrosshairDot>>()
                .single(app.world())
                .expect("crosshair dot");
            assert_eq!(crosshair_bg.0, CROSSHAIR_HIT_FLASH_COLOR);
        }

        // Advance 5 frames (~0.083s > 0.06s): both target material and crosshair restore to base colors.
        for _ in 0..5 {
            app.update();
        }
        {
            let base_mat = app.world().resource::<TargetAssets>().base_material.clone();
            let (target, mat) = app
                .world_mut()
                .query::<(&Target, &MeshMaterial3d<StandardMaterial>)>()
                .single(app.world())
                .expect("restored target");
            assert!((target.health - 50.0).abs() < 1e-4);
            assert_eq!(target.hit_flash_timer, 0.0);
            assert_eq!(mat.0, base_mat);

            let crosshair_bg = app
                .world_mut()
                .query_filtered::<&BackgroundColor, With<CrosshairDot>>()
                .single(app.world())
                .expect("crosshair dot");
            assert_eq!(crosshair_bg.0, CROSSHAIR_BASE_COLOR);
        }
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

    #[test]
    fn completing_a_run_auto_saves_to_score_db_and_updates_pb_cache() {
        let mut app = build_headless_game_app();
        app.update();

        // Confirm BenchmarkRegistry and ScoreDb resources initialized cleanly without panicking.
        assert!(app.world().contains_resource::<crate::benchmarks::BenchmarkRegistry>());
        let active_name = app.world().resource::<LoadedScenario>().name.clone();
        assert_eq!(
            app.world()
                .resource::<crate::score_db::ScoreDb>()
                .personal_best(&active_name),
            None
        );

        // Simulate a run nearing completion with a recorded score and shots.
        {
            let mut stats = app.world_mut().resource_mut::<RunStats>();
            stats.score = 420.0;
            stats.shots_fired = 10;
            stats.shots_hit = 8;
            stats.time_remaining = 0.005;
            stats.finished = false;
        }

        // Next frame ticks the timer to 0.0, emits RunCompleted, and ScoreDbPlugin saves it.
        app.update();
        assert!(app.world().resource::<RunStats>().finished);

        let db = app.world().resource::<crate::score_db::ScoreDb>();
        assert_eq!(db.personal_best(&active_name), Some(420.0));
        assert_eq!(db.total_run_count().unwrap(), 1);
        let outcome = db.last_outcome().expect("expected recorded run outcome");
        assert!(outcome.is_new_pb);
        assert_eq!(outcome.previous_pb, None);
    }

    #[test]
    fn benchmark_ui_toggles_with_tab_and_b_and_auto_launches_downloaded_scenario() {
        let mut app = build_headless_game_app();
        app.update();

        // Verify top HUD bar displays `[Tab] Benchmarks` and no standalone Scenarios hint.
        let hud_texts: Vec<String> = app
            .world_mut()
            .query::<&Text>()
            .iter(app.world())
            .map(|t| t.0.clone())
            .collect();
        assert!(
            hud_texts.iter().any(|t| t == "[Tab] Benchmarks"),
            "expected top HUD bar to display `[Tab] Benchmarks`"
        );
        assert!(
            !hud_texts.iter().any(|t| t.contains("[Tab] Scenarios")),
            "standalone Scenarios hint must be removed"
        );

        // Open Benchmark UI with Tab -> cursor unlocks, BenchmarkUiState.open is true,
        // and header pill reports `Steam: Offline` in headless tests.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Tab);
        app.update();
        assert!(app.world().resource::<BenchmarkUiState>().open);
        let cursor = app
            .world_mut()
            .query_filtered::<&CursorOptions, With<PrimaryWindow>>()
            .single(app.world())
            .expect("primary window cursor");
        assert_eq!(cursor.grab_mode, CursorGrabMode::None);
        assert!(cursor.visible);

        let steam_pill = app
            .world_mut()
            .query_filtered::<&Text, With<SteamStatusPillText>>()
            .single(app.world())
            .expect("expected Steam status pill in benchmark header");
        assert_eq!(steam_pill.0, "Steam: Offline");

        // Close Benchmark UI with KeyB alias -> cursor re-locks.
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::Tab);
            keys.release(KeyCode::Tab);
            keys.press(KeyCode::KeyB);
        }
        app.update();
        assert!(!app.world().resource::<BenchmarkUiState>().open);
        let cursor = app
            .world_mut()
            .query_filtered::<&CursorOptions, With<PrimaryWindow>>()
            .single(app.world())
            .expect("primary window cursor");
        assert_eq!(cursor.grab_mode, CursorGrabMode::Locked);
        assert!(!cursor.visible);

        // Re-open with KeyB alias and verify completed Workshop download auto-launches.
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::KeyB);
            keys.release(KeyCode::KeyB);
            keys.press(KeyCode::KeyB);
        }
        app.update();
        assert!(app.world().resource::<BenchmarkUiState>().open);

        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::KeyB);
            keys.release(KeyCode::KeyB);
        }

        let target_sce = PathBuf::from(DEFAULT_SCENARIOS_DIR).join("ww4t Voltaic.sce");
        app.world_mut().write_message(ScenarioDownloadReady {
            scenario_name: "ww4t Voltaic".to_string(),
            path: target_sce,
            auto_launch: true,
        });
        app.update();

        assert!(
            !app.world().resource::<BenchmarkUiState>().open,
            "auto-launch should close the benchmark overlay"
        );
        assert_eq!(
            app.world().resource::<LoadedScenario>().name,
            "ww4t Voltaic"
        );
        let cursor = app
            .world_mut()
            .query_filtered::<&CursorOptions, With<PrimaryWindow>>()
            .single(app.world())
            .expect("primary window cursor");
        assert_eq!(cursor.grab_mode, CursorGrabMode::Locked);
        assert!(!cursor.visible);
    }

    #[test]
    fn themes_apply_clover_alternate_look_at_glow_hit_override_and_f2_cycling() {
        let mut app = build_headless_game_app();
        app.update();

        // Default theme from themes/ is clover-alternate with black target overrides & sky dome visible.
        assert_eq!(
            app.world().resource::<ThemeRegistry>().active_theme().theme_name,
            "clover-alternate"
        );
        let sky_vis = *app
            .world_mut()
            .query_filtered::<&Visibility, With<SkyDome>>()
            .single(app.world())
            .expect("SkyDome");
        assert_eq!(sky_vis, Visibility::Visible);

        {
            let base_mat_handle = app.world().resource::<TargetAssets>().base_material.clone();
            let base_mat = app
                .world()
                .resource::<Assets<StandardMaterial>>()
                .get(&base_mat_handle)
                .expect("target base material");
            let srgba = base_mat.base_color.to_srgba();
            assert!(
                srgba.red < 0.01 && srgba.green < 0.01 && srgba.blue < 0.01,
                "clover-alternate should override targets to black, got {srgba:?}"
            );
        }

        // Open Benchmark overlay and confirm ThemeSelectorText displays clover-alternate.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Tab);
        app.update();
        let selector_text = app
            .world_mut()
            .query_filtered::<&Text, With<ThemeSelectorText>>()
            .single(app.world())
            .expect("expected ThemeSelectorText in benchmark top bar")
            .0
            .clone();
        assert!(
            selector_text.contains("clover-alternate"),
            "unexpected theme selector label: {selector_text}"
        );

        // Close overlay and test F2 cycling + look-at HDR glow & hit color override.
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::Tab);
            keys.release(KeyCode::Tab);
            keys.press(KeyCode::Tab);
        }
        app.update();
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::Tab);
            keys.release(KeyCode::Tab);
        }
        assert!(!app.world().resource::<BenchmarkUiState>().open);

        let mut glow_theme = KovaakTheme::clover_alternate_builtin();
        glow_theme.theme_name = "hover-glow-test".to_string();
        glow_theme.override_enemy_body_color = true;
        glow_theme.override_enemy_head_color = true;
        glow_theme.enemy_body_color = ThemeVec3::new(0.1, 0.2, 0.9);
        glow_theme.enemy_head_color = ThemeVec3::new(0.1, 0.2, 0.9);
        glow_theme.change_enemy_color_on_look_at = true;
        glow_theme.enemy_body_color_on_look_at = ThemeVec3::new(1.0, 0.8, 0.0);
        glow_theme.enemy_head_color_on_look_at = ThemeVec3::new(1.0, 0.8, 0.0);
        glow_theme.enemy_glow_up_body_on_look_at = 1000.0;
        glow_theme.enemy_glow_up_head_on_look_at = 1000.0;
        glow_theme.change_enemy_color_on_hit = true;
        glow_theme.enemy_body_color_on_hit = ThemeVec3::new(0.0, 1.0, 0.2);
        glow_theme.enemy_head_color_on_hit = ThemeVec3::new(0.0, 1.0, 0.2);
        glow_theme.enemy_glow_up_body_on_hit = 4.0;
        glow_theme.enemy_glow_up_head_on_hit = 4.0;

        *app.world_mut().resource_mut::<ThemeRegistry>() =
            ThemeRegistry::from_themes(vec![KovaakTheme::clover_alternate_builtin(), glow_theme]);
        app.update();

        // Press F2 to switch to hover-glow-test.
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::Tab);
            keys.release(KeyCode::Tab);
            keys.press(KeyCode::F2);
        }
        app.update();
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::F2);
            keys.release(KeyCode::F2);
        }
        assert_eq!(
            app.world().resource::<ThemeRegistry>().active_theme().theme_name,
            "hover-glow-test"
        );

        // Configure single multi-tap target directly in front of camera crosshair.
        let mut scenario = LoadedScenario::default_fallback();
        scenario.bot_count = 1;
        scenario.weapon.category = WeaponCategory::SemiAuto;
        scenario.weapon.time_between_shots = 0.0;
        scenario.weapon.damage_per_shot = 25.0;
        scenario.target.max_health = 100.0;
        scenario.target.floating = true;
        *app.world_mut().resource_mut::<LoadedScenario>() = scenario;
        app.world_mut().write_message(ScenarioChanged);
        app.update();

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
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::F2);
            keys.release(KeyCode::F2);
        }
        app.update();

        // Crosshair intersects target -> material switches to look_at_material with HDR emissive boost.
        {
            let look_at_handle = app
                .world()
                .resource::<TargetAssets>()
                .look_at_material
                .clone();
            let target_mat = app
                .world_mut()
                .query_filtered::<&MeshMaterial3d<StandardMaterial>, With<Target>>()
                .single(app.world())
                .expect("hovered target");
            assert_eq!(target_mat.0, look_at_handle);

            let mat = app
                .world()
                .resource::<Assets<StandardMaterial>>()
                .get(&look_at_handle)
                .expect("look-at StandardMaterial");
            assert!(
                mat.emissive.red > 5.0,
                "expected HDR emissive boost on look-at, got {:?}",
                mat.emissive
            );
        }

        // Fire non-lethal shot -> switches to hit_flash_material tinted by enemyHeadColorOnHit (green).
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        {
            let hit_handle = app
                .world()
                .resource::<TargetAssets>()
                .hit_flash_material
                .clone();
            let target_mat = app
                .world_mut()
                .query_filtered::<&MeshMaterial3d<StandardMaterial>, With<Target>>()
                .single(app.world())
                .expect("hit target");
            assert_eq!(target_mat.0, hit_handle);

            let mat = app
                .world()
                .resource::<Assets<StandardMaterial>>()
                .get(&hit_handle)
                .expect("hit StandardMaterial");
            let srgba = mat.base_color.to_srgba();
            assert!(
                srgba.green > 0.9 && srgba.red < 0.1,
                "expected green hit override color, got {srgba:?}"
            );
        }
    }

    #[test]
    fn settings_menu_toggles_with_f1_switches_crosshairs_and_updates_camera_fov() {
        let mut app = build_headless_game_app();
        app.update();

        // HUD displays `[F1] Settings` hint alongside `[Tab] Benchmarks`.
        let hud_texts: Vec<String> = app
            .world_mut()
            .query::<&Text>()
            .iter(app.world())
            .map(|t| t.0.clone())
            .collect();
        assert!(hud_texts.iter().any(|t| t == "[F1] Settings"));

        // Initially Default Dot is visible and CrosshairImage is hidden.
        assert_eq!(
            app.world().resource::<CrosshairConfig>().selected_id,
            DEFAULT_DOT_CROSSHAIR_ID
        );
        let dot_vis = *app
            .world_mut()
            .query_filtered::<&Visibility, With<CrosshairDot>>()
            .single(app.world())
            .expect("CrosshairDot");
        let img_vis = *app
            .world_mut()
            .query_filtered::<&Visibility, With<CrosshairImage>>()
            .single(app.world())
            .expect("CrosshairImage");
        assert_eq!(dot_vis, Visibility::Visible);
        assert_eq!(img_vis, Visibility::Hidden);

        // Press F1 to open Settings Menu -> cursor unlocks & all 26 crosshair tiles spawn.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::F1);
        app.update();
        assert!(app.world().resource::<SettingsUiState>().open);
        let cursor = app
            .world_mut()
            .query_filtered::<&CursorOptions, With<PrimaryWindow>>()
            .single(app.world())
            .expect("primary window cursor");
        assert_eq!(cursor.grab_mode, CursorGrabMode::None);
        assert!(cursor.visible);

        let tile_count = app
            .world_mut()
            .query::<&CrosshairSelectButton>()
            .iter(app.world())
            .count();
        let expected_count = app.world().resource::<CrosshairRegistry>().entries().len();
        assert!(expected_count >= 26);
        assert_eq!(tile_count, expected_count);

        // Switch to `clover-ascended.png` at 1.5x scale and adjust FOV to 80°.
        {
            let mut cfg = app.world_mut().resource_mut::<CrosshairConfig>();
            cfg.selected_id = "clover-ascended.png".to_string();
            cfg.scale = 1.5;
        }
        app.world_mut().resource_mut::<CameraFov>().vertical_degrees = 80.0;
        app.update();

        let dot_vis = *app
            .world_mut()
            .query_filtered::<&Visibility, With<CrosshairDot>>()
            .single(app.world())
            .expect("CrosshairDot");
        let (img_vis, img_node, img_style) = app
            .world_mut()
            .query_filtered::<(&Visibility, &ImageNode, &Node), With<CrosshairImage>>()
            .single(app.world())
            .expect("CrosshairImage");
        assert_eq!(dot_vis, Visibility::Hidden);
        assert_eq!(*img_vis, Visibility::Visible);
        let expected_handle = app
            .world()
            .resource::<CrosshairRegistry>()
            .find_by_id("clover-ascended.png")
            .unwrap()
            .image
            .clone()
            .unwrap();
        assert_eq!(img_node.image, expected_handle);
        assert_eq!(img_style.width, Val::Px(75.0)); // 50 * 1.5
        assert_eq!(img_style.height, Val::Px(75.0));

        let proj = app
            .world_mut()
            .query_filtered::<&Projection, With<Camera3d>>()
            .single(app.world())
            .expect("Camera3d Projection");
        if let Projection::Perspective(persp) = proj {
            assert!((persp.fov - 80.0_f32.to_radians()).abs() < 1e-4);
        } else {
            panic!("expected PerspectiveProjection");
        }

        // Pressing Tab while Settings is open switches cleanly to Benchmarks.
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::F1);
            keys.release(KeyCode::F1);
            keys.press(KeyCode::Tab);
        }
        app.update();
        assert!(!app.world().resource::<SettingsUiState>().open);
        assert!(app.world().resource::<BenchmarkUiState>().open);

        // Pressing F1 from Benchmarks closes Benchmarks and opens Settings; pressing F1 again resumes gameplay.
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::Tab);
            keys.release(KeyCode::Tab);
            keys.press(KeyCode::F1);
        }
        app.update();
        assert!(app.world().resource::<SettingsUiState>().open);
        assert!(!app.world().resource::<BenchmarkUiState>().open);

        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::F1);
            keys.release(KeyCode::F1);
            keys.press(KeyCode::F1);
        }
        app.update();
        assert!(!app.world().resource::<SettingsUiState>().open);
        let cursor = app
            .world_mut()
            .query_filtered::<&CursorOptions, With<PrimaryWindow>>()
            .single(app.world())
            .expect("primary window cursor");
        assert_eq!(cursor.grab_mode, CursorGrabMode::Locked);
        assert!(!cursor.visible);
    }

    #[test]
    fn settings_sound_picker_and_combat_sound_playback_for_shoot_hit_kill() {
        let mut app = build_headless_game_app();
        app.update();

        // Open Settings Menu with F1 -> Audio & Sounds slot selectors and all sound tiles spawn.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::F1);
        app.update();

        let slot_btn_count = app
            .world_mut()
            .query::<&SoundSlotSelectButton>()
            .iter(app.world())
            .count();
        assert_eq!(slot_btn_count, 3, "expected Shoot, Hit, and Kill slot buttons");

        let sound_tile_count = app
            .world_mut()
            .query::<&SoundSelectButton>()
            .iter(app.world())
            .count();
        let expected_sounds = app.world().resource::<SoundRegistry>().entries().len();
        assert!(expected_sounds >= 21, "expected None + 20 sounds in sounds/");
        assert_eq!(sound_tile_count, expected_sounds);

        // Close Settings Menu so gameplay shooting is active again.
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::F1);
            keys.release(KeyCode::F1);
            keys.press(KeyCode::F1);
        }
        app.update();
        {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.clear_just_pressed(KeyCode::F1);
            keys.release(KeyCode::F1);
        }
        assert!(!app.world().resource::<SettingsUiState>().open);

        // Configure distinct sounds and volumes for Shooting, Hitting, and Killing.
        {
            let mut cfg = app.world_mut().resource_mut::<SoundConfig>();
            cfg.shoot_sound_id = "saya_kick_deeper.ogg".to_string();
            cfg.hit_sound_id = "osu-hit.wav".to_string();
            cfg.kill_sound_id = "Bell2.ogg".to_string();
            cfg.shoot_volume = 0.4;
            cfg.hit_volume = 0.75;
            cfg.kill_volume = 0.9;
        }
        let shoot_handle = app
            .world()
            .resource::<SoundRegistry>()
            .find_by_id("saya_kick_deeper.ogg")
            .unwrap()
            .source
            .clone()
            .unwrap();
        let hit_handle = app
            .world()
            .resource::<SoundRegistry>()
            .find_by_id("osu-hit.wav")
            .unwrap()
            .source
            .clone()
            .unwrap();
        let kill_handle = app
            .world()
            .resource::<SoundRegistry>()
            .find_by_id("Bell2.ogg")
            .unwrap()
            .source
            .clone()
            .unwrap();

        // Set up a 2-shot scenario (50 HP target, 25 dmg/shot) so shot 1 = non-lethal hit, shot 2 = kill.
        let mut scenario = LoadedScenario::default_fallback();
        scenario.bot_count = 1;
        scenario.target.max_health = 50.0;
        scenario.target.floating = true;
        scenario.target.hitbox = HitboxShape::Sphere { radius: 0.6 };
        scenario.weapon.category = WeaponCategory::SemiAuto;
        scenario.weapon.damage_per_shot = 25.0;
        scenario.weapon.time_between_shots = 0.0;
        *app.world_mut().resource_mut::<LoadedScenario>() = scenario;
        app.world_mut().write_message(ScenarioChanged);
        app.update();

        // Move the single target off the crosshair ray first to test a missed shot (Shoot only).
        let (cam_pos, cam_fwd) = {
            let mut q = app.world_mut().query_filtered::<&Transform, With<Camera3d>>();
            let t = q.single(app.world()).expect("camera");
            (t.translation, *t.forward())
        };
        {
            let off_ray = cam_pos + cam_fwd * 10.0 + Vec3::X * 8.0;
            let mut q = app
                .world_mut()
                .query_filtered::<(&mut Transform, &mut InterpolatedTranslation), With<Target>>();
            for (mut t, mut interp) in q.iter_mut(app.world_mut()) {
                t.translation = off_ray;
                *interp = InterpolatedTranslation::new(off_ray);
            }
        }

        // Helper to clear previously spawned playback entities between shots in headless mode.
        let clear_playbacks = |app: &mut App| {
            let entities: Vec<Entity> = app
                .world_mut()
                .query_filtered::<Entity, With<CombatSoundPlayback>>()
                .iter(app.world())
                .collect();
            for e in entities {
                app.world_mut().entity_mut(e).despawn();
            }
        };
        clear_playbacks(&mut app);

        // 1. Fire and miss -> only Shoot sound plays.
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        {
            let mut mb = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            mb.clear_just_pressed(MouseButton::Left);
            mb.release(MouseButton::Left);
        }
        {
            let spawned: Vec<(SoundSlot, Handle<AudioSource>, Volume)> = app
                .world_mut()
                .query::<(&CombatSoundPlayback, &AudioPlayer<AudioSource>, &PlaybackSettings)>()
                .iter(app.world())
                .map(|(p, a, s)| (p.slot, a.0.clone(), s.volume))
                .collect();
            assert_eq!(spawned.len(), 1, "miss should trigger only Shoot sound");
            assert_eq!(spawned[0].0, SoundSlot::Shoot);
            assert_eq!(spawned[0].1, shoot_handle);
            assert_eq!(spawned[0].2, Volume::Linear(0.4));
        }

        // 2. Place target on crosshair and fire non-lethal shot (50 -> 25 HP) -> Shoot + Hit play.
        clear_playbacks(&mut app);
        {
            let on_ray = cam_pos + cam_fwd * 10.0;
            let mut q = app
                .world_mut()
                .query_filtered::<(&mut Transform, &mut InterpolatedTranslation), With<Target>>();
            for (mut t, mut interp) in q.iter_mut(app.world_mut()) {
                t.translation = on_ray;
                *interp = InterpolatedTranslation::new(on_ray);
            }
        }
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        {
            let mut mb = app.world_mut().resource_mut::<ButtonInput<MouseButton>>();
            mb.clear_just_pressed(MouseButton::Left);
            mb.release(MouseButton::Left);
        }
        {
            let spawned: Vec<(SoundSlot, Handle<AudioSource>, Volume)> = app
                .world_mut()
                .query::<(&CombatSoundPlayback, &AudioPlayer<AudioSource>, &PlaybackSettings)>()
                .iter(app.world())
                .map(|(p, a, s)| (p.slot, a.0.clone(), s.volume))
                .collect();
            assert_eq!(spawned.len(), 2, "non-lethal hit should trigger Shoot + Hit");
            assert!(spawned.iter().any(|(s, h, v)| *s == SoundSlot::Shoot
                && *h == shoot_handle
                && *v == Volume::Linear(0.4)));
            assert!(spawned.iter().any(|(s, h, v)| *s == SoundSlot::Hit
                && *h == hit_handle
                && *v == Volume::Linear(0.75)));
        }

        // 3. Fire lethal shot (25 -> 0 HP) with Shoot muted -> Hit + Kill play, Shoot suppressed.
        clear_playbacks(&mut app);
        app.world_mut().resource_mut::<SoundConfig>().shoot_sound_id = NONE_SOUND_ID.to_string();
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        {
            let spawned: Vec<(SoundSlot, Handle<AudioSource>, Volume)> = app
                .world_mut()
                .query::<(&CombatSoundPlayback, &AudioPlayer<AudioSource>, &PlaybackSettings)>()
                .iter(app.world())
                .map(|(p, a, s)| (p.slot, a.0.clone(), s.volume))
                .collect();
            assert_eq!(
                spawned.len(),
                2,
                "lethal hit with muted Shoot should trigger Hit + Kill"
            );
            assert!(spawned.iter().any(|(s, h, v)| *s == SoundSlot::Hit
                && *h == hit_handle
                && *v == Volume::Linear(0.75)));
            assert!(spawned.iter().any(|(s, h, v)| *s == SoundSlot::Kill
                && *h == kill_handle
                && *v == Volume::Linear(0.9)));
        }
    }
}
