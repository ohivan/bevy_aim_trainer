use std::f32::consts::{FRAC_PI_2, TAU};

use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::prelude::*;
use bevy::render::view::{DebandDither, Msaa, Tonemapping};
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};

use crate::benchmark_ui::BenchmarkUiState;
use crate::settings_ui::SettingsUiState;

const CM_PER_INCH: f32 = 2.54;
const MAX_PITCH: f32 = FRAC_PI_2 - 0.01;
pub(crate) const CAMERA_EYE_HEIGHT: f32 = 1.7;

/// Vertical FOV in degrees matching KovaaK's default 103° Overwatch horizontal FOV on 16:9.
pub(crate) const DEFAULT_VERTICAL_FOV_DEGREES: f32 = 70.53;
pub(crate) const MIN_VERTICAL_FOV_DEGREES: f32 = 40.0;
pub(crate) const MAX_VERTICAL_FOV_DEGREES: f32 = 110.0;

/// First-person player camera plugin: spawns the camera, manages cursor lock,
/// and applies raw, frame-rate-independent mouse rotation.
pub struct PlayerCameraPlugin;

impl Plugin for PlayerCameraPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MouseSensitivity>()
            .init_resource::<CameraFov>()
            .add_systems(Startup, spawn_player_camera)
            .add_systems(PostStartup, apply_camera_fov)
            .add_systems(
                Update,
                (rotate_camera, apply_camera_fov, toggle_cursor_lock).chain(),
            );
    }
}

/// Configurable vertical field of view (in degrees) applied to the primary 3D camera.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct CameraFov {
    pub vertical_degrees: f32,
}

impl Default for CameraFov {
    fn default() -> Self {
        Self {
            vertical_degrees: DEFAULT_VERTICAL_FOV_DEGREES,
        }
    }
}

impl CameraFov {
    pub fn clamped_vertical_degrees(&self) -> f32 {
        if self.vertical_degrees.is_finite() {
            self.vertical_degrees
                .clamp(MIN_VERTICAL_FOV_DEGREES, MAX_VERTICAL_FOV_DEGREES)
        } else {
            DEFAULT_VERTICAL_FOV_DEGREES
        }
    }

    pub fn to_horizontal_16_9_degrees(&self) -> f32 {
        let half_v = self.clamped_vertical_degrees().to_radians() * 0.5;
        let half_h = (half_v.tan() * (16.0 / 9.0)).atan();
        (half_h * 2.0).to_degrees()
    }
}

/// Mouse sensitivity configured in real-world cm/360 and mouse sensor DPI.
///
/// Raw mouse motion deltas are already discrete sensor counts accumulated over
/// the frame (not a velocity), so applying them directly without multiplying by
/// `delta_secs` yields exact, frame-rate-independent rotation.
#[derive(Resource, Debug, Clone, Copy)]
pub struct MouseSensitivity {
    /// Physical distance in centimeters required for a full 360-degree turn.
    pub cm_per_360: f32,
    /// Mouse sensor resolution in counts (dots) per inch.
    pub dpi: f32,
}

impl Default for MouseSensitivity {
    fn default() -> Self {
        Self {
            cm_per_360: 30.0,
            dpi: 800.0,
        }
    }
}

impl MouseSensitivity {
    /// Radians of camera rotation per single raw mouse count.
    ///
    /// Derivation:
    /// - `inches_per_360 = cm_per_360 / 2.54`
    /// - `counts_per_360 = inches_per_360 * dpi`
    /// - `radians_per_count = 2π / counts_per_360`
    pub fn radians_per_count(&self) -> f32 {
        debug_assert!(self.cm_per_360 > 0.0, "cm_per_360 must be positive");
        debug_assert!(self.dpi > 0.0, "dpi must be positive");

        let counts_per_360 = (self.cm_per_360 / CM_PER_INCH) * self.dpi;
        TAU / counts_per_360
    }
}

/// Yaw and pitch angles (in radians) for first-person camera rotation.
#[derive(Component, Debug, Default, Clone, Copy)]
pub struct CameraLook {
    pub yaw: f32,
    pub pitch: f32,
}

impl CameraLook {
    /// Applies a raw mouse count delta using `sensitivity` and returns the
    /// resulting roll-free `YXZ` quaternion.
    pub fn apply_mouse_delta(&mut self, delta: Vec2, sensitivity: &MouseSensitivity) -> Quat {
        let rad_per_count = sensitivity.radians_per_count();

        // Moving mouse right (+X) turns right (negative yaw around +Y).
        // Moving mouse up (-Y) looks up (positive pitch around +X).
        self.yaw = (self.yaw - delta.x * rad_per_count).rem_euclid(TAU);
        self.pitch = (self.pitch - delta.y * rad_per_count).clamp(-MAX_PITCH, MAX_PITCH);

        self.rotation()
    }

    /// Computes the camera orientation quaternion with zero roll.
    pub fn rotation(&self) -> Quat {
        Quat::from_euler(EulerRot::YXZ, self.yaw, self.pitch, 0.0)
    }
}

/// Positions and orients the player camera at a resolved map spawn point and look direction.
pub fn apply_camera_spawn(
    transform: &mut Transform,
    look: &mut CameraLook,
    position: Vec3,
    initial_look: CameraLook,
) {
    look.yaw = initial_look.yaw.rem_euclid(TAU);
    look.pitch = initial_look.pitch.clamp(-MAX_PITCH, MAX_PITCH);
    transform.translation = position;
    transform.rotation = look.rotation();
}

pub(crate) fn spawn_player_camera(mut commands: Commands, camera_fov: Res<CameraFov>) {
    let initial_look = CameraLook::default();
    commands.spawn((
        Name::new("Player Camera"),
        Camera3d::default(),
        // Disable 4x MSAA, 3D-LUT tonemapping, and dithering for minimal GPU frame time.
        Msaa::Off,
        Tonemapping::None,
        DebandDither::Disabled,
        Projection::from(PerspectiveProjection {
            fov: camera_fov.clamped_vertical_degrees().to_radians(),
            ..default()
        }),
        Transform::from_xyz(0.0, CAMERA_EYE_HEIGHT, 0.0).with_rotation(initial_look.rotation()),
        initial_look,
    ));
}

pub(crate) fn apply_camera_fov(
    camera_fov: Res<CameraFov>,
    mut last_applied: Local<Option<f32>>,
    mut projection: Single<&mut Projection, With<Camera3d>>,
) {
    let deg = camera_fov.clamped_vertical_degrees();
    if *last_applied == Some(deg) {
        return;
    }
    *last_applied = Some(deg);

    if let Projection::Perspective(ref mut persp) = **projection {
        persp.fov = deg.to_radians();
    }
}

/// Unlocks the cursor on `Escape` and re-locks it on left click while unlocked.
///
/// NOTE: Any shooting/action system triggered by `MouseButton::Left` must run
/// `.before(toggle_cursor_lock)` (or verify the cursor was already locked prior
/// to the click) so clicking back into the window to re-lock does not fire a
/// stray shot on the same frame.
pub fn toggle_cursor_lock(
    keys: Res<ButtonInput<KeyCode>>,
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    benchmark_ui: Option<Res<BenchmarkUiState>>,
    settings_ui: Option<Res<SettingsUiState>>,
    mut cursor_options: Single<&mut CursorOptions, With<PrimaryWindow>>,
) {
    if benchmark_ui.is_some_and(|b| b.open) || settings_ui.is_some_and(|s| s.open) {
        return;
    }

    if keys.just_pressed(KeyCode::Escape) {
        cursor_options.grab_mode = CursorGrabMode::None;
        cursor_options.visible = true;
    } else if mouse_buttons.just_pressed(MouseButton::Left)
        && cursor_options.grab_mode != CursorGrabMode::Locked
    {
        cursor_options.grab_mode = CursorGrabMode::Locked;
        cursor_options.visible = false;
    }
}

pub fn rotate_camera(
    accumulated_motion: Res<AccumulatedMouseMotion>,
    sensitivity: Res<MouseSensitivity>,
    cursor_options: Single<&CursorOptions, With<PrimaryWindow>>,
    mut camera: Single<(&mut Transform, &mut CameraLook), With<Camera3d>>,
) {
    if cursor_options.grab_mode != CursorGrabMode::Locked {
        return;
    }

    let delta = accumulated_motion.delta;
    if delta == Vec2::ZERO {
        return;
    }

    let (transform, look) = &mut *camera;
    transform.rotation = look.apply_mouse_delta(delta, &sensitivity);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_360_matches_exact_cm_and_dpi() {
        let sens = MouseSensitivity {
            cm_per_360: 30.0,
            dpi: 800.0,
        };
        let counts_for_360 = (30.0 / CM_PER_INCH) * 800.0;
        let total_radians = counts_for_360 * sens.radians_per_count();

        assert!(
            (total_radians - TAU).abs() < 1e-5,
            "expected TAU ({TAU}), got {total_radians}"
        );
    }

    #[test]
    fn rotation_is_frame_rate_independent() {
        let sens = MouseSensitivity {
            cm_per_360: 35.0,
            dpi: 1600.0,
        };
        let total_counts_x = 1200.0;
        let total_counts_y = -300.0;

        // Simulate 10 frames (e.g., low FPS)
        let mut look_low_fps = CameraLook::default();
        for _ in 0..10 {
            look_low_fps.apply_mouse_delta(
                Vec2::new(total_counts_x / 10.0, total_counts_y / 10.0),
                &sens,
            );
        }

        // Simulate 240 frames (e.g., high FPS)
        let mut look_high_fps = CameraLook::default();
        for _ in 0..240 {
            look_high_fps.apply_mouse_delta(
                Vec2::new(total_counts_x / 240.0, total_counts_y / 240.0),
                &sens,
            );
        }

        assert!((look_low_fps.yaw - look_high_fps.yaw).abs() < 1e-4);
        assert!((look_low_fps.pitch - look_high_fps.pitch).abs() < 1e-4);
        assert!(
            look_low_fps
                .rotation()
                .angle_between(look_high_fps.rotation())
                < 1e-4
        );
    }

    #[test]
    fn pitch_is_clamped_and_directions_are_correct() {
        let sens = MouseSensitivity::default();
        let mut look = CameraLook::default();

        // Moving mouse right (+X) turns camera forward toward +X (right)
        let rot = look.apply_mouse_delta(Vec2::new(500.0, 0.0), &sens);
        let forward = rot * Vec3::NEG_Z;
        assert!(
            forward.x > 0.0,
            "expected turning right (+X), got {forward:?}"
        );

        // Moving mouse up (-Y) tilts camera forward upward (+Y)
        let mut look_up = CameraLook::default();
        let rot_up = look_up.apply_mouse_delta(Vec2::new(0.0, -500.0), &sens);
        let forward_up = rot_up * Vec3::NEG_Z;
        assert!(
            forward_up.y > 0.0,
            "expected looking up (+Y), got {forward_up:?}"
        );

        // Extreme vertical motion clamps safely without flipping
        look_up.apply_mouse_delta(Vec2::new(0.0, -100_000.0), &sens);
        assert!((look_up.pitch - MAX_PITCH).abs() < 1e-6);

        look_up.apply_mouse_delta(Vec2::new(0.0, 200_000.0), &sens);
        assert!((look_up.pitch + MAX_PITCH).abs() < 1e-6);
    }
}
