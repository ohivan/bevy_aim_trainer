use std::fs;
use std::path::{Path, PathBuf};

use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::picking::Pickable;
use bevy::picking::events::{PointerClick, PointerEnter, PointerLeave};
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use serde::{Deserialize, Serialize};

use crate::benchmark_ui::{BenchmarkOverlayRoot, BenchmarkUiState, set_benchmark_overlay_open};
use crate::crosshair::{
    CrosshairConfig, CrosshairEntry, CrosshairRegistry, DEFAULT_DOT_SIZE_PX, MAX_CROSSHAIR_SCALE,
    MIN_CROSSHAIR_SCALE,
};
use crate::fps_counter::FpsCounterState;
use crate::player_camera::{
    CameraFov, DEFAULT_VERTICAL_FOV_DEGREES, MAX_VERTICAL_FOV_DEGREES, MIN_VERTICAL_FOV_DEGREES,
    MouseSensitivity,
};
use crate::scenario_runtime::{handle_reset, handle_shooting};
use crate::sound::{
    MAX_SOUND_VOLUME, MIN_SOUND_VOLUME, NONE_SOUND_ID, NONE_SOUND_NAME, PlaySoundEvent,
    SoundConfig, SoundRegistry, SoundSlot,
};
use crate::themes::{
    DEFAULT_SCENE_BRIGHTNESS, MAX_SCENE_BRIGHTNESS, MIN_SCENE_BRIGHTNESS, SceneBrightness,
    ThemeChanged, ThemeRegistry,
};

// Matching EVXL dark-mode palette from benchmark_ui.rs
const BACKDROP_BG: Color = Color::srgba(0.071, 0.075, 0.086, 0.96);
const CARD_BG: Color = Color::srgb(0.098, 0.106, 0.125);
const ELEVATED_BG: Color = Color::srgb(0.118, 0.125, 0.153);
const ROW_TRACK_BG: Color = Color::srgb(0.078, 0.086, 0.106);
const BORDER_COLOR: Color = Color::srgb(0.137, 0.149, 0.180);
const TEXT_PRIMARY: Color = Color::srgb(0.953, 0.957, 0.965);
const TEXT_SECONDARY: Color = Color::srgb(0.612, 0.639, 0.686);
const TEXT_MUTED: Color = Color::srgb(0.420, 0.447, 0.502);
const ACCENT_PURPLE: Color = Color::srgb(0.545, 0.361, 0.965);
const ACCENT_PURPLE_BRIGHT: Color = Color::srgb(0.659, 0.333, 0.969);
const ACCENT_BADGE_PURPLE: Color = Color::srgb(0.706, 0.478, 0.910);
const BTN_INACTIVE_BG: Color = Color::srgb(0.075, 0.082, 0.102);
const BTN_HOVER_BG: Color = Color::srgb(0.149, 0.161, 0.196);
const BTN_PRIMARY_BG: Color = Color::srgb(0.320, 0.220, 0.540);
const BTN_PRIMARY_HOVER_BG: Color = Color::srgb(0.420, 0.280, 0.680);
const PREVIEW_NEUTRAL_BG: Color = Color::srgb(0.39, 0.42, 0.47);
const PREVIEW_DARK_BG: Color = Color::srgb(0.07, 0.08, 0.10);
const PREVIEW_LIGHT_BG: Color = Color::srgb(0.84, 0.87, 0.91);
const TOGGLE_ON_BG: Color = Color::srgba(0.133, 0.773, 0.369, 0.18);
const TOGGLE_ON_BORDER: Color = Color::srgb(0.133, 0.773, 0.369);

const SCROLL_LINE_HEIGHT_PX: f32 = 48.0;
const MIN_CM_PER_360: f32 = 5.0;
const MAX_CM_PER_360: f32 = 120.0;
const MIN_DPI: f32 = 100.0;
const MAX_DPI: f32 = 6400.0;

const DEFAULT_SETTINGS_FOOTER_HINT: &str =
    "[F1] Close Settings  |  [Tab] Benchmarks  |  Scroll: Mouse Wheel";

const CROSSHAIR_TINT_PRESETS: [(&str, [f32; 4]); 6] = [
    ("Original", [1.0, 1.0, 1.0, 1.0]),
    ("Cyan", [0.22, 0.74, 0.97, 1.0]),
    ("Green", [0.13, 0.77, 0.37, 1.0]),
    ("Yellow", [0.98, 0.80, 0.08, 1.0]),
    ("Red", [0.94, 0.27, 0.27, 1.0]),
    ("Pink", [0.93, 0.28, 0.60, 1.0]),
];

const CROSSHAIR_SCALE_PRESETS: [f32; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
const DPI_PRESETS: [f32; 4] = [400.0, 800.0, 1600.0, 3200.0];

pub fn default_settings_path() -> PathBuf {
    PathBuf::from("data").join("settings.json")
}

#[derive(Debug, Clone)]
enum SettingsStorage {
    File(PathBuf),
    InMemory,
}

#[derive(Resource, Debug, Clone)]
struct SettingsPersistence {
    storage: SettingsStorage,
}

/// Persisted user preferences saved to `data/settings.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserSettings {
    pub crosshair: CrosshairConfig,
    pub sound: SoundConfig,
    pub cm_per_360: f32,
    pub dpi: f32,
    pub vertical_fov_degrees: f32,
    pub scene_brightness: f32,
    pub theme_name: String,
    pub show_fps: bool,
}

impl Default for UserSettings {
    fn default() -> Self {
        Self {
            crosshair: CrosshairConfig::default(),
            sound: SoundConfig::default(),
            cm_per_360: MouseSensitivity::default().cm_per_360,
            dpi: MouseSensitivity::default().dpi,
            vertical_fov_degrees: DEFAULT_VERTICAL_FOV_DEGREES,
            scene_brightness: DEFAULT_SCENE_BRIGHTNESS,
            theme_name: crate::themes::DEFAULT_THEME_NAME.to_string(),
            show_fps: true,
        }
    }
}

impl UserSettings {
    pub fn load_from_file(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path).map_err(|e| format!("read error: {e}"))?;
        serde_json::from_str::<Self>(&raw).map_err(|e| format!("parse error: {e}"))
    }

    pub fn save_to_file(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|e| format!("create_dir_all error: {e}"))?;
        }
        let json =
            serde_json::to_string_pretty(self).map_err(|e| format!("serialize error: {e}"))?;
        fs::write(path, json).map_err(|e| format!("write error: {e}"))
    }
}

/// Plugin providing the `F1`-toggled Settings Menu overlay (crosshair picker, crosshair
/// scale/tint/hit-flash, sensitivity, DPI, FOV, theme, and FPS toggle) plus JSON persistence.
pub struct SettingsUiPlugin {
    storage: SettingsStorage,
}

impl Default for SettingsUiPlugin {
    fn default() -> Self {
        Self {
            storage: SettingsStorage::File(default_settings_path()),
        }
    }
}

impl SettingsUiPlugin {
    #[allow(dead_code)]
    pub fn with_path(path: impl Into<PathBuf>) -> Self {
        Self {
            storage: SettingsStorage::File(path.into()),
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn in_memory() -> Self {
        Self {
            storage: SettingsStorage::InMemory,
        }
    }
}

impl Plugin for SettingsUiPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<MouseWheel>()
            .add_message::<PlaySoundEvent>()
            .init_resource::<SettingsUiState>()
            .insert_resource(SettingsPersistence {
                storage: self.storage.clone(),
            })
            .add_systems(Startup, (load_saved_settings_on_startup, setup_settings_ui).chain())
            .add_systems(
                Update,
                (
                    toggle_settings_ui,
                    mark_settings_dirty_on_external_changes,
                    rebuild_settings_if_dirty,
                    scroll_settings_menu,
                    persist_settings_on_change,
                )
                    .chain()
                    .after(handle_shooting)
                    .before(handle_reset),
            )
            .add_observer(on_settings_close_click)
            .add_observer(on_settings_reset_click)
            .add_observer(on_crosshair_select_click)
            .add_observer(on_crosshair_select_enter)
            .add_observer(on_crosshair_select_leave)
            .add_observer(on_scale_delta_click)
            .add_observer(on_scale_preset_click)
            .add_observer(on_tint_click)
            .add_observer(on_hit_flash_toggle_click)
            .add_observer(on_sound_slot_select_click)
            .add_observer(on_sound_select_click)
            .add_observer(on_sound_select_enter)
            .add_observer(on_sound_select_leave)
            .add_observer(on_sound_cycle_click)
            .add_observer(on_sound_preview_click)
            .add_observer(on_sound_volume_delta_click)
            .add_observer(on_sens_delta_click)
            .add_observer(on_dpi_delta_click)
            .add_observer(on_dpi_preset_click)
            .add_observer(on_fov_delta_click)
            .add_observer(on_brightness_delta_click)
            .add_observer(on_brightness_reset_click)
            .add_observer(on_settings_theme_cycle_click)
            .add_observer(on_settings_fps_toggle_click)
            .add_observer(on_action_btn_enter)
            .add_observer(on_action_btn_leave);
    }
}

/// Runtime UI state for the Settings overlay.
#[derive(Resource, Debug, Clone)]
pub struct SettingsUiState {
    pub open: bool,
    pub dirty: bool,
    pub opened_from_benchmarks: bool,
    pub reset_scroll: bool,
    pub saved_scroll_y: f32,
    pub active_sound_slot: SoundSlot,
    pub last_theme_revision: u64,
    pub last_fps_visible: bool,
}

impl Default for SettingsUiState {
    fn default() -> Self {
        Self {
            open: false,
            dirty: true,
            opened_from_benchmarks: false,
            reset_scroll: false,
            saved_scroll_y: 0.0,
            active_sound_slot: SoundSlot::Shoot,
            last_theme_revision: u64::MAX,
            last_fps_visible: true,
        }
    }
}

#[derive(Component)]
pub(crate) struct SettingsOverlayRoot;

#[derive(Component)]
struct SettingsDynamicHost;

#[derive(Component)]
struct SettingsScrollContainer;

#[derive(Component)]
struct SettingsFooterTooltipText;

#[derive(Component, Clone, Copy)]
struct SettingsActionBtnStyle {
    base_bg: Color,
    hover_bg: Color,
    hint: &'static str,
}

#[derive(Component, Clone, Copy)]
struct SettingsCloseButton {
    return_to_benchmarks: bool,
}

#[derive(Component, Clone, Copy)]
struct SettingsResetButton;

#[derive(Component, Clone)]
pub(crate) struct CrosshairSelectButton {
    pub crosshair_id: String,
    pub selected: bool,
}

#[derive(Component, Clone, Copy)]
struct CrosshairScaleDeltaButton {
    delta: f32,
}

#[derive(Component, Clone, Copy)]
struct CrosshairScalePresetButton {
    scale: f32,
}

#[derive(Component, Clone, Copy)]
struct CrosshairTintButton {
    rgba: [f32; 4],
}

#[derive(Component, Clone, Copy)]
struct CrosshairHitFlashToggleButton;

#[derive(Component, Clone, Copy)]
pub(crate) struct SoundSlotSelectButton {
    pub slot: SoundSlot,
}

#[derive(Component, Clone)]
pub(crate) struct SoundSelectButton {
    pub slot: SoundSlot,
    pub sound_id: String,
    pub selected: bool,
}

#[derive(Component, Clone, Copy)]
struct SoundCycleButton {
    slot: SoundSlot,
    delta: isize,
}

#[derive(Component, Clone, Copy)]
struct SoundPreviewButton {
    slot: SoundSlot,
}

#[derive(Component, Clone, Copy)]
struct SoundVolumeDeltaButton {
    slot: SoundSlot,
    delta: f32,
}

#[derive(Component, Clone, Copy)]
struct SensDeltaButton {
    delta_cm: f32,
}

#[derive(Component, Clone, Copy)]
struct DpiDeltaButton {
    delta_dpi: f32,
}

#[derive(Component, Clone, Copy)]
struct DpiPresetButton {
    dpi: f32,
}

#[derive(Component, Clone, Copy)]
struct FovDeltaButton {
    delta_deg: f32,
}

#[derive(Component, Clone, Copy)]
struct BrightnessDeltaButton {
    delta: f32,
}

#[derive(Component, Clone, Copy)]
struct BrightnessResetButton;

#[derive(Component, Clone, Copy)]
struct SettingsThemeCycleButton {
    delta: i8,
}

#[derive(Component, Clone, Copy)]
struct SettingsFpsToggleButton;

#[derive(Component)]
pub(crate) struct ActiveCrosshairLabelText;

fn color_with_alpha(color: Color, alpha: f32) -> Color {
    let srgba = color.to_srgba();
    Color::srgba(srgba.red, srgba.green, srgba.blue, alpha)
}

fn rgba_matches(a: [f32; 4], b: [f32; 4]) -> bool {
    (a[0] - b[0]).abs() < 0.02
        && (a[1] - b[1]).abs() < 0.02
        && (a[2] - b[2]).abs() < 0.02
        && (a[3] - b[3]).abs() < 0.02
}

#[allow(clippy::too_many_arguments)]
fn load_saved_settings_on_startup(
    persistence: Res<SettingsPersistence>,
    mut crosshair_config: Option<ResMut<CrosshairConfig>>,
    crosshair_registry: Option<Res<CrosshairRegistry>>,
    mut sound_config: Option<ResMut<SoundConfig>>,
    sound_registry: Option<Res<SoundRegistry>>,
    mut sensitivity: Option<ResMut<MouseSensitivity>>,
    mut camera_fov: Option<ResMut<CameraFov>>,
    mut scene_brightness: Option<ResMut<SceneBrightness>>,
    mut theme_registry: Option<ResMut<ThemeRegistry>>,
    mut theme_changed: MessageWriter<ThemeChanged>,
    mut fps_state: Option<ResMut<FpsCounterState>>,
) {
    let SettingsStorage::File(ref path) = persistence.storage else {
        return;
    };
    if !path.is_file() {
        return;
    }

    let saved = match UserSettings::load_from_file(path) {
        Ok(s) => s,
        Err(err) => {
            warn!("Failed to load settings from {}: {err}", path.display());
            return;
        }
    };

    if let Some(ref mut cfg) = crosshair_config {
        let mut next = saved.crosshair.clone();
        next.scale = next.clamped_scale();
        if let Some(reg) = crosshair_registry.as_deref() {
            next.selected_id = reg.resolve(&next.selected_id).id.clone();
        }
        **cfg = next;
    }

    if let Some(ref mut snd) = sound_config {
        let mut next = saved.sound.clone();
        if let Some(reg) = sound_registry.as_deref() {
            next.sanitize_against(reg);
        }
        **snd = next;
    }

    if let Some(ref mut sens) = sensitivity {
        if saved.cm_per_360.is_finite() && saved.cm_per_360 > 0.0 {
            sens.cm_per_360 = saved.cm_per_360.clamp(MIN_CM_PER_360, MAX_CM_PER_360);
        }
        if saved.dpi.is_finite() && saved.dpi > 0.0 {
            sens.dpi = saved.dpi.clamp(MIN_DPI, MAX_DPI);
        }
    }

    if let Some(ref mut fov) = camera_fov
        && saved.vertical_fov_degrees.is_finite()
    {
        fov.vertical_degrees = saved
            .vertical_fov_degrees
            .clamp(MIN_VERTICAL_FOV_DEGREES, MAX_VERTICAL_FOV_DEGREES);
    }

    if let Some(ref mut brightness) = scene_brightness
        && saved.scene_brightness.is_finite()
    {
        brightness.scale = saved
            .scene_brightness
            .clamp(MIN_SCENE_BRIGHTNESS, MAX_SCENE_BRIGHTNESS);
    }

    if let Some(ref mut themes) = theme_registry
        && themes.select_by_name(&saved.theme_name)
    {
        theme_changed.write(ThemeChanged);
    }

    if let Some(ref mut fps) = fps_state {
        fps.visible = saved.show_fps;
    }
}

fn setup_settings_ui(mut commands: Commands) {
    let overlay_root = commands
        .spawn((
            Name::new("Settings Overlay"),
            SettingsOverlayRoot,
            Visibility::Hidden,
            GlobalZIndex(60),
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                top: Val::Px(0.0),
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                display: Display::None,
                flex_direction: FlexDirection::Column,
                padding: UiRect::axes(Val::Px(28.0), Val::Px(20.0)),
                row_gap: Val::Px(12.0),
                ..default()
            },
            BackgroundColor(BACKDROP_BG),
        ))
        .id();

    let dynamic_host = commands
        .spawn((
            Name::new("Settings Dynamic Host"),
            SettingsDynamicHost,
            Node {
                width: Val::Percent(100.0),
                flex_grow: 1.0,
                min_height: Val::Px(0.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(12.0),
                ..default()
            },
        ))
        .id();

    let footer = commands
        .spawn((
            Name::new("Settings Footer Bar"),
            Pickable::IGNORE,
            Node {
                width: Val::Percent(100.0),
                flex_shrink: 0.0,
                padding: UiRect::axes(Val::Px(14.0), Val::Px(7.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(8.0)),
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(CARD_BG),
            BorderColor::all(BORDER_COLOR),
            children![(
                Name::new("Settings Footer Tooltip Text"),
                SettingsFooterTooltipText,
                Pickable::IGNORE,
                Text::new(DEFAULT_SETTINGS_FOOTER_HINT),
                TextFont {
                    font_size: FontSize::Px(13.0),
                    ..default()
                },
                TextColor(TEXT_SECONDARY),
            )],
        ))
        .id();

    commands
        .entity(overlay_root)
        .add_children(&[dynamic_host, footer]);
}

pub(crate) fn set_settings_overlay_open(
    open: bool,
    ui_state: &mut SettingsUiState,
    overlay_node: &mut Node,
    overlay_vis: &mut Visibility,
    cursor_options: &mut CursorOptions,
    lock_on_close: bool,
) {
    ui_state.open = open;
    if open {
        ui_state.dirty = true;
        overlay_node.display = Display::Flex;
        *overlay_vis = Visibility::Visible;
        cursor_options.grab_mode = CursorGrabMode::None;
        cursor_options.visible = true;
    } else {
        ui_state.opened_from_benchmarks = false;
        overlay_node.display = Display::None;
        *overlay_vis = Visibility::Hidden;
        if lock_on_close {
            cursor_options.grab_mode = CursorGrabMode::Locked;
            cursor_options.visible = false;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn toggle_settings_ui(
    keys: Res<ButtonInput<KeyCode>>,
    mut settings_ui: ResMut<SettingsUiState>,
    mut benchmark_ui: Option<ResMut<BenchmarkUiState>>,
    mut cursor_options: Single<&mut CursorOptions, With<PrimaryWindow>>,
    mut settings_overlay: Single<
        (&mut Node, &mut Visibility),
        (With<SettingsOverlayRoot>, Without<BenchmarkOverlayRoot>),
    >,
    mut benchmark_overlay: Option<
        Single<
            (&mut Node, &mut Visibility),
            (With<BenchmarkOverlayRoot>, Without<SettingsOverlayRoot>),
        >,
    >,
) {
    if keys.just_pressed(KeyCode::F1) {
        let next_open = !settings_ui.open;
        if next_open {
            if let Some(ref mut bench_state) = benchmark_ui
                && bench_state.open
                && let Some(ref mut bench_ov) = benchmark_overlay
            {
                let (b_node, b_vis) = &mut **bench_ov;
                set_benchmark_overlay_open(
                    false,
                    bench_state,
                    b_node,
                    b_vis,
                    &mut cursor_options,
                    false,
                );
            }
            settings_ui.opened_from_benchmarks = false;
        }
        let (node, vis) = &mut *settings_overlay;
        set_settings_overlay_open(
            next_open,
            &mut settings_ui,
            node,
            vis,
            &mut cursor_options,
            true,
        );
    } else if settings_ui.open && keys.just_pressed(KeyCode::Escape) {
        let (node, vis) = &mut *settings_overlay;
        set_settings_overlay_open(
            false,
            &mut settings_ui,
            node,
            vis,
            &mut cursor_options,
            false,
        );
    } else if settings_ui.open
        && (keys.just_pressed(KeyCode::Tab) || keys.just_pressed(KeyCode::KeyB))
    {
        let (node, vis) = &mut *settings_overlay;
        set_settings_overlay_open(
            false,
            &mut settings_ui,
            node,
            vis,
            &mut cursor_options,
            false,
        );
        if let Some(ref mut bench_state) = benchmark_ui
            && let Some(ref mut bench_ov) = benchmark_overlay
        {
            let (b_node, b_vis) = &mut **bench_ov;
            set_benchmark_overlay_open(
                true,
                bench_state,
                b_node,
                b_vis,
                &mut cursor_options,
                false,
            );
        }
    }
}

fn mark_settings_dirty_on_external_changes(
    crosshair_config: Option<Res<CrosshairConfig>>,
    sound_config: Option<Res<SoundConfig>>,
    sensitivity: Option<Res<MouseSensitivity>>,
    camera_fov: Option<Res<CameraFov>>,
    scene_brightness: Option<Res<SceneBrightness>>,
    theme_registry: Option<Res<ThemeRegistry>>,
    fps_state: Option<Res<FpsCounterState>>,
    mut ui_state: ResMut<SettingsUiState>,
) {
    let theme_changed = theme_registry
        .as_deref()
        .is_some_and(|reg| reg.revision() != ui_state.last_theme_revision);
    let fps_changed = fps_state
        .as_deref()
        .is_some_and(|fps| fps.visible != ui_state.last_fps_visible);

    if crosshair_config.is_some_and(|c| c.is_changed())
        || sound_config.is_some_and(|s| s.is_changed())
        || sensitivity.is_some_and(|s| s.is_changed())
        || camera_fov.is_some_and(|f| f.is_changed())
        || scene_brightness.is_some_and(|b| b.is_changed())
        || theme_changed
        || fps_changed
    {
        ui_state.dirty = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn persist_settings_on_change(
    persistence: Res<SettingsPersistence>,
    crosshair_config: Option<Res<CrosshairConfig>>,
    sound_config: Option<Res<SoundConfig>>,
    sensitivity: Option<Res<MouseSensitivity>>,
    camera_fov: Option<Res<CameraFov>>,
    scene_brightness: Option<Res<SceneBrightness>>,
    theme_registry: Option<Res<ThemeRegistry>>,
    fps_state: Option<Res<FpsCounterState>>,
    mut last_saved: Local<Option<UserSettings>>,
) {
    let current = UserSettings {
        crosshair: crosshair_config
            .as_deref()
            .cloned()
            .unwrap_or_default(),
        sound: sound_config
            .as_deref()
            .cloned()
            .unwrap_or_default(),
        cm_per_360: sensitivity
            .as_deref()
            .map(|s| s.cm_per_360)
            .unwrap_or(MouseSensitivity::default().cm_per_360),
        dpi: sensitivity
            .as_deref()
            .map(|s| s.dpi)
            .unwrap_or(MouseSensitivity::default().dpi),
        vertical_fov_degrees: camera_fov
            .as_deref()
            .map(|f| f.vertical_degrees)
            .unwrap_or(DEFAULT_VERTICAL_FOV_DEGREES),
        scene_brightness: scene_brightness
            .as_deref()
            .map(SceneBrightness::clamped_scale)
            .unwrap_or(DEFAULT_SCENE_BRIGHTNESS),
        theme_name: theme_registry
            .as_deref()
            .map(|r| r.active_theme().theme_name.clone())
            .unwrap_or_else(|| crate::themes::DEFAULT_THEME_NAME.to_string()),
        show_fps: fps_state.as_deref().is_none_or(|f| f.visible),
    };

    let Some(prev) = last_saved.as_ref() else {
        *last_saved = Some(current);
        return;
    };

    if prev == &current {
        return;
    }
    *last_saved = Some(current.clone());

    if let SettingsStorage::File(ref path) = persistence.storage
        && let Err(err) = current.save_to_file(path)
    {
        warn!("Failed to persist settings to {}: {err}", path.display());
    }
}

#[allow(clippy::too_many_arguments)]
fn rebuild_settings_if_dirty(
    mut commands: Commands,
    mut ui_state: ResMut<SettingsUiState>,
    crosshair_registry: Option<Res<CrosshairRegistry>>,
    crosshair_config: Option<Res<CrosshairConfig>>,
    sound_registry: Option<Res<SoundRegistry>>,
    sound_config: Option<Res<SoundConfig>>,
    sensitivity: Option<Res<MouseSensitivity>>,
    camera_fov: Option<Res<CameraFov>>,
    scene_brightness: Option<Res<SceneBrightness>>,
    theme_registry: Option<Res<ThemeRegistry>>,
    fps_state: Option<Res<FpsCounterState>>,
    scroll_query: Query<&ScrollPosition, With<SettingsScrollContainer>>,
    host: Single<(Entity, Option<&Children>), With<SettingsDynamicHost>>,
) {
    if !ui_state.open || !ui_state.dirty {
        return;
    }

    if ui_state.reset_scroll {
        ui_state.saved_scroll_y = 0.0;
    } else if let Some(existing_scroll) = scroll_query.iter().next() {
        ui_state.saved_scroll_y = existing_scroll.y;
    }
    ui_state.dirty = false;
    ui_state.reset_scroll = false;

    if let Some(reg) = theme_registry.as_deref() {
        ui_state.last_theme_revision = reg.revision();
    }
    if let Some(fps) = fps_state.as_deref() {
        ui_state.last_fps_visible = fps.visible;
    }

    let (host_entity, existing_children) = *host;
    if let Some(children) = existing_children {
        for child in children.iter() {
            commands.entity(child).despawn();
        }
    }

    let header = spawn_settings_header(&mut commands, ui_state.opened_from_benchmarks);
    let scroll_body = commands
        .spawn((
            Name::new("Settings Scroll Container"),
            SettingsScrollContainer,
            ScrollPosition(Vec2::new(0.0, ui_state.saved_scroll_y)),
            Node {
                width: Val::Percent(100.0),
                flex_grow: 1.0,
                min_height: Val::Px(0.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(12.0),
                overflow: Overflow::scroll_y(),
                ..default()
            },
        ))
        .id();

    let cfg = crosshair_config.as_deref().cloned().unwrap_or_default();
    let crosshair_card = spawn_crosshair_card(&mut commands, crosshair_registry.as_deref(), &cfg);
    let sound_cfg = sound_config.as_deref().cloned().unwrap_or_default();
    let audio_card = spawn_audio_card(
        &mut commands,
        sound_registry.as_deref(),
        &sound_cfg,
        ui_state.active_sound_slot,
    );
    let sens = sensitivity.as_deref().copied().unwrap_or_default();
    let fov = camera_fov.as_deref().copied().unwrap_or_default();
    let brightness = scene_brightness.as_deref().copied().unwrap_or_default();
    let show_fps = fps_state.as_deref().is_none_or(|f| f.visible);
    let gameplay_card = spawn_gameplay_card(
        &mut commands,
        sens,
        fov,
        brightness,
        theme_registry.as_deref(),
        show_fps,
    );

    commands
        .entity(scroll_body)
        .add_children(&[crosshair_card, audio_card, gameplay_card]);
    commands
        .entity(host_entity)
        .add_children(&[header, scroll_body]);
}

fn spawn_settings_header(commands: &mut Commands, opened_from_benchmarks: bool) -> Entity {
    let left = commands
        .spawn((
            Pickable::IGNORE,
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(2.0),
                ..default()
            },
            children![
                (
                    Pickable::IGNORE,
                    Text::new("SETTINGS"),
                    TextFont {
                        font_size: FontSize::Px(20.0),
                        ..default()
                    },
                    TextColor(TEXT_PRIMARY),
                ),
                (
                    Pickable::IGNORE,
                    Text::new("Crosshair, Audio, Camera & Visual Preferences"),
                    TextFont {
                        font_size: FontSize::Px(13.0),
                        ..default()
                    },
                    TextColor(TEXT_SECONDARY),
                ),
            ],
        ))
        .id();

    let mut right_buttons = Vec::with_capacity(3);
    if opened_from_benchmarks {
        right_buttons.push(
            commands
                .spawn((
                    Name::new("Settings Back To Benchmarks Button"),
                    SettingsCloseButton {
                        return_to_benchmarks: true,
                    },
                    SettingsActionBtnStyle {
                        base_bg: BTN_INACTIVE_BG,
                        hover_bg: BTN_HOVER_BG,
                        hint: "Return to the Benchmarks sheet.",
                    },
                    Node {
                        padding: UiRect::axes(Val::Px(12.0), Val::Px(7.0)),
                        border: UiRect::all(Val::Px(1.0)),
                        border_radius: BorderRadius::all(Val::Px(6.0)),
                        ..default()
                    },
                    BackgroundColor(BTN_INACTIVE_BG),
                    BorderColor::all(BORDER_COLOR),
                    children![(
                        Pickable::IGNORE,
                        Text::new("Back to Benchmarks"),
                        TextFont {
                            font_size: FontSize::Px(13.0),
                            ..default()
                        },
                        TextColor(TEXT_PRIMARY),
                    )],
                ))
                .id(),
        );
    }

    right_buttons.push(
        commands
            .spawn((
                Name::new("Settings Reset Defaults Button"),
                SettingsResetButton,
                SettingsActionBtnStyle {
                    base_bg: BTN_INACTIVE_BG,
                    hover_bg: BTN_HOVER_BG,
                    hint: "Reset crosshair, sound, sensitivity, FOV, and FPS settings to defaults.",
                },
                Node {
                    padding: UiRect::axes(Val::Px(12.0), Val::Px(7.0)),
                    border: UiRect::all(Val::Px(1.0)),
                    border_radius: BorderRadius::all(Val::Px(6.0)),
                    ..default()
                },
                BackgroundColor(BTN_INACTIVE_BG),
                BorderColor::all(BORDER_COLOR),
                children![(
                    Pickable::IGNORE,
                    Text::new("Reset Defaults"),
                    TextFont {
                        font_size: FontSize::Px(13.0),
                        ..default()
                    },
                    TextColor(TEXT_SECONDARY),
                )],
            ))
            .id(),
    );

    right_buttons.push(
        commands
            .spawn((
                Name::new("Settings Resume Button"),
                SettingsCloseButton {
                    return_to_benchmarks: false,
                },
                SettingsActionBtnStyle {
                    base_bg: BTN_PRIMARY_BG,
                    hover_bg: BTN_PRIMARY_HOVER_BG,
                    hint: "Close settings and resume gameplay.",
                },
                Node {
                    padding: UiRect::axes(Val::Px(14.0), Val::Px(7.0)),
                    border: UiRect::all(Val::Px(1.0)),
                    border_radius: BorderRadius::all(Val::Px(6.0)),
                    ..default()
                },
                BackgroundColor(BTN_PRIMARY_BG),
                BorderColor::all(ACCENT_PURPLE_BRIGHT),
                children![(
                    Pickable::IGNORE,
                    Text::new("Resume [F1]"),
                    TextFont {
                        font_size: FontSize::Px(13.0),
                        ..default()
                    },
                    TextColor(TEXT_PRIMARY),
                )],
            ))
            .id(),
    );

    let right = commands
        .spawn((
            Name::new("Settings Header Actions"),
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(8.0),
                ..default()
            },
        ))
        .id();
    commands.entity(right).add_children(&right_buttons);

    let header = commands
        .spawn((
            Name::new("Settings Header Card"),
            Node {
                width: Val::Percent(100.0),
                flex_shrink: 0.0,
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                padding: UiRect::axes(Val::Px(18.0), Val::Px(12.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(10.0)),
                ..default()
            },
            BackgroundColor(CARD_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();
    commands.entity(header).add_children(&[left, right]);
    header
}

fn spawn_crosshair_preview_visual(
    commands: &mut Commands,
    entry: Option<&CrosshairEntry>,
    config: &CrosshairConfig,
    box_size: f32,
    use_scale: bool,
) -> Entity {
    let tint = config.tint_color();
    let scale = if use_scale { config.clamped_scale() } else { 1.0 };

    if let Some(entry) = entry
        && let Some(ref handle) = entry.image
    {
        if use_scale {
            let w = (entry.size.x as f32 * scale).clamp(4.0, box_size - 6.0);
            let h = (entry.size.y as f32 * scale).clamp(4.0, box_size - 6.0);
            commands
                .spawn((
                    Pickable::IGNORE,
                    Node {
                        width: Val::Px(w),
                        height: Val::Px(h),
                        ..default()
                    },
                    ImageNode {
                        image: handle.clone(),
                        color: tint,
                        ..default()
                    },
                ))
                .id()
        } else {
            let preview_px = (box_size - 10.0).max(24.0);
            commands
                .spawn((
                    Pickable::IGNORE,
                    Node {
                        width: Val::Px(preview_px),
                        height: Val::Px(preview_px),
                        ..default()
                    },
                    ImageNode {
                        image: handle.clone(),
                        rect: entry.preview_rect,
                        color: Color::WHITE,
                        ..default()
                    },
                ))
                .id()
        }
    } else {
        let dot_px = if use_scale {
            (DEFAULT_DOT_SIZE_PX * scale).clamp(2.0, box_size - 8.0)
        } else {
            8.0
        };
        commands
            .spawn((
                Pickable::IGNORE,
                Node {
                    width: Val::Px(dot_px),
                    height: Val::Px(dot_px),
                    ..default()
                },
                BackgroundColor(if use_scale { tint } else { Color::WHITE }),
            ))
            .id()
    }
}

fn spawn_crosshair_card(
    commands: &mut Commands,
    registry: Option<&CrosshairRegistry>,
    config: &CrosshairConfig,
) -> Entity {
    let card = commands
        .spawn((
            Name::new("Settings Crosshair Card"),
            Node {
                width: Val::Percent(100.0),
                flex_shrink: 0.0,
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(12.0),
                padding: UiRect::all(Val::Px(16.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(10.0)),
                ..default()
            },
            BackgroundColor(CARD_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();

    let active_entry = registry.map(|r| r.resolve(&config.selected_id));
    let active_name = active_entry
        .map(|e| e.name.as_str())
        .unwrap_or("Default Dot");
    let active_dims = active_entry
        .map(|e| format!("{} x {} px", e.size.x, e.size.y))
        .unwrap_or_else(|| "4 x 4 px".to_string());
    let total_count = registry.map(|r| r.entries().len()).unwrap_or(1);

    // Top row: Title + Active Crosshair Name + Dark/Light live preview swatches
    let top_row = commands
        .spawn((
            Pickable::IGNORE,
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                column_gap: Val::Px(12.0),
                ..default()
            },
        ))
        .id();

    let title_col = commands
        .spawn((
            Pickable::IGNORE,
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(2.0),
                ..default()
            },
            children![
                (
                    Pickable::IGNORE,
                    Text::new(format!("CROSSHAIR ({total_count} AVAILABLE)")),
                    TextFont {
                        font_size: FontSize::Px(12.0),
                        ..default()
                    },
                    TextColor(ACCENT_BADGE_PURPLE),
                ),
                (
                    Name::new("Active Crosshair Label"),
                    ActiveCrosshairLabelText,
                    Pickable::IGNORE,
                    Text::new(format!(
                        "{active_name}  ({active_dims}, {:.2}x)",
                        config.clamped_scale()
                    )),
                    TextFont {
                        font_size: FontSize::Px(17.0),
                        ..default()
                    },
                    TextColor(TEXT_PRIMARY),
                ),
            ],
        ))
        .id();

    let dark_preview = commands
        .spawn((
            Name::new("Crosshair Dark Live Preview"),
            Pickable::IGNORE,
            Node {
                width: Val::Px(56.0),
                height: Val::Px(56.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(8.0)),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(PREVIEW_DARK_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();
    let dark_inner = spawn_crosshair_preview_visual(commands, active_entry, config, 56.0, true);
    commands.entity(dark_preview).add_child(dark_inner);

    let light_preview = commands
        .spawn((
            Name::new("Crosshair Light Live Preview"),
            Pickable::IGNORE,
            Node {
                width: Val::Px(56.0),
                height: Val::Px(56.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(8.0)),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(PREVIEW_LIGHT_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();
    let light_inner = spawn_crosshair_preview_visual(commands, active_entry, config, 56.0, true);
    commands.entity(light_preview).add_child(light_inner);

    let preview_pair = commands
        .spawn((
            Pickable::IGNORE,
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(8.0),
                ..default()
            },
        ))
        .id();
    commands
        .entity(preview_pair)
        .add_children(&[dark_preview, light_preview]);
    commands
        .entity(top_row)
        .add_children(&[title_col, preview_pair]);

    // Controls row: Scale stepper + presets, Tint swatches, Hit Flash toggle
    let controls_row = commands
        .spawn((
            Name::new("Crosshair Controls Row"),
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                column_gap: Val::Px(16.0),
                row_gap: Val::Px(8.0),
                padding: UiRect::axes(Val::Px(12.0), Val::Px(10.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(8.0)),
                ..default()
            },
            BackgroundColor(ELEVATED_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();

    let scale_group = spawn_scale_controls(commands, config.clamped_scale());
    let tint_group = spawn_tint_controls(commands, config.tint);
    let flash_toggle = spawn_hit_flash_toggle(commands, config.hit_flash_enabled);
    commands
        .entity(controls_row)
        .add_children(&[scale_group, tint_group, flash_toggle]);

    // Crosshair Picker Grid
    let grid = commands
        .spawn((
            Name::new("Crosshair Picker Grid"),
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: Val::Px(8.0),
                row_gap: Val::Px(8.0),
                ..default()
            },
        ))
        .id();

    if let Some(reg) = registry {
        let active_id = &reg.resolve(&config.selected_id).id;
        let mut tiles = Vec::with_capacity(reg.entries().len());
        for entry in reg.entries() {
            let is_selected = entry.id == *active_id;
            let bg = if is_selected {
                color_with_alpha(ACCENT_PURPLE, 0.22)
            } else {
                ROW_TRACK_BG
            };
            let border = if is_selected {
                ACCENT_PURPLE_BRIGHT
            } else {
                BORDER_COLOR
            };

            let preview_box = commands
                .spawn((
                    Pickable::IGNORE,
                    Node {
                        width: Val::Px(46.0),
                        height: Val::Px(46.0),
                        justify_content: JustifyContent::Center,
                        align_items: AlignItems::Center,
                        border_radius: BorderRadius::all(Val::Px(6.0)),
                        overflow: Overflow::clip(),
                        ..default()
                    },
                    BackgroundColor(PREVIEW_NEUTRAL_BG),
                ))
                .id();
            let visual =
                spawn_crosshair_preview_visual(commands, Some(entry), config, 46.0, false);
            commands.entity(preview_box).add_child(visual);

            let name_lbl = commands
                .spawn((
                    Pickable::IGNORE,
                    Text::new(entry.name.clone()),
                    TextFont {
                        font_size: FontSize::Px(11.0),
                        ..default()
                    },
                    TextColor(if is_selected {
                        TEXT_PRIMARY
                    } else {
                        TEXT_SECONDARY
                    }),
                ))
                .id();

            let dims_lbl = commands
                .spawn((
                    Pickable::IGNORE,
                    Text::new(format!("{}x{}", entry.size.x, entry.size.y)),
                    TextFont {
                        font_size: FontSize::Px(10.0),
                        ..default()
                    },
                    TextColor(TEXT_MUTED),
                ))
                .id();

            let tile = commands
                .spawn((
                    Name::new(format!("Crosshair Tile: {}", entry.name)),
                    CrosshairSelectButton {
                        crosshair_id: entry.id.clone(),
                        selected: is_selected,
                    },
                    Node {
                        width: Val::Px(122.0),
                        padding: UiRect::axes(Val::Px(8.0), Val::Px(8.0)),
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Center,
                        row_gap: Val::Px(5.0),
                        border: UiRect::all(Val::Px(if is_selected { 1.5 } else { 1.0 })),
                        border_radius: BorderRadius::all(Val::Px(8.0)),
                        overflow: Overflow::clip(),
                        ..default()
                    },
                    BackgroundColor(bg),
                    BorderColor::all(border),
                ))
                .id();

            commands
                .entity(tile)
                .add_children(&[preview_box, name_lbl, dims_lbl]);
            tiles.push(tile);
        }
        commands.entity(grid).add_children(&tiles);
    }

    commands
        .entity(card)
        .add_children(&[top_row, controls_row, grid]);
    card
}

fn spawn_scale_controls(commands: &mut Commands, scale: f32) -> Entity {
    let group = commands
        .spawn((
            Pickable::IGNORE,
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(6.0),
                ..default()
            },
        ))
        .id();

    let mut children = Vec::with_capacity(4 + CROSSHAIR_SCALE_PRESETS.len());
    children.push(
        commands
            .spawn((
                Pickable::IGNORE,
                Text::new("SCALE"),
                TextFont {
                    font_size: FontSize::Px(11.0),
                    ..default()
                },
                TextColor(TEXT_MUTED),
            ))
            .id(),
    );
    children.push(spawn_small_button(
        commands,
        "-",
        CrosshairScaleDeltaButton { delta: -0.25 },
        false,
        "Decrease crosshair scale by 0.25x.",
    ));
    children.push(
        commands
            .spawn((
                Pickable::IGNORE,
                Node {
                    min_width: Val::Px(52.0),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    ..default()
                },
                children![(
                    Pickable::IGNORE,
                    Text::new(format!("{scale:.2}x")),
                    TextFont {
                        font_size: FontSize::Px(13.0),
                        ..default()
                    },
                    TextColor(TEXT_PRIMARY),
                )],
            ))
            .id(),
    );
    children.push(spawn_small_button(
        commands,
        "+",
        CrosshairScaleDeltaButton { delta: 0.25 },
        false,
        "Increase crosshair scale by 0.25x.",
    ));

    for preset in CROSSHAIR_SCALE_PRESETS {
        let active = (scale - preset).abs() < 0.02;
        children.push(spawn_small_button(
            commands,
            &format!("{preset}x"),
            CrosshairScalePresetButton { scale: preset },
            active,
            "Set crosshair scale to preset.",
        ));
    }

    commands.entity(group).add_children(&children);
    group
}

fn spawn_tint_controls(commands: &mut Commands, current_tint: [f32; 4]) -> Entity {
    let group = commands
        .spawn((
            Pickable::IGNORE,
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(6.0),
                ..default()
            },
        ))
        .id();

    let mut children = Vec::with_capacity(1 + CROSSHAIR_TINT_PRESETS.len());
    children.push(
        commands
            .spawn((
                Pickable::IGNORE,
                Text::new("TINT"),
                TextFont {
                    font_size: FontSize::Px(11.0),
                    ..default()
                },
                TextColor(TEXT_MUTED),
            ))
            .id(),
    );

    for (label, rgba) in CROSSHAIR_TINT_PRESETS {
        let active = rgba_matches(current_tint, rgba);
        let swatch_color = Color::srgba(rgba[0], rgba[1], rgba[2], rgba[3]);
        let base_bg = if active {
            color_with_alpha(ACCENT_PURPLE, 0.25)
        } else {
            BTN_INACTIVE_BG
        };
        let border = if active {
            ACCENT_PURPLE_BRIGHT
        } else {
            BORDER_COLOR
        };
        children.push(
            commands
                .spawn((
                    Name::new(format!("Crosshair Tint: {label}")),
                    CrosshairTintButton { rgba },
                    SettingsActionBtnStyle {
                        base_bg,
                        hover_bg: BTN_HOVER_BG,
                        hint: "Set crosshair tint color (Original keeps PNG colors unmodified).",
                    },
                    Node {
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: Val::Px(5.0),
                        padding: UiRect::axes(Val::Px(8.0), Val::Px(4.0)),
                        border: UiRect::all(Val::Px(1.0)),
                        border_radius: BorderRadius::all(Val::Px(5.0)),
                        ..default()
                    },
                    BackgroundColor(base_bg),
                    BorderColor::all(border),
                    children![
                        (
                            Pickable::IGNORE,
                            Node {
                                width: Val::Px(10.0),
                                height: Val::Px(10.0),
                                border_radius: BorderRadius::all(Val::Px(999.0)),
                                ..default()
                            },
                            BackgroundColor(swatch_color),
                        ),
                        (
                            Pickable::IGNORE,
                            Text::new(label),
                            TextFont {
                                font_size: FontSize::Px(11.0),
                                ..default()
                            },
                            TextColor(if active { TEXT_PRIMARY } else { TEXT_SECONDARY }),
                        ),
                    ],
                ))
                .id(),
        );
    }

    commands.entity(group).add_children(&children);
    group
}

fn spawn_hit_flash_toggle(commands: &mut Commands, enabled: bool) -> Entity {
    let (label, bg, border, fg) = if enabled {
        ("Hit Flash: ON", TOGGLE_ON_BG, TOGGLE_ON_BORDER, TEXT_PRIMARY)
    } else {
        ("Hit Flash: OFF", BTN_INACTIVE_BG, BORDER_COLOR, TEXT_SECONDARY)
    };
    commands
        .spawn((
            Name::new("Crosshair Hit Flash Toggle"),
            CrosshairHitFlashToggleButton,
            SettingsActionBtnStyle {
                base_bg: bg,
                hover_bg: BTN_HOVER_BG,
                hint: "Toggle whether hitting a target briefly flashes the crosshair yellow.",
            },
            Node {
                padding: UiRect::axes(Val::Px(10.0), Val::Px(4.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(5.0)),
                ..default()
            },
            BackgroundColor(bg),
            BorderColor::all(border),
            children![(
                Pickable::IGNORE,
                Text::new(label),
                TextFont {
                    font_size: FontSize::Px(11.0),
                    ..default()
                },
                TextColor(fg),
            )],
        ))
        .id()
}

fn truncate_sound_label(name: &str, max_chars: usize) -> String {
    let mut chars = name.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}

fn spawn_audio_card(
    commands: &mut Commands,
    registry: Option<&SoundRegistry>,
    config: &SoundConfig,
    active_slot: SoundSlot,
) -> Entity {
    let card = commands
        .spawn((
            Name::new("Settings Audio & Sounds Card"),
            Node {
                width: Val::Percent(100.0),
                flex_shrink: 0.0,
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(10.0),
                padding: UiRect::all(Val::Px(16.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(10.0)),
                ..default()
            },
            BackgroundColor(CARD_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();

    let file_count = registry.map(|r| r.file_count()).unwrap_or(0);
    let header = commands
        .spawn((
            Pickable::IGNORE,
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                column_gap: Val::Px(12.0),
                ..default()
            },
            children![
                (
                    Pickable::IGNORE,
                    Text::new(format!("AUDIO & SOUND EFFECTS ({file_count} SOUNDS)")),
                    TextFont {
                        font_size: FontSize::Px(12.0),
                        ..default()
                    },
                    TextColor(ACCENT_BADGE_PURPLE),
                ),
                (
                    Pickable::IGNORE,
                    Text::new("Select sounds for Shooting, Hitting & Killing (clicks preview audio)"),
                    TextFont {
                        font_size: FontSize::Px(12.0),
                        ..default()
                    },
                    TextColor(TEXT_MUTED),
                ),
            ],
        ))
        .id();

    let mut card_children = Vec::with_capacity(5);
    card_children.push(header);

    for slot in SoundSlot::ALL {
        let is_active_slot = slot == active_slot;
        let current_id = config.sound_id(slot);
        let resolved_entry = registry.map(|r| r.resolve(current_id));
        let sound_name = resolved_entry
            .map(|e| e.name.as_str())
            .unwrap_or(NONE_SOUND_NAME);
        let display_name = truncate_sound_label(sound_name, 28);
        let has_audio = resolved_entry.is_some_and(|e| e.source.is_some());
        let vol_pct = (config.volume(slot) * 100.0).round() as i32;

        let row_border = if is_active_slot {
            ACCENT_PURPLE_BRIGHT
        } else {
            BORDER_COLOR
        };
        let row_bg = if is_active_slot {
            color_with_alpha(ACCENT_PURPLE, 0.12)
        } else {
            ROW_TRACK_BG
        };

        let row = commands
            .spawn((
                Name::new(format!("Sound Slot Row: {}", slot.short_label())),
                Pickable::IGNORE,
                Node {
                    width: Val::Percent(100.0),
                    flex_direction: FlexDirection::Row,
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    column_gap: Val::Px(12.0),
                    padding: UiRect::axes(Val::Px(12.0), Val::Px(8.0)),
                    border: UiRect::all(Val::Px(if is_active_slot { 1.5 } else { 1.0 })),
                    border_radius: BorderRadius::all(Val::Px(8.0)),
                    ..default()
                },
                BackgroundColor(row_bg),
                BorderColor::all(row_border),
            ))
            .id();

        let slot_btn = spawn_small_button(
            commands,
            slot.label(),
            SoundSlotSelectButton { slot },
            is_active_slot,
            "Focus the sound library picker below on this sound slot.",
        );

        let value_lbl = commands
            .spawn((
                Pickable::IGNORE,
                Text::new(display_name),
                TextFont {
                    font_size: FontSize::Px(13.0),
                    ..default()
                },
                TextColor(if has_audio {
                    TEXT_PRIMARY
                } else {
                    TEXT_MUTED
                }),
            ))
            .id();

        let left = commands
            .spawn((
                Pickable::IGNORE,
                Node {
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: Val::Px(12.0),
                    ..default()
                },
            ))
            .id();
        commands.entity(left).add_children(&[slot_btn, value_lbl]);

        let vol_text = commands
            .spawn((
                Pickable::IGNORE,
                Node {
                    min_width: Val::Px(42.0),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    ..default()
                },
                children![(
                    Pickable::IGNORE,
                    Text::new(format!("{vol_pct}%")),
                    TextFont {
                        font_size: FontSize::Px(12.0),
                        ..default()
                    },
                    TextColor(TEXT_PRIMARY),
                )],
            ))
            .id();

        let controls = vec![
            spawn_small_button(
                commands,
                "< Prev",
                SoundCycleButton { slot, delta: -1 },
                false,
                "Switch to the previous sound and preview it.",
            ),
            spawn_small_button(
                commands,
                "Next >",
                SoundCycleButton { slot, delta: 1 },
                false,
                "Switch to the next sound and preview it.",
            ),
            spawn_small_button(
                commands,
                "Test",
                SoundPreviewButton { slot },
                false,
                "Preview the currently selected sound at its configured volume.",
            ),
            spawn_small_button(
                commands,
                "Vol -",
                SoundVolumeDeltaButton { slot, delta: -0.1 },
                false,
                "Decrease volume for this sound slot by 10%.",
            ),
            vol_text,
            spawn_small_button(
                commands,
                "Vol +",
                SoundVolumeDeltaButton { slot, delta: 0.1 },
                false,
                "Increase volume for this sound slot by 10%.",
            ),
        ];

        let right = commands
            .spawn((
                Pickable::IGNORE,
                Node {
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    align_items: AlignItems::Center,
                    column_gap: Val::Px(6.0),
                    ..default()
                },
            ))
            .id();
        commands.entity(right).add_children(&controls);
        commands.entity(row).add_children(&[left, right]);
        card_children.push(row);
    }

    // Sound Library Picker for the currently active slot
    let picker_panel = commands
        .spawn((
            Name::new("Sound Library Picker Panel"),
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(8.0),
                padding: UiRect::all(Val::Px(12.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(8.0)),
                ..default()
            },
            BackgroundColor(ELEVATED_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();

    let picker_header = commands
        .spawn((
            Pickable::IGNORE,
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                column_gap: Val::Px(10.0),
                ..default()
            },
            children![(
                Pickable::IGNORE,
                Text::new(format!(
                    "PICK SOUND FOR: {} (CLICK TO ASSIGN & PREVIEW)",
                    active_slot.label().to_uppercase()
                )),
                TextFont {
                    font_size: FontSize::Px(11.0),
                    ..default()
                },
                TextColor(TEXT_SECONDARY),
            )],
        ))
        .id();

    let grid = commands
        .spawn((
            Name::new("Sound Picker Grid"),
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                column_gap: Val::Px(6.0),
                row_gap: Val::Px(6.0),
                ..default()
            },
        ))
        .id();

    if let Some(reg) = registry {
        let active_id = &reg.resolve(config.sound_id(active_slot)).id;
        let mut tiles = Vec::with_capacity(reg.entries().len());
        for entry in reg.entries() {
            let is_selected = entry.id == *active_id;
            let bg = if is_selected {
                color_with_alpha(ACCENT_PURPLE, 0.24)
            } else {
                ROW_TRACK_BG
            };
            let border = if is_selected {
                ACCENT_PURPLE_BRIGHT
            } else {
                BORDER_COLOR
            };
            let badge = if entry.extension.is_empty() {
                "OFF".to_string()
            } else {
                entry.extension.to_ascii_uppercase()
            };

            let tile = commands
                .spawn((
                    Name::new(format!("Sound Tile: {}", entry.name)),
                    SoundSelectButton {
                        slot: active_slot,
                        sound_id: entry.id.clone(),
                        selected: is_selected,
                    },
                    Node {
                        width: Val::Px(182.0),
                        padding: UiRect::axes(Val::Px(10.0), Val::Px(6.0)),
                        flex_direction: FlexDirection::Row,
                        justify_content: JustifyContent::SpaceBetween,
                        align_items: AlignItems::Center,
                        column_gap: Val::Px(6.0),
                        border: UiRect::all(Val::Px(if is_selected { 1.5 } else { 1.0 })),
                        border_radius: BorderRadius::all(Val::Px(6.0)),
                        overflow: Overflow::clip(),
                        ..default()
                    },
                    BackgroundColor(bg),
                    BorderColor::all(border),
                    children![
                        (
                            Pickable::IGNORE,
                            Text::new(truncate_sound_label(&entry.name, 18)),
                            TextFont {
                                font_size: FontSize::Px(12.0),
                                ..default()
                            },
                            TextColor(if is_selected {
                                TEXT_PRIMARY
                            } else {
                                TEXT_SECONDARY
                            }),
                        ),
                        (
                            Pickable::IGNORE,
                            Text::new(badge),
                            TextFont {
                                font_size: FontSize::Px(10.0),
                                ..default()
                            },
                            TextColor(if is_selected {
                                ACCENT_BADGE_PURPLE
                            } else {
                                TEXT_MUTED
                            }),
                        ),
                    ],
                ))
                .id();
            tiles.push(tile);
        }
        commands.entity(grid).add_children(&tiles);
    }

    commands
        .entity(picker_panel)
        .add_children(&[picker_header, grid]);
    card_children.push(picker_panel);

    commands.entity(card).add_children(&card_children);
    card
}

fn spawn_gameplay_card(
    commands: &mut Commands,
    sens: MouseSensitivity,
    fov: CameraFov,
    brightness: SceneBrightness,
    theme_registry: Option<&ThemeRegistry>,
    show_fps: bool,
) -> Entity {
    let card = commands
        .spawn((
            Name::new("Settings Gameplay & Visuals Card"),
            Node {
                width: Val::Percent(100.0),
                flex_shrink: 0.0,
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(10.0),
                padding: UiRect::all(Val::Px(16.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(10.0)),
                ..default()
            },
            BackgroundColor(CARD_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();

    let header = commands
        .spawn((
            Pickable::IGNORE,
            Text::new("CAMERA, SENSITIVITY & VISUALS"),
            TextFont {
                font_size: FontSize::Px(12.0),
                ..default()
            },
            TextColor(ACCENT_BADGE_PURPLE),
        ))
        .id();

    // Row 1: Sensitivity (cm/360)
    let sens_controls = vec![
        spawn_small_button(
            commands,
            "-5",
            SensDeltaButton { delta_cm: -5.0 },
            false,
            "Decrease cm/360 by 5 cm (faster).",
        ),
        spawn_small_button(
            commands,
            "-1",
            SensDeltaButton { delta_cm: -1.0 },
            false,
            "Decrease cm/360 by 1 cm (faster).",
        ),
        spawn_small_button(
            commands,
            "-0.5",
            SensDeltaButton { delta_cm: -0.5 },
            false,
            "Decrease cm/360 by 0.5 cm (faster).",
        ),
        spawn_small_button(
            commands,
            "+0.5",
            SensDeltaButton { delta_cm: 0.5 },
            false,
            "Increase cm/360 by 0.5 cm (slower).",
        ),
        spawn_small_button(
            commands,
            "+1",
            SensDeltaButton { delta_cm: 1.0 },
            false,
            "Increase cm/360 by 1 cm (slower).",
        ),
        spawn_small_button(
            commands,
            "+5",
            SensDeltaButton { delta_cm: 5.0 },
            false,
            "Increase cm/360 by 5 cm (slower).",
        ),
    ];
    let sens_row = spawn_setting_row(
        commands,
        "Mouse Sensitivity",
        &format!("{:.1} cm / 360", sens.cm_per_360),
        sens_controls,
    );

    // Row 2: Mouse DPI
    let mut dpi_controls = vec![
        spawn_small_button(
            commands,
            "-100",
            DpiDeltaButton { delta_dpi: -100.0 },
            false,
            "Decrease configured mouse DPI by 100.",
        ),
        spawn_small_button(
            commands,
            "+100",
            DpiDeltaButton { delta_dpi: 100.0 },
            false,
            "Increase configured mouse DPI by 100.",
        ),
    ];
    for preset in DPI_PRESETS {
        let active = (sens.dpi - preset).abs() < 1.0;
        dpi_controls.push(spawn_small_button(
            commands,
            &format!("{preset:.0}"),
            DpiPresetButton { dpi: preset },
            active,
            "Set mouse DPI preset.",
        ));
    }
    let dpi_row = spawn_setting_row(
        commands,
        "Mouse DPI",
        &format!("{:.0} DPI", sens.dpi),
        dpi_controls,
    );

    // Row 3: Camera FOV
    let hfov = fov.to_horizontal_16_9_degrees();
    let fov_controls = vec![
        spawn_small_button(
            commands,
            "-5°",
            FovDeltaButton { delta_deg: -5.0 },
            false,
            "Decrease vertical FOV by 5 degrees.",
        ),
        spawn_small_button(
            commands,
            "-1°",
            FovDeltaButton { delta_deg: -1.0 },
            false,
            "Decrease vertical FOV by 1 degree.",
        ),
        spawn_small_button(
            commands,
            "+1°",
            FovDeltaButton { delta_deg: 1.0 },
            false,
            "Increase vertical FOV by 1 degree.",
        ),
        spawn_small_button(
            commands,
            "+5°",
            FovDeltaButton { delta_deg: 5.0 },
            false,
            "Increase vertical FOV by 5 degrees.",
        ),
    ];
    let fov_row = spawn_setting_row(
        commands,
        "Field of View (vFOV / 16:9)",
        &format!("{:.1}°  ({hfov:.1}° 16:9)", fov.vertical_degrees),
        fov_controls,
    );

    // Row 4: Scene Brightness
    let brightness_scale = brightness.clamped_scale();
    let brightness_pct = (brightness_scale * 100.0).round() as i32;
    let brightness_controls = vec![
        spawn_small_button(
            commands,
            "-10%",
            BrightnessDeltaButton { delta: -0.10 },
            false,
            "Decrease scene brightness by 10%.",
        ),
        spawn_small_button(
            commands,
            "-5%",
            BrightnessDeltaButton { delta: -0.05 },
            false,
            "Decrease scene brightness by 5%.",
        ),
        spawn_small_button(
            commands,
            "+5%",
            BrightnessDeltaButton { delta: 0.05 },
            false,
            "Increase scene brightness by 5%.",
        ),
        spawn_small_button(
            commands,
            "+10%",
            BrightnessDeltaButton { delta: 0.10 },
            false,
            "Increase scene brightness by 10%.",
        ),
        spawn_small_button(
            commands,
            "100%",
            BrightnessResetButton,
            (brightness_scale - DEFAULT_SCENE_BRIGHTNESS).abs() < 0.01,
            "Reset scene brightness to 100%.",
        ),
    ];
    let brightness_row = spawn_setting_row(
        commands,
        "Scene Brightness",
        &format!("{brightness_pct}%"),
        brightness_controls,
    );

    // Row 5: Visual Theme
    let theme_label = theme_registry
        .map(|reg| {
            let name = &reg.active_theme().theme_name;
            let count = reg.themes().len();
            if count > 1 {
                format!("{name} ({}/{count})", reg.active_index() + 1)
            } else {
                name.clone()
            }
        })
        .unwrap_or_else(|| crate::themes::DEFAULT_THEME_NAME.to_string());
    let theme_controls = vec![
        spawn_small_button(
            commands,
            "< Prev",
            SettingsThemeCycleButton { delta: -1 },
            false,
            "Switch to previous visual theme.",
        ),
        spawn_small_button(
            commands,
            "Next >",
            SettingsThemeCycleButton { delta: 1 },
            false,
            "Switch to next visual theme.",
        ),
    ];
    let theme_row = spawn_setting_row(
        commands,
        "Visual Theme [F2]",
        &theme_label,
        theme_controls,
    );

    // Row 5: FPS Counter
    let fps_btn = {
        let (label, bg, border, fg) = if show_fps {
            ("FPS Counter: ON", TOGGLE_ON_BG, TOGGLE_ON_BORDER, TEXT_PRIMARY)
        } else {
            (
                "FPS Counter: OFF",
                BTN_INACTIVE_BG,
                BORDER_COLOR,
                TEXT_SECONDARY,
            )
        };
        commands
            .spawn((
                Name::new("Settings FPS Toggle Button"),
                SettingsFpsToggleButton,
                SettingsActionBtnStyle {
                    base_bg: bg,
                    hover_bg: BTN_HOVER_BG,
                    hint: "Toggle the top-right FPS & frame-time counter (also bound to F3).",
                },
                Node {
                    padding: UiRect::axes(Val::Px(12.0), Val::Px(5.0)),
                    border: UiRect::all(Val::Px(1.0)),
                    border_radius: BorderRadius::all(Val::Px(5.0)),
                    ..default()
                },
                BackgroundColor(bg),
                BorderColor::all(border),
                children![(
                    Pickable::IGNORE,
                    Text::new(label),
                    TextFont {
                        font_size: FontSize::Px(12.0),
                        ..default()
                    },
                    TextColor(fg),
                )],
            ))
            .id()
    };
    let fps_row = spawn_setting_row(
        commands,
        "FPS Counter [F3]",
        if show_fps { "Visible" } else { "Hidden" },
        vec![fps_btn],
    );

    commands.entity(card).add_children(&[
        header,
        sens_row,
        dpi_row,
        fov_row,
        brightness_row,
        theme_row,
        fps_row,
    ]);
    card
}

fn spawn_setting_row(
    commands: &mut Commands,
    label: &str,
    value_text: &str,
    controls: Vec<Entity>,
) -> Entity {
    let row = commands
        .spawn((
            Pickable::IGNORE,
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                column_gap: Val::Px(12.0),
                padding: UiRect::axes(Val::Px(12.0), Val::Px(9.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(8.0)),
                ..default()
            },
            BackgroundColor(ROW_TRACK_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();

    let left = commands
        .spawn((
            Pickable::IGNORE,
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(14.0),
                ..default()
            },
            children![
                (
                    Pickable::IGNORE,
                    Text::new(label.to_string()),
                    TextFont {
                        font_size: FontSize::Px(13.0),
                        ..default()
                    },
                    TextColor(TEXT_SECONDARY),
                ),
                (
                    Pickable::IGNORE,
                    Text::new(value_text.to_string()),
                    TextFont {
                        font_size: FontSize::Px(14.0),
                        ..default()
                    },
                    TextColor(TEXT_PRIMARY),
                ),
            ],
        ))
        .id();

    let right = commands
        .spawn((
            Pickable::IGNORE,
            Node {
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                column_gap: Val::Px(6.0),
                ..default()
            },
        ))
        .id();
    commands.entity(right).add_children(&controls);
    commands.entity(row).add_children(&[left, right]);
    row
}

fn spawn_small_button<M: Component>(
    commands: &mut Commands,
    label: &str,
    marker: M,
    active: bool,
    hint: &'static str,
) -> Entity {
    let base_bg = if active {
        color_with_alpha(ACCENT_PURPLE, 0.28)
    } else {
        BTN_INACTIVE_BG
    };
    let border = if active {
        ACCENT_PURPLE_BRIGHT
    } else {
        BORDER_COLOR
    };
    commands
        .spawn((
            marker,
            SettingsActionBtnStyle {
                base_bg,
                hover_bg: BTN_HOVER_BG,
                hint,
            },
            Node {
                padding: UiRect::axes(Val::Px(9.0), Val::Px(4.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(5.0)),
                ..default()
            },
            BackgroundColor(base_bg),
            BorderColor::all(border),
            children![(
                Pickable::IGNORE,
                Text::new(label.to_string()),
                TextFont {
                    font_size: FontSize::Px(12.0),
                    ..default()
                },
                TextColor(if active { TEXT_PRIMARY } else { TEXT_SECONDARY }),
            )],
        ))
        .id()
}

fn scroll_settings_menu(
    ui_state: Res<SettingsUiState>,
    mut wheel_messages: MessageReader<MouseWheel>,
    mut scroll_query: Query<&mut ScrollPosition, With<SettingsScrollContainer>>,
) {
    if !ui_state.open {
        wheel_messages.clear();
        return;
    }

    let mut delta_y = 0.0_f32;
    for msg in wheel_messages.read() {
        delta_y += match msg.unit {
            MouseScrollUnit::Line => -msg.y * SCROLL_LINE_HEIGHT_PX,
            MouseScrollUnit::Pixel => -msg.y,
        };
    }

    if delta_y != 0.0 {
        for mut scroll_pos in &mut scroll_query {
            scroll_pos.y = (scroll_pos.y + delta_y).max(0.0);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn on_settings_close_click(
    event: On<PointerClick>,
    mut settings_ui: ResMut<SettingsUiState>,
    mut benchmark_ui: Option<ResMut<BenchmarkUiState>>,
    mut cursor_options: Single<&mut CursorOptions, With<PrimaryWindow>>,
    mut settings_overlay: Single<
        (&mut Node, &mut Visibility),
        (With<SettingsOverlayRoot>, Without<BenchmarkOverlayRoot>),
    >,
    mut benchmark_overlay: Option<
        Single<
            (&mut Node, &mut Visibility),
            (With<BenchmarkOverlayRoot>, Without<SettingsOverlayRoot>),
        >,
    >,
    buttons: Query<&SettingsCloseButton>,
) {
    if !settings_ui.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };

    let (node, vis) = &mut *settings_overlay;
    if btn.return_to_benchmarks {
        set_settings_overlay_open(
            false,
            &mut settings_ui,
            node,
            vis,
            &mut cursor_options,
            false,
        );
        if let Some(ref mut bench_state) = benchmark_ui
            && let Some(ref mut bench_ov) = benchmark_overlay
        {
            let (b_node, b_vis) = &mut **bench_ov;
            set_benchmark_overlay_open(
                true,
                bench_state,
                b_node,
                b_vis,
                &mut cursor_options,
                false,
            );
        }
    } else {
        set_settings_overlay_open(
            false,
            &mut settings_ui,
            node,
            vis,
            &mut cursor_options,
            true,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn on_settings_reset_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut crosshair_config: Option<ResMut<CrosshairConfig>>,
    mut sound_config: Option<ResMut<SoundConfig>>,
    sound_registry: Option<Res<SoundRegistry>>,
    mut sensitivity: Option<ResMut<MouseSensitivity>>,
    mut camera_fov: Option<ResMut<CameraFov>>,
    mut scene_brightness: Option<ResMut<SceneBrightness>>,
    mut fps_state: Option<ResMut<FpsCounterState>>,
    buttons: Query<&SettingsResetButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    if buttons.get(event.entity).is_err() {
        return;
    }

    if let Some(ref mut cfg) = crosshair_config {
        **cfg = CrosshairConfig::default();
    }
    if let Some(ref mut snd) = sound_config {
        let mut next = SoundConfig::default();
        if let Some(reg) = sound_registry.as_deref() {
            next.sanitize_against(reg);
        }
        **snd = next;
    }
    if let Some(ref mut sens) = sensitivity {
        **sens = MouseSensitivity::default();
    }
    if let Some(ref mut fov) = camera_fov {
        **fov = CameraFov::default();
    }
    if let Some(ref mut brightness) = scene_brightness {
        **brightness = SceneBrightness::default();
    }
    if let Some(ref mut fps) = fps_state {
        fps.visible = true;
    }
    ui_state.dirty = true;
}

fn on_crosshair_select_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut crosshair_config: Option<ResMut<CrosshairConfig>>,
    buttons: Query<&CrosshairSelectButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    if let Some(ref mut cfg) = crosshair_config
        && cfg.selected_id != btn.crosshair_id
    {
        cfg.selected_id = btn.crosshair_id.clone();
        ui_state.dirty = true;
    }
}

fn on_crosshair_select_enter(
    event: On<PointerEnter>,
    mut buttons: Query<(&CrosshairSelectButton, &mut BackgroundColor)>,
    mut tooltip: Single<(&mut Text, &mut TextColor), With<SettingsFooterTooltipText>>,
) {
    if let Ok((btn, mut bg)) = buttons.get_mut(event.entity) {
        if !btn.selected {
            *bg = BackgroundColor(BTN_HOVER_BG);
        }
        tooltip.0.0 = format!("Click to select crosshair '{}'.", btn.crosshair_id);
        tooltip.1.0 = ACCENT_BADGE_PURPLE;
    }
}

fn on_crosshair_select_leave(
    event: On<PointerLeave>,
    mut buttons: Query<(&CrosshairSelectButton, &mut BackgroundColor)>,
    mut tooltip: Single<(&mut Text, &mut TextColor), With<SettingsFooterTooltipText>>,
) {
    if let Ok((btn, mut bg)) = buttons.get_mut(event.entity) {
        if !btn.selected {
            *bg = BackgroundColor(ROW_TRACK_BG);
        }
        tooltip.0.0 = DEFAULT_SETTINGS_FOOTER_HINT.to_string();
        tooltip.1.0 = TEXT_SECONDARY;
    }
}

fn on_scale_delta_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut crosshair_config: Option<ResMut<CrosshairConfig>>,
    buttons: Query<&CrosshairScaleDeltaButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    if let Some(ref mut cfg) = crosshair_config {
        let next = ((cfg.clamped_scale() + btn.delta) * 100.0).round() / 100.0;
        cfg.scale = next.clamp(MIN_CROSSHAIR_SCALE, MAX_CROSSHAIR_SCALE);
        ui_state.dirty = true;
    }
}

fn on_scale_preset_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut crosshair_config: Option<ResMut<CrosshairConfig>>,
    buttons: Query<&CrosshairScalePresetButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    if let Some(ref mut cfg) = crosshair_config {
        cfg.scale = btn.scale.clamp(MIN_CROSSHAIR_SCALE, MAX_CROSSHAIR_SCALE);
        ui_state.dirty = true;
    }
}

fn on_tint_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut crosshair_config: Option<ResMut<CrosshairConfig>>,
    buttons: Query<&CrosshairTintButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    if let Some(ref mut cfg) = crosshair_config {
        cfg.tint = btn.rgba;
        ui_state.dirty = true;
    }
}

fn on_hit_flash_toggle_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut crosshair_config: Option<ResMut<CrosshairConfig>>,
    buttons: Query<&CrosshairHitFlashToggleButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    if buttons.get(event.entity).is_err() {
        return;
    }
    if let Some(ref mut cfg) = crosshair_config {
        cfg.hit_flash_enabled = !cfg.hit_flash_enabled;
        ui_state.dirty = true;
    }
}

fn on_sound_slot_select_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    buttons: Query<&SoundSlotSelectButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    if ui_state.active_sound_slot != btn.slot {
        ui_state.active_sound_slot = btn.slot;
        ui_state.dirty = true;
    }
}

fn on_sound_select_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut sound_config: Option<ResMut<SoundConfig>>,
    mut sound_events: MessageWriter<PlaySoundEvent>,
    buttons: Query<&SoundSelectButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    if let Some(ref mut cfg) = sound_config {
        cfg.set_sound_id(btn.slot, btn.sound_id.clone());
        ui_state.active_sound_slot = btn.slot;
        ui_state.dirty = true;
    }
    if btn.sound_id != NONE_SOUND_ID {
        sound_events.write(PlaySoundEvent::preview(btn.slot, btn.sound_id.clone()));
    }
}

fn on_sound_select_enter(
    event: On<PointerEnter>,
    mut buttons: Query<(&SoundSelectButton, &mut BackgroundColor)>,
    mut tooltip: Single<(&mut Text, &mut TextColor), With<SettingsFooterTooltipText>>,
) {
    if let Ok((btn, mut bg)) = buttons.get_mut(event.entity) {
        if !btn.selected {
            *bg = BackgroundColor(BTN_HOVER_BG);
        }
        let label = if btn.sound_id == NONE_SOUND_ID {
            NONE_SOUND_NAME
        } else {
            btn.sound_id.as_str()
        };
        tooltip.0.0 = format!(
            "Click to set {} to '{}' and preview it.",
            btn.slot.label(),
            label
        );
        tooltip.1.0 = ACCENT_BADGE_PURPLE;
    }
}

fn on_sound_select_leave(
    event: On<PointerLeave>,
    mut buttons: Query<(&SoundSelectButton, &mut BackgroundColor)>,
    mut tooltip: Single<(&mut Text, &mut TextColor), With<SettingsFooterTooltipText>>,
) {
    if let Ok((btn, mut bg)) = buttons.get_mut(event.entity) {
        if !btn.selected {
            *bg = BackgroundColor(ROW_TRACK_BG);
        }
        tooltip.0.0 = DEFAULT_SETTINGS_FOOTER_HINT.to_string();
        tooltip.1.0 = TEXT_SECONDARY;
    }
}

fn on_sound_cycle_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut sound_config: Option<ResMut<SoundConfig>>,
    sound_registry: Option<Res<SoundRegistry>>,
    mut sound_events: MessageWriter<PlaySoundEvent>,
    buttons: Query<&SoundCycleButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    let (Some(ref mut cfg), Some(reg)) = (sound_config.as_mut(), sound_registry.as_deref()) else {
        return;
    };
    let next_id = reg.cycle_id(cfg.sound_id(btn.slot), btn.delta);
    cfg.set_sound_id(btn.slot, next_id.clone());
    ui_state.active_sound_slot = btn.slot;
    ui_state.dirty = true;
    if next_id != NONE_SOUND_ID {
        sound_events.write(PlaySoundEvent::preview(btn.slot, next_id));
    }
}

fn on_sound_preview_click(
    event: On<PointerClick>,
    ui_state: Res<SettingsUiState>,
    mut sound_events: MessageWriter<PlaySoundEvent>,
    buttons: Query<&SoundPreviewButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    sound_events.write(PlaySoundEvent::slot(btn.slot));
}

fn on_sound_volume_delta_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut sound_config: Option<ResMut<SoundConfig>>,
    mut sound_events: MessageWriter<PlaySoundEvent>,
    buttons: Query<&SoundVolumeDeltaButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    if let Some(ref mut cfg) = sound_config {
        let next = ((cfg.volume(btn.slot) + btn.delta) * 100.0).round() / 100.0;
        cfg.set_volume(btn.slot, next.clamp(MIN_SOUND_VOLUME, MAX_SOUND_VOLUME));
        ui_state.dirty = true;
        if cfg.volume(btn.slot) > 0.0 && cfg.sound_id(btn.slot) != NONE_SOUND_ID {
            sound_events.write(PlaySoundEvent::slot(btn.slot));
        }
    }
}


fn on_sens_delta_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut sensitivity: Option<ResMut<MouseSensitivity>>,
    buttons: Query<&SensDeltaButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    if let Some(ref mut sens) = sensitivity {
        let next = ((sens.cm_per_360 + btn.delta_cm) * 10.0).round() / 10.0;
        sens.cm_per_360 = next.clamp(MIN_CM_PER_360, MAX_CM_PER_360);
        ui_state.dirty = true;
    }
}

fn on_dpi_delta_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut sensitivity: Option<ResMut<MouseSensitivity>>,
    buttons: Query<&DpiDeltaButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    if let Some(ref mut sens) = sensitivity {
        sens.dpi = (sens.dpi + btn.delta_dpi).clamp(MIN_DPI, MAX_DPI);
        ui_state.dirty = true;
    }
}

fn on_dpi_preset_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut sensitivity: Option<ResMut<MouseSensitivity>>,
    buttons: Query<&DpiPresetButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    if let Some(ref mut sens) = sensitivity {
        sens.dpi = btn.dpi.clamp(MIN_DPI, MAX_DPI);
        ui_state.dirty = true;
    }
}

fn on_fov_delta_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut camera_fov: Option<ResMut<CameraFov>>,
    buttons: Query<&FovDeltaButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    if let Some(ref mut fov) = camera_fov {
        let next = ((fov.vertical_degrees + btn.delta_deg) * 100.0).round() / 100.0;
        fov.vertical_degrees = next.clamp(MIN_VERTICAL_FOV_DEGREES, MAX_VERTICAL_FOV_DEGREES);
        ui_state.dirty = true;
    }
}

fn on_brightness_delta_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut scene_brightness: Option<ResMut<SceneBrightness>>,
    buttons: Query<&BrightnessDeltaButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    if let Some(ref mut brightness) = scene_brightness {
        let next = ((brightness.clamped_scale() + btn.delta) * 100.0).round() / 100.0;
        brightness.scale = next.clamp(MIN_SCENE_BRIGHTNESS, MAX_SCENE_BRIGHTNESS);
        ui_state.dirty = true;
    }
}

fn on_brightness_reset_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut scene_brightness: Option<ResMut<SceneBrightness>>,
    buttons: Query<&BrightnessResetButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    if buttons.get(event.entity).is_err() {
        return;
    }
    if let Some(ref mut brightness) = scene_brightness {
        brightness.scale = DEFAULT_SCENE_BRIGHTNESS;
        ui_state.dirty = true;
    }
}

fn on_settings_theme_cycle_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut theme_registry: Option<ResMut<ThemeRegistry>>,
    mut theme_changed: MessageWriter<ThemeChanged>,
    buttons: Query<&SettingsThemeCycleButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    let Some(ref mut reg) = theme_registry else {
        return;
    };
    let changed = if btn.delta < 0 {
        reg.cycle_prev()
    } else {
        reg.cycle_next()
    };
    if changed {
        theme_changed.write(ThemeChanged);
        ui_state.dirty = true;
    }
}

fn on_settings_fps_toggle_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<SettingsUiState>,
    mut fps_state: Option<ResMut<FpsCounterState>>,
    buttons: Query<&SettingsFpsToggleButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    if buttons.get(event.entity).is_err() {
        return;
    }
    if let Some(ref mut fps) = fps_state {
        fps.visible = !fps.visible;
        ui_state.dirty = true;
    }
}

fn on_action_btn_enter(
    event: On<PointerEnter>,
    mut buttons: Query<(&SettingsActionBtnStyle, &mut BackgroundColor)>,
    mut tooltip: Single<(&mut Text, &mut TextColor), With<SettingsFooterTooltipText>>,
) {
    if let Ok((style, mut bg)) = buttons.get_mut(event.entity) {
        *bg = BackgroundColor(style.hover_bg);
        tooltip.0.0 = style.hint.to_string();
        tooltip.1.0 = ACCENT_BADGE_PURPLE;
    }
}

fn on_action_btn_leave(
    event: On<PointerLeave>,
    mut buttons: Query<(&SettingsActionBtnStyle, &mut BackgroundColor)>,
    mut tooltip: Single<(&mut Text, &mut TextColor), With<SettingsFooterTooltipText>>,
) {
    if let Ok((style, mut bg)) = buttons.get_mut(event.entity) {
        *bg = BackgroundColor(style.base_bg);
        tooltip.0.0 = DEFAULT_SETTINGS_FOOTER_HINT.to_string();
        tooltip.1.0 = TEXT_SECONDARY;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_settings_round_trip_json() {
        let mut settings = UserSettings::default();
        settings.crosshair.selected_id = "clover-ascended.png".to_string();
        settings.crosshair.scale = 1.5;
        settings.crosshair.tint = [0.22, 0.74, 0.97, 1.0];
        settings.crosshair.hit_flash_enabled = false;
        settings.sound.shoot_sound_id = "saya_kick_deeper.ogg".to_string();
        settings.sound.hit_sound_id = "osu-hit.wav".to_string();
        settings.sound.kill_sound_id = "Bell2.ogg".to_string();
        settings.sound.shoot_volume = 0.4;
        settings.sound.hit_volume = 0.85;
        settings.sound.kill_volume = 0.7;
        settings.cm_per_360 = 42.5;
        settings.dpi = 1600.0;
        settings.vertical_fov_degrees = 75.0;
        settings.scene_brightness = 0.85;
        settings.theme_name = "dark-brick".to_string();
        settings.show_fps = false;

        let json = serde_json::to_string_pretty(&settings).expect("serialize settings");
        let parsed: UserSettings = serde_json::from_str(&json).expect("deserialize settings");
        assert_eq!(parsed, settings);
    }

    #[test]
    fn partial_settings_json_uses_safe_defaults() {
        let parsed: UserSettings =
            serde_json::from_str(r#"{"crosshair":{"selected_id":"1dot.png"}}"#)
                .expect("parse partial settings");
        assert_eq!(parsed.crosshair.selected_id, "1dot.png");
        assert_eq!(parsed.crosshair.scale, 1.0);
        assert!(parsed.crosshair.hit_flash_enabled);
        assert_eq!(parsed.cm_per_360, MouseSensitivity::default().cm_per_360);
        assert_eq!(parsed.sound, SoundConfig::default());
    }
}
