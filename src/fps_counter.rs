use std::time::Duration;

use bevy::diagnostic::{
    DiagnosticsPlugin, DiagnosticsStore, FrameCountPlugin, FrameTimeDiagnosticsPlugin,
};
use bevy::picking::Pickable;
use bevy::prelude::*;

const FPS_REFRESH_INTERVAL_SECS: f32 = 0.2;
const FPS_INITIAL_COLOR: Color = Color::srgb(0.85, 0.90, 0.95);
const FPS_HIGH_COLOR: Color = Color::srgb(0.45, 0.95, 0.55);
const FPS_MID_COLOR: Color = Color::srgb(1.0, 0.85, 0.30);
const FPS_LOW_COLOR: Color = Color::srgb(1.0, 0.42, 0.42);

/// Plugin that tracks frame rate diagnostics and displays a lightweight,
/// `F3`-toggleable FPS & frame-time counter in the top-right corner of the HUD.
pub struct FpsCounterPlugin;

impl Plugin for FpsCounterPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<DiagnosticsPlugin>() {
            app.add_plugins(DiagnosticsPlugin);
        }
        if !app.is_plugin_added::<FrameCountPlugin>() {
            app.add_plugins(FrameCountPlugin);
        }
        if !app.is_plugin_added::<FrameTimeDiagnosticsPlugin>() {
            app.add_plugins(FrameTimeDiagnosticsPlugin::default());
        }

        app.init_resource::<FpsCounterState>()
            .add_systems(Startup, setup_fps_counter_ui)
            .add_systems(PostStartup, sync_fps_counter_visibility)
            .add_systems(
                Update,
                (
                    toggle_fps_counter_visibility,
                    sync_fps_counter_visibility,
                    update_fps_counter.after(FrameTimeDiagnosticsPlugin::diagnostic_system),
                )
                    .chain(),
            );
    }
}

/// Tracks visibility and display refresh throttling for the FPS counter HUD.
#[derive(Resource, Debug, Clone)]
pub struct FpsCounterState {
    pub visible: bool,
    has_sample: bool,
    refresh_timer: Timer,
}

impl Default for FpsCounterState {
    fn default() -> Self {
        Self {
            visible: true,
            has_sample: false,
            refresh_timer: Timer::from_seconds(FPS_REFRESH_INTERVAL_SECS, TimerMode::Repeating),
        }
    }
}

/// Marker component for the top-right FPS counter panel root.
#[derive(Component)]
pub(crate) struct FpsCounterRoot;

/// Marker component for the FPS counter readout text entity.
#[derive(Component)]
pub(crate) struct FpsCounterText;

/// Formats the FPS and optional frame time (in ms) for display in the HUD.
pub fn format_fps_readout(fps: f64, frame_time_ms: Option<f64>) -> String {
    if !fps.is_finite() || fps <= 0.0 {
        return "FPS: --".to_string();
    }

    let rounded_fps = fps.round() as u32;
    match frame_time_ms.filter(|ms| ms.is_finite() && *ms > 0.0) {
        Some(ms) => format!("FPS: {rounded_fps} ({ms:.1} ms)"),
        None => format!("FPS: {rounded_fps}"),
    }
}

/// Picks a color cue based on smoothed frame rate for quick readability.
pub fn fps_color(fps: f64) -> Color {
    if !fps.is_finite() || fps <= 0.0 {
        FPS_INITIAL_COLOR
    } else if fps >= 120.0 {
        FPS_HIGH_COLOR
    } else if fps >= 60.0 {
        FPS_MID_COLOR
    } else {
        FPS_LOW_COLOR
    }
}

fn setup_fps_counter_ui(mut commands: Commands) {
    commands.spawn((
        Name::new("FPS Counter Panel"),
        FpsCounterRoot,
        Pickable::IGNORE,
        Node {
            position_type: PositionType::Absolute,
            top: Val::Px(16.0),
            right: Val::Px(16.0),
            padding: UiRect::axes(Val::Px(14.0), Val::Px(8.0)),
            border_radius: BorderRadius::all(Val::Px(8.0)),
            ..default()
        },
        BackgroundColor(Color::srgba(0.05, 0.07, 0.10, 0.78)),
        children![(
            Name::new("FPS Counter Text"),
            FpsCounterText,
            Pickable::IGNORE,
            Text::new("FPS: --"),
            TextFont {
                font_size: FontSize::Px(18.0),
                ..default()
            },
            TextColor(FPS_INITIAL_COLOR),
        )],
    ));
}

fn toggle_fps_counter_visibility(
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<FpsCounterState>,
) {
    if !keys.just_pressed(KeyCode::F3) {
        return;
    }

    state.visible = !state.visible;
    if state.visible {
        // Refresh promptly when toggled back on.
        state
            .refresh_timer
            .set_elapsed(Duration::from_secs_f32(FPS_REFRESH_INTERVAL_SECS));
    }
}

fn sync_fps_counter_visibility(
    state: Res<FpsCounterState>,
    mut last_visible: Local<Option<bool>>,
    root: Single<(&mut Node, &mut Visibility), With<FpsCounterRoot>>,
) {
    if *last_visible == Some(state.visible) {
        return;
    }
    *last_visible = Some(state.visible);

    let (mut node, mut vis) = root.into_inner();
    if state.visible {
        node.display = Display::Flex;
        *vis = Visibility::Visible;
    } else {
        node.display = Display::None;
        *vis = Visibility::Hidden;
    }
}

fn update_fps_counter(
    time: Res<Time<Real>>,
    diagnostics: Res<DiagnosticsStore>,
    mut state: ResMut<FpsCounterState>,
    readout: Single<(&mut Text, &mut TextColor), With<FpsCounterText>>,
) {
    if !state.visible {
        return;
    }

    state.refresh_timer.tick(time.delta());

    let Some(fps) = diagnostics
        .get(&FrameTimeDiagnosticsPlugin::FPS)
        .and_then(|d| d.smoothed())
    else {
        return;
    };

    if state.has_sample && !state.refresh_timer.just_finished() {
        return;
    }

    state.has_sample = true;
    let frame_time_ms = diagnostics
        .get(&FrameTimeDiagnosticsPlugin::FRAME_TIME)
        .and_then(|d| d.smoothed());

    let (mut text, mut color) = readout.into_inner();
    text.0 = format_fps_readout(fps, frame_time_ms);
    color.0 = fps_color(fps);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_fps_readout_handles_valid_and_invalid_values() {
        assert_eq!(format_fps_readout(240.4, Some(4.16)), "FPS: 240 (4.2 ms)");
        assert_eq!(format_fps_readout(59.8, None), "FPS: 60");
        assert_eq!(format_fps_readout(0.0, Some(16.7)), "FPS: --");
        assert_eq!(format_fps_readout(f64::NAN, Some(16.7)), "FPS: --");
    }

    #[test]
    fn fps_color_thresholds_match_expected_tiers() {
        assert_eq!(fps_color(240.0), FPS_HIGH_COLOR);
        assert_eq!(fps_color(120.0), FPS_HIGH_COLOR);
        assert_eq!(fps_color(90.0), FPS_MID_COLOR);
        assert_eq!(fps_color(60.0), FPS_MID_COLOR);
        assert_eq!(fps_color(45.0), FPS_LOW_COLOR);
        assert_eq!(fps_color(0.0), FPS_INITIAL_COLOR);
    }
}
