use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::picking::Pickable;
use bevy::picking::events::{PointerClick, PointerEnter, PointerLeave};
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};

use crate::map_loader::{
    ActiveMapBounds, reload_map_on_scenario_change, setup_map_for_initial_scenario,
};
use crate::sce_parser::{
    DEFAULT_SCENARIOS_DIR, HitboxShape, LoadedScenario, load_scenarios_from_dir,
};
use crate::scenario_runtime::{handle_reset, handle_shooting};

const NORMAL_BTN_COLOR: Color = Color::srgba(0.11, 0.14, 0.20, 0.92);
const HOVER_BTN_COLOR: Color = Color::srgba(0.19, 0.26, 0.38, 0.98);
const ACTIVE_BTN_COLOR: Color = Color::srgba(0.15, 0.36, 0.58, 0.98);
const ACTIVE_HOVER_BTN_COLOR: Color = Color::srgba(0.20, 0.44, 0.68, 1.0);
const SCROLL_LINE_HEIGHT_PX: f32 = 38.0;

/// Plugin managing the loaded `.sce` scenario catalog, active [`LoadedScenario`] resource,
/// and the `Tab`-toggled in-game scenario selector overlay UI.
pub struct ScenarioSelectorPlugin;

impl Plugin for ScenarioSelectorPlugin {
    fn build(&self, app: &mut App) {
        let mut scenarios = load_scenarios_from_dir(DEFAULT_SCENARIOS_DIR);
        if scenarios.is_empty() {
            scenarios.push(LoadedScenario::default_fallback());
        }
        let initial_scenario = scenarios[0].clone();

        app.insert_resource(ScenarioCatalog {
            scenarios,
            active_index: 0,
        })
        .insert_resource(initial_scenario)
        .init_resource::<ScenarioSelectorState>()
        .add_message::<ScenarioChanged>()
        .add_message::<MouseWheel>()
        .add_systems(
            Startup,
            setup_scenario_selector_ui.after(setup_map_for_initial_scenario),
        )
        .add_systems(
            Update,
            (toggle_scenario_selector, scroll_scenario_list)
                .chain()
                .after(handle_shooting)
                .before(handle_reset),
        )
        .add_systems(
            Update,
            update_scenario_debug_readout
                .after(reload_map_on_scenario_change)
                .before(handle_reset),
        )
        .add_observer(on_scenario_button_enter)
        .add_observer(on_scenario_button_leave)
        .add_observer(on_scenario_button_click);
    }
}

/// Message emitted whenever the user selects a scenario in the selector overlay.
#[derive(Message, Debug, Clone, Copy)]
pub struct ScenarioChanged;

/// Catalog of all scenarios loaded from `test_scenarios/` (or the built-in fallback).
#[derive(Resource, Debug, Clone)]
pub struct ScenarioCatalog {
    pub scenarios: Vec<LoadedScenario>,
    pub active_index: usize,
}

impl ScenarioCatalog {
    #[allow(dead_code)]
    pub fn active(&self) -> &LoadedScenario {
        self.scenarios
            .get(self.active_index)
            .unwrap_or(&self.scenarios[0])
    }
}

/// Tracks whether the `Tab` scenario selector overlay is currently open.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ScenarioSelectorState {
    pub open: bool,
}

#[derive(Component)]
struct ScenarioOverlayRoot;

#[derive(Component)]
pub(crate) struct ScenarioDebugReadoutText;

#[derive(Component)]
struct ScenarioScrollList;

#[derive(Component, Clone, Copy)]
struct ScenarioListButton {
    index: usize,
}

fn format_compact_f32(value: f32) -> String {
    if (value - value.round()).abs() < 1e-3 {
        format!("{:.0}", value.round())
    } else if (value * 100.0 - (value * 100.0).round()).abs() < 1e-2 {
        format!("{value:.2}")
    } else {
        format!("{value:.4}")
    }
}

/// Formats the active scenario's parsed stats (`Radius (cm)`, `Spawn Distance (m)`, `MaxHealth`,
/// `Damage`, `FireMode`) for the `Tab` scenario overlay debug readout bar.
pub fn format_scenario_debug_readout(
    scenario: &LoadedScenario,
    map_bounds: Option<&ActiveMapBounds>,
) -> String {
    let radius_str = match scenario.target.hitbox {
        HitboxShape::Sphere { radius } => format!(
            "{}cm ({radius:.2}m Sphere)",
            format_compact_f32(radius * 100.0)
        ),
        HitboxShape::Capsule {
            radius,
            half_length,
        } => format!(
            "{}cm ({radius:.2}m Capsule H:{}cm)",
            format_compact_f32(radius * 100.0),
            format_compact_f32((radius + half_length) * 200.0)
        ),
    };

    let spawn_dist_str = if let Some(bounds) = map_bounds {
        if (bounds.spawn_distance_max_m - bounds.spawn_distance_min_m).abs() > 0.5 {
            format!(
                "{:.1}-{:.1}m",
                bounds.spawn_distance_min_m, bounds.spawn_distance_max_m
            )
        } else {
            format!("{:.1}m", bounds.spawn_distance_avg_m)
        }
    } else {
        let fallback = ActiveMapBounds::default_graybox();
        format!("{:.1}m", fallback.spawn_distance_avg_m)
    };

    let health_str = if scenario.target.invincible {
        format!(
            "{} (Invincible)",
            format_compact_f32(scenario.target.max_health)
        )
    } else {
        format_compact_f32(scenario.target.max_health)
    };

    let damage_str = format_compact_f32(scenario.weapon.damage_per_shot);

    let fire_mode_str = if scenario.weapon.time_between_shots > 0.0 {
        format!(
            "{} ({:.3}s)",
            scenario.weapon.category.label(),
            scenario.weapon.time_between_shots
        )
    } else {
        scenario.weapon.category.label().to_string()
    };

    format!(
        "Active: {}  |  Radius: {}  |  Spawn Distance: {}  |  MaxHealth: {}  |  Damage: {}  |  FireMode: {}",
        scenario.name, radius_str, spawn_dist_str, health_str, damage_str, fire_mode_str
    )
}

fn setup_scenario_selector_ui(
    mut commands: Commands,
    catalog: Res<ScenarioCatalog>,
    active_scenario: Res<LoadedScenario>,
    map_bounds: Option<Res<ActiveMapBounds>>,
) {
    let scenario_count = catalog.scenarios.len();
    let active_index = catalog.active_index;

    let overlay_root = commands
        .spawn((
            Name::new("Scenario Selector Overlay"),
            ScenarioOverlayRoot,
            Visibility::Hidden,
            GlobalZIndex(50),
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                top: Val::Px(0.0),
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                display: Display::None,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(Color::srgba(0.02, 0.03, 0.06, 0.78)),
        ))
        .id();

    let modal = commands
        .spawn((
            Name::new("Scenario Selector Modal"),
            Node {
                width: Val::Px(900.0),
                max_width: Val::Percent(94.0),
                height: Val::Percent(78.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(12.0),
                padding: UiRect::all(Val::Px(20.0)),
                border: UiRect::all(Val::Px(1.5)),
                border_radius: BorderRadius::all(Val::Px(12.0)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.06, 0.08, 0.12, 0.96)),
            BorderColor::all(Color::srgba(0.28, 0.42, 0.62, 0.65)),
        ))
        .id();

    let header = commands
        .spawn((
            Name::new("Scenario Selector Header"),
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::SpaceBetween,
                align_items: AlignItems::Center,
                padding: UiRect::bottom(Val::Px(8.0)),
                border: UiRect::bottom(Val::Px(1.0)),
                ..default()
            },
            BorderColor::all(Color::srgba(0.25, 0.32, 0.44, 0.45)),
            children![
                (
                    Name::new("Scenario Selector Title"),
                    Text::new(format!("Scenarios ({scenario_count})")),
                    TextFont {
                        font_size: FontSize::Px(24.0),
                        ..default()
                    },
                    TextColor(Color::WHITE),
                ),
                (
                    Name::new("Scenario Selector Hint"),
                    Text::new("[Tab] Close  |  Scroll: Mouse Wheel"),
                    TextFont {
                        font_size: FontSize::Px(15.0),
                        ..default()
                    },
                    TextColor(Color::srgb(0.62, 0.74, 0.88)),
                ),
            ],
        ))
        .id();

    let debug_readout = commands
        .spawn((
            Name::new("Active Scenario Debug Readout"),
            Pickable::IGNORE,
            Node {
                width: Val::Percent(100.0),
                padding: UiRect::axes(Val::Px(12.0), Val::Px(8.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(6.0)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.09, 0.14, 0.21, 0.94)),
            BorderColor::all(Color::srgba(0.26, 0.46, 0.66, 0.55)),
            children![(
                Name::new("Active Scenario Debug Readout Text"),
                ScenarioDebugReadoutText,
                Pickable::IGNORE,
                Text::new(format_scenario_debug_readout(
                    &active_scenario,
                    map_bounds.as_deref()
                )),
                TextFont {
                    font_size: FontSize::Px(14.0),
                    ..default()
                },
                TextColor(Color::srgb(0.76, 0.90, 1.0)),
            )],
        ))
        .id();

    let list_container = commands
        .spawn((
            Name::new("Scenario Scroll List"),
            ScenarioScrollList,
            ScrollPosition::default(),
            Node {
                width: Val::Percent(100.0),
                flex_grow: 1.0,
                min_height: Val::Px(0.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(6.0),
                padding: UiRect::right(Val::Px(6.0)),
                overflow: Overflow::scroll_y(),
                ..default()
            },
        ))
        .id();

    let mut row_entities = Vec::with_capacity(scenario_count);
    for (idx, scenario) in catalog.scenarios.iter().enumerate() {
        let is_active = idx == active_index;
        let bg = if is_active {
            ACTIVE_BTN_COLOR
        } else {
            NORMAL_BTN_COLOR
        };
        let bot_label = if scenario.bot_count == 1 {
            "1 bot".to_string()
        } else {
            format!("{} bots", scenario.bot_count)
        };
        let meta = format!(
            "{} | {} | {:.0}s",
            scenario.weapon.category.label(),
            bot_label,
            scenario.time_limit
        );

        let row = commands
            .spawn((
                Name::new(format!("Scenario Button: {}", scenario.name)),
                ScenarioListButton { index: idx },
                Node {
                    width: Val::Percent(100.0),
                    min_height: Val::Px(40.0),
                    flex_shrink: 0.0,
                    flex_direction: FlexDirection::Row,
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    padding: UiRect::axes(Val::Px(14.0), Val::Px(9.0)),
                    border_radius: BorderRadius::all(Val::Px(6.0)),
                    ..default()
                },
                BackgroundColor(bg),
                children![
                    (
                        Pickable::IGNORE,
                        Text::new(scenario.name.clone()),
                        TextFont {
                            font_size: FontSize::Px(17.0),
                            ..default()
                        },
                        TextColor(Color::WHITE),
                    ),
                    (
                        Pickable::IGNORE,
                        Text::new(meta),
                        TextFont {
                            font_size: FontSize::Px(14.0),
                            ..default()
                        },
                        TextColor(Color::srgb(0.68, 0.80, 0.94)),
                    ),
                ],
            ))
            .id();
        row_entities.push(row);
    }

    commands.entity(list_container).add_children(&row_entities);
    commands
        .entity(modal)
        .add_children(&[header, debug_readout, list_container]);
    commands.entity(overlay_root).add_child(modal);
}

fn update_scenario_debug_readout(
    active_scenario: Res<LoadedScenario>,
    map_bounds: Option<Res<ActiveMapBounds>>,
    mut readout_text: Single<&mut Text, With<ScenarioDebugReadoutText>>,
) {
    let bounds_changed = map_bounds.as_ref().is_some_and(|m| m.is_changed());
    if !active_scenario.is_changed() && !bounds_changed {
        return;
    }

    readout_text.0 = format_scenario_debug_readout(&active_scenario, map_bounds.as_deref());
}

fn set_overlay_open(
    open: bool,
    selector_state: &mut ScenarioSelectorState,
    overlay_node: &mut Node,
    overlay_vis: &mut Visibility,
    cursor_options: &mut CursorOptions,
    lock_on_close: bool,
) {
    selector_state.open = open;
    if open {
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

fn toggle_scenario_selector(
    keys: Res<ButtonInput<KeyCode>>,
    mut selector_state: ResMut<ScenarioSelectorState>,
    mut cursor_options: Single<&mut CursorOptions, With<PrimaryWindow>>,
    mut overlay: Single<(&mut Node, &mut Visibility), With<ScenarioOverlayRoot>>,
) {
    if keys.just_pressed(KeyCode::Tab) {
        let next_open = !selector_state.open;
        let (node, vis) = &mut *overlay;
        set_overlay_open(
            next_open,
            &mut selector_state,
            node,
            vis,
            &mut cursor_options,
            true,
        );
    } else if selector_state.open && keys.just_pressed(KeyCode::Escape) {
        let (node, vis) = &mut *overlay;
        set_overlay_open(
            false,
            &mut selector_state,
            node,
            vis,
            &mut cursor_options,
            false,
        );
    }
}

fn scroll_scenario_list(
    selector_state: Res<ScenarioSelectorState>,
    mut wheel_messages: MessageReader<MouseWheel>,
    mut scroll_pos: Single<&mut ScrollPosition, With<ScenarioScrollList>>,
) {
    if !selector_state.open {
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
        scroll_pos.y = (scroll_pos.y + delta_y).max(0.0);
    }
}

fn on_scenario_button_enter(
    event: On<PointerEnter>,
    catalog: Res<ScenarioCatalog>,
    mut buttons: Query<(&ScenarioListButton, &mut BackgroundColor)>,
) {
    if let Ok((btn, mut bg)) = buttons.get_mut(event.entity) {
        let is_active = btn.index == catalog.active_index;
        *bg = BackgroundColor(if is_active {
            ACTIVE_HOVER_BTN_COLOR
        } else {
            HOVER_BTN_COLOR
        });
    }
}

fn on_scenario_button_leave(
    event: On<PointerLeave>,
    catalog: Res<ScenarioCatalog>,
    mut buttons: Query<(&ScenarioListButton, &mut BackgroundColor)>,
) {
    if let Ok((btn, mut bg)) = buttons.get_mut(event.entity) {
        let is_active = btn.index == catalog.active_index;
        *bg = BackgroundColor(if is_active {
            ACTIVE_BTN_COLOR
        } else {
            NORMAL_BTN_COLOR
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn on_scenario_button_click(
    event: On<PointerClick>,
    mut selector_state: ResMut<ScenarioSelectorState>,
    mut catalog: ResMut<ScenarioCatalog>,
    mut active_scenario: ResMut<LoadedScenario>,
    mut scenario_changed: MessageWriter<ScenarioChanged>,
    mut cursor_options: Single<&mut CursorOptions, With<PrimaryWindow>>,
    mut overlay: Single<(&mut Node, &mut Visibility), With<ScenarioOverlayRoot>>,
    mut buttons: Query<(&ScenarioListButton, &mut BackgroundColor)>,
) {
    if !selector_state.open || event.button != PointerButton::Primary {
        return;
    }

    let Ok((clicked_btn, _)) = buttons.get(event.entity) else {
        return;
    };
    let new_index = clicked_btn.index;

    if let Some(selected) = catalog.scenarios.get(new_index).cloned() {
        catalog.active_index = new_index;
        *active_scenario = selected;
        scenario_changed.write(ScenarioChanged);

        for (btn, mut bg) in &mut buttons {
            *bg = BackgroundColor(if btn.index == new_index {
                ACTIVE_BTN_COLOR
            } else {
                NORMAL_BTN_COLOR
            });
        }

        let (node, vis) = &mut *overlay;
        set_overlay_open(
            false,
            &mut selector_state,
            node,
            vis,
            &mut cursor_options,
            true,
        );
    }
}
