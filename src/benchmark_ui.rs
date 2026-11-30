use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::picking::Pickable;
use bevy::picking::events::{PointerClick, PointerEnter, PointerLeave};
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};

use crate::benchmarks::{
    BenchmarkDifficulty, BenchmarkPack, BenchmarkRegistry, DifficultyEvaluation, UNRANKED_COLOR,
};
use crate::scenario_runtime::{ScenarioCatalog, ScenarioChanged, handle_reset, handle_shooting};
use crate::sce_parser::{LoadedScenario, load_scenario_from_file};
use crate::score_db::ScoreDb;
use crate::steam_workshop::{
    ScenarioDownloadReady, ScenarioDownloadState, SteamWorkshopState, pump_steam_workshop_callbacks,
};
use crate::settings_ui::{
    SettingsOverlayRoot, SettingsUiState, set_settings_overlay_open, toggle_settings_ui,
};
use crate::themes::{ThemeChanged, ThemeRegistry};

// EVXL dark-mode palette
const BACKDROP_BG: Color = Color::srgba(0.071, 0.075, 0.086, 0.96); // #121316
const CARD_BG: Color = Color::srgb(0.098, 0.106, 0.125); // #191b20
const ELEVATED_BG: Color = Color::srgb(0.118, 0.125, 0.153); // #1e2027
const ROW_TRACK_BG: Color = Color::srgb(0.078, 0.086, 0.106); // #14161b
const BORDER_COLOR: Color = Color::srgb(0.137, 0.149, 0.180); // #23262e
const TEXT_PRIMARY: Color = Color::srgb(0.953, 0.957, 0.965); // #f3f4f6
const TEXT_SECONDARY: Color = Color::srgb(0.612, 0.639, 0.686); // #9ca3af
const TEXT_MUTED: Color = Color::srgb(0.420, 0.447, 0.502); // #6b7280
const ACCENT_PURPLE: Color = Color::srgb(0.545, 0.361, 0.965); // #8b5cf6
const ACCENT_PURPLE_BRIGHT: Color = Color::srgb(0.659, 0.333, 0.969); // #a855f7
const ACCENT_BADGE_PURPLE: Color = Color::srgb(0.706, 0.478, 0.910); // #b47ae8
const PROGRESS_FILL_BG: Color = Color::srgba(0.545, 0.361, 0.965, 0.48); // #8b5cf6 @ 48%

const STEAM_ONLINE_COLOR: Color = Color::srgb(0.133, 0.773, 0.369); // #22c55e
const STEAM_ONLINE_BG: Color = Color::srgba(0.133, 0.773, 0.369, 0.14);
const STEAM_OFFLINE_BG: Color = Color::srgb(0.086, 0.094, 0.114);

const PLAY_BTN_BG: Color = Color::srgb(0.165, 0.141, 0.239);
const PLAY_BTN_HOVER_BG: Color = Color::srgb(0.320, 0.220, 0.540);
const PLAY_BTN_DISABLED_BG: Color = Color::srgb(0.110, 0.118, 0.141);

const DOWNLOAD_BTN_BG: Color = Color::srgb(0.086, 0.176, 0.247);
const DOWNLOAD_BTN_HOVER_BG: Color = Color::srgb(0.118, 0.286, 0.420);
const DOWNLOAD_BTN_BORDER: Color = Color::srgb(0.220, 0.741, 0.973); // #38bdf8
const DOWNLOAD_ACTIVE_BG: Color = Color::srgb(0.200, 0.165, 0.095);
const DOWNLOAD_ACTIVE_BORDER: Color = Color::srgb(0.961, 0.620, 0.043); // #f59e0b
const DOWNLOAD_FAILED_BG: Color = Color::srgb(0.240, 0.105, 0.118);
const DOWNLOAD_FAILED_BORDER: Color = Color::srgb(0.937, 0.267, 0.267); // #ef4444

const TAB_INACTIVE_BG: Color = Color::srgb(0.075, 0.082, 0.102);
const TAB_HOVER_BG: Color = Color::srgb(0.149, 0.161, 0.196);
const TAB_ACTIVE_BG: Color = ACCENT_PURPLE;

const SCROLL_LINE_HEIGHT_PX: f32 = 42.0;

// Fixed column widths for 1:1 alignment between column header row and matrix rows
const SUBCAT_COL_WIDTH_PX: f32 = 108.0;
const SCENARIO_COL_WIDTH_PX: f32 = 330.0;
const SCORE_COL_WIDTH_PX: f32 = 82.0;
const PERCENT_COL_WIDTH_PX: f32 = 56.0;

const DEFAULT_FOOTER_HINT: &str = "[Tab / B] Close Benchmarks  |  [F1] Settings  |  [F2] Cycle Theme  |  Scroll: Mouse Wheel";

/// Plugin implementing the `Tab` / `B`-toggled EVXL-style dark-mode benchmark
/// progress sheet and sole scenario launcher overlay.
pub struct BenchmarkUiPlugin;

impl Plugin for BenchmarkUiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<BenchmarkUiState>()
            .add_message::<MouseWheel>()
            .add_systems(Startup, setup_benchmark_ui)
            .add_systems(
                Update,
                (
                    toggle_benchmark_ui.before(toggle_settings_ui),
                    handle_completed_workshop_downloads,
                    mark_dirty_on_external_changes,
                    rebuild_benchmark_sheet_if_dirty,
                    update_download_button_indicators,
                    scroll_benchmark_matrix,
                )
                    .chain()
                    .after(pump_steam_workshop_callbacks)
                    .after(handle_shooting)
                    .before(handle_reset),
            )
            .add_observer(on_pack_tab_click)
            .add_observer(on_pack_tab_enter)
            .add_observer(on_pack_tab_leave)
            .add_observer(on_difficulty_tab_click)
            .add_observer(on_difficulty_tab_enter)
            .add_observer(on_difficulty_tab_leave)
            .add_observer(on_play_button_click)
            .add_observer(on_play_button_enter)
            .add_observer(on_play_button_leave)
            .add_observer(on_download_button_click)
            .add_observer(on_download_button_enter)
            .add_observer(on_download_button_leave)
            .add_observer(on_offline_button_enter)
            .add_observer(on_offline_button_leave)
            .add_observer(on_theme_cycle_click)
            .add_observer(on_theme_cycle_enter)
            .add_observer(on_theme_cycle_leave)
            .add_observer(on_open_settings_button_click)
            .add_observer(on_open_settings_button_enter)
            .add_observer(on_open_settings_button_leave);
    }
}

/// Runtime UI state for the EVXL-style benchmark progress sheet overlay.
#[derive(Resource, Debug, Clone)]
pub struct BenchmarkUiState {
    pub open: bool,
    pub selected_pack_index: usize,
    pub selected_difficulty_index: usize,
    pub dirty: bool,
    pub reset_scroll: bool,
    pub saved_scroll_y: f32,
    pub last_workshop_revision: u64,
    pub last_theme_revision: u64,
}

impl Default for BenchmarkUiState {
    fn default() -> Self {
        Self {
            open: false,
            selected_pack_index: 0,
            selected_difficulty_index: 0,
            dirty: true,
            reset_scroll: false,
            saved_scroll_y: 0.0,
            last_workshop_revision: u64::MAX,
            last_theme_revision: u64::MAX,
        }
    }
}

#[derive(Component)]
pub(crate) struct BenchmarkOverlayRoot;

#[derive(Component)]
struct BenchmarkDynamicHost;

#[derive(Component)]
struct BenchmarkScrollMatrix;

#[derive(Component)]
struct BenchmarkFooterTooltipText;

#[derive(Component)]
pub(crate) struct SteamStatusPillText;

#[derive(Component)]
pub(crate) struct ThemeSelectorText;

#[derive(Component, Clone, Copy)]
struct ThemeCycleButton {
    delta: i8,
}

#[derive(Component, Clone, Copy)]
struct OpenSettingsButton;

#[derive(Component, Clone, Copy)]
struct PackTabButton {
    pack_index: usize,
}

#[derive(Component, Clone, Copy)]
struct DifficultyTabButton {
    difficulty_index: usize,
}

#[derive(Component, Clone)]
struct BenchmarkPlayButton {
    scenario_name: String,
}

#[derive(Component, Clone)]
struct BenchmarkDownloadButton {
    scenario_name: String,
}

#[derive(Component, Clone)]
struct BenchmarkDownloadButtonLabel {
    scenario_name: String,
}

#[derive(Component, Clone)]
struct BenchmarkOfflineButton {
    scenario_name: String,
}

/// Returns `(label, bg_color, border_color, text_color)` for a Workshop download button.
pub fn format_download_button_state(state: &ScenarioDownloadState) -> (String, Color, Color, Color) {
    match state {
        ScenarioDownloadState::Idle => (
            "DL".to_string(),
            DOWNLOAD_BTN_BG,
            DOWNLOAD_BTN_BORDER,
            TEXT_PRIMARY,
        ),
        ScenarioDownloadState::Searching => (
            "Searching...".to_string(),
            DOWNLOAD_ACTIVE_BG,
            DOWNLOAD_ACTIVE_BORDER,
            TEXT_PRIMARY,
        ),
        ScenarioDownloadState::Downloading { .. } => {
            let label = match state.progress_percent() {
                Some(pct) => format!("Downloading {pct}%"),
                None => "Downloading...".to_string(),
            };
            (
                label,
                DOWNLOAD_ACTIVE_BG,
                DOWNLOAD_ACTIVE_BORDER,
                TEXT_PRIMARY,
            )
        }
        ScenarioDownloadState::Ready(_) => (
            "Ready".to_string(),
            STEAM_ONLINE_BG,
            STEAM_ONLINE_COLOR,
            TEXT_PRIMARY,
        ),
        ScenarioDownloadState::Failed(_) => (
            "Retry".to_string(),
            DOWNLOAD_FAILED_BG,
            DOWNLOAD_FAILED_BORDER,
            TEXT_PRIMARY,
        ),
    }
}

/// Parses a `#RRGGBB` or `RRGGBB` hex string into a Bevy `Color::srgb`, returning
/// `fallback` if malformed.
pub fn parse_hex_color(hex: &str, fallback: Color) -> Color {
    let trimmed = hex.trim().trim_start_matches('#');
    if trimmed.len() != 6 {
        return fallback;
    }
    let Ok(r) = u8::from_str_radix(&trimmed[0..2], 16) else {
        return fallback;
    };
    let Ok(g) = u8::from_str_radix(&trimmed[2..4], 16) else {
        return fallback;
    };
    let Ok(b) = u8::from_str_radix(&trimmed[4..6], 16) else {
        return fallback;
    };
    Color::srgb(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
}

fn color_with_alpha(color: Color, alpha: f32) -> Color {
    let srgba = color.to_srgba();
    Color::srgba(srgba.red, srgba.green, srgba.blue, alpha)
}

/// Formats numeric scores and rank thresholds with thousands commas (e.g. `5500` -> `"5,500"`).
pub fn format_with_commas(value: f32) -> String {
    if !value.is_finite() {
        return "--".to_string();
    }
    let negative = value < 0.0;
    let abs = value.abs();
    let is_whole = (abs - abs.round()).abs() < 0.005;

    let (int_part, frac_part) = if is_whole {
        (abs.round() as u64, None)
    } else {
        let rounded = (abs * 10.0).round() as u64;
        let whole = rounded / 10;
        let tenth = rounded % 10;
        if tenth == 0 {
            (whole, None)
        } else {
            (whole, Some(tenth))
        }
    };

    let digits = int_part.to_string();
    let mut with_commas = String::with_capacity(digits.len() + digits.len() / 3 + 4);
    if negative {
        with_commas.push('-');
    }
    let len = digits.len();
    for (idx, ch) in digits.chars().enumerate() {
        if idx > 0 && (len - idx).is_multiple_of(3) {
            with_commas.push(',');
        }
        with_commas.push(ch);
    }
    if let Some(tenth) = frac_part {
        with_commas.push('.');
        with_commas.push_str(&tenth.to_string());
    }
    with_commas
}

/// Computes continuous horizontal progress percentage (`0.0..=100.0`) across all
/// equal-width threshold columns for a scenario.
pub fn scenario_completion_percent(column_fills: &[f32]) -> f32 {
    if column_fills.is_empty() {
        return 0.0;
    }
    let sum: f32 = column_fills.iter().map(|f| f.clamp(0.0, 1.0)).sum();
    ((sum / column_fills.len() as f32) * 100.0).clamp(0.0, 100.0)
}

/// Computes summary metrics `(overall_completion_percent, total_energy_or_volts, energy_label)`
/// for the EVXL summary header card.
pub fn compute_summary_metrics(eval: &DifficultyEvaluation) -> (f32, f32, &'static str) {
    let mut scenario_count = 0usize;
    let mut completion_sum = 0.0_f32;
    let mut energy_sum = 0.0_f32;

    for cat in &eval.categories {
        for sub in &cat.subcategories {
            for scen in &sub.scenarios {
                scenario_count += 1;
                completion_sum += scenario_completion_percent(&scen.column_fills);
                energy_sum += scen.energy;
            }
        }
    }

    let overall_completion_pct = if scenario_count > 0 {
        (completion_sum / scenario_count as f32).clamp(0.0, 100.0)
    } else {
        0.0
    };

    if let Some(energy) = eval.energy {
        (overall_completion_pct, energy, "Energy")
    } else {
        let mean_volts = if scenario_count > 0 {
            ((energy_sum / scenario_count as f32) * 10.0).round() / 10.0
        } else {
            0.0
        };
        (overall_completion_pct, mean_volts, "Volts")
    }
}



fn default_pack_index(registry: &BenchmarkRegistry) -> usize {
    registry
        .packs()
        .iter()
        .position(|p| {
            p.id == "viscose_benchmarks_s2" || p.name.eq_ignore_ascii_case("Viscose Benchmarks S2")
        })
        .unwrap_or(0)
}

fn setup_benchmark_ui(
    mut commands: Commands,
    registry: Res<BenchmarkRegistry>,
    mut ui_state: ResMut<BenchmarkUiState>,
) {
    ui_state.selected_pack_index = default_pack_index(&registry);
    ui_state.selected_difficulty_index = 0;
    ui_state.dirty = true;

    let overlay_root = commands
        .spawn((
            Name::new("Benchmark Sheet Overlay"),
            BenchmarkOverlayRoot,
            Visibility::Hidden,
            GlobalZIndex(55),
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                top: Val::Px(0.0),
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                display: Display::None,
                flex_direction: FlexDirection::Column,
                padding: UiRect::axes(Val::Px(24.0), Val::Px(18.0)),
                row_gap: Val::Px(10.0),
                ..default()
            },
            BackgroundColor(BACKDROP_BG),
        ))
        .id();

    let dynamic_host = commands
        .spawn((
            Name::new("Benchmark Dynamic Content Host"),
            BenchmarkDynamicHost,
            Node {
                width: Val::Percent(100.0),
                flex_grow: 1.0,
                min_height: Val::Px(0.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(10.0),
                ..default()
            },
        ))
        .id();

    let footer = commands
        .spawn((
            Name::new("Benchmark Footer Bar"),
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
                Name::new("Benchmark Footer Tooltip Text"),
                BenchmarkFooterTooltipText,
                Pickable::IGNORE,
                Text::new(DEFAULT_FOOTER_HINT),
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

pub(crate) fn set_benchmark_overlay_open(
    open: bool,
    ui_state: &mut BenchmarkUiState,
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
        overlay_node.display = Display::None;
        *overlay_vis = Visibility::Hidden;
        if lock_on_close {
            cursor_options.grab_mode = CursorGrabMode::Locked;
            cursor_options.visible = false;
        }
    }
}

fn toggle_benchmark_ui(
    keys: Res<ButtonInput<KeyCode>>,
    settings_ui: Option<Res<SettingsUiState>>,
    mut ui_state: ResMut<BenchmarkUiState>,
    mut cursor_options: Single<&mut CursorOptions, With<PrimaryWindow>>,
    mut benchmark_overlay: Single<(&mut Node, &mut Visibility), With<BenchmarkOverlayRoot>>,
) {
    if settings_ui.as_deref().is_some_and(|s| s.open) {
        return;
    }

    if keys.just_pressed(KeyCode::Tab) || keys.just_pressed(KeyCode::KeyB) {
        let next_open = !ui_state.open;
        let (node, vis) = &mut *benchmark_overlay;
        set_benchmark_overlay_open(
            next_open,
            &mut ui_state,
            node,
            vis,
            &mut cursor_options,
            true,
        );
    } else if ui_state.open && keys.just_pressed(KeyCode::Escape) {
        let (node, vis) = &mut *benchmark_overlay;
        set_benchmark_overlay_open(false, &mut ui_state, node, vis, &mut cursor_options, false);
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_completed_workshop_downloads(
    mut ready_reader: MessageReader<ScenarioDownloadReady>,
    mut ui_state: ResMut<BenchmarkUiState>,
    mut active_scenario: ResMut<LoadedScenario>,
    mut scenario_changed: MessageWriter<ScenarioChanged>,
    mut cursor_options: Single<&mut CursorOptions, With<PrimaryWindow>>,
    mut overlay: Single<(&mut Node, &mut Visibility), With<BenchmarkOverlayRoot>>,
    mut tooltip: Option<Single<(&mut Text, &mut TextColor), With<BenchmarkFooterTooltipText>>>,
) {
    let mut launch_candidate: Option<ScenarioDownloadReady> = None;
    let mut any_ready = false;

    for msg in ready_reader.read() {
        any_ready = true;
        if msg.auto_launch {
            launch_candidate = Some(msg.clone());
        }
    }

    if any_ready {
        ui_state.dirty = true;
    }

    if let Some(ready) = launch_candidate
        && ui_state.open
    {
        match load_scenario_from_file(&ready.path) {
            Ok(loaded) => {
                *active_scenario = loaded;
                scenario_changed.write(ScenarioChanged);
                let (node, vis) = &mut *overlay;
                set_benchmark_overlay_open(
                    false,
                    &mut ui_state,
                    node,
                    vis,
                    &mut cursor_options,
                    true,
                );
            }
            Err(err) => {
                warn!(
                    "Downloaded scenario '{}' failed to parse ({}): {err}",
                    ready.scenario_name,
                    ready.path.display()
                );
                if let Some(ref mut tip) = tooltip {
                    tip.0.0 = format!("Failed to parse '{}': {err}", ready.scenario_name);
                    tip.1.0 = DOWNLOAD_FAILED_BORDER;
                }
            }
        }
    }
}

fn mark_dirty_on_external_changes(
    score_db: Option<Res<ScoreDb>>,
    catalog: Option<Res<ScenarioCatalog>>,
    theme_registry: Option<Res<ThemeRegistry>>,
    mut ui_state: ResMut<BenchmarkUiState>,
) {
    let theme_changed = theme_registry
        .as_deref()
        .is_some_and(|reg| reg.revision() != ui_state.last_theme_revision);
    if score_db.is_some_and(|db| db.is_changed())
        || catalog.is_some_and(|cat| cat.is_changed())
        || theme_changed
    {
        ui_state.dirty = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn rebuild_benchmark_sheet_if_dirty(
    mut commands: Commands,
    mut ui_state: ResMut<BenchmarkUiState>,
    registry: Res<BenchmarkRegistry>,
    score_db: Option<Res<ScoreDb>>,
    catalog: Option<Res<ScenarioCatalog>>,
    workshop: Option<Res<SteamWorkshopState>>,
    theme_registry: Option<Res<ThemeRegistry>>,
    scroll_query: Query<&ScrollPosition, With<BenchmarkScrollMatrix>>,
    host: Single<(Entity, Option<&Children>), With<BenchmarkDynamicHost>>,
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
    if let Some(ws) = workshop.as_deref() {
        ui_state.last_workshop_revision = ws.ui_revision();
    }
    if let Some(reg) = theme_registry.as_deref() {
        ui_state.last_theme_revision = reg.revision();
    }

    let (host_entity, existing_children) = *host;
    if let Some(children) = existing_children {
        for child in children.iter() {
            commands.entity(child).despawn();
        }
    }

    let packs = registry.packs();
    if packs.is_empty() {
        let empty_card = commands
            .spawn((
                Name::new("Benchmarks Empty State Card"),
                Node {
                    width: Val::Percent(100.0),
                    flex_grow: 1.0,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px(10.0),
                    padding: UiRect::all(Val::Px(32.0)),
                    border: UiRect::all(Val::Px(1.0)),
                    border_radius: BorderRadius::all(Val::Px(10.0)),
                    ..default()
                },
                BackgroundColor(CARD_BG),
                BorderColor::all(BORDER_COLOR),
                children![
                    (
                        Text::new("No Local Benchmark Packs Found"),
                        TextFont {
                            font_size: FontSize::Px(22.0),
                            ..default()
                        },
                        TextColor(TEXT_PRIMARY),
                    ),
                    (
                        Text::new(
                            "Run `python3 scripts/sync_evxl_benchmarks.py` to fetch KovaaK's benchmarks into benchmarks/."
                        ),
                        TextFont {
                            font_size: FontSize::Px(15.0),
                            ..default()
                        },
                        TextColor(TEXT_SECONDARY),
                    ),
                ],
            ))
            .id();
        commands.entity(host_entity).add_child(empty_card);
        return;
    }

    let pack_idx = ui_state.selected_pack_index.min(packs.len() - 1);
    ui_state.selected_pack_index = pack_idx;
    let pack = &packs[pack_idx];

    if pack.difficulties.is_empty() {
        return;
    }
    let diff_idx = ui_state
        .selected_difficulty_index
        .min(pack.difficulties.len() - 1);
    ui_state.selected_difficulty_index = diff_idx;
    let difficulty = &pack.difficulties[diff_idx];

    let empty_pbs = std::collections::HashMap::new();
    let pbs = score_db
        .as_deref()
        .map(ScoreDb::personal_bests)
        .unwrap_or(&empty_pbs);
    let eval = pack.evaluate_difficulty(difficulty, pbs);

    let steam_connected = workshop.as_deref().is_some_and(SteamWorkshopState::is_connected);
    let toolbar = spawn_toolbar(
        &mut commands,
        packs,
        pack_idx,
        pack,
        diff_idx,
        steam_connected,
        theme_registry.as_deref(),
    );
    let summary_card = spawn_summary_header_card(&mut commands, pack, difficulty, &eval);
    let matrix_card = spawn_matrix_card(
        &mut commands,
        difficulty,
        &eval,
        catalog.as_deref(),
        workshop.as_deref(),
        ui_state.saved_scroll_y,
    );

    commands
        .entity(host_entity)
        .add_children(&[toolbar, summary_card, matrix_card]);
}

fn spawn_toolbar(
    commands: &mut Commands,
    packs: &[BenchmarkPack],
    active_pack_idx: usize,
    active_pack: &BenchmarkPack,
    active_diff_idx: usize,
    steam_connected: bool,
    theme_registry: Option<&ThemeRegistry>,
) -> Entity {
    let toolbar = commands
        .spawn((
            Name::new("Benchmark Top Toolbar"),
            Node {
                width: Val::Percent(100.0),
                flex_shrink: 0.0,
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(8.0),
                padding: UiRect::axes(Val::Px(16.0), Val::Px(12.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(10.0)),
                ..default()
            },
            BackgroundColor(CARD_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();

    // Row 1: Pack selector pills (left) + Steam status pill (right)
    let packs_row = commands
        .spawn((
            Name::new("Benchmark Pack Selector Row"),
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

    let packs_group = commands
        .spawn((
            Name::new("Benchmark Pack Pills Group"),
            Node {
                flex_grow: 1.0,
                min_width: Val::Px(0.0),
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                column_gap: Val::Px(8.0),
                row_gap: Val::Px(6.0),
                ..default()
            },
        ))
        .id();

    let mut pack_children = Vec::with_capacity(packs.len() + 1);
    let pack_label = commands
        .spawn((
            Pickable::IGNORE,
            Text::new("BENCHMARK"),
            TextFont {
                font_size: FontSize::Px(12.0),
                ..default()
            },
            TextColor(TEXT_MUTED),
        ))
        .id();
    pack_children.push(pack_label);

    for (idx, p) in packs.iter().enumerate() {
        let is_active = idx == active_pack_idx;
        let accent = p
            .color
            .as_deref()
            .map(|c| parse_hex_color(c, ACCENT_PURPLE))
            .unwrap_or(ACCENT_PURPLE);

        let bg = if is_active {
            color_with_alpha(accent, 0.24)
        } else {
            TAB_INACTIVE_BG
        };
        let border = if is_active { accent } else { BORDER_COLOR };
        let text_color = if is_active {
            TEXT_PRIMARY
        } else {
            TEXT_SECONDARY
        };

        let pill = commands
            .spawn((
                Name::new(format!("Pack Pill: {}", p.name)),
                PackTabButton { pack_index: idx },
                Node {
                    padding: UiRect::axes(Val::Px(12.0), Val::Px(6.0)),
                    border: UiRect::all(Val::Px(1.0)),
                    border_radius: BorderRadius::all(Val::Px(6.0)),
                    ..default()
                },
                BackgroundColor(bg),
                BorderColor::all(border),
                children![(
                    Pickable::IGNORE,
                    Text::new(p.name.clone()),
                    TextFont {
                        font_size: FontSize::Px(13.0),
                        ..default()
                    },
                    TextColor(text_color),
                )],
            ))
            .id();
        pack_children.push(pill);
    }
    commands.entity(packs_group).add_children(&pack_children);

    let (steam_label, steam_dot_color, steam_text_color, steam_bg, steam_border) =
        if steam_connected {
            (
                "Steam: Connected",
                STEAM_ONLINE_COLOR,
                STEAM_ONLINE_COLOR,
                STEAM_ONLINE_BG,
                color_with_alpha(STEAM_ONLINE_COLOR, 0.55),
            )
        } else {
            (
                "Steam: Offline",
                TEXT_MUTED,
                TEXT_MUTED,
                STEAM_OFFLINE_BG,
                BORDER_COLOR,
            )
        };

    let steam_pill = commands
        .spawn((
            Name::new("Steam Status Pill"),
            Pickable::IGNORE,
            Node {
                flex_shrink: 0.0,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(6.0),
                padding: UiRect::axes(Val::Px(10.0), Val::Px(5.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(999.0)),
                ..default()
            },
            BackgroundColor(steam_bg),
            BorderColor::all(steam_border),
            children![
                (
                    Pickable::IGNORE,
                    Node {
                        width: Val::Px(7.0),
                        height: Val::Px(7.0),
                        border_radius: BorderRadius::all(Val::Px(999.0)),
                        ..default()
                    },
                    BackgroundColor(steam_dot_color),
                ),
                (
                    Name::new("Steam Status Pill Text"),
                    SteamStatusPillText,
                    Pickable::IGNORE,
                    Text::new(steam_label),
                    TextFont {
                        font_size: FontSize::Px(12.0),
                        ..default()
                    },
                    TextColor(steam_text_color),
                ),
            ],
        ))
        .id();

    let right_controls = commands
        .spawn((
            Name::new("Benchmark Toolbar Right Controls"),
            Node {
                flex_shrink: 0.0,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(8.0),
                ..default()
            },
        ))
        .id();

    let settings_btn = commands
        .spawn((
            Name::new("Open Settings Button"),
            OpenSettingsButton,
            Node {
                flex_shrink: 0.0,
                padding: UiRect::axes(Val::Px(10.0), Val::Px(5.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(6.0)),
                ..default()
            },
            BackgroundColor(TAB_INACTIVE_BG),
            BorderColor::all(color_with_alpha(ACCENT_PURPLE, 0.55)),
            children![(
                Pickable::IGNORE,
                Text::new("Settings [F1]"),
                TextFont {
                    font_size: FontSize::Px(12.0),
                    ..default()
                },
                TextColor(TEXT_PRIMARY),
            )],
        ))
        .id();

    let mut right_children = Vec::with_capacity(3);
    if let Some(themes) = theme_registry {
        let active_name = themes.active_theme().theme_name.clone();
        let theme_count = themes.themes().len();
        let theme_label = if theme_count > 1 {
            format!("{active_name} ({}/{theme_count})", themes.active_index() + 1)
        } else {
            active_name
        };

        let theme_selector = commands
            .spawn((
                Name::new("Theme Selector Control"),
                Node {
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: Val::Px(4.0),
                    padding: UiRect::axes(Val::Px(8.0), Val::Px(4.0)),
                    border: UiRect::all(Val::Px(1.0)),
                    border_radius: BorderRadius::all(Val::Px(8.0)),
                    ..default()
                },
                BackgroundColor(ROW_TRACK_BG),
                BorderColor::all(BORDER_COLOR),
                children![
                    (
                        Pickable::IGNORE,
                        Text::new("THEME"),
                        TextFont {
                            font_size: FontSize::Px(11.0),
                            ..default()
                        },
                        TextColor(TEXT_MUTED),
                    ),
                    (
                        Name::new("Previous Theme Button"),
                        ThemeCycleButton { delta: -1 },
                        Node {
                            padding: UiRect::axes(Val::Px(6.0), Val::Px(2.0)),
                            border: UiRect::all(Val::Px(1.0)),
                            border_radius: BorderRadius::all(Val::Px(5.0)),
                            ..default()
                        },
                        BackgroundColor(TAB_INACTIVE_BG),
                        BorderColor::all(BORDER_COLOR),
                        children![(
                            Pickable::IGNORE,
                            Text::new("<"),
                            TextFont {
                                font_size: FontSize::Px(12.0),
                                ..default()
                            },
                            TextColor(TEXT_SECONDARY),
                        )],
                    ),
                    (
                        Name::new("Active Theme Button"),
                        ThemeCycleButton { delta: 1 },
                        Node {
                            padding: UiRect::axes(Val::Px(10.0), Val::Px(2.0)),
                            border: UiRect::all(Val::Px(1.0)),
                            border_radius: BorderRadius::all(Val::Px(5.0)),
                            ..default()
                        },
                        BackgroundColor(TAB_INACTIVE_BG),
                        BorderColor::all(color_with_alpha(ACCENT_PURPLE, 0.55)),
                        children![(
                            Name::new("Theme Selector Label"),
                            ThemeSelectorText,
                            Pickable::IGNORE,
                            Text::new(theme_label),
                            TextFont {
                                font_size: FontSize::Px(12.0),
                                ..default()
                            },
                            TextColor(TEXT_PRIMARY),
                        )],
                    ),
                    (
                        Name::new("Next Theme Button"),
                        ThemeCycleButton { delta: 1 },
                        Node {
                            padding: UiRect::axes(Val::Px(6.0), Val::Px(2.0)),
                            border: UiRect::all(Val::Px(1.0)),
                            border_radius: BorderRadius::all(Val::Px(5.0)),
                            ..default()
                        },
                        BackgroundColor(TAB_INACTIVE_BG),
                        BorderColor::all(BORDER_COLOR),
                        children![(
                            Pickable::IGNORE,
                            Text::new(">"),
                            TextFont {
                                font_size: FontSize::Px(12.0),
                                ..default()
                            },
                            TextColor(TEXT_SECONDARY),
                        )],
                    ),
                ],
            ))
            .id();
        right_children.push(theme_selector);
    }
    right_children.push(settings_btn);
    right_children.push(steam_pill);
    commands
        .entity(right_controls)
        .add_children(&right_children);

    commands
        .entity(packs_row)
        .add_children(&[packs_group, right_controls]);

    // Row 2: Difficulty tabs + active sharecode/rule pill
    let diffs_row = commands
        .spawn((
            Name::new("Benchmark Difficulty Tabs Row"),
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

    let tabs_group = commands
        .spawn((
            Name::new("Difficulty Tab Pills"),
            Node {
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
                column_gap: Val::Px(6.0),
                row_gap: Val::Px(6.0),
                ..default()
            },
        ))
        .id();

    let mut diff_children = Vec::with_capacity(active_pack.difficulties.len() + 1);
    let diff_label = commands
        .spawn((
            Pickable::IGNORE,
            Text::new("DIFFICULTY"),
            TextFont {
                font_size: FontSize::Px(12.0),
                ..default()
            },
            TextColor(TEXT_MUTED),
        ))
        .id();
    diff_children.push(diff_label);

    for (idx, diff) in active_pack.difficulties.iter().enumerate() {
        let is_active = idx == active_diff_idx;
        let bg = if is_active {
            TAB_ACTIVE_BG
        } else {
            TAB_INACTIVE_BG
        };
        let border = if is_active {
            ACCENT_PURPLE_BRIGHT
        } else {
            BORDER_COLOR
        };
        let fg = if is_active {
            TEXT_PRIMARY
        } else {
            TEXT_SECONDARY
        };

        let tab = commands
            .spawn((
                Name::new(format!("Difficulty Tab: {}", diff.name)),
                DifficultyTabButton {
                    difficulty_index: idx,
                },
                Node {
                    padding: UiRect::axes(Val::Px(14.0), Val::Px(6.0)),
                    border: UiRect::all(Val::Px(1.0)),
                    border_radius: BorderRadius::all(Val::Px(999.0)),
                    ..default()
                },
                BackgroundColor(bg),
                BorderColor::all(border),
                children![(
                    Pickable::IGNORE,
                    Text::new(diff.name.clone()),
                    TextFont {
                        font_size: FontSize::Px(13.0),
                        ..default()
                    },
                    TextColor(fg),
                )],
            ))
            .id();
        diff_children.push(tab);
    }
    commands.entity(tabs_group).add_children(&diff_children);

    let meta_rule = active_pack
        .source_rank_calculation
        .as_deref()
        .unwrap_or("basic");
    let meta_badge = commands
        .spawn((
            Pickable::IGNORE,
            Node {
                padding: UiRect::axes(Val::Px(10.0), Val::Px(4.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(6.0)),
                ..default()
            },
            BackgroundColor(ROW_TRACK_BG),
            BorderColor::all(BORDER_COLOR),
            children![(
                Pickable::IGNORE,
                Text::new(format!("Rule: {meta_rule}")),
                TextFont {
                    font_size: FontSize::Px(12.0),
                    ..default()
                },
                TextColor(TEXT_MUTED),
            )],
        ))
        .id();

    commands
        .entity(diffs_row)
        .add_children(&[tabs_group, meta_badge]);
    commands
        .entity(toolbar)
        .add_children(&[packs_row, diffs_row]);
    toolbar
}

fn spawn_summary_header_card(
    commands: &mut Commands,
    pack: &BenchmarkPack,
    difficulty: &BenchmarkDifficulty,
    eval: &DifficultyEvaluation,
) -> Entity {
    let (completion_pct, energy_value, energy_label) = compute_summary_metrics(eval);
    let rank_accent = if eval.overall_rank > 0 {
        parse_hex_color(&eval.overall_rank_color, ACCENT_BADGE_PURPLE)
    } else {
        ACCENT_BADGE_PURPLE
    };
    let rank_badge_bg = color_with_alpha(rank_accent, 0.20);
    let total_scenarios = difficulty.total_scenarios();

    let left_group = commands
        .spawn((
            Name::new("Benchmark Summary Rank Group"),
            Pickable::IGNORE,
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(16.0),
                ..default()
            },
            children![
                (
                    Name::new("Overall Rank Badge"),
                    Pickable::IGNORE,
                    Node {
                        padding: UiRect::axes(Val::Px(16.0), Val::Px(8.0)),
                        border: UiRect::all(Val::Px(1.5)),
                        border_radius: BorderRadius::all(Val::Px(8.0)),
                        ..default()
                    },
                    BackgroundColor(rank_badge_bg),
                    BorderColor::all(rank_accent),
                    children![(
                        Pickable::IGNORE,
                        Text::new(eval.overall_rank_name.to_uppercase()),
                        TextFont {
                            font_size: FontSize::Px(20.0),
                            ..default()
                        },
                        TextColor(rank_accent),
                    )],
                ),
                (
                    Name::new("Benchmark Summary Title Stack"),
                    Pickable::IGNORE,
                    Node {
                        flex_direction: FlexDirection::Column,
                        row_gap: Val::Px(2.0),
                        ..default()
                    },
                    children![
                        (
                            Pickable::IGNORE,
                            Text::new(format!("{} - {}", pack.name, difficulty.name)),
                            TextFont {
                                font_size: FontSize::Px(18.0),
                                ..default()
                            },
                            TextColor(TEXT_PRIMARY),
                        ),
                        (
                            Pickable::IGNORE,
                            Text::new(format!(
                                "{} Scenarios  |  {} Rank Tiers",
                                total_scenarios,
                                difficulty.ranks.len()
                            )),
                            TextFont {
                                font_size: FontSize::Px(13.0),
                                ..default()
                            },
                            TextColor(TEXT_SECONDARY),
                        ),
                    ],
                ),
            ],
        ))
        .id();

    let metrics_group = commands
        .spawn((
            Name::new("Benchmark Summary Metrics Group"),
            Pickable::IGNORE,
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(16.0),
                ..default()
            },
            children![
                // Completion % stat card + mini progress bar
                (
                    Name::new("Completion Stat Card"),
                    Pickable::IGNORE,
                    Node {
                        min_width: Val::Px(150.0),
                        flex_direction: FlexDirection::Column,
                        row_gap: Val::Px(4.0),
                        padding: UiRect::axes(Val::Px(14.0), Val::Px(8.0)),
                        border: UiRect::all(Val::Px(1.0)),
                        border_radius: BorderRadius::all(Val::Px(8.0)),
                        ..default()
                    },
                    BackgroundColor(ROW_TRACK_BG),
                    BorderColor::all(BORDER_COLOR),
                    children![
                        (
                            Pickable::IGNORE,
                            Node {
                                width: Val::Percent(100.0),
                                flex_direction: FlexDirection::Row,
                                justify_content: JustifyContent::SpaceBetween,
                                align_items: AlignItems::Center,
                                column_gap: Val::Px(10.0),
                                ..default()
                            },
                            children![
                                (
                                    Pickable::IGNORE,
                                    Text::new("COMPLETION"),
                                    TextFont {
                                        font_size: FontSize::Px(11.0),
                                        ..default()
                                    },
                                    TextColor(TEXT_MUTED),
                                ),
                                (
                                    Pickable::IGNORE,
                                    Text::new(format!("{completion_pct:.1}%")),
                                    TextFont {
                                        font_size: FontSize::Px(16.0),
                                        ..default()
                                    },
                                    TextColor(ACCENT_BADGE_PURPLE),
                                ),
                            ],
                        ),
                        (
                            Pickable::IGNORE,
                            Node {
                                width: Val::Percent(100.0),
                                height: Val::Px(5.0),
                                border_radius: BorderRadius::all(Val::Px(999.0)),
                                overflow: Overflow::clip(),
                                ..default()
                            },
                            BackgroundColor(ELEVATED_BG),
                            children![(
                                Pickable::IGNORE,
                                Node {
                                    width: Val::Percent(completion_pct),
                                    height: Val::Percent(100.0),
                                    ..default()
                                },
                                BackgroundColor(ACCENT_PURPLE),
                            )],
                        ),
                    ],
                ),
                // Energy / Volts stat card
                (
                    Name::new("Energy Stat Card"),
                    Pickable::IGNORE,
                    Node {
                        min_width: Val::Px(135.0),
                        flex_direction: FlexDirection::Column,
                        row_gap: Val::Px(2.0),
                        padding: UiRect::axes(Val::Px(14.0), Val::Px(8.0)),
                        border: UiRect::all(Val::Px(1.0)),
                        border_radius: BorderRadius::all(Val::Px(8.0)),
                        ..default()
                    },
                    BackgroundColor(ROW_TRACK_BG),
                    BorderColor::all(BORDER_COLOR),
                    children![
                        (
                            Pickable::IGNORE,
                            Text::new(energy_label.to_uppercase()),
                            TextFont {
                                font_size: FontSize::Px(11.0),
                                ..default()
                            },
                            TextColor(TEXT_MUTED),
                        ),
                        (
                            Pickable::IGNORE,
                            Text::new(format!("{energy_value:.1}")),
                            TextFont {
                                font_size: FontSize::Px(18.0),
                                ..default()
                            },
                            TextColor(TEXT_PRIMARY),
                        ),
                    ],
                ),
            ],
        ))
        .id();

    let card = commands
        .spawn((
            Name::new("Benchmark Summary Header Card"),
            Pickable::IGNORE,
            Node {
                width: Val::Percent(100.0),
                flex_shrink: 0.0,
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                padding: UiRect::axes(Val::Px(16.0), Val::Px(12.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(10.0)),
                ..default()
            },
            BackgroundColor(CARD_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();

    commands
        .entity(card)
        .add_children(&[left_group, metrics_group]);
    card
}

fn spawn_matrix_card(
    commands: &mut Commands,
    difficulty: &BenchmarkDifficulty,
    eval: &DifficultyEvaluation,
    catalog: Option<&ScenarioCatalog>,
    workshop: Option<&SteamWorkshopState>,
    initial_scroll_y: f32,
) -> Entity {
    let matrix_card = commands
        .spawn((
            Name::new("Benchmark Matrix Card"),
            Node {
                width: Val::Percent(100.0),
                flex_grow: 1.0,
                min_height: Val::Px(0.0),
                flex_direction: FlexDirection::Column,
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(10.0)),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(CARD_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();

    // Sticky column header row
    let header_row = spawn_column_header_row(commands, difficulty);

    // Scrollable matrix body
    let scroll_body = commands
        .spawn((
            Name::new("Benchmark Scrollable Matrix"),
            BenchmarkScrollMatrix,
            ScrollPosition(Vec2::new(0.0, initial_scroll_y)),
            Node {
                width: Val::Percent(100.0),
                flex_grow: 1.0,
                min_height: Val::Px(0.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(8.0),
                padding: UiRect::all(Val::Px(10.0)),
                overflow: Overflow::scroll_y(),
                ..default()
            },
        ))
        .id();

    let mut category_nodes = Vec::with_capacity(difficulty.categories.len());

    for (cat_idx, cat_def) in difficulty.categories.iter().enumerate() {
        let Some(cat_eval) = eval.categories.get(cat_idx) else {
            continue;
        };
        let cat_color = cat_def
            .color
            .as_deref()
            .map(|c| parse_hex_color(c, ACCENT_PURPLE))
            .unwrap_or(ACCENT_PURPLE);

        let cat_section = commands
            .spawn((
                Name::new(format!("Category Section: {}", cat_def.name)),
                Node {
                    width: Val::Percent(100.0),
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Column,
                    border: UiRect::all(Val::Px(1.0)),
                    border_radius: BorderRadius::all(Val::Px(8.0)),
                    overflow: Overflow::clip(),
                    ..default()
                },
                BackgroundColor(CARD_BG),
                BorderColor::all(BORDER_COLOR),
            ))
            .id();

        let mut cat_children = Vec::with_capacity(cat_def.subcategories.len() + 1);

        // Category Header Banner
        let cat_header = commands
            .spawn((
                Name::new(format!("Category Header: {}", cat_def.name)),
                Pickable::IGNORE,
                Node {
                    width: Val::Percent(100.0),
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: Val::Px(10.0),
                    padding: UiRect::axes(Val::Px(12.0), Val::Px(6.0)),
                    border: UiRect::bottom(Val::Px(1.0)),
                    ..default()
                },
                BackgroundColor(ELEVATED_BG),
                BorderColor::all(BORDER_COLOR),
                children![
                    (
                        Pickable::IGNORE,
                        Node {
                            width: Val::Px(4.0),
                            height: Val::Px(14.0),
                            border_radius: BorderRadius::all(Val::Px(2.0)),
                            ..default()
                        },
                        BackgroundColor(cat_color),
                    ),
                    (
                        Pickable::IGNORE,
                        Text::new(cat_def.name.to_uppercase()),
                        TextFont {
                            font_size: FontSize::Px(13.0),
                            ..default()
                        },
                        TextColor(TEXT_PRIMARY),
                    ),
                ],
            ))
            .id();
        cat_children.push(cat_header);

        for (sub_idx, sub_def) in cat_def.subcategories.iter().enumerate() {
            let Some(sub_eval) = cat_eval.subcategories.get(sub_idx) else {
                continue;
            };
            let sub_color = sub_def
                .color
                .as_deref()
                .map(|c| parse_hex_color(c, cat_color))
                .unwrap_or(cat_color);

            let is_last_sub = sub_idx + 1 == cat_def.subcategories.len();
            let sub_group = commands
                .spawn((
                    Name::new(format!("Subcategory Group: {}", sub_def.name)),
                    Node {
                        width: Val::Percent(100.0),
                        flex_shrink: 0.0,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Stretch,
                        border: if is_last_sub {
                            UiRect::ZERO
                        } else {
                            UiRect::bottom(Val::Px(1.0))
                        },
                        ..default()
                    },
                    BorderColor::all(BORDER_COLOR),
                ))
                .id();

            let sub_label = if sub_def.name.trim().is_empty() {
                cat_def.name.to_uppercase()
            } else {
                sub_def.name.to_uppercase()
            };

            let sub_badge = commands
                .spawn((
                    Name::new(format!("Subcategory Badge: {sub_label}")),
                    Pickable::IGNORE,
                    Node {
                        width: Val::Px(SUBCAT_COL_WIDTH_PX),
                        flex_shrink: 0.0,
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: Val::Px(6.0),
                        padding: UiRect::axes(Val::Px(8.0), Val::Px(6.0)),
                        border: UiRect::right(Val::Px(1.0)),
                        ..default()
                    },
                    BackgroundColor(color_with_alpha(sub_color, 0.14)),
                    BorderColor::all(BORDER_COLOR),
                    children![
                        (
                            Pickable::IGNORE,
                            Node {
                                width: Val::Px(3.0),
                                height: Val::Percent(70.0),
                                border_radius: BorderRadius::all(Val::Px(2.0)),
                                ..default()
                            },
                            BackgroundColor(sub_color),
                        ),
                        (
                            Pickable::IGNORE,
                            Text::new(sub_label),
                            TextFont {
                                font_size: FontSize::Px(11.0),
                                ..default()
                            },
                            TextColor(TEXT_PRIMARY),
                        ),
                    ],
                ))
                .id();

            let scen_col = commands
                .spawn((
                    Name::new("Subcategory Scenarios Column"),
                    Node {
                        flex_grow: 1.0,
                        min_width: Val::Px(0.0),
                        flex_direction: FlexDirection::Column,
                        ..default()
                    },
                ))
                .id();

            let mut scen_rows = Vec::with_capacity(sub_def.scenarios.len());
            for (s_idx, scen_def) in sub_def.scenarios.iter().enumerate() {
                let Some(scen_prog) = sub_eval.scenarios.get(s_idx) else {
                    continue;
                };
                let is_last_scen = s_idx + 1 == sub_def.scenarios.len();
                let is_installed = catalog.is_some_and(|cat| cat.contains(&scen_def.name));
                let steam_connected = workshop.is_some_and(SteamWorkshopState::is_connected);
                let download_state = workshop
                    .map(|ws| ws.state_for(&scen_def.name))
                    .unwrap_or(ScenarioDownloadState::Idle);
                let row = spawn_scenario_row(
                    commands,
                    &scen_def.name,
                    &scen_def.thresholds,
                    scen_prog,
                    is_installed,
                    steam_connected,
                    &download_state,
                    !is_last_scen,
                );
                scen_rows.push(row);
            }

            commands.entity(scen_col).add_children(&scen_rows);
            commands
                .entity(sub_group)
                .add_children(&[sub_badge, scen_col]);
            cat_children.push(sub_group);
        }

        commands.entity(cat_section).add_children(&cat_children);
        category_nodes.push(cat_section);
    }

    commands.entity(scroll_body).add_children(&category_nodes);
    commands
        .entity(matrix_card)
        .add_children(&[header_row, scroll_body]);
    matrix_card
}

fn spawn_column_header_row(commands: &mut Commands, difficulty: &BenchmarkDifficulty) -> Entity {
    let header = commands
        .spawn((
            Name::new("Benchmark Column Header Row"),
            Pickable::IGNORE,
            Node {
                width: Val::Percent(100.0),
                flex_shrink: 0.0,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                padding: UiRect {
                    left: Val::Px(11.0),
                    right: Val::Px(11.0),
                    top: Val::Px(8.0),
                    bottom: Val::Px(8.0),
                },
                border: UiRect::bottom(Val::Px(1.0)),
                ..default()
            },
            BackgroundColor(ELEVATED_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();

    let mut cols = Vec::with_capacity(5);

    // Subcategory spacer
    cols.push(
        commands
            .spawn((
                Pickable::IGNORE,
                Node {
                    width: Val::Px(SUBCAT_COL_WIDTH_PX),
                    flex_shrink: 0.0,
                    padding: UiRect::left(Val::Px(8.0)),
                    ..default()
                },
                children![(
                    Pickable::IGNORE,
                    Text::new("GROUP"),
                    TextFont {
                        font_size: FontSize::Px(11.0),
                        ..default()
                    },
                    TextColor(TEXT_MUTED),
                )],
            ))
            .id(),
    );

    // SCENARIO header
    cols.push(
        commands
            .spawn((
                Pickable::IGNORE,
                Node {
                    width: Val::Px(SCENARIO_COL_WIDTH_PX),
                    flex_shrink: 0.0,
                    padding: UiRect::left(Val::Px(10.0)),
                    ..default()
                },
                children![(
                    Pickable::IGNORE,
                    Text::new("SCENARIO"),
                    TextFont {
                        font_size: FontSize::Px(11.0),
                        ..default()
                    },
                    TextColor(TEXT_SECONDARY),
                )],
            ))
            .id(),
    );

    // SCORE header
    cols.push(
        commands
            .spawn((
                Pickable::IGNORE,
                Node {
                    width: Val::Px(SCORE_COL_WIDTH_PX),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::FlexEnd,
                    padding: UiRect::right(Val::Px(10.0)),
                    ..default()
                },
                children![(
                    Pickable::IGNORE,
                    Text::new("SCORE"),
                    TextFont {
                        font_size: FontSize::Px(11.0),
                        ..default()
                    },
                    TextColor(TEXT_SECONDARY),
                )],
            ))
            .id(),
    );

    // % header
    cols.push(
        commands
            .spawn((
                Pickable::IGNORE,
                Node {
                    width: Val::Px(PERCENT_COL_WIDTH_PX),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::FlexEnd,
                    padding: UiRect::right(Val::Px(10.0)),
                    ..default()
                },
                children![(
                    Pickable::IGNORE,
                    Text::new("%"),
                    TextFont {
                        font_size: FontSize::Px(11.0),
                        ..default()
                    },
                    TextColor(TEXT_SECONDARY),
                )],
            ))
            .id(),
    );

    // Rank column headers
    let ranks_row = commands
        .spawn((
            Name::new("Rank Tier Header Columns"),
            Pickable::IGNORE,
            Node {
                flex_grow: 1.0,
                min_width: Val::Px(0.0),
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                ..default()
            },
        ))
        .id();

    let mut rank_headers = Vec::with_capacity(difficulty.ranks.len());
    for tier in &difficulty.ranks {
        let tier_color = parse_hex_color(&tier.color, TEXT_PRIMARY);
        let cell = commands
            .spawn((
                Pickable::IGNORE,
                Node {
                    flex_grow: 1.0,
                    flex_basis: Val::Px(0.0),
                    min_width: Val::Px(0.0),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    padding: UiRect::axes(Val::Px(2.0), Val::Px(3.0)),
                    border: UiRect::bottom(Val::Px(2.0)),
                    ..default()
                },
                BorderColor::all(color_with_alpha(tier_color, 0.75)),
                children![(
                    Pickable::IGNORE,
                    Text::new(tier.name.to_uppercase()),
                    TextFont {
                        font_size: FontSize::Px(11.0),
                        ..default()
                    },
                    TextColor(tier_color),
                )],
            ))
            .id();
        rank_headers.push(cell);
    }
    commands.entity(ranks_row).add_children(&rank_headers);
    cols.push(ranks_row);

    commands.entity(header).add_children(&cols);
    header
}

#[allow(clippy::too_many_arguments)]
fn spawn_scenario_row(
    commands: &mut Commands,
    scenario_name: &str,
    thresholds: &[f32],
    progress: &crate::benchmarks::ScenarioProgress,
    is_installed: bool,
    steam_connected: bool,
    download_state: &ScenarioDownloadState,
    show_bottom_border: bool,
) -> Entity {
    let row = commands
        .spawn((
            Name::new(format!("Scenario Row: {scenario_name}")),
            Node {
                width: Val::Percent(100.0),
                min_height: Val::Px(36.0),
                flex_shrink: 0.0,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                padding: UiRect::axes(Val::Px(0.0), Val::Px(3.0)),
                border: if show_bottom_border {
                    UiRect::bottom(Val::Px(1.0))
                } else {
                    UiRect::ZERO
                },
                ..default()
            },
            BackgroundColor(CARD_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();

    // Column 1: Action button (Play / Download / Steam Offline) + scenario name
    let scen_cell = commands
        .spawn((Node {
            width: Val::Px(SCENARIO_COL_WIDTH_PX),
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: Val::Px(8.0),
            padding: UiRect::axes(Val::Px(10.0), Val::Px(0.0)),
            overflow: Overflow::clip(),
            ..default()
        },))
        .id();

    let play_btn = if is_installed {
        commands
            .spawn((
                Name::new(format!("Play Scenario: {scenario_name}")),
                BenchmarkPlayButton {
                    scenario_name: scenario_name.to_string(),
                },
                Node {
                    min_width: Val::Px(26.0),
                    height: Val::Px(22.0),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    padding: UiRect::axes(Val::Px(6.0), Val::Px(0.0)),
                    border: UiRect::all(Val::Px(1.0)),
                    border_radius: BorderRadius::all(Val::Px(4.0)),
                    ..default()
                },
                BackgroundColor(PLAY_BTN_BG),
                BorderColor::all(ACCENT_PURPLE),
                children![(
                    Pickable::IGNORE,
                    Text::new(">"),
                    TextFont {
                        font_size: FontSize::Px(13.0),
                        ..default()
                    },
                    TextColor(TEXT_PRIMARY),
                )],
            ))
            .id()
    } else if steam_connected {
        let (label, bg, border, fg) = format_download_button_state(download_state);
        commands
            .spawn((
                Name::new(format!("Download Scenario: {scenario_name}")),
                BenchmarkDownloadButton {
                    scenario_name: scenario_name.to_string(),
                },
                Node {
                    min_width: Val::Px(34.0),
                    height: Val::Px(22.0),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    padding: UiRect::axes(Val::Px(6.0), Val::Px(0.0)),
                    border: UiRect::all(Val::Px(1.0)),
                    border_radius: BorderRadius::all(Val::Px(4.0)),
                    ..default()
                },
                BackgroundColor(bg),
                BorderColor::all(border),
                children![(
                    BenchmarkDownloadButtonLabel {
                        scenario_name: scenario_name.to_string(),
                    },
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
    } else {
        commands
            .spawn((
                Name::new(format!("Offline Scenario: {scenario_name}")),
                BenchmarkOfflineButton {
                    scenario_name: scenario_name.to_string(),
                },
                Node {
                    height: Val::Px(22.0),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    padding: UiRect::axes(Val::Px(6.0), Val::Px(0.0)),
                    border: UiRect::all(Val::Px(1.0)),
                    border_radius: BorderRadius::all(Val::Px(4.0)),
                    ..default()
                },
                BackgroundColor(PLAY_BTN_DISABLED_BG),
                BorderColor::all(BORDER_COLOR),
                children![(
                    Pickable::IGNORE,
                    Text::new("Steam Offline"),
                    TextFont {
                        font_size: FontSize::Px(10.0),
                        ..default()
                    },
                    TextColor(TEXT_MUTED),
                )],
            ))
            .id()
    };

    let scen_label = commands
        .spawn((
            Pickable::IGNORE,
            Text::new(scenario_name.to_string()),
            TextFont {
                font_size: FontSize::Px(13.0),
                ..default()
            },
            TextColor(if is_installed {
                TEXT_PRIMARY
            } else {
                TEXT_SECONDARY
            }),
        ))
        .id();
    commands
        .entity(scen_cell)
        .add_children(&[play_btn, scen_label]);

    // Column 2: Player PB Score
    let has_score = progress.score > 0.0;
    let score_str = if has_score {
        format_with_commas(progress.score)
    } else {
        "--".to_string()
    };
    let score_color = if progress.base_rank > 0 {
        parse_hex_color(&progress.rank_color, TEXT_PRIMARY)
    } else if has_score {
        TEXT_PRIMARY
    } else {
        TEXT_MUTED
    };

    let score_cell = commands
        .spawn((
            Pickable::IGNORE,
            Node {
                width: Val::Px(SCORE_COL_WIDTH_PX),
                flex_shrink: 0.0,
                justify_content: JustifyContent::FlexEnd,
                align_items: AlignItems::Center,
                padding: UiRect::right(Val::Px(10.0)),
                ..default()
            },
            children![(
                Pickable::IGNORE,
                Text::new(score_str),
                TextFont {
                    font_size: FontSize::Px(13.0),
                    ..default()
                },
                TextColor(score_color),
            )],
        ))
        .id();

    // Column 3: Completion %
    let pct = scenario_completion_percent(&progress.column_fills);
    let pct_str = if has_score {
        format!("{pct:.0}%")
    } else {
        "--".to_string()
    };
    let pct_cell = commands
        .spawn((
            Pickable::IGNORE,
            Node {
                width: Val::Px(PERCENT_COL_WIDTH_PX),
                flex_shrink: 0.0,
                justify_content: JustifyContent::FlexEnd,
                align_items: AlignItems::Center,
                padding: UiRect::right(Val::Px(10.0)),
                ..default()
            },
            children![(
                Pickable::IGNORE,
                Text::new(pct_str),
                TextFont {
                    font_size: FontSize::Px(12.0),
                    ..default()
                },
                TextColor(if has_score {
                    ACCENT_BADGE_PURPLE
                } else {
                    TEXT_MUTED
                }),
            )],
        ))
        .id();

    // Column 4: Threshold cells layered over continuous horizontal purple progress bar
    let bar_container = commands
        .spawn((
            Name::new("Threshold Progress Bar Container"),
            Pickable::IGNORE,
            Node {
                flex_grow: 1.0,
                min_width: Val::Px(0.0),
                height: Val::Px(28.0),
                position_type: PositionType::Relative,
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(4.0)),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(ROW_TRACK_BG),
            BorderColor::all(BORDER_COLOR),
        ))
        .id();

    let mut bar_children = Vec::with_capacity(2);

    if pct > 0.0 {
        let fill_color = if progress.base_rank > 0 {
            let rank_tint = parse_hex_color(&progress.rank_color, ACCENT_PURPLE);
            // Blend EVXL purple fill with subtle achieved rank tint while keeping purple identity
            let _ = rank_tint;
            PROGRESS_FILL_BG
        } else {
            PROGRESS_FILL_BG
        };
        let fill_bar = commands
            .spawn((
                Name::new("Continuous Progress Fill"),
                Pickable::IGNORE,
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(0.0),
                    top: Val::Px(0.0),
                    bottom: Val::Px(0.0),
                    width: Val::Percent(pct),
                    border: if pct < 99.9 {
                        UiRect::right(Val::Px(2.0))
                    } else {
                        UiRect::ZERO
                    },
                    ..default()
                },
                BackgroundColor(fill_color),
                BorderColor::all(ACCENT_PURPLE_BRIGHT),
            ))
            .id();
        bar_children.push(fill_bar);
    }

    let cells_layer = commands
        .spawn((
            Name::new("Threshold Cells Layer"),
            Pickable::IGNORE,
            Node {
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                ..default()
            },
        ))
        .id();

    let mut threshold_cells = Vec::with_capacity(thresholds.len());
    for (idx, &threshold) in thresholds.iter().enumerate() {
        let is_last = idx + 1 == thresholds.len();
        let achieved = progress.column_fills.get(idx).copied().unwrap_or(0.0) >= 1.0 - 1e-4;
        let cell = commands
            .spawn((
                Pickable::IGNORE,
                Node {
                    flex_grow: 1.0,
                    flex_basis: Val::Px(0.0),
                    min_width: Val::Px(0.0),
                    height: Val::Percent(100.0),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border: if is_last {
                        UiRect::ZERO
                    } else {
                        UiRect::right(Val::Px(1.0))
                    },
                    ..default()
                },
                BorderColor::all(color_with_alpha(BORDER_COLOR, 0.7)),
                children![(
                    Pickable::IGNORE,
                    Text::new(format_with_commas(threshold)),
                    TextFont {
                        font_size: FontSize::Px(12.0),
                        ..default()
                    },
                    TextColor(if achieved {
                        TEXT_PRIMARY
                    } else {
                        TEXT_SECONDARY
                    }),
                )],
            ))
            .id();
        threshold_cells.push(cell);
    }
    commands.entity(cells_layer).add_children(&threshold_cells);
    bar_children.push(cells_layer);
    commands.entity(bar_container).add_children(&bar_children);

    commands
        .entity(row)
        .add_children(&[scen_cell, score_cell, pct_cell, bar_container]);
    row
}

fn scroll_benchmark_matrix(
    ui_state: Res<BenchmarkUiState>,
    mut wheel_messages: MessageReader<MouseWheel>,
    mut scroll_query: Query<&mut ScrollPosition, With<BenchmarkScrollMatrix>>,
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

fn on_pack_tab_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<BenchmarkUiState>,
    tabs: Query<&PackTabButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    if let Ok(tab) = tabs.get(event.entity)
        && ui_state.selected_pack_index != tab.pack_index
    {
        ui_state.selected_pack_index = tab.pack_index;
        ui_state.selected_difficulty_index = 0;
        ui_state.dirty = true;
        ui_state.reset_scroll = true;
    }
}

fn on_pack_tab_enter(
    event: On<PointerEnter>,
    ui_state: Res<BenchmarkUiState>,
    mut tabs: Query<(&PackTabButton, &mut BackgroundColor)>,
) {
    if let Ok((tab, mut bg)) = tabs.get_mut(event.entity)
        && tab.pack_index != ui_state.selected_pack_index
    {
        *bg = BackgroundColor(TAB_HOVER_BG);
    }
}

fn on_pack_tab_leave(
    event: On<PointerLeave>,
    ui_state: Res<BenchmarkUiState>,
    mut tabs: Query<(&PackTabButton, &mut BackgroundColor)>,
) {
    if let Ok((tab, mut bg)) = tabs.get_mut(event.entity)
        && tab.pack_index != ui_state.selected_pack_index
    {
        *bg = BackgroundColor(TAB_INACTIVE_BG);
    }
}

fn on_difficulty_tab_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<BenchmarkUiState>,
    tabs: Query<&DifficultyTabButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    if let Ok(tab) = tabs.get(event.entity)
        && ui_state.selected_difficulty_index != tab.difficulty_index
    {
        ui_state.selected_difficulty_index = tab.difficulty_index;
        ui_state.dirty = true;
        ui_state.reset_scroll = true;
    }
}

fn on_difficulty_tab_enter(
    event: On<PointerEnter>,
    ui_state: Res<BenchmarkUiState>,
    mut tabs: Query<(&DifficultyTabButton, &mut BackgroundColor)>,
) {
    if let Ok((tab, mut bg)) = tabs.get_mut(event.entity)
        && tab.difficulty_index != ui_state.selected_difficulty_index
    {
        *bg = BackgroundColor(TAB_HOVER_BG);
    }
}

fn on_difficulty_tab_leave(
    event: On<PointerLeave>,
    ui_state: Res<BenchmarkUiState>,
    mut tabs: Query<(&DifficultyTabButton, &mut BackgroundColor)>,
) {
    if let Ok((tab, mut bg)) = tabs.get_mut(event.entity)
        && tab.difficulty_index != ui_state.selected_difficulty_index
    {
        *bg = BackgroundColor(TAB_INACTIVE_BG);
    }
}

fn update_download_button_indicators(
    mut ui_state: ResMut<BenchmarkUiState>,
    workshop: Option<Res<SteamWorkshopState>>,
    catalog: Option<Res<ScenarioCatalog>>,
    mut buttons: Query<(
        &BenchmarkDownloadButton,
        &mut BackgroundColor,
        &mut BorderColor,
    )>,
    mut labels: Query<(&BenchmarkDownloadButtonLabel, &mut Text, &mut TextColor)>,
) {
    if !ui_state.open {
        return;
    }
    let Some(ws) = workshop.as_deref() else {
        return;
    };
    if ws.ui_revision() == ui_state.last_workshop_revision {
        return;
    }
    ui_state.last_workshop_revision = ws.ui_revision();

    let mut needs_rebuild = false;
    for (btn, mut bg, mut border) in &mut buttons {
        if catalog
            .as_deref()
            .is_some_and(|cat| cat.contains(&btn.scenario_name))
        {
            needs_rebuild = true;
            continue;
        }
        let state = ws.state_for(&btn.scenario_name);
        if matches!(state, ScenarioDownloadState::Ready(_)) {
            needs_rebuild = true;
        }
        let (_, new_bg, new_border, _) = format_download_button_state(&state);
        *bg = BackgroundColor(new_bg);
        *border = BorderColor::all(new_border);
    }

    for (lbl, mut text, mut color) in &mut labels {
        let state = ws.state_for(&lbl.scenario_name);
        let (new_label, _, _, new_fg) = format_download_button_state(&state);
        if text.0 != new_label {
            text.0 = new_label;
        }
        color.0 = new_fg;
    }

    if needs_rebuild {
        ui_state.dirty = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn on_play_button_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<BenchmarkUiState>,
    catalog: Res<ScenarioCatalog>,
    mut active_scenario: ResMut<LoadedScenario>,
    mut scenario_changed: MessageWriter<ScenarioChanged>,
    mut cursor_options: Single<&mut CursorOptions, With<PrimaryWindow>>,
    mut overlay: Single<(&mut Node, &mut Visibility), With<BenchmarkOverlayRoot>>,
    mut tooltip: Option<Single<(&mut Text, &mut TextColor), With<BenchmarkFooterTooltipText>>>,
    buttons: Query<&BenchmarkPlayButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };

    match catalog.load_by_name(&btn.scenario_name) {
        Ok(selected) => {
            *active_scenario = selected;
            scenario_changed.write(ScenarioChanged);

            let (node, vis) = &mut *overlay;
            set_benchmark_overlay_open(false, &mut ui_state, node, vis, &mut cursor_options, true);
        }
        Err(err) => {
            warn!("Failed to load scenario '{}': {err}", btn.scenario_name);
            if let Some(ref mut tip) = tooltip {
                tip.0.0 = format!("Failed to load '{}': {err}", btn.scenario_name);
                tip.1.0 = DOWNLOAD_FAILED_BORDER;
            }
        }
    }
}

fn on_play_button_enter(
    event: On<PointerEnter>,
    mut buttons: Query<&mut BackgroundColor, With<BenchmarkPlayButton>>,
) {
    if let Ok(mut bg) = buttons.get_mut(event.entity) {
        *bg = BackgroundColor(PLAY_BTN_HOVER_BG);
    }
}

fn on_play_button_leave(
    event: On<PointerLeave>,
    mut buttons: Query<&mut BackgroundColor, With<BenchmarkPlayButton>>,
) {
    if let Ok(mut bg) = buttons.get_mut(event.entity) {
        *bg = BackgroundColor(PLAY_BTN_BG);
    }
}

fn on_download_button_click(
    event: On<PointerClick>,
    ui_state: Res<BenchmarkUiState>,
    mut workshop: Option<ResMut<SteamWorkshopState>>,
    buttons: Query<&BenchmarkDownloadButton>,
    mut tooltip: Option<Single<(&mut Text, &mut TextColor), With<BenchmarkFooterTooltipText>>>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    let Some(ws) = workshop.as_deref_mut() else {
        return;
    };

    if ws.request_scenario_download(&btn.scenario_name)
        && let Some(ref mut tip) = tooltip
    {
        tip.0.0 = format!(
            "Searching Steam Workshop for '{}' — will launch automatically when ready.",
            btn.scenario_name
        );
        tip.1.0 = DOWNLOAD_BTN_BORDER;
    }
}

fn on_download_button_enter(
    event: On<PointerEnter>,
    workshop: Option<Res<SteamWorkshopState>>,
    mut buttons: Query<(&BenchmarkDownloadButton, &mut BackgroundColor)>,
    mut tooltip: Single<(&mut Text, &mut TextColor), With<BenchmarkFooterTooltipText>>,
) {
    if let Ok((btn, mut bg)) = buttons.get_mut(event.entity) {
        let state = workshop
            .as_deref()
            .map(|ws| ws.state_for(&btn.scenario_name))
            .unwrap_or(ScenarioDownloadState::Idle);
        if matches!(state, ScenarioDownloadState::Idle) {
            *bg = BackgroundColor(DOWNLOAD_BTN_HOVER_BG);
        }
        tooltip.0.0 = match state {
            ScenarioDownloadState::Idle => format!(
                "Click to download '{}' from Steam Workshop in the background.",
                btn.scenario_name
            ),
            ScenarioDownloadState::Searching => {
                format!("Searching Steam Workshop for '{}'...", btn.scenario_name)
            }
            ScenarioDownloadState::Downloading { .. } => {
                let pct_str = state
                    .progress_percent()
                    .map(|p| format!(" ({p}%)"))
                    .unwrap_or_default();
                format!(
                    "Downloading '{}'{pct_str} via Steam Workshop...",
                    btn.scenario_name
                )
            }
            ScenarioDownloadState::Ready(_) => {
                format!("'{}' is ready to play.", btn.scenario_name)
            }
            ScenarioDownloadState::Failed(reason) => {
                format!("Workshop download failed ({reason}) — click to retry.")
            }
        };
        tooltip.1.0 = DOWNLOAD_BTN_BORDER;
    }
}

fn on_download_button_leave(
    event: On<PointerLeave>,
    workshop: Option<Res<SteamWorkshopState>>,
    mut buttons: Query<(&BenchmarkDownloadButton, &mut BackgroundColor)>,
    mut tooltip: Single<(&mut Text, &mut TextColor), With<BenchmarkFooterTooltipText>>,
) {
    if let Ok((btn, mut bg)) = buttons.get_mut(event.entity) {
        let state = workshop
            .as_deref()
            .map(|ws| ws.state_for(&btn.scenario_name))
            .unwrap_or(ScenarioDownloadState::Idle);
        let (_, base_bg, _, _) = format_download_button_state(&state);
        *bg = BackgroundColor(base_bg);
        tooltip.0.0 = DEFAULT_FOOTER_HINT.to_string();
        tooltip.1.0 = TEXT_SECONDARY;
    }
}

fn on_offline_button_enter(
    event: On<PointerEnter>,
    buttons: Query<&BenchmarkOfflineButton>,
    mut tooltip: Single<(&mut Text, &mut TextColor), With<BenchmarkFooterTooltipText>>,
) {
    if let Ok(btn) = buttons.get(event.entity) {
        tooltip.0.0 = format!(
            "Steam Offline: start Steam (owning KovaaK's) for background Workshop downloads, or add '{}.sce' into test_scenarios/.",
            btn.scenario_name
        );
        tooltip.1.0 = parse_hex_color(UNRANKED_COLOR, TEXT_SECONDARY);
    }
}

fn on_offline_button_leave(
    event: On<PointerLeave>,
    buttons: Query<&BenchmarkOfflineButton>,
    mut tooltip: Single<(&mut Text, &mut TextColor), With<BenchmarkFooterTooltipText>>,
) {
    if buttons.get(event.entity).is_ok() {
        tooltip.0.0 = DEFAULT_FOOTER_HINT.to_string();
        tooltip.1.0 = TEXT_SECONDARY;
    }
}

fn on_theme_cycle_click(
    event: On<PointerClick>,
    mut ui_state: ResMut<BenchmarkUiState>,
    mut theme_registry: Option<ResMut<ThemeRegistry>>,
    mut theme_changed: MessageWriter<ThemeChanged>,
    buttons: Query<&ThemeCycleButton>,
) {
    if !ui_state.open || event.button != PointerButton::Primary {
        return;
    }
    let Ok(btn) = buttons.get(event.entity) else {
        return;
    };
    let Some(ref mut registry) = theme_registry else {
        return;
    };
    let changed = if btn.delta < 0 {
        registry.cycle_prev()
    } else {
        registry.cycle_next()
    };
    if changed {
        theme_changed.write(ThemeChanged);
        ui_state.dirty = true;
    }
}

fn on_theme_cycle_enter(
    event: On<PointerEnter>,
    mut buttons: Query<&mut BackgroundColor, With<ThemeCycleButton>>,
    mut tooltip: Single<(&mut Text, &mut TextColor), With<BenchmarkFooterTooltipText>>,
) {
    if let Ok(mut bg) = buttons.get_mut(event.entity) {
        *bg = BackgroundColor(TAB_HOVER_BG);
        tooltip.0.0 =
            "Click to switch visual theme immediately (or press F2 during gameplay).".to_string();
        tooltip.1.0 = ACCENT_BADGE_PURPLE;
    }
}

fn on_theme_cycle_leave(
    event: On<PointerLeave>,
    mut buttons: Query<&mut BackgroundColor, With<ThemeCycleButton>>,
    mut tooltip: Single<(&mut Text, &mut TextColor), With<BenchmarkFooterTooltipText>>,
) {
    if let Ok(mut bg) = buttons.get_mut(event.entity) {
        *bg = BackgroundColor(TAB_INACTIVE_BG);
        tooltip.0.0 = DEFAULT_FOOTER_HINT.to_string();
        tooltip.1.0 = TEXT_SECONDARY;
    }
}

#[allow(clippy::too_many_arguments)]
fn on_open_settings_button_click(
    event: On<PointerClick>,
    mut benchmark_ui: ResMut<BenchmarkUiState>,
    mut settings_ui: Option<ResMut<SettingsUiState>>,
    mut cursor_options: Single<&mut CursorOptions, With<PrimaryWindow>>,
    mut benchmark_overlay: Single<
        (&mut Node, &mut Visibility),
        (With<BenchmarkOverlayRoot>, Without<SettingsOverlayRoot>),
    >,
    mut settings_overlay: Option<
        Single<
            (&mut Node, &mut Visibility),
            (With<SettingsOverlayRoot>, Without<BenchmarkOverlayRoot>),
        >,
    >,
    buttons: Query<&OpenSettingsButton>,
) {
    if !benchmark_ui.open || event.button != PointerButton::Primary {
        return;
    }
    if buttons.get(event.entity).is_err() {
        return;
    }

    let (b_node, b_vis) = &mut *benchmark_overlay;
    set_benchmark_overlay_open(
        false,
        &mut benchmark_ui,
        b_node,
        b_vis,
        &mut cursor_options,
        false,
    );

    if let Some(ref mut s_state) = settings_ui
        && let Some(ref mut s_ov) = settings_overlay
    {
        s_state.opened_from_benchmarks = true;
        let (s_node, s_vis) = &mut **s_ov;
        set_settings_overlay_open(
            true,
            s_state,
            s_node,
            s_vis,
            &mut cursor_options,
            false,
        );
    }
}

fn on_open_settings_button_enter(
    event: On<PointerEnter>,
    mut buttons: Query<&mut BackgroundColor, With<OpenSettingsButton>>,
    mut tooltip: Single<(&mut Text, &mut TextColor), With<BenchmarkFooterTooltipText>>,
) {
    if let Ok(mut bg) = buttons.get_mut(event.entity) {
        *bg = BackgroundColor(TAB_HOVER_BG);
        tooltip.0.0 =
            "Open Settings menu (crosshairs, sensitivity, FOV, theme, and FPS counter).".to_string();
        tooltip.1.0 = ACCENT_BADGE_PURPLE;
    }
}

fn on_open_settings_button_leave(
    event: On<PointerLeave>,
    mut buttons: Query<&mut BackgroundColor, With<OpenSettingsButton>>,
    mut tooltip: Single<(&mut Text, &mut TextColor), With<BenchmarkFooterTooltipText>>,
) {
    if let Ok(mut bg) = buttons.get_mut(event.entity) {
        *bg = BackgroundColor(TAB_INACTIVE_BG);
        tooltip.0.0 = DEFAULT_FOOTER_HINT.to_string();
        tooltip.1.0 = TEXT_SECONDARY;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::benchmarks::{BenchmarkPack, RankCalculation, evaluate_difficulty};
    use std::collections::HashMap;

    #[test]
    fn hex_color_parser_handles_valid_and_invalid_inputs() {
        let parsed = parse_hex_color("#b47ae8", Color::WHITE).to_srgba();
        assert!((parsed.red - 0xb4 as f32 / 255.0).abs() < 1e-4);
        assert!((parsed.green - 0x7a as f32 / 255.0).abs() < 1e-4);
        assert!((parsed.blue - 0xe8 as f32 / 255.0).abs() < 1e-4);

        let fallback = parse_hex_color("not-a-hex", Color::BLACK);
        assert_eq!(fallback, Color::BLACK);
    }

    #[test]
    fn format_with_commas_formats_integers_and_decimals_cleanly() {
        assert_eq!(format_with_commas(0.0), "0");
        assert_eq!(format_with_commas(85.0), "85");
        assert_eq!(format_with_commas(5500.0), "5,500");
        assert_eq!(format_with_commas(13600.0), "13,600");
        assert_eq!(format_with_commas(1234567.0), "1,234,567");
        assert_eq!(format_with_commas(1234.5), "1,234.5");
        assert_eq!(format_with_commas(f32::NAN), "--");
    }

    #[test]
    fn scenario_completion_percent_scales_continuously_across_columns() {
        assert!((scenario_completion_percent(&[0.0, 0.0, 0.0, 0.0]) - 0.0).abs() < 1e-4);
        assert!((scenario_completion_percent(&[1.0, 0.5, 0.0, 0.0]) - 37.5).abs() < 1e-4);
        assert!((scenario_completion_percent(&[1.0, 1.0, 1.0, 1.0]) - 100.0).abs() < 1e-4);
    }

    #[test]
    fn catalog_scenario_matching_handles_case_and_whitespace() {
        let mut catalog = ScenarioCatalog::default();
        catalog.register_path(
            "Pasu Voltaic Easy",
            std::path::PathBuf::from("test_scenarios/Pasu Voltaic Easy.sce"),
        );
        catalog.register_path(
            "Smoothsphere Viscose Easier",
            std::path::PathBuf::from("workshop/Smoothsphere Viscose Easier.sce"),
        );

        assert!(catalog.contains("pasu voltaic easy"));
        assert!(catalog.contains("  Smoothsphere   Viscose Easier.sce "));
        assert!(!catalog.contains("Nonexistent Scenario"));
    }

    #[test]
    fn download_button_state_formats_all_lifecycle_labels() {
        assert_eq!(format_download_button_state(&ScenarioDownloadState::Idle).0, "DL");
        assert_eq!(
            format_download_button_state(&ScenarioDownloadState::Searching).0,
            "Searching..."
        );
        assert_eq!(
            format_download_button_state(&ScenarioDownloadState::Downloading {
                id: 1,
                bytes_downloaded: 37,
                bytes_total: 100,
            })
            .0,
            "Downloading 37%"
        );
        assert_eq!(
            format_download_button_state(&ScenarioDownloadState::Ready(
                std::path::PathBuf::from("foo.sce")
            ))
            .0,
            "Ready"
        );
        assert_eq!(
            format_download_button_state(&ScenarioDownloadState::Failed("err".into())).0,
            "Retry"
        );
    }

    #[test]
    fn summary_metrics_compute_completion_and_volts_or_energy() {
        let pack =
            BenchmarkPack::load_from_file(&std::path::PathBuf::from("benchmarks/example.json"))
                .expect("load example.json");
        let diff = &pack.difficulties[0];
        let mut pbs = HashMap::new();
        pbs.insert("1w6ts reload".to_string(), 100.0); // Silver (2/3 columns)
        pbs.insert("Smoothbot Voltaic".to_string(), 3200.0); // Gold (3/3 columns)

        let basic_eval = evaluate_difficulty(RankCalculation::Basic, diff, &pbs);
        let (comp_pct, volts, label) = compute_summary_metrics(&basic_eval);
        assert_eq!(label, "Volts");
        assert!(comp_pct > 50.0 && comp_pct < 60.0);
        assert!(volts > 100.0);

        let harmonic_eval = evaluate_difficulty(RankCalculation::Harmonic, diff, &pbs);
        let (_, energy, h_label) = compute_summary_metrics(&harmonic_eval);
        assert_eq!(h_label, "Energy");
        assert!(energy > 200.0);
    }
}
