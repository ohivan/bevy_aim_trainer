use std::time::{SystemTime, UNIX_EPOCH};

use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};

use crate::map_loader::{ActiveMapBounds, MapCollider};
use crate::scenario_runtime::{RunStats, Target, handle_shooting};
use crate::{ARENA_DEPTH, ARENA_WIDTH, WALL_HEIGHT};

/// Conversion factor from Unreal Engine / KovaaK's centimeters to Bevy world meters.
pub const CM_TO_METERS: f32 = 0.01;
/// Conversion factor from Bevy world meters to Unreal Engine / KovaaK's centimeters.
pub const METERS_TO_CM: f32 = 100.0;
/// Unreal Engine default world gravity magnitude in `cm/s²` (`9.8 m/s²`).
pub const UE_DEFAULT_GRAVITY_CM_S2: f32 = 980.0;
/// Fixed physics simulation rate (Hz) for deterministic UE4 kinematics and dodge AI.
pub const BOT_FIXED_HZ: f64 = 120.0;
/// Extra clearance (in meters) kept between a target's surface and arena walls.
pub const WALL_CLAMP_EXTRA_MARGIN: f32 = 0.2;

/// UE4 `ApplyVelocityBraking` maximum substep duration (`1/33 s`).
const BRAKING_MAX_SUBSTEP_SECS: f32 = 1.0 / 33.0;

/// Plugin providing fixed-timestep Unreal Engine character movement kinematics,
/// weighted KovaaK's-style bot dodge AI, arena wall bounds clamping, and movement presets.
pub struct BotMovementPlugin;

impl Plugin for BotMovementPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Time::<Fixed>::from_hz(BOT_FIXED_HZ))
            .init_resource::<MovementPreset>()
            .init_resource::<BotDodgeRng>()
            .add_message::<MovementPresetChanged>()
            .add_systems(Update, cycle_movement_preset)
            .add_systems(Update, interpolate_bot_transforms.before(handle_shooting))
            .add_systems(
                FixedUpdate,
                (update_bot_dodge_ai, integrate_bot_movement).chain(),
            );
    }
}

/// Message emitted when the user cycles the active [`MovementPreset`] with `M`.
#[derive(Message, Debug, Clone, Copy)]
pub struct MovementPresetChanged;

/// Stores the previous and current fixed-timestep world positions (in meters)
/// for smooth per-render-frame [`Transform`] interpolation between `FixedUpdate` ticks.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct InterpolatedTranslation {
    /// World-space position (in meters) before the most recent fixed physics step.
    pub previous: Vec3,
    /// World-space position (in meters) after the most recent fixed physics step.
    pub current: Vec3,
}

impl InterpolatedTranslation {
    /// Initializes both `previous` and `current` to `pos` so newly spawned or respawned
    /// targets never streak across the arena on their first frame.
    pub fn new(pos: Vec3) -> Self {
        Self {
            previous: pos,
            current: pos,
        }
    }
}

/// Selectable bot movement & dodge presets modeled after KovaaK's `[Character Profile]`
/// and `[Dodge Profile]` parameters.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum MovementPreset {
    /// Stationary targets preserving classic static clicking behavior.
    Static,
    /// Viscose-style smooth tracking profile (~550 cm/s, 0.6s–1.4s strafes).
    #[default]
    SmoothLongStrafes,
    /// Snappy AD-spam reactive profile (~650 cm/s, 4096 cm/s² accel, 8.0 friction, 0.15s–0.55s strafes).
    ReactiveFastStrafes,
}

impl MovementPreset {
    /// Cycles to the next movement preset (`Static -> SmoothLongStrafes -> ReactiveFastStrafes -> Static`).
    pub fn next(self) -> Self {
        match self {
            Self::Static => Self::SmoothLongStrafes,
            Self::SmoothLongStrafes => Self::ReactiveFastStrafes,
            Self::ReactiveFastStrafes => Self::Static,
        }
    }

    /// Human-readable label shown in the HUD.
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Static => "Static",
            Self::SmoothLongStrafes => "Smooth Long Strafes",
            Self::ReactiveFastStrafes => "Reactive Fast Strafes",
        }
    }

    /// Returns `true` when targets actively strafe on the arena floor.
    #[allow(dead_code)]
    pub fn is_moving(self) -> bool {
        !matches!(self, Self::Static)
    }

    /// Builds the [`UeCharacterMovement`] component configured in UE4 centimeters.
    pub fn character_movement(self) -> UeCharacterMovement {
        match self {
            Self::Static => UeCharacterMovement::static_profile(),
            Self::SmoothLongStrafes => UeCharacterMovement {
                max_walk_speed: 550.0,
                max_acceleration: 2048.0,
                ground_friction: 4.0,
                braking_friction_factor: 2.0,
                braking_deceleration: 2048.0,
                jump_z_velocity: 450.0,
                gravity_scale: 1.0,
                air_control: 0.65,
                bounce_off_walls: false,
                ..Default::default()
            },
            Self::ReactiveFastStrafes => UeCharacterMovement {
                max_walk_speed: 650.0,
                max_acceleration: 4096.0,
                ground_friction: 8.0,
                braking_friction_factor: 2.0,
                braking_deceleration: 2048.0,
                jump_z_velocity: 520.0,
                gravity_scale: 1.35,
                air_control: 0.5,
                bounce_off_walls: false,
                ..Default::default()
            },
        }
    }

    /// Builds the [`DodgeProfile`] component aligned with KovaaK's `[Dodge Profile]`.
    pub fn dodge_profile(self) -> DodgeProfile {
        match self {
            Self::Static => DodgeProfile::disabled(),
            Self::SmoothLongStrafes => DodgeProfile {
                min_strafe_time: 0.6,
                max_strafe_time: 1.4,
                min_distance_cm: 650.0,
                max_distance_cm: 1050.0,
                weight_left: 0.40,
                weight_right: 0.40,
                weight_forward: 0.075,
                weight_backward: 0.075,
                weight_stop: 0.05,
                min_pause_time: 0.15,
                max_pause_time: 0.30,
                jump_frequency: 0.15,
                enabled: true,
            },
            Self::ReactiveFastStrafes => DodgeProfile {
                min_strafe_time: 0.15,
                max_strafe_time: 0.55,
                min_distance_cm: 600.0,
                max_distance_cm: 1050.0,
                weight_left: 0.44,
                weight_right: 0.44,
                weight_forward: 0.05,
                weight_backward: 0.05,
                weight_stop: 0.02,
                min_pause_time: 0.05,
                max_pause_time: 0.12,
                jump_frequency: 0.10,
                enabled: true,
            },
        }
    }

    /// Constructs a freshly initialized `(UeCharacterMovement, DodgeProfile, DodgeState)` tuple
    /// for a newly spawned target.
    #[allow(dead_code)]
    pub fn spawn_bot_components(
        self,
        rng: &mut BotDodgeRng,
    ) -> (UeCharacterMovement, DodgeProfile, DodgeState) {
        let movement = self.character_movement();
        let profile = self.dodge_profile();
        let state = init_dodge_state(&profile, rng);
        (movement, profile, state)
    }
}

/// Initializes a fresh [`DodgeState`] for a newly spawned bot given its [`DodgeProfile`].
pub fn init_dodge_state(profile: &DodgeProfile, rng: &mut BotDodgeRng) -> DodgeState {
    if profile.enabled {
        let initial_dir = if rng.chance(0.5) {
            DodgeDirection::Left
        } else {
            DodgeDirection::Right
        };
        let initial_timer = rng.range_f32(profile.min_strafe_time, profile.max_strafe_time);
        DodgeState {
            strafe_timer: initial_timer,
            current_direction: initial_dir,
            wall_override: false,
        }
    } else {
        DodgeState {
            strafe_timer: 0.0,
            current_direction: DodgeDirection::Stop,
            wall_override: false,
        }
    }
}

/// Unreal Engine `UCharacterMovementComponent`-faithful kinematics stored in authentic
/// UE4/KovaaK's centimeter units (`cm`, `cm/s`, `cm/s²`).
///
/// Velocities use Bevy's right-handed Y-up coordinate axes (`X` right, `Y` up, `Z` depth)
/// and are scaled by [`CM_TO_METERS`] (`0.01`) when integrated into [`Transform`].
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct UeCharacterMovement {
    /// Current velocity in `cm/s` (horizontal in `XZ`, vertical in `Y`).
    pub velocity: Vec3,
    /// Desired horizontal input direction in world `XZ` (`Vec2::ZERO` triggers braking).
    pub wish_dir: Vec2,
    /// Maximum horizontal walk speed in `cm/s` (KovaaK's `MaxSpeed`).
    pub max_walk_speed: f32,
    /// Maximum horizontal acceleration in `cm/s²` (KovaaK's `Acceleration`).
    pub max_acceleration: f32,
    /// Ground directional-turn friction in `1/s` (KovaaK's `Friction`).
    pub ground_friction: f32,
    /// Multiplier applied to `ground_friction` during braking (KovaaK's `BrakingFrictionFactor`).
    pub braking_friction_factor: f32,
    /// Constant linear braking deceleration in `cm/s²` (KovaaK's `BrakingDeceleration`).
    pub braking_deceleration: f32,
    /// Initial upward vertical velocity on jump in `cm/s` (KovaaK's `JumpVelocityMin`/`Max`).
    pub jump_z_velocity: f32,
    /// Multiplier on [`UE_DEFAULT_GRAVITY_CM_S2`] (`980 cm/s²`, KovaaK's `Gravity`).
    pub gravity_scale: f32,
    /// Horizontal acceleration multiplier while airborne in `[0.0, 1.0]` (KovaaK's `AirControl`).
    pub air_control: f32,
    /// Whether wall contact reflects velocity instead of sliding (KovaaK's `BounceOffWalls`).
    pub bounce_off_walls: bool,
    /// Whether the bot is currently resting on the ground plane (`y == floor_y + half_height`).
    pub is_grounded: bool,
    /// Queued jump request consumed on the next grounded integration step.
    pub jump_requested: bool,
}

impl Default for UeCharacterMovement {
    fn default() -> Self {
        Self {
            velocity: Vec3::ZERO,
            wish_dir: Vec2::ZERO,
            max_walk_speed: 600.0,
            max_acceleration: 2048.0,
            ground_friction: 8.0,
            braking_friction_factor: 2.0,
            braking_deceleration: 2048.0,
            jump_z_velocity: 420.0,
            gravity_scale: 1.0,
            air_control: 0.5,
            bounce_off_walls: false,
            is_grounded: true,
            jump_requested: false,
        }
    }
}

impl UeCharacterMovement {
    /// Stationary movement configuration with zero velocity and zero gravity.
    pub fn static_profile() -> Self {
        Self {
            velocity: Vec3::ZERO,
            wish_dir: Vec2::ZERO,
            max_walk_speed: 0.0,
            max_acceleration: 0.0,
            ground_friction: 0.0,
            braking_friction_factor: 0.0,
            braking_deceleration: 0.0,
            jump_z_velocity: 0.0,
            gravity_scale: 0.0,
            air_control: 0.0,
            bounce_off_walls: false,
            is_grounded: false,
            jump_requested: false,
        }
    }

    /// Exact Unreal Engine `UCharacterMovementComponent::CalcVelocity` horizontal step.
    ///
    /// - When `wish_dir` is non-zero and grounded: applies directional turn friction
    ///   `vel -= (vel - input_dir * speed) * (dt * ground_friction).min(1.0)`, then
    ///   accelerates along `input_dir` and clamps speed to `max_walk_speed`.
    /// - When `wish_dir` is non-zero and airborne: accelerates with `max_acceleration * air_control`
    ///   (without ground friction) and clamps to `max_walk_speed`.
    /// - When `wish_dir` is zero and grounded: applies [`Self::apply_velocity_braking_2d`].
    pub fn calc_velocity_2d(&self, vel: Vec2, wish_dir: Vec2, dt: f32) -> Vec2 {
        if dt <= 0.0 {
            return vel;
        }
        if self.max_walk_speed <= 0.0 {
            return Vec2::ZERO;
        }

        let wish_len_sq = wish_dir.length_squared();
        if wish_len_sq > 1e-6 {
            let input_dir = wish_dir / wish_len_sq.sqrt();
            let mut next_vel = vel;

            if self.is_grounded {
                // UE4 directional turn friction
                let speed = next_vel.length();
                let friction_factor = (dt * self.ground_friction.max(0.0)).min(1.0);
                next_vel -= (next_vel - input_dir * speed) * friction_factor;
                next_vel += input_dir * self.max_acceleration.max(0.0) * dt;
            } else {
                let air_accel = self.max_acceleration.max(0.0) * self.air_control.clamp(0.0, 1.0);
                next_vel += input_dir * air_accel * dt;
            }

            next_vel.clamp_length_max(self.max_walk_speed)
        } else if self.is_grounded {
            self.apply_velocity_braking_2d(vel, dt)
        } else {
            vel
        }
    }

    /// Exact Unreal Engine `UCharacterMovementComponent::ApplyVelocityBraking` horizontal step.
    ///
    /// Combines exponential braking friction (`ground_friction * braking_friction_factor`)
    /// with constant linear `braking_deceleration`, substepping when `dt > 1/33 s`, and
    /// clamping to zero on zero-crossing (`new_vel.dot(old_vel) <= 0.0`) so braking never
    /// overshoots or reverses velocity.
    pub fn apply_velocity_braking_2d(&self, mut vel: Vec2, dt: f32) -> Vec2 {
        if dt <= 0.0 || vel.length_squared() <= 1e-6 {
            return Vec2::ZERO;
        }

        let friction = (self.ground_friction * self.braking_friction_factor).max(0.0);
        let braking_decel = self.braking_deceleration.max(0.0);
        if friction <= 0.0 && braking_decel <= 0.0 {
            return vel;
        }

        let mut remaining_time = dt;
        while remaining_time > 1e-6 {
            let step_dt = remaining_time.min(BRAKING_MAX_SUBSTEP_SECS);
            remaining_time -= step_dt;

            let old_vel = vel;
            let speed_sq = vel.length_squared();
            if speed_sq <= 1e-6 {
                return Vec2::ZERO;
            }

            let rev_accel = if braking_decel > 0.0 {
                -braking_decel * (vel / speed_sq.sqrt())
            } else {
                Vec2::ZERO
            };

            vel += (-friction * vel + rev_accel) * step_dt;

            // Zero-crossing clamp: never reverse direction or oscillate past zero.
            if vel.dot(old_vel) <= 0.0 || vel.length_squared() <= 1e-4 {
                return Vec2::ZERO;
            }
        }

        vel
    }

    /// Advances horizontal kinematics, jumping, gravity, and `position` (in meters) by `dt`
    /// using the default graybox floor (`0.0`) and ceiling (`WALL_HEIGHT`).
    #[allow(dead_code)]
    pub fn step(&mut self, position: &mut Vec3, half_height: f32, dt: f32) {
        self.step_with_bounds(position, half_height, 0.0, WALL_HEIGHT, dt);
    }

    /// Advances horizontal kinematics, jumping, gravity, and `position` (in meters) by `dt`
    /// within the explicit vertical floor/ceiling range `[floor_y, ceiling_y]` (in meters).
    ///
    /// `half_height` is the vertical distance in meters from the target center to its bottom/top
    /// surface (`radius` for spheres, `radius + half_length` for capsules).
    pub fn step_with_bounds(
        &mut self,
        position: &mut Vec3,
        half_height: f32,
        floor_y: f32,
        ceiling_y: f32,
        dt: f32,
    ) {
        if dt <= 0.0 {
            return;
        }
        if self.max_walk_speed <= 0.0 && self.gravity_scale <= 0.0 && self.velocity == Vec3::ZERO {
            return;
        }

        let ground_y = floor_y + half_height;

        // Ground check before horizontal calculation so friction/jumping reflect ground state.
        if self.gravity_scale > 0.0 {
            if position.y <= ground_y + 1e-4 && self.velocity.y <= 0.0 {
                position.y = ground_y;
                self.velocity.y = 0.0;
                self.is_grounded = true;
            } else {
                self.is_grounded = false;
            }
        }

        // Horizontal UE4 velocity update (cm/s).
        let horiz_vel = Vec2::new(self.velocity.x, self.velocity.z);
        let next_horiz = self.calc_velocity_2d(horiz_vel, self.wish_dir, dt);
        self.velocity.x = next_horiz.x;
        self.velocity.z = next_horiz.y;

        // Vertical jump impulse & gravity (cm/s) — skipped for floating zero-gravity targets.
        if self.jump_requested {
            self.jump_requested = false;
            if self.gravity_scale > 0.0 && self.is_grounded && self.jump_z_velocity > 0.0 {
                self.velocity.y = self.jump_z_velocity;
                self.is_grounded = false;
            }
        }

        if !self.is_grounded && self.gravity_scale > 0.0 {
            let gravity_cm_s2 = UE_DEFAULT_GRAVITY_CM_S2 * self.gravity_scale;
            self.velocity.y -= gravity_cm_s2 * dt;
        }

        // Integrate world-space position in meters (`cm/s * 0.01 m/cm * s`).
        *position += self.velocity * CM_TO_METERS * dt;

        // Floor & ceiling bounds (only snap to floor when gravity is enabled).
        if self.gravity_scale > 0.0 && position.y <= ground_y {
            position.y = ground_y;
            if self.velocity.y < 0.0 {
                self.velocity.y = if self.bounce_off_walls {
                    -self.velocity.y
                } else {
                    0.0
                };
            }
            self.is_grounded = !self.bounce_off_walls || self.velocity.y <= 1e-3;
        }

        let max_y = (ceiling_y - half_height).max(ground_y);
        if position.y > max_y {
            position.y = max_y;
            if self.velocity.y > 0.0 {
                self.velocity.y = if self.bounce_off_walls {
                    -self.velocity.y
                } else {
                    0.0
                };
            }
        }
    }
}

/// Horizontal dodge direction relative to the player-to-bot vector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DodgeDirection {
    Left,
    Right,
    Forward,
    Backward,
    Stop,
}

impl DodgeDirection {
    /// Opposite horizontal direction (`Stop` maps to `Stop`).
    pub fn opposite(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right => Self::Left,
            Self::Forward => Self::Backward,
            Self::Backward => Self::Forward,
            Self::Stop => Self::Stop,
        }
    }
}

/// KovaaK's `[Dodge Profile]` parameters controlling weighted bot strafing,
/// distance bounds (in `cm`), pauses, and jump frequency.
#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct DodgeProfile {
    /// Minimum strafe timer duration in seconds (`MinLRTimeChange`).
    pub min_strafe_time: f32,
    /// Maximum strafe timer duration in seconds (`MaxLRTimeChange`).
    pub max_strafe_time: f32,
    /// Minimum desired horizontal distance from the player in `cm` (`MinTargetDistance`).
    pub min_distance_cm: f32,
    /// Maximum desired horizontal distance from the player in `cm` (`MaxTargetDistance`).
    pub max_distance_cm: f32,
    /// Relative weight for strafing left (screen-left relative to player).
    pub weight_left: f32,
    /// Relative weight for strafing right (screen-right relative to player).
    pub weight_right: f32,
    /// Relative weight for moving toward the player.
    pub weight_forward: f32,
    /// Relative weight for moving away from the player.
    pub weight_backward: f32,
    /// Relative weight for briefly stopping/braking (`StrafeSwapPause`).
    pub weight_stop: f32,
    /// Minimum pause duration in seconds when `Stop` is rolled.
    pub min_pause_time: f32,
    /// Maximum pause duration in seconds when `Stop` is rolled.
    pub max_pause_time: f32,
    /// Probability in `[0.0, 1.0]` of triggering a jump when rolling a new direction (`JumpFrequency`).
    pub jump_frequency: f32,
    /// Enables/disables autonomous dodge AI (`false` for `Static`).
    pub enabled: bool,
}

impl DodgeProfile {
    /// Disabled dodge profile for stationary targets.
    pub fn disabled() -> Self {
        Self {
            min_strafe_time: 0.0,
            max_strafe_time: 0.0,
            min_distance_cm: 0.0,
            max_distance_cm: 0.0,
            weight_left: 0.0,
            weight_right: 0.0,
            weight_forward: 0.0,
            weight_backward: 0.0,
            weight_stop: 0.0,
            min_pause_time: 0.0,
            max_pause_time: 0.0,
            jump_frequency: 0.0,
            enabled: false,
        }
    }
}

/// Runtime per-bot dodge timer and active direction state.
#[derive(Component, Debug, Clone, Copy)]
pub struct DodgeState {
    /// Remaining seconds before rolling a new dodge direction.
    pub strafe_timer: f32,
    /// Currently active relative dodge direction.
    pub current_direction: DodgeDirection,
    /// Set by wall clamping when an arena wall forces a direction reversal.
    pub wall_override: bool,
}

/// Lightweight deterministic SplitMix64 PRNG for bot dodge timers and weighted direction rolls.
#[derive(Resource, Debug, Clone)]
pub struct BotDodgeRng {
    state: u64,
}

impl Default for BotDodgeRng {
    fn default() -> Self {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0xD1B5_4A32_D192_ED03)
            ^ 0xA076_1D64_78BD_642F;
        Self::from_seed(seed)
    }
}

impl BotDodgeRng {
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
    pub fn next_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / ((1u32 << 24) as f32)
    }

    /// Returns a uniform `f32` in `[min, max]` (safely handles `min >= max`).
    pub fn range_f32(&mut self, min: f32, max: f32) -> f32 {
        if max <= min {
            min
        } else {
            min + self.next_f32() * (max - min)
        }
    }

    /// Returns `true` with probability `prob.clamp(0.0, 1.0)`.
    pub fn chance(&mut self, prob: f32) -> bool {
        let p = prob.clamp(0.0, 1.0);
        p > 0.0 && self.next_f32() < p
    }
}

/// Computes the orthonormal horizontal XZ basis vectors relative to the vector from `bot_pos`
/// to `player_pos`.
///
/// Returns `(forward, right, distance_cm)` where:
/// - `forward` points from the bot toward the player.
/// - `right` points to the player's screen-right (`+X` when bot is in front along `-Z`).
/// - `distance_cm` is the horizontal distance between bot and player in centimeters.
pub fn relative_horizontal_basis(bot_pos: Vec3, player_pos: Vec3) -> (Vec2, Vec2, f32) {
    let to_player = Vec2::new(player_pos.x - bot_pos.x, player_pos.z - bot_pos.z);
    let dist_m = to_player.length();
    let forward = if dist_m > 1e-4 {
        to_player / dist_m
    } else {
        Vec2::Y
    };
    // For bot at (0, -10) and player at (0, 0): forward = (0, 1), right = (1, 0).
    let right = Vec2::new(forward.y, -forward.x);
    (forward, right, dist_m * METERS_TO_CM)
}

/// Converts a [`DodgeDirection`] into a world-space horizontal XZ wish direction using the
/// relative basis `(forward, right)` from [`relative_horizontal_basis`].
pub fn dodge_direction_to_wish_dir(direction: DodgeDirection, forward: Vec2, right: Vec2) -> Vec2 {
    match direction {
        DodgeDirection::Left => -right,
        DodgeDirection::Right => right,
        DodgeDirection::Forward => forward,
        DodgeDirection::Backward => -forward,
        DodgeDirection::Stop => Vec2::ZERO,
    }
}

/// Rolls a weighted random [`DodgeDirection`] enforcing `min_distance_cm` and `max_distance_cm`.
///
/// - Suppresses `Forward` when `distance_cm <= min_distance_cm`.
/// - Suppresses `Backward` when `distance_cm >= max_distance_cm`.
/// - Avoids repeating `previous` when alternative positive-weight directions exist so
///   strafe timer expirations produce genuine direction changes.
pub fn roll_weighted_dodge_direction(
    profile: &DodgeProfile,
    distance_cm: f32,
    previous: DodgeDirection,
    rng: &mut BotDodgeRng,
) -> DodgeDirection {
    let mut weights = [
        (DodgeDirection::Left, profile.weight_left.max(0.0)),
        (DodgeDirection::Right, profile.weight_right.max(0.0)),
        (DodgeDirection::Forward, profile.weight_forward.max(0.0)),
        (DodgeDirection::Backward, profile.weight_backward.max(0.0)),
        (DodgeDirection::Stop, profile.weight_stop.max(0.0)),
    ];

    // Enforce player distance limits.
    if profile.min_distance_cm > 0.0 && distance_cm <= profile.min_distance_cm {
        weights[2].1 = 0.0; // Suppress Forward
        if distance_cm < profile.min_distance_cm * 0.85 {
            weights[3].1 = weights[3].1.max(0.5) * 2.0; // Encourage backing off
        }
    }
    if profile.max_distance_cm > 0.0 && distance_cm >= profile.max_distance_cm {
        weights[3].1 = 0.0; // Suppress Backward
        if distance_cm > profile.max_distance_cm * 1.15 {
            weights[2].1 = weights[2].1.max(0.5) * 2.0; // Encourage closing distance
        }
    }

    // Prefer switching away from the previous direction if other options have positive weight.
    let other_total: f32 = weights
        .iter()
        .filter(|(dir, _)| *dir != previous)
        .map(|(_, w)| *w)
        .sum();
    if other_total > 0.0 {
        for (dir, w) in &mut weights {
            if *dir == previous {
                *w = 0.0;
            }
        }
    }

    let total: f32 = weights.iter().map(|(_, w)| *w).sum();
    if total <= 0.0 {
        return DodgeDirection::Stop;
    }

    let mut roll = rng.next_f32() * total;
    for (dir, w) in weights {
        if w <= 0.0 {
            continue;
        }
        if roll < w {
            return dir;
        }
        roll -= w;
    }

    DodgeDirection::Right
}

/// Clamps `position` strictly inside the `arena_width x arena_depth` arena walls with margin
/// `target_radius + WALL_CLAMP_EXTRA_MARGIN`, adjusts outward velocity, and returns the
/// inward horizontal normal if any wall was contacted.
pub fn clamp_to_arena_bounds(
    position: &mut Vec3,
    velocity: &mut Vec3,
    target_radius: f32,
    arena_width: f32,
    arena_depth: f32,
    bounce_off_walls: bool,
) -> Option<Vec2> {
    let margin = target_radius + WALL_CLAMP_EXTRA_MARGIN;
    let max_x = (arena_width * 0.5 - margin).max(0.0);
    let max_z = (arena_depth * 0.5 - margin).max(0.0);

    let mut inward = Vec2::ZERO;

    if position.x < -max_x {
        position.x = -max_x;
        inward.x += 1.0;
        if velocity.x < 0.0 {
            velocity.x = if bounce_off_walls { -velocity.x } else { 0.0 };
        }
    } else if position.x > max_x {
        position.x = max_x;
        inward.x -= 1.0;
        if velocity.x > 0.0 {
            velocity.x = if bounce_off_walls { -velocity.x } else { 0.0 };
        }
    }

    if position.z < -max_z {
        position.z = -max_z;
        inward.y += 1.0;
        if velocity.z < 0.0 {
            velocity.z = if bounce_off_walls { -velocity.z } else { 0.0 };
        }
    } else if position.z > max_z {
        position.z = max_z;
        inward.y -= 1.0;
        if velocity.z > 0.0 {
            velocity.z = if bounce_off_walls { -velocity.z } else { 0.0 };
        }
    }

    if inward.length_squared() > 0.0 {
        Some(inward.normalize())
    } else {
        None
    }
}

fn adjust_horizontal_velocity_against_normal(
    velocity: &mut Vec3,
    inward_normal: Vec2,
    bounce_off_walls: bool,
) {
    let v_xz = Vec2::new(velocity.x, velocity.z);
    let dot = v_xz.dot(inward_normal);
    if dot < 0.0 {
        let factor = if bounce_off_walls { 2.0 } else { 1.0 };
        let adjusted = v_xz - inward_normal * (factor * dot);
        velocity.x = adjusted.x;
        velocity.z = adjusted.y;
    }
}

/// Clamps `position` inside `map_bounds.bot_bounds` (respecting both solid walls and invisible
/// `PlayerClip` / `FullClip` containment boxes), clamps vertical `Y` inside
/// `[bot_floor_y + half_height, bot_ceiling_y - half_height]`, and resolves interior cylindrical
/// or box movement colliders.
///
/// Returns the normalized inward horizontal normal if any horizontal wall or clip collider was contacted.
pub fn clamp_to_map_bounds(
    position: &mut Vec3,
    velocity: &mut Vec3,
    target_radius: f32,
    target_half_height: f32,
    map_bounds: &ActiveMapBounds,
    bounce_off_walls: bool,
) -> Option<Vec2> {
    let bounds = map_bounds.bot_bounds;
    let span_x = (bounds.max.x - bounds.min.x).max(0.0);
    let span_z = (bounds.max.z - bounds.min.z).max(0.0);
    let margin_x = (target_radius + WALL_CLAMP_EXTRA_MARGIN).min(span_x * 0.45);
    let margin_z = (target_radius + WALL_CLAMP_EXTRA_MARGIN).min(span_z * 0.45);

    let min_x = bounds.min.x + margin_x;
    let max_x = bounds.max.x - margin_x;
    let min_z = bounds.min.z + margin_z;
    let max_z = bounds.max.z - margin_z;

    let mut inward = Vec2::ZERO;

    if position.x < min_x {
        position.x = min_x;
        inward.x += 1.0;
        if velocity.x < 0.0 {
            velocity.x = if bounce_off_walls { -velocity.x } else { 0.0 };
        }
    } else if position.x > max_x {
        position.x = max_x;
        inward.x -= 1.0;
        if velocity.x > 0.0 {
            velocity.x = if bounce_off_walls { -velocity.x } else { 0.0 };
        }
    }

    if position.z < min_z {
        position.z = min_z;
        inward.y += 1.0;
        if velocity.z < 0.0 {
            velocity.z = if bounce_off_walls { -velocity.z } else { 0.0 };
        }
    } else if position.z > max_z {
        position.z = max_z;
        inward.y -= 1.0;
        if velocity.z > 0.0 {
            velocity.z = if bounce_off_walls { -velocity.z } else { 0.0 };
        }
    }

    let min_y = map_bounds.bot_floor_y + target_half_height;
    let max_y = (map_bounds.bot_ceiling_y - target_half_height).max(min_y);
    if position.y < min_y {
        position.y = min_y;
        if velocity.y < 0.0 {
            velocity.y = if bounce_off_walls { -velocity.y } else { 0.0 };
        }
    } else if position.y > max_y {
        position.y = max_y;
        if velocity.y > 0.0 {
            velocity.y = if bounce_off_walls { -velocity.y } else { 0.0 };
        }
    }

    let bot_y_min = position.y - target_half_height + 0.05;
    let bot_y_max = position.y + target_half_height - 0.05;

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
                let bot_xz = Vec2::new(position.x, position.z);
                let offset = bot_xz - center_xz;
                let dist = offset.length();
                if dist <= 1e-4 {
                    continue;
                }
                let radial = offset / dist;
                let mid_r = (inner_radius + outer_radius) * 0.5;
                if dist < mid_r {
                    let max_r = (inner_radius - target_radius).max(0.0);
                    if dist > max_r {
                        let clamped = center_xz + radial * max_r;
                        position.x = clamped.x;
                        position.z = clamped.y;
                        let n = -radial;
                        inward += n;
                        adjust_horizontal_velocity_against_normal(velocity, n, bounce_off_walls);
                    }
                } else {
                    let min_r = outer_radius + target_radius;
                    if dist < min_r {
                        let clamped = center_xz + radial * min_r;
                        position.x = clamped.x;
                        position.z = clamped.y;
                        let n = radial;
                        inward += n;
                        adjust_horizontal_velocity_against_normal(velocity, n, bounce_off_walls);
                    }
                }
            }
            MapCollider::SolidCylinder {
                center_xz,
                radius,
                y_min,
                y_max,
                kind,
            } => {
                if !kind.blocks_movement() || y_max < bot_y_min || y_min > bot_y_max {
                    continue;
                }
                let bot_xz = Vec2::new(position.x, position.z);
                let offset = bot_xz - center_xz;
                let dist = offset.length();
                let min_r = radius + target_radius;
                if dist < min_r {
                    let radial = if dist > 1e-4 { offset / dist } else { Vec2::X };
                    let clamped = center_xz + radial * min_r;
                    position.x = clamped.x;
                    position.z = clamped.y;
                    inward += radial;
                    adjust_horizontal_velocity_against_normal(velocity, radial, bounce_off_walls);
                }
            }
            MapCollider::Box { aabb, kind } => {
                if !kind.blocks_movement() || aabb.max.y < bot_y_min || aabb.min.y > bot_y_max {
                    continue;
                }
                // Only resolve interior obstacle boxes that intrude into `bot_bounds`
                // (outer perimeter walls/clips are already enforced by `bot_bounds`).
                let intrudes_interior = aabb.max.x > bounds.min.x + 0.05
                    && aabb.min.x < bounds.max.x - 0.05
                    && aabb.max.z > bounds.min.z + 0.05
                    && aabb.min.z < bounds.max.z - 0.05;
                if !intrudes_interior {
                    continue;
                }

                let exp_min_x = aabb.min.x - target_radius;
                let exp_max_x = aabb.max.x + target_radius;
                let exp_min_z = aabb.min.z - target_radius;
                let exp_max_z = aabb.max.z + target_radius;

                if position.x > exp_min_x
                    && position.x < exp_max_x
                    && position.z > exp_min_z
                    && position.z < exp_max_z
                {
                    let pen_neg_x = position.x - exp_min_x;
                    let pen_pos_x = exp_max_x - position.x;
                    let pen_neg_z = position.z - exp_min_z;
                    let pen_pos_z = exp_max_z - position.z;

                    let min_pen = pen_neg_x.min(pen_pos_x).min(pen_neg_z).min(pen_pos_z);
                    let normal = if (min_pen - pen_neg_x).abs() < 1e-6 {
                        position.x = exp_min_x;
                        Vec2::NEG_X
                    } else if (min_pen - pen_pos_x).abs() < 1e-6 {
                        position.x = exp_max_x;
                        Vec2::X
                    } else if (min_pen - pen_neg_z).abs() < 1e-6 {
                        position.z = exp_min_z;
                        Vec2::NEG_Y
                    } else {
                        position.z = exp_max_z;
                        Vec2::Y
                    };
                    inward += normal;
                    adjust_horizontal_velocity_against_normal(velocity, normal, bounce_off_walls);
                }
            }
        }
    }

    if inward.length_squared() > 0.0 {
        Some(inward.normalize())
    } else {
        None
    }
}

/// Picks a flipped/inward [`DodgeDirection`] on arena wall contact so bots never hug walls.
pub fn resolve_wall_contact_direction(
    current: DodgeDirection,
    inward_normal: Vec2,
    forward: Vec2,
    right: Vec2,
) -> DodgeDirection {
    let flipped = current.opposite();
    if flipped != DodgeDirection::Stop {
        let flipped_wish = dodge_direction_to_wish_dir(flipped, forward, right);
        if flipped_wish.dot(inward_normal) > 0.1 {
            return flipped;
        }
    }

    let candidates = [
        DodgeDirection::Left,
        DodgeDirection::Right,
        DodgeDirection::Forward,
        DodgeDirection::Backward,
    ];

    candidates
        .into_iter()
        .max_by(|&a, &b| {
            let dot_a = dodge_direction_to_wish_dir(a, forward, right).dot(inward_normal);
            let dot_b = dodge_direction_to_wish_dir(b, forward, right).dot(inward_normal);
            dot_a.total_cmp(&dot_b)
        })
        .unwrap_or(DodgeDirection::Forward)
}

fn next_timer_for_direction(
    direction: DodgeDirection,
    profile: &DodgeProfile,
    rng: &mut BotDodgeRng,
) -> f32 {
    if direction == DodgeDirection::Stop && profile.max_pause_time > 0.0 {
        rng.range_f32(profile.min_pause_time, profile.max_pause_time)
    } else {
        rng.range_f32(profile.min_strafe_time, profile.max_strafe_time)
    }
}

/// Cycles the active [`MovementPreset`] when `M` is pressed and notifies listeners to reset the run.
pub fn cycle_movement_preset(
    keys: Res<ButtonInput<KeyCode>>,
    mut preset: ResMut<MovementPreset>,
    mut preset_changed: MessageWriter<MovementPresetChanged>,
) {
    if keys.just_pressed(KeyCode::KeyM) {
        *preset = preset.next();
        preset_changed.write(MovementPresetChanged);
    }
}

fn is_simulation_paused(
    cursor_options: Option<Single<&CursorOptions, With<PrimaryWindow>>>,
    run_stats: Option<Res<RunStats>>,
) -> bool {
    if let Some(cursor) = cursor_options
        && cursor.grab_mode != CursorGrabMode::Locked
    {
        return true;
    }
    if let Some(stats) = run_stats
        && stats.finished
    {
        return true;
    }
    false
}

/// Fixed-timestep bot dodge AI: ticks strafe timers, enforces player distance limits,
/// rolls weighted horizontal wish directions, and triggers jumps.
fn update_bot_dodge_ai(
    time: Res<Time<Fixed>>,
    cursor_options: Option<Single<&CursorOptions, With<PrimaryWindow>>>,
    run_stats: Option<Res<RunStats>>,
    camera_transform: Option<Single<&Transform, With<Camera3d>>>,
    mut rng: ResMut<BotDodgeRng>,
    mut bots: Query<(
        &InterpolatedTranslation,
        &DodgeProfile,
        &mut DodgeState,
        &mut UeCharacterMovement,
    )>,
) {
    if is_simulation_paused(cursor_options, run_stats) {
        return;
    }

    let dt = time.delta_secs();
    let player_pos = camera_transform
        .map(|t| t.translation)
        .unwrap_or(Vec3::new(0.0, 1.7, 0.0));

    for (interp, profile, mut state, mut movement) in &mut bots {
        if !profile.enabled {
            movement.wish_dir = Vec2::ZERO;
            continue;
        }

        let (forward, right, dist_cm) = relative_horizontal_basis(interp.current, player_pos);

        state.strafe_timer -= dt;

        let violating_min_dist = profile.min_distance_cm > 0.0
            && dist_cm <= profile.min_distance_cm
            && state.current_direction == DodgeDirection::Forward;
        let violating_max_dist = profile.max_distance_cm > 0.0
            && dist_cm >= profile.max_distance_cm
            && state.current_direction == DodgeDirection::Backward;

        if state.strafe_timer <= 0.0
            || state.wall_override
            || violating_min_dist
            || violating_max_dist
        {
            state.wall_override = false;
            let next_dir =
                roll_weighted_dodge_direction(profile, dist_cm, state.current_direction, &mut rng);
            state.current_direction = next_dir;
            state.strafe_timer = next_timer_for_direction(next_dir, profile, &mut rng);

            if movement.gravity_scale > 0.0
                && movement.jump_z_velocity > 0.0
                && next_dir != DodgeDirection::Stop
                && rng.chance(profile.jump_frequency)
            {
                movement.jump_requested = true;
            }
        }

        movement.wish_dir = dodge_direction_to_wish_dir(state.current_direction, forward, right);
    }
}

/// Fixed-timestep UE4 character movement integrator with strict map/clip wall clamping
/// and immediate wall-contact direction flipping.
///
/// Snapshots `interp.previous = interp.current` before stepping so [`interpolate_bot_transforms`]
/// can smoothly interpolate visual positions between `FixedUpdate` ticks.
#[allow(clippy::too_many_arguments)]
fn integrate_bot_movement(
    time: Res<Time<Fixed>>,
    cursor_options: Option<Single<&CursorOptions, With<PrimaryWindow>>>,
    run_stats: Option<Res<RunStats>>,
    camera_transform: Option<Single<&Transform, With<Camera3d>>>,
    map_bounds: Option<Res<ActiveMapBounds>>,
    mut rng: ResMut<BotDodgeRng>,
    mut bots: Query<(
        &Target,
        &DodgeProfile,
        &mut DodgeState,
        &mut UeCharacterMovement,
        &mut InterpolatedTranslation,
    )>,
) {
    if is_simulation_paused(cursor_options, run_stats) {
        for (_, _, _, _, mut interp) in &mut bots {
            interp.previous = interp.current;
        }
        return;
    }

    let dt = time.delta_secs();
    let player_pos = camera_transform
        .map(|t| t.translation)
        .unwrap_or(Vec3::new(0.0, 1.7, 0.0));
    let (floor_y, ceiling_y) = map_bounds
        .as_deref()
        .map(|b| (b.bot_floor_y, b.bot_ceiling_y))
        .unwrap_or((0.0, WALL_HEIGHT));

    for (target, profile, mut state, mut movement, mut interp) in &mut bots {
        interp.previous = interp.current;

        movement.step_with_bounds(
            &mut interp.current,
            target.half_height(),
            floor_y,
            ceiling_y,
            dt,
        );

        if !profile.enabled {
            continue;
        }

        let bounce_off_walls = movement.bounce_off_walls;
        let contact_normal = if let Some(bounds) = map_bounds.as_deref() {
            clamp_to_map_bounds(
                &mut interp.current,
                &mut movement.velocity,
                target.radius(),
                target.half_height(),
                bounds,
                bounce_off_walls,
            )
        } else {
            clamp_to_arena_bounds(
                &mut interp.current,
                &mut movement.velocity,
                target.radius(),
                ARENA_WIDTH,
                ARENA_DEPTH,
                bounce_off_walls,
            )
        };

        if let Some(inward) = contact_normal {
            let (forward, right, _) = relative_horizontal_basis(interp.current, player_pos);
            let flipped =
                resolve_wall_contact_direction(state.current_direction, inward, forward, right);
            state.current_direction = flipped;
            state.strafe_timer = next_timer_for_direction(flipped, profile, &mut rng);
            state.wall_override = false;
            movement.wish_dir = dodge_direction_to_wish_dir(flipped, forward, right);
        }
    }
}

/// Smoothly interpolates every bot's visual [`Transform::translation`] between its
/// previous and current fixed-timestep positions using `Time<Fixed>::overstep_fraction()`.
///
/// Ordered strictly `.before(handle_shooting)` so visual rendering and hitscan raycasting
/// always observe the exact same smooth interpolated position.
pub fn interpolate_bot_transforms(
    fixed_time: Res<Time<Fixed>>,
    mut bots: Query<(&InterpolatedTranslation, &mut Transform), Without<Camera3d>>,
) {
    let alpha = fixed_time.overstep_fraction();
    for (interp, mut transform) in &mut bots {
        transform.translation = interp.previous.lerp(interp.current, alpha);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map_loader::{Aabb3, BrushKind};

    const DT_120HZ: f32 = 1.0 / 120.0;

    #[test]
    fn ue4_straight_line_acceleration_and_max_walk_speed_cap() {
        let mut movement = UeCharacterMovement {
            velocity: Vec3::ZERO,
            wish_dir: Vec2::X,
            max_walk_speed: 600.0,
            max_acceleration: 2000.0,
            ground_friction: 8.0,
            gravity_scale: 0.0,
            is_grounded: true,
            ..Default::default()
        };

        // First fixed step from rest: directional turn friction is zero on collinear acceleration.
        let v1 = movement.calc_velocity_2d(Vec2::ZERO, Vec2::X, DT_120HZ);
        let expected_v1 = 2000.0 * DT_120HZ;
        assert!(
            (v1.x - expected_v1).abs() < 1e-4 && v1.y.abs() < 1e-6,
            "expected ({expected_v1}, 0), got {v1:?}"
        );

        // Step for 0.6s (72 ticks): velocity should cap cleanly at 600 cm/s.
        let mut pos = Vec3::new(0.0, 0.45, -8.0);
        for _ in 0..72 {
            movement.step(&mut pos, 0.45, DT_120HZ);
            assert!(
                movement.velocity.x <= movement.max_walk_speed + 1e-4,
                "velocity {} exceeded max_walk_speed {}",
                movement.velocity.x,
                movement.max_walk_speed
            );
        }
        assert!(
            (movement.velocity.x - 600.0).abs() < 1e-4,
            "expected velocity to saturate at 600 cm/s, got {}",
            movement.velocity.x
        );

        // Verify unit conversion: moving at 600 cm/s for 1.0s (120 ticks) advances Transform by 6.0 m.
        let start_x = pos.x;
        for _ in 0..120 {
            movement.step(&mut pos, 0.45, DT_120HZ);
        }
        let delta_m = pos.x - start_x;
        assert!(
            (delta_m - 6.0).abs() < 1e-3,
            "expected 600 cm/s over 1.0s to travel 6.0 m, got {delta_m} m"
        );
    }

    #[test]
    fn ue4_180_degree_strafe_reversal_turn_friction() {
        let reactive = UeCharacterMovement {
            max_walk_speed: 650.0,
            max_acceleration: 4096.0,
            ground_friction: 8.0,
            is_grounded: true,
            ..Default::default()
        };
        let frictionless = UeCharacterMovement {
            ground_friction: 0.0,
            ..reactive
        };

        let initial_vel = Vec2::new(600.0, 0.0);
        let reversed_input = Vec2::new(-1.0, 0.0);

        // Single-step check against exact UE4 CalcVelocity formula:
        // vel' = vel - (vel - input_dir * speed) * min(dt * friction, 1) + input_dir * accel * dt
        let v_reactive = reactive.calc_velocity_2d(initial_vel, reversed_input, DT_120HZ);
        let expected_friction_delta = (600.0 - (-600.0)) * (DT_120HZ * 8.0);
        let expected_accel_delta = 4096.0 * DT_120HZ;
        let expected_x = 600.0 - expected_friction_delta - expected_accel_delta;
        assert!(
            (v_reactive.x - expected_x).abs() < 1e-4,
            "expected exact UE4 turn friction vel {expected_x}, got {}",
            v_reactive.x
        );

        // Turn friction must decelerate a 180° reversal substantially faster than zero friction.
        let v_frictionless = frictionless.calc_velocity_2d(initial_vel, reversed_input, DT_120HZ);
        assert!(
            v_reactive.x < v_frictionless.x - 50.0,
            "expected directional turn friction ({}) to reverse much faster than frictionless ({})",
            v_reactive.x,
            v_frictionless.x
        );

        // Stepping forward should smoothly reach -max_walk_speed without overshoot.
        let mut vel = initial_vel;
        for _ in 0..60 {
            vel = reactive.calc_velocity_2d(vel, reversed_input, DT_120HZ);
            assert!(vel.x >= -reactive.max_walk_speed - 1e-4);
        }
        assert!(
            (vel.x + reactive.max_walk_speed).abs() < 1e-3,
            "expected full reversal to -650 cm/s, got {}",
            vel.x
        );
    }

    #[test]
    fn ue4_braking_deceleration_zero_crossing_clamp_without_overshoot() {
        let movement = UeCharacterMovement {
            max_walk_speed: 600.0,
            ground_friction: 8.0,
            braking_friction_factor: 2.0,
            braking_deceleration: 2048.0,
            is_grounded: true,
            ..Default::default()
        };

        // 1. Incremental braking at 120 Hz: monotonic decay to exact zero, never reverses sign.
        let mut vel = Vec2::new(300.0, -150.0);
        let initial_dir = vel.normalize();
        for _ in 0..120 {
            let prev_len = vel.length();
            vel = movement.calc_velocity_2d(vel, Vec2::ZERO, DT_120HZ);
            assert!(vel.length() <= prev_len + 1e-5);
            assert!(
                vel.dot(initial_dir) >= 0.0,
                "braking reversed velocity direction: {vel:?}"
            );
        }
        assert_eq!(vel, Vec2::ZERO, "expected bot to come to a complete stop");

        // 2. Large single-step braking that would massively overshoot without zero-crossing clamp.
        let overshoot_test = movement.apply_velocity_braking_2d(Vec2::new(50.0, 0.0), 0.5);
        assert_eq!(
            overshoot_test,
            Vec2::ZERO,
            "expected zero-crossing clamp to prevent negative overshoot, got {overshoot_test:?}"
        );
    }

    #[test]
    fn arena_wall_bounds_clamping_and_direction_flip() {
        let radius = 0.45;
        let expected_limit = ARENA_WIDTH * 0.5 - (radius + WALL_CLAMP_EXTRA_MARGIN); // 11.35 m
        let player_pos = Vec3::new(0.0, 1.7, 0.0);

        // East wall penetration (+X) while strafing Right (+X).
        let mut pos = Vec3::new(12.2, radius, -8.0);
        let mut vel = Vec3::new(600.0, 0.0, 0.0);
        let inward =
            clamp_to_arena_bounds(&mut pos, &mut vel, radius, ARENA_WIDTH, ARENA_DEPTH, false)
                .expect("expected east wall contact");

        assert!((pos.x - expected_limit).abs() < 1e-5);
        assert!(vel.x <= 0.0, "outward velocity into wall must be cleared");
        assert!(inward.x < 0.0, "east wall inward normal should point -X");

        let (forward, right, _) = relative_horizontal_basis(pos, player_pos);
        let flipped = resolve_wall_contact_direction(DodgeDirection::Right, inward, forward, right);
        let flipped_wish = dodge_direction_to_wish_dir(flipped, forward, right);
        assert!(
            flipped_wish.dot(inward) > 0.0,
            "flipped direction {flipped:?} must point back into arena, got dot {}",
            flipped_wish.dot(inward)
        );

        // North-West corner penetration (-X, -Z) with bounce enabled.
        let mut corner_pos = Vec3::new(-15.0, radius, -14.0);
        let mut corner_vel = Vec3::new(-500.0, 0.0, -400.0);
        let corner_inward = clamp_to_arena_bounds(
            &mut corner_pos,
            &mut corner_vel,
            radius,
            ARENA_WIDTH,
            ARENA_DEPTH,
            true,
        )
        .expect("expected corner wall contact");

        assert!((corner_pos.x + expected_limit).abs() < 1e-5);
        assert!((corner_pos.z + expected_limit).abs() < 1e-5);
        assert!(
            corner_vel.x > 0.0 && corner_vel.z > 0.0,
            "bounce should reflect outward velocity"
        );
        assert!(corner_inward.x > 0.0 && corner_inward.y > 0.0);
    }

    #[test]
    fn map_bounds_clip_box_and_hollow_cylinder_containment() {
        let mut bounds = ActiveMapBounds::default_graybox();
        bounds.has_embedded_map = true;
        bounds.bot_bounds = Aabb3::new(
            Vec3::new(-60.0, 12.0, -180.0),
            Vec3::new(60.0, 42.0, -120.0),
        );
        bounds.bot_floor_y = 12.0;
        bounds.bot_ceiling_y = 42.0;
        bounds.movement_colliders.push(MapCollider::HollowCylinder {
            center_xz: Vec2::new(0.0, -150.0),
            inner_radius: 40.0,
            outer_radius: 42.0,
            y_min: 10.0,
            y_max: 45.0,
            kind: BrushKind::PlayerClip,
        });

        // Elevated floating clip box keeps bot in mid-air (above y = 12 + radius) and inside cylinder.
        let radius = 1.5;
        let mut pos = Vec3::new(42.5, 8.0, -150.0);
        let mut vel = Vec3::new(-800.0, -300.0, 0.0);
        let inward = clamp_to_map_bounds(&mut pos, &mut vel, radius, radius, &bounds, true)
            .expect("expected radial clip-cylinder contact");

        assert!((pos.y - (12.0 + radius)).abs() < 1e-5);
        assert!(vel.y > 0.0, "bounce should reflect downward floor velocity");
        // Starting at dist=42.5 (between mid_r=41 and outer_radius+radius=43.5): pushed out to 43.5m.
        assert!((pos.x - 43.5).abs() < 1e-4, "expected outer push to 43.5, got {}", pos.x);
        assert!(vel.x > 0.0, "bounce should reflect inward velocity outward");
        assert!(inward.length() > 0.99);

        // Bot starting inside the hollow cylinder gets clamped inside inner_radius - radius = 38.5m.
        let mut inside_pos = Vec3::new(39.5, 22.0, -150.0);
        let mut inside_vel = Vec3::new(500.0, 0.0, 0.0);
        let inside_n = clamp_to_map_bounds(
            &mut inside_pos,
            &mut inside_vel,
            radius,
            radius,
            &bounds,
            false,
        )
        .expect("expected inner cylinder wall contact");
        assert!(
            (inside_pos.x - 38.5).abs() < 1e-4,
            "expected clamped inside inner radius 38.5, got {}",
            inside_pos.x
        );
        assert!(inside_n.x < -0.99);
        assert!(inside_vel.x <= 1e-4);
    }

    #[test]
    fn vertical_jump_gravity_and_ground_landing() {
        let radius = 0.45;
        let mut movement = MovementPreset::SmoothLongStrafes.character_movement();
        movement.wish_dir = Vec2::ZERO;
        movement.jump_requested = true;

        let mut pos = Vec3::new(0.0, radius, -8.0);
        let mut max_y = pos.y;
        let mut became_airborne = false;

        for _ in 0..240 {
            movement.step(&mut pos, radius, DT_120HZ);
            if pos.y > radius + 0.01 {
                became_airborne = true;
            }
            max_y = max_y.max(pos.y);
            assert!(
                pos.y >= radius - 1e-5,
                "bot fell below ground plane: {}",
                pos.y
            );
        }

        assert!(became_airborne, "expected jump to lift bot off the floor");
        // Expected apex: v^2 / (2g) = 450^2 / (2 * 980) ≈ 103.3 cm = 1.033 m above ground_y
        let expected_apex =
            radius + (450.0_f32 * 450.0) / (2.0 * UE_DEFAULT_GRAVITY_CM_S2) * CM_TO_METERS;
        assert!(
            (max_y - expected_apex).abs() < 0.05,
            "expected jump apex near {expected_apex:.3} m, got {max_y:.3} m"
        );
        assert!(
            movement.is_grounded,
            "expected bot to land cleanly back on ground"
        );
        assert!((pos.y - radius).abs() < 1e-5);
    }

    #[test]
    fn dodge_distance_limits_suppress_out_of_band_directions() {
        let profile = MovementPreset::SmoothLongStrafes.dodge_profile();
        let mut rng = BotDodgeRng::from_seed(42);

        // Closer than min_distance_cm: must never pick Forward.
        for _ in 0..100 {
            let dir = roll_weighted_dodge_direction(
                &profile,
                profile.min_distance_cm - 50.0,
                DodgeDirection::Left,
                &mut rng,
            );
            assert_ne!(dir, DodgeDirection::Forward);
        }

        // Farther than max_distance_cm: must never pick Backward.
        for _ in 0..100 {
            let dir = roll_weighted_dodge_direction(
                &profile,
                profile.max_distance_cm + 50.0,
                DodgeDirection::Right,
                &mut rng,
            );
            assert_ne!(dir, DodgeDirection::Backward);
        }
    }

    #[test]
    fn interpolated_translation_lerps_smoothly_without_spawn_streaking() {
        use std::time::Duration;

        use crate::sce_parser::TargetBotConfig;

        let mut app = App::new();
        app.insert_resource(Time::<Fixed>::from_hz(BOT_FIXED_HZ))
            .init_resource::<BotDodgeRng>()
            .add_systems(FixedUpdate, integrate_bot_movement)
            .add_systems(Update, interpolate_bot_transforms);

        // 1. Newly spawned / respawned target: previous == current == spawn_pos.
        // Even with a non-zero fixed-timestep overstep fraction, Transform stays pinned at spawn_pos.
        let spawn_pos = Vec3::new(3.5, 1.2, -9.0);
        let moving_profile = UeCharacterMovement {
            velocity: Vec3::new(600.0, 0.0, 0.0),
            wish_dir: Vec2::X,
            max_walk_speed: 600.0,
            max_acceleration: 2048.0,
            ground_friction: 4.0,
            gravity_scale: 0.0,
            is_grounded: true,
            ..Default::default()
        };
        let entity = app
            .world_mut()
            .spawn((
                Target::from_config(&TargetBotConfig::default()),
                moving_profile,
                DodgeProfile::disabled(),
                DodgeState {
                    strafe_timer: 1.0,
                    current_direction: DodgeDirection::Right,
                    wall_override: false,
                },
                InterpolatedTranslation::new(spawn_pos),
                Transform::from_translation(spawn_pos),
            ))
            .id();

        let fixed_step = app.world().resource::<Time<Fixed>>().timestep();
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(fixed_step.mul_f32(0.5));
        let half_alpha = app.world().resource::<Time<Fixed>>().overstep_fraction();
        assert!(
            (half_alpha - 0.5).abs() < 1e-5,
            "expected overstep_fraction ~0.5, got {half_alpha}"
        );

        app.world_mut().run_schedule(Update);
        let tf_after_spawn = app.world().get::<Transform>(entity).unwrap().translation;
        assert!(
            tf_after_spawn.distance(spawn_pos) < 1e-5,
            "newly spawned target streaked away from spawn_pos {spawn_pos:?} to {tf_after_spawn:?}"
        );

        // 2. Run one FixedUpdate step (1/120 s at 600 cm/s -> +0.05 m along +X):
        // `integrate_bot_movement` must snapshot `previous = spawn_pos` and advance `current`.
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .advance_by(fixed_step);
        app.world_mut().run_schedule(FixedUpdate);

        let interp = *app.world().get::<InterpolatedTranslation>(entity).unwrap();
        assert!(
            interp.previous.distance(spawn_pos) < 1e-5,
            "expected previous == spawn_pos {spawn_pos:?}, got {:?}",
            interp.previous
        );
        let expected_current = spawn_pos + Vec3::new(600.0 * CM_TO_METERS * DT_120HZ, 0.0, 0.0);
        assert!(
            interp.current.distance(expected_current) < 1e-5,
            "expected current == {expected_current:?}, got {:?}",
            interp.current
        );

        // At alpha = 0.5 (midpoint between previous and current)
        let alpha_mid = app.world().resource::<Time<Fixed>>().overstep_fraction();
        assert!((alpha_mid - 0.5).abs() < 1e-5);
        app.world_mut().run_schedule(Update);
        let midpoint = app.world().get::<Transform>(entity).unwrap().translation;
        let expected_mid = interp.previous.lerp(interp.current, alpha_mid);
        assert!(
            midpoint.distance(expected_mid) < 1e-5,
            "expected smooth midpoint {expected_mid:?}, got {midpoint:?}"
        );

        // Advance overstep to 0.75 of a fixed step and verify smooth progression.
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(fixed_step.mul_f32(0.25));
        let alpha_75 = app.world().resource::<Time<Fixed>>().overstep_fraction();
        assert!((alpha_75 - 0.75).abs() < 1e-5);

        app.world_mut().run_schedule(Update);
        let pos_75 = app.world().get::<Transform>(entity).unwrap().translation;
        let expected_75 = interp.previous.lerp(interp.current, alpha_75);
        assert!(
            pos_75.distance(expected_75) < 1e-5,
            "expected 75% interpolated pos {expected_75:?}, got {pos_75:?}"
        );

        // Reset overstep to 0.0 and verify Transform aligns cleanly with `previous`.
        *app.world_mut().resource_mut::<Time<Fixed>>() =
            Time::<Fixed>::from_duration(Duration::from_secs_f64(1.0 / BOT_FIXED_HZ));
        app.world_mut().run_schedule(Update);
        let pos_0 = app.world().get::<Transform>(entity).unwrap().translation;
        assert!(
            pos_0.distance(interp.previous) < 1e-5,
            "expected alpha=0.0 to match previous {:?}, got {pos_0:?}",
            interp.previous
        );
    }
}
