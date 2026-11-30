use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use bevy::prelude::*;

use crate::bot_movement::{CM_TO_METERS, DodgeProfile, UeCharacterMovement};
use crate::map_loader::{
    ParsedMap, extract_map_data_section, parse_embedded_map, ue4_cm_to_bevy_meters,
};
use crate::player_camera::CAMERA_EYE_HEIGHT;

/// Default scenario directory containing KovaaK's `.sce` files.
pub const DEFAULT_SCENARIOS_DIR: &str = "test_scenarios";

/// Ratio threshold below which a target hitbox is represented as a sphere instead of a capsule.
pub const SPHERE_HEIGHT_TO_RADIUS_THRESHOLD: f32 = 2.1;

/// Firing mode for a KovaaK's `[Weapon Profile]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WeaponCategory {
    #[default]
    SemiAuto,
    FullyAuto,
}

impl WeaponCategory {
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::SemiAuto => "SemiAuto",
            Self::FullyAuto => "FullyAuto",
        }
    }
}

/// Target collision and visual shape in Bevy world meters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HitboxShape {
    /// Sphere centered at `Transform::translation`.
    Sphere { radius: f32 },
    /// Vertical capsule along the world Y-axis centered at `Transform::translation`.
    ///
    /// Total height is `2.0 * (half_length + radius)`.
    Capsule { radius: f32, half_length: f32 },
}

impl HitboxShape {
    /// Constructs a [`HitboxShape`] from total height and radius (in meters).
    ///
    /// `MainBBHeight` is total height in cm, so capsule `half_length = (height * 0.5 - radius).max(0.0)`
    /// in meters. Uses a sphere when `height_m <= radius_m * 2.1`, otherwise a vertical capsule.
    pub fn from_dimensions_meters(radius_m: f32, height_m: f32) -> Self {
        let radius = radius_m.max(0.05);
        let height = height_m.max(radius * 2.0);
        if height <= radius * SPHERE_HEIGHT_TO_RADIUS_THRESHOLD + 1e-4 {
            Self::Sphere { radius }
        } else {
            let half_length = (height * 0.5 - radius).max(0.0);
            Self::Capsule {
                radius,
                half_length,
            }
        }
    }

    /// Horizontal bounding radius in meters.
    pub fn radius(self) -> f32 {
        match self {
            Self::Sphere { radius } | Self::Capsule { radius, .. } => radius,
        }
    }

    /// Vertical half-extent from center to bottom/top surface in meters.
    pub fn half_height(self) -> f32 {
        match self {
            Self::Sphere { radius } => radius,
            Self::Capsule {
                radius,
                half_length,
            } => radius + half_length,
        }
    }

    /// Total vertical height in meters.
    pub fn total_height(self) -> f32 {
        self.half_height() * 2.0
    }
}

/// Parsed player weapon parameters from a linked `[Weapon Profile]`.
#[derive(Debug, Clone, PartialEq)]
pub struct WeaponConfig {
    pub name: String,
    pub category: WeaponCategory,
    /// Minimum time between consecutive shots in seconds (`0.0` = uncapped for `SemiAuto`).
    pub time_between_shots: f32,
    /// Damage applied per hitscan shot.
    pub damage_per_shot: f32,
    /// Magazine capacity (`0` means infinite magazine / no reloading).
    pub magazine_max: u32,
    /// Ammo consumed per shot (`0` means shots do not consume magazine ammo).
    pub ammo_per_shot: u32,
    /// Rounds immediately refunded to the magazine on killing a target (`AmmoReloadedOnKill`).
    pub ammo_reloaded_on_kill: u32,
    /// Whether killing a target cancels an active reload (`CancelReloadOnKill`).
    pub cancel_reload_on_kill: bool,
    /// Reload duration in seconds when magazine empties.
    pub reload_time: f32,
}

impl Default for WeaponConfig {
    fn default() -> Self {
        Self {
            name: "Default SemiAuto".into(),
            category: WeaponCategory::SemiAuto,
            time_between_shots: 0.0,
            damage_per_shot: 100.0,
            magazine_max: 0,
            ammo_per_shot: 1,
            ammo_reloaded_on_kill: 0,
            cancel_reload_on_kill: false,
            reload_time: 0.5,
        }
    }
}

/// Scenario-level scoring weights.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScoringConfig {
    pub score_per_damage: f32,
    pub score_per_kill: f32,
    pub score_per_hit: f32,
}

impl Default for ScoringConfig {
    fn default() -> Self {
        Self {
            score_per_damage: 0.0,
            score_per_kill: 100.0,
            score_per_hit: 0.0,
        }
    }
}

/// Resolved primary target bot configuration (hitbox, health, physics, dodge, and spawn bounds).
#[derive(Debug, Clone, PartialEq)]
pub struct TargetBotConfig {
    pub name: String,
    pub hitbox: HitboxShape,
    /// Hitbox radius in Bevy meters (after applying `visual_scale`).
    pub radius_m: f32,
    /// Hitbox total height in Bevy meters (after applying `visual_scale`).
    pub height_m: f32,
    /// Scale multiplier parsed from `VisualScale` (defaults to `1.0`).
    pub visual_scale: f32,
    pub max_health: f32,
    pub invincible: bool,
    /// Health change per second (`> 0` regenerates after delay; `< 0` decays timed reflex targets).
    pub health_regen_per_sec: f32,
    /// Delay in seconds after taking damage before positive health regeneration resumes.
    pub health_regen_delay: f32,
    /// Authentic UE4 movement kinematics (in `cm`, `cm/s`, `cm/s²`).
    pub movement: UeCharacterMovement,
    /// Minimum vertical jump velocity in `cm/s`.
    pub jump_velocity_min: f32,
    /// Maximum vertical jump velocity in `cm/s`.
    pub jump_velocity_max: f32,
    /// Linked KovaaK's dodge AI profile.
    pub dodge: DodgeProfile,
    /// Whether `NoDodging=true` was set on the `[Bot Profile]`.
    pub no_dodging: bool,
    /// When `true`, targets float in 3D space without gravity or floor clamping.
    pub floating: bool,
    /// Minimum spawn offset converted from UE4 cm `(X_fwd, Y_right, Z_up)` to Bevy meters `(X_right, Y_up, -Z_fwd)`.
    pub spawn_offset_min: Vec3,
    /// Maximum spawn offset converted from UE4 cm `(X_fwd, Y_right, Z_up)` to Bevy meters `(X_right, Y_up, -Z_fwd)`.
    pub spawn_offset_max: Vec3,
    /// Optional minimum spawn distance in Bevy meters (`SpawnDistanceMin` converted from cm).
    pub spawn_distance_min_m: Option<f32>,
    /// Optional maximum spawn distance in Bevy meters (`SpawnDistanceMax` converted from cm).
    pub spawn_distance_max_m: Option<f32>,
}

impl Default for TargetBotConfig {
    fn default() -> Self {
        let hitbox = HitboxShape::Sphere { radius: 0.45 };
        Self {
            name: "Default Target".into(),
            hitbox,
            radius_m: 0.45,
            height_m: 0.90,
            visual_scale: 1.0,
            max_health: 100.0,
            invincible: false,
            health_regen_per_sec: 0.0,
            health_regen_delay: 0.0,
            movement: UeCharacterMovement::static_profile(),
            jump_velocity_min: 0.0,
            jump_velocity_max: 0.0,
            dodge: DodgeProfile::disabled(),
            no_dodging: true,
            floating: true,
            spawn_offset_min: Vec3::ZERO,
            spawn_offset_max: Vec3::ZERO,
            spawn_distance_min_m: None,
            spawn_distance_max_m: None,
        }
    }
}

/// Fully parsed and linked KovaaK's `.sce` scenario stored as the active runtime resource.
#[derive(Resource, Debug, Clone, PartialEq)]
pub struct LoadedScenario {
    pub name: String,
    pub source_path: Option<PathBuf>,
    pub map_name: String,
    /// KovaaK's `MapScale` multiplier applied to raw embedded map units before `cm -> m` conversion.
    pub map_scale: f32,
    /// Scenario `PlayerTeam` (`1` = Team A / TeamMask 1, `2` = Team B / TeamMask 2).
    pub player_team: u8,
    /// Resolved player `[Character Profile]` name (for matching JSON `PermittedCharacterProfiles`).
    pub player_profile_name: String,
    /// Player camera vertical eye offset above the `PlayerSpawn` anchor in Bevy meters.
    pub player_eye_height_m: f32,
    /// Player spawn offset midpoint (from player `[Character Profile]` `SpawnOffsetMin`/`Max`) in Bevy meters.
    pub player_spawn_offset_m: Vec3,
    /// Primary target `[Character Profile]` name (for matching JSON `PermittedCharacterProfiles`).
    pub target_char_name: String,
    /// Parsed embedded map geometry and spawn entities (`None` falls back to default graybox room).
    pub embedded_map: Option<ParsedMap>,
    pub time_limit: f32,
    pub bot_count: usize,
    pub scoring: ScoringConfig,
    pub weapon: WeaponConfig,
    pub target: TargetBotConfig,
}

impl Default for LoadedScenario {
    fn default() -> Self {
        Self::default_fallback()
    }
}

impl LoadedScenario {
    /// Built-in static clicking fallback scenario used when `test_scenarios/` is empty or missing.
    pub fn default_fallback() -> Self {
        Self {
            name: "Default Static 6 Targets".into(),
            source_path: None,
            map_name: "graybox_arena".into(),
            map_scale: 1.0,
            player_team: 1,
            player_profile_name: "Player".into(),
            player_eye_height_m: CAMERA_EYE_HEIGHT,
            player_spawn_offset_m: Vec3::ZERO,
            target_char_name: "Target".into(),
            embedded_map: None,
            time_limit: 60.0,
            bot_count: 6,
            scoring: ScoringConfig::default(),
            weapon: WeaponConfig::default(),
            target: TargetBotConfig::default(),
        }
    }
}

/// Error returned when a `.sce` file cannot be read or contains no usable scenario data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SceParseError {
    pub message: String,
}

impl std::fmt::Display for SceParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SceParseError {}

type IniSection = HashMap<String, String>;

/// Intermediate raw INI representation holding top-level scenario keys and repeated named sections.
#[derive(Debug, Default)]
struct RawSceDocument {
    scenario: IniSection,
    sections: HashMap<String, Vec<IniSection>>,
}

impl RawSceDocument {
    fn section_list(&self, name: &str) -> &[IniSection] {
        self.sections
            .get(&name.to_ascii_lowercase())
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

/// Fault-tolerant KovaaK's `.sce` INI tokenizer.
///
/// - Strips leading UTF-8 BOM (`\u{FEFF}`) and handles both LF and CRLF endings.
/// - Collects top-level keys (and any explicit `[Scenario]` section) into `doc.scenario`.
/// - Collects repeated named sections (`[Bot Profile]`, `[Character Profile]`, `[Weapon Profile]`,
///   `[Dodge Profile]`, etc.) in order.
/// - Stops immediately upon reaching `[Map Data]` or raw embedded map brush geometry.
fn parse_raw_sce_ini(content: &str) -> RawSceDocument {
    let mut doc = RawSceDocument::default();
    let stripped = content.trim_start_matches('\u{FEFF}');

    // `None` means top-level / `[Scenario]` header.
    // `Some((normalized_section_name, index_in_vec))` tracks the currently open repeated section.
    let mut current_section: Option<(String, usize)> = None;

    for raw_line in stripped.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        // Stop before embedded Quake `.map` brush geometry if `[Map Data]` was omitted.
        if line == "{" || line.starts_with("// entity ") || line.starts_with("\"classname\"") {
            break;
        }

        // Skip INI/C++ comment lines.
        if line.starts_with("//") || line.starts_with(';') || line.starts_with('#') {
            continue;
        }

        if line.starts_with('[') && line.ends_with(']') && line.len() >= 2 {
            let header = line[1..line.len() - 1].trim();
            let header_lower = header.to_ascii_lowercase();

            if header_lower == "map data" || header_lower == "mapdata" {
                break;
            }

            if header_lower == "scenario" {
                current_section = None;
            } else {
                let list = doc.sections.entry(header_lower.clone()).or_default();
                list.push(HashMap::new());
                current_section = Some((header_lower, list.len() - 1));
            }
            continue;
        }

        let Some((raw_key, raw_val)) = line.split_once('=') else {
            continue;
        };

        let key = raw_key.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        let val = raw_val.trim().to_string();

        match &current_section {
            None => {
                doc.scenario.insert(key, val);
            }
            Some((sec_name, idx)) => {
                if let Some(section) = doc.sections.get_mut(sec_name).and_then(|v| v.get_mut(*idx))
                {
                    section.insert(key, val);
                }
            }
        }
    }

    doc
}

fn get_str<'a>(map: &'a IniSection, keys: &[&str]) -> Option<&'a str> {
    for &key in keys {
        if let Some(val) = map.get(&key.to_ascii_lowercase()) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

fn get_f32(map: &IniSection, keys: &[&str]) -> Option<f32> {
    for &key in keys {
        if let Some(raw) = map.get(&key.to_ascii_lowercase())
            && let Ok(parsed) = raw.trim().parse::<f32>()
            && parsed.is_finite()
        {
            return Some(parsed);
        }
    }
    None
}

fn get_u32(map: &IniSection, keys: &[&str]) -> Option<u32> {
    for &key in keys {
        if let Some(raw) = map.get(&key.to_ascii_lowercase()) {
            let trimmed = raw.trim();
            if let Ok(parsed) = trimmed.parse::<u32>() {
                return Some(parsed);
            }
            if let Ok(parsed_f) = trimmed.parse::<f32>()
                && parsed_f.is_finite()
                && parsed_f >= 0.0
            {
                return Some(parsed_f.round() as u32);
            }
        }
    }
    None
}

fn get_bool(map: &IniSection, keys: &[&str]) -> Option<bool> {
    for &key in keys {
        if let Some(raw) = map.get(&key.to_ascii_lowercase()) {
            match raw.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" => return Some(true),
                "false" | "0" | "no" => return Some(false),
                _ => {}
            }
        }
    }
    None
}

/// Parses a UE4 vector string (`X=-300.000 Y=0.000 Z=100.000` or `x,y,z`) in centimeters and
/// converts from UE4 left-handed Z-up `(X_fwd, Y_right, Z_up)` to Bevy right-handed Y-up meters
/// `(X_right = Y_ue, Y_up = Z_ue, Z = -X_ue) * 0.01`.
pub fn parse_ue_vec3_to_bevy_meters(raw: &str) -> Option<Vec3> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut ue_x = None;
    let mut ue_y = None;
    let mut ue_z = None;

    for token in trimmed.split(|c: char| c.is_whitespace() || c == ',') {
        let token = token.trim();
        if let Some((axis, num)) = token.split_once('=')
            && let Ok(val) = num.trim().parse::<f32>()
            && val.is_finite()
        {
            match axis.trim().to_ascii_uppercase().as_str() {
                "X" => ue_x = Some(val),
                "Y" => ue_y = Some(val),
                "Z" => ue_z = Some(val),
                _ => {}
            }
        }
    }

    if ue_x.is_some() || ue_y.is_some() || ue_z.is_some() {
        let ue_cm = Vec3::new(
            ue_x.unwrap_or(0.0),
            ue_y.unwrap_or(0.0),
            ue_z.unwrap_or(0.0),
        );
        return Some(ue4_cm_to_bevy_meters(ue_cm));
    }

    // Fallback: plain comma-separated `x,y,z` in UE4 cm.
    let nums: Vec<f32> = trimmed
        .split(',')
        .filter_map(|s| s.trim().parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .collect();
    if nums.len() >= 3 {
        return Some(ue4_cm_to_bevy_meters(Vec3::new(nums[0], nums[1], nums[2])));
    }

    None
}

fn split_semicolon_list(raw: &str) -> Vec<&str> {
    raw.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

fn strip_bot_suffix(name: &str) -> &str {
    let trimmed = name.trim();
    if trimmed.len() > 4 && trimmed[trimmed.len() - 4..].eq_ignore_ascii_case(".bot") {
        &trimmed[..trimmed.len() - 4]
    } else {
        trimmed
    }
}

fn find_section_by_name<'a>(
    sections: &'a [IniSection],
    target_name: &str,
) -> Option<&'a IniSection> {
    let needle = strip_bot_suffix(target_name);
    if needle.is_empty() {
        return None;
    }

    // Prefer exact match, then case-insensitive match.
    sections
        .iter()
        .find(|sec| {
            sec.get("name")
                .map(|n| strip_bot_suffix(n) == needle)
                .unwrap_or(false)
        })
        .or_else(|| {
            sections.iter().find(|sec| {
                sec.get("name")
                    .map(|n| strip_bot_suffix(n).eq_ignore_ascii_case(needle))
                    .unwrap_or(false)
            })
        })
}

fn is_blocker_bot(bot_sec: &IniSection) -> bool {
    get_bool(bot_sec, &["DisableScoring"]).unwrap_or(false)
        || get_bool(bot_sec, &["Untargetable"]).unwrap_or(false)
}

/// Parses a KovaaK's `.sce` document string into a linked [`LoadedScenario`].
pub fn parse_sce(
    content: &str,
    fallback_name: &str,
    source_path: Option<PathBuf>,
) -> Result<LoadedScenario, SceParseError> {
    let doc = parse_raw_sce_ini(content);

    if doc.scenario.is_empty() && doc.sections.is_empty() {
        return Err(SceParseError {
            message: format!("empty or unrecognized .sce document ({fallback_name})"),
        });
    }

    let bot_profiles = doc.section_list("Bot Profile");
    let char_profiles = doc.section_list("Character Profile");
    let weapon_profiles = doc.section_list("Weapon Profile");
    let dodge_profiles = doc.section_list("Dodge Profile");

    let scenario_name = get_str(&doc.scenario, &["Name"])
        .unwrap_or(fallback_name)
        .to_string();
    let map_name = get_str(&doc.scenario, &["MapName"])
        .unwrap_or("graybox_arena")
        .to_string();
    let map_scale = get_f32(&doc.scenario, &["MapScale"])
        .filter(|&s| s > 0.0)
        .unwrap_or(1.0);
    let player_team = match get_u32(&doc.scenario, &["PlayerTeam"]) {
        Some(2) => 2,
        _ => 1,
    };
    let time_limit = get_f32(&doc.scenario, &["Timelimit", "TimeLimit"])
        .filter(|&t| t > 0.0)
        .unwrap_or(60.0);

    let scenario_invincible_bots = get_bool(&doc.scenario, &["InvincibleBots"]).unwrap_or(false);

    let scoring = ScoringConfig {
        score_per_damage: get_f32(&doc.scenario, &["ScorePerDamage"]).unwrap_or(0.0),
        score_per_kill: get_f32(&doc.scenario, &["ScorePerKill"]).unwrap_or(0.0),
        score_per_hit: get_f32(&doc.scenario, &["ScorePerHit"]).unwrap_or(0.0),
    };

    // 1. Resolve player character profile, eye height, spawn offset, and linked weapon profile.
    let player_profile_name_opt = get_str(&doc.scenario, &["PlayerProfile"]).or_else(|| {
        get_str(&doc.scenario, &["PlayerCharacters"])
            .and_then(|s| split_semicolon_list(s).into_iter().next())
    });

    let player_char = player_profile_name_opt
        .and_then(|name| find_section_by_name(char_profiles, name))
        .or_else(|| char_profiles.first());

    let resolved_player_profile_name = player_char
        .and_then(|c| get_str(c, &["Name"]))
        .or(player_profile_name_opt)
        .unwrap_or("Player")
        .to_string();

    // UE4/KovaaK's player camera height above spawn anchor:
    // `half_bb_height + CameraOffset.Z` (in cm -> m). Falls back to `CAMERA_EYE_HEIGHT` when omitted.
    let player_eye_height_m = if let Some(pchar) = player_char {
        let bb_height_cm = get_f32(pchar, &["MainBBHeight"])
            .or_else(|| get_f32(pchar, &["CapsuleHalfHeight"]).map(|h| h * 2.0));
        let cam_offset_m = get_str(pchar, &["CameraOffset"])
            .and_then(parse_ue_vec3_to_bevy_meters)
            .unwrap_or(Vec3::ZERO);
        if let Some(h_cm) = bb_height_cm {
            (h_cm * 0.5 * CM_TO_METERS + cam_offset_m.y).max(0.0)
        } else {
            CAMERA_EYE_HEIGHT
        }
    } else {
        CAMERA_EYE_HEIGHT
    };

    let player_spawn_offset_m = if let Some(pchar) = player_char {
        let off_min = get_str(pchar, &["SpawnOffsetMin"])
            .and_then(parse_ue_vec3_to_bevy_meters)
            .unwrap_or(Vec3::ZERO);
        let off_max = get_str(pchar, &["SpawnOffsetMax"])
            .and_then(parse_ue_vec3_to_bevy_meters)
            .unwrap_or(off_min);
        (off_min + off_max) * 0.5
    } else {
        Vec3::ZERO
    };

    let player_weapon_name = player_char
        .and_then(|c| get_str(c, &["WeaponProfileNames"]))
        .and_then(|s| split_semicolon_list(s).into_iter().next());

    let weapon_sec = player_weapon_name
        .and_then(|name| find_section_by_name(weapon_profiles, name))
        .or_else(|| weapon_profiles.first());

    let weapon = parse_weapon_config(weapon_sec);

    // 2. Resolve active target bot count and primary target `[Bot Profile]`, skipping blocker bots.
    let added_bots: Vec<&str> = get_str(&doc.scenario, &["AddedBots"])
        .map(split_semicolon_list)
        .unwrap_or_default();
    let fallback_bot_chars: Vec<&str> = get_str(&doc.scenario, &["BotCharacters"])
        .map(split_semicolon_list)
        .unwrap_or_default();

    let mut primary_bot: Option<&IniSection> = None;
    let mut scoring_bot_instances: usize = 0;

    for bot_ref in &added_bots {
        if let Some(sec) = find_section_by_name(bot_profiles, bot_ref) {
            if !is_blocker_bot(sec) {
                scoring_bot_instances += 1;
                if primary_bot.is_none() {
                    primary_bot = Some(sec);
                }
            }
        } else {
            // Unresolved entry in AddedBots still counts as an active bot if no blocker flag exists.
            scoring_bot_instances += 1;
        }
    }

    if primary_bot.is_none() {
        for bot_ref in &fallback_bot_chars {
            if let Some(sec) = find_section_by_name(bot_profiles, bot_ref)
                && !is_blocker_bot(sec)
            {
                primary_bot = Some(sec);
                break;
            }
        }
    }

    if primary_bot.is_none() {
        primary_bot = bot_profiles
            .iter()
            .find(|sec| !is_blocker_bot(sec))
            .or_else(|| bot_profiles.first());
    }

    let explicit_bot_count = get_u32(&doc.scenario, &["BotCount"]).map(|c| c as usize);
    let bot_count = explicit_bot_count
        .filter(|&c| c > 0)
        .unwrap_or_else(|| scoring_bot_instances.max(1));

    // 3. Resolve target's `[Character Profile]` and `[Dodge Profile]`.
    let target_char = primary_bot
        .and_then(|bot| get_str(bot, &["CharacterProfile"]))
        .and_then(|name| find_section_by_name(char_profiles, name))
        .or_else(|| {
            // Prefer a character profile distinct from the player's if one exists.
            let player_name = player_char.and_then(|c| get_str(c, &["Name"]));
            char_profiles
                .iter()
                .find(|c| get_str(c, &["Name"]) != player_name)
                .or(player_char)
        });

    let target_char_name = target_char
        .and_then(|c| get_str(c, &["Name"]))
        .unwrap_or("Target")
        .to_string();

    let target = parse_target_bot_config(
        primary_bot,
        target_char,
        dodge_profiles,
        scenario_invincible_bots,
    );

    // 4. Parse embedded map block (`[Map Data]`) if present.
    let embedded_map =
        extract_map_data_section(content).and_then(|raw| parse_embedded_map(raw, map_scale));

    Ok(LoadedScenario {
        name: scenario_name,
        source_path,
        map_name,
        map_scale,
        player_team,
        player_profile_name: resolved_player_profile_name,
        player_eye_height_m,
        player_spawn_offset_m,
        target_char_name,
        embedded_map,
        time_limit,
        bot_count,
        scoring,
        weapon,
        target,
    })
}

fn parse_weapon_config(weapon_sec: Option<&IniSection>) -> WeaponConfig {
    let Some(sec) = weapon_sec else {
        return WeaponConfig::default();
    };

    let name = get_str(sec, &["Name"]).unwrap_or("Weapon").to_string();

    let category = match get_str(sec, &["Category"])
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("fullyauto") => WeaponCategory::FullyAuto,
        Some("semiauto") => WeaponCategory::SemiAuto,
        _ => {
            if get_bool(sec, &["FullyAutomatic"]).unwrap_or(false) {
                WeaponCategory::FullyAuto
            } else {
                WeaponCategory::SemiAuto
            }
        }
    };

    // For SemiAuto weapons, only enforce TimeBetweenShots when explicitly configured (> 0.0).
    // For FullyAuto weapons, clamp to a safe positive cadence so hold-to-fire cannot spin.
    let time_between_shots = match category {
        WeaponCategory::FullyAuto => get_f32(sec, &["TimeBetweenShots"])
            .filter(|&t| t > 0.0)
            .unwrap_or(0.1)
            .max(0.005),
        WeaponCategory::SemiAuto => get_f32(sec, &["TimeBetweenShots"])
            .filter(|&t| t > 0.0)
            .unwrap_or(0.0),
    };

    let damage_per_shot = get_f32(sec, &["DamagePerShot", "Damage"])
        .unwrap_or(100.0)
        .max(0.0);
    let magazine_max = get_u32(sec, &["MagazineMax"]).unwrap_or(0);
    let ammo_per_shot = get_u32(sec, &["AmmoPerShot"]).unwrap_or(1);
    let ammo_reloaded_on_kill = get_u32(sec, &["AmmoReloadedOnKill"]).unwrap_or(0);
    let cancel_reload_on_kill = get_bool(sec, &["CancelReloadOnKill"]).unwrap_or(false);
    let reload_time = get_f32(
        sec,
        &["ReloadTimeFromEmpty", "ReloadTime", "ReloadTimeFromPartial"],
    )
    .unwrap_or(0.5)
    .max(0.0);

    WeaponConfig {
        name,
        category,
        time_between_shots,
        damage_per_shot,
        magazine_max,
        ammo_per_shot,
        ammo_reloaded_on_kill,
        cancel_reload_on_kill,
        reload_time,
    }
}

fn parse_target_bot_config(
    bot_sec: Option<&IniSection>,
    char_sec: Option<&IniSection>,
    dodge_profiles: &[IniSection],
    scenario_invincible_bots: bool,
) -> TargetBotConfig {
    let default_target = TargetBotConfig::default();

    let bot_name = bot_sec
        .and_then(|b| get_str(b, &["Name"]))
        .or_else(|| char_sec.and_then(|c| get_str(c, &["Name"])))
        .unwrap_or("Target")
        .to_string();

    let no_dodging = bot_sec
        .and_then(|b| get_bool(b, &["NoDodging"]))
        .unwrap_or(false);

    let dodge_name = bot_sec
        .and_then(|b| get_str(b, &["DodgeProfileNames"]))
        .and_then(|s| split_semicolon_list(s).into_iter().next());

    let dodge_sec = if !no_dodging {
        dodge_name.and_then(|name| find_section_by_name(dodge_profiles, name))
    } else {
        None
    };

    // Hitbox dimensions (UE4 cm -> Bevy meters) scaled by `VisualScale` so visual mesh and
    // raycast collider always match 1:1.
    let visual_scale = char_sec
        .and_then(|c| get_f32(c, &["VisualScale"]))
        .or_else(|| bot_sec.and_then(|b| get_f32(b, &["VisualScale"])))
        .filter(|&s| s > 0.0)
        .unwrap_or(1.0);

    let radius_cm = char_sec
        .and_then(|c| get_f32(c, &["MainBBRadius", "CapsuleRadius"]))
        .filter(|&r| r > 0.0)
        .unwrap_or(45.0);

    let height_cm = char_sec
        .and_then(|c| {
            get_f32(c, &["MainBBHeight"])
                .or_else(|| get_f32(c, &["CapsuleHalfHeight"]).map(|half_h| half_h * 2.0))
        })
        .filter(|&h| h > 0.0)
        .unwrap_or(radius_cm * 2.0);

    let radius_m = (radius_cm * CM_TO_METERS * visual_scale).max(0.05);
    let height_m = (height_cm * CM_TO_METERS * visual_scale).max(radius_m * 2.0);
    let hitbox = HitboxShape::from_dimensions_meters(radius_m, height_m);

    // Health & regeneration.
    let max_health = char_sec
        .and_then(|c| get_f32(c, &["MaxHealth"]))
        .filter(|&h| h > 0.0)
        .unwrap_or(100.0);
    let char_invincible = char_sec
        .and_then(|c| get_bool(c, &["InvincibleBots"]))
        .unwrap_or(false);
    let invincible = scenario_invincible_bots || char_invincible;
    let health_regen_per_sec = char_sec
        .and_then(|c| get_f32(c, &["HealthRegenPerSec"]))
        .unwrap_or(0.0);
    let health_regen_delay = char_sec
        .and_then(|c| get_f32(c, &["HealthRegenDelay"]))
        .unwrap_or(0.0)
        .max(0.0);

    // UE4 movement kinematics (kept in authentic UE4 cm, cm/s, cm/s²).
    let max_speed = char_sec
        .and_then(|c| get_f32(c, &["MaxSpeed"]))
        .unwrap_or(0.0)
        .max(0.0);
    let acceleration = char_sec
        .and_then(|c| get_f32(c, &["Acceleration"]))
        .unwrap_or(2048.0)
        .max(0.0);
    let friction = char_sec
        .and_then(|c| get_f32(c, &["Friction"]))
        .unwrap_or(8.0)
        .max(0.0);
    let braking_friction_factor = char_sec
        .and_then(|c| get_f32(c, &["BrakingFrictionFactor"]))
        .unwrap_or(2.0)
        .max(0.0);
    let braking_deceleration = char_sec
        .and_then(|c| get_f32(c, &["BrakingDeceleration"]))
        .unwrap_or(2048.0)
        .max(0.0);
    let air_control = char_sec
        .and_then(|c| get_f32(c, &["AirControl"]))
        .unwrap_or(0.5)
        .clamp(0.0, 1.0);
    let bounce_off_walls = char_sec
        .and_then(|c| get_bool(c, &["BounceOffWalls"]))
        .unwrap_or(false);

    let jump_legacy = char_sec.and_then(|c| get_f32(c, &["JumpVelocity"]));
    let jump_velocity_min = char_sec
        .and_then(|c| get_f32(c, &["JumpVelocityMin"]))
        .or(jump_legacy)
        .unwrap_or(0.0)
        .max(0.0);
    let jump_velocity_max = char_sec
        .and_then(|c| get_f32(c, &["JumpVelocityMax"]))
        .or(jump_legacy)
        .unwrap_or(jump_velocity_min)
        .max(jump_velocity_min);
    let jump_z_velocity = (jump_velocity_min + jump_velocity_max) * 0.5;

    let raw_gravity = char_sec
        .and_then(|c| get_f32(c, &["Gravity"]))
        .unwrap_or(0.0)
        .max(0.0);

    // Dodge profile resolution.
    let dodge = match dodge_sec {
        Some(dsec) if max_speed > 0.0 => parse_dodge_profile(dsec),
        _ => DodgeProfile::disabled(),
    };

    // Disable gravity & floor clamping when Gravity == 0.0 or NoDodging == true (or stationary).
    let floating = raw_gravity <= 0.0 || no_dodging || !dodge.enabled;
    let effective_gravity = if floating { 0.0 } else { raw_gravity };

    let movement = if !dodge.enabled && max_speed <= 0.0 {
        UeCharacterMovement::static_profile()
    } else {
        UeCharacterMovement {
            velocity: Vec3::ZERO,
            wish_dir: Vec2::ZERO,
            max_walk_speed: max_speed,
            max_acceleration: acceleration,
            ground_friction: friction,
            braking_friction_factor,
            braking_deceleration,
            jump_z_velocity: if floating { 0.0 } else { jump_z_velocity },
            gravity_scale: effective_gravity,
            air_control,
            bounce_off_walls,
            // Floating strafers keep grounded horizontal turn/accel behavior without floor clamping.
            is_grounded: true,
            jump_requested: false,
        }
    };

    // Spawn offset and distance bounds (UE4 cm -> Bevy meters). Check `[Bot Profile]` first,
    // then fall back to `[Character Profile]` where KovaaK's stores `SpawnOffsetMin`/`Max`.
    let spawn_offset_min = bot_sec
        .and_then(|b| get_str(b, &["SpawnOffsetMin"]))
        .or_else(|| char_sec.and_then(|c| get_str(c, &["SpawnOffsetMin"])))
        .and_then(parse_ue_vec3_to_bevy_meters)
        .unwrap_or(default_target.spawn_offset_min);
    let spawn_offset_max = bot_sec
        .and_then(|b| get_str(b, &["SpawnOffsetMax"]))
        .or_else(|| char_sec.and_then(|c| get_str(c, &["SpawnOffsetMax"])))
        .and_then(parse_ue_vec3_to_bevy_meters)
        .unwrap_or(spawn_offset_min);

    let min_bounds = spawn_offset_min.min(spawn_offset_max);
    let max_bounds = spawn_offset_min.max(spawn_offset_max);

    let raw_spawn_dist_min = bot_sec
        .and_then(|b| get_f32(b, &["SpawnDistanceMin"]))
        .or_else(|| char_sec.and_then(|c| get_f32(c, &["SpawnDistanceMin"])))
        .filter(|&d| d > 0.0)
        .map(|d| d * CM_TO_METERS);
    let raw_spawn_dist_max = bot_sec
        .and_then(|b| get_f32(b, &["SpawnDistanceMax"]))
        .or_else(|| char_sec.and_then(|c| get_f32(c, &["SpawnDistanceMax"])))
        .filter(|&d| d > 0.0)
        .map(|d| d * CM_TO_METERS);
    let (spawn_distance_min_m, spawn_distance_max_m) =
        match (raw_spawn_dist_min, raw_spawn_dist_max) {
            (Some(a), Some(b)) if b < a => (Some(b), Some(a)),
            other => other,
        };

    TargetBotConfig {
        name: bot_name,
        hitbox,
        radius_m: hitbox.radius(),
        height_m: hitbox.total_height(),
        visual_scale,
        max_health,
        invincible,
        health_regen_per_sec,
        health_regen_delay,
        movement,
        jump_velocity_min,
        jump_velocity_max,
        dodge,
        no_dodging,
        floating,
        spawn_offset_min: min_bounds,
        spawn_offset_max: max_bounds,
        spawn_distance_min_m,
        spawn_distance_max_m,
    }
}

fn parse_dodge_profile(dsec: &IniSection) -> DodgeProfile {
    let min_lr = get_f32(dsec, &["MinLRTimeChange"]).unwrap_or(0.4).max(0.05);
    let max_lr = get_f32(dsec, &["MaxLRTimeChange"])
        .unwrap_or(1.2)
        .max(min_lr);

    let min_dist = get_f32(dsec, &["MinTargetDistance"])
        .unwrap_or(0.0)
        .max(0.0);
    let max_dist = get_f32(dsec, &["MaxTargetDistance"])
        .unwrap_or(0.0)
        .max(0.0);
    let (min_distance_cm, max_distance_cm) = if max_dist > 0.0 && max_dist < min_dist {
        (max_dist, min_dist)
    } else {
        (min_dist, max_dist)
    };

    let toggle_lr = get_bool(dsec, &["ToggleLeftRight"]).unwrap_or(true);
    let toggle_fb = get_bool(dsec, &["ToggleForwardBack"]).unwrap_or(false);

    let left_mult = get_f32(dsec, &["LeftStrafeTimeMult"])
        .unwrap_or(1.0)
        .max(0.0);
    let right_mult = get_f32(dsec, &["RightStrafeTimeMult"])
        .unwrap_or(1.0)
        .max(0.0);
    let fwd_mult = get_f32(dsec, &["ForwardTimeMult"]).unwrap_or(1.0).max(0.0);
    let back_mult = get_f32(dsec, &["BackTimeMult"]).unwrap_or(1.0).max(0.0);

    let weight_left = if toggle_lr { 0.42 * left_mult } else { 0.0 };
    let weight_right = if toggle_lr { 0.42 * right_mult } else { 0.0 };
    let weight_forward = if toggle_fb { 0.14 * fwd_mult } else { 0.0 };
    let weight_backward = if toggle_fb { 0.14 * back_mult } else { 0.0 };

    let min_pause = get_f32(dsec, &["StrafeSwapMinPause"])
        .unwrap_or(0.0)
        .max(0.0);
    let max_pause = get_f32(dsec, &["StrafeSwapMaxPause"])
        .unwrap_or(min_pause)
        .max(min_pause);
    let weight_stop = if max_pause > 0.0 { 0.08 } else { 0.0 };

    let jump_frequency = get_f32(dsec, &["JumpFrequency"])
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);

    let enabled = weight_left + weight_right + weight_forward + weight_backward > 0.0;

    DodgeProfile {
        min_strafe_time: min_lr,
        max_strafe_time: max_lr,
        min_distance_cm,
        max_distance_cm,
        weight_left,
        weight_right,
        weight_forward,
        weight_backward,
        weight_stop,
        min_pause_time: min_pause,
        max_pause_time: max_pause,
        jump_frequency,
        enabled,
    }
}

/// Parses a single `.sce` file from disk.
pub fn load_scenario_from_file(path: impl AsRef<Path>) -> Result<LoadedScenario, SceParseError> {
    let path_buf = path.as_ref().to_path_buf();
    let bytes = fs::read(&path_buf).map_err(|err| SceParseError {
        message: format!("failed to read {}: {err}", path_buf.display()),
    })?;
    let content = String::from_utf8_lossy(&bytes);
    let fallback_name = path_buf
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unnamed Scenario");

    parse_sce(&content, fallback_name, Some(path_buf.clone()))
}

/// Loads and alphabetically sorts all `.sce` files in `dir`.
///
/// Missing directories or malformed `.sce` files log warnings and are skipped gracefully
/// without panicking.
#[allow(dead_code)]
pub fn load_scenarios_from_dir(dir: impl AsRef<Path>) -> Vec<LoadedScenario> {
    let dir_path = dir.as_ref().to_path_buf();
    let Ok(entries) = fs::read_dir(&dir_path) else {
        warn!(
            "Scenario directory '{}' not found or unreadable; using fallback scenario",
            dir_path.display()
        );
        return Vec::new();
    };

    let mut scenarios = Vec::new();
    for entry_result in entries {
        let Ok(entry) = entry_result else {
            warn!("Failed to read directory entry in '{}'", dir_path.display());
            continue;
        };

        let path: PathBuf = entry.path();
        let is_sce = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("sce"));
        if !is_sce || !path.is_file() {
            continue;
        }

        match load_scenario_from_file(&path) {
            Ok(scenario) => scenarios.push(scenario),
            Err(err) => warn!("Skipping malformed scenario '{}': {err}", path.display()),
        }
    }

    scenarios.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });

    scenarios
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenario_runtime::{find_closest_hitbox_hit, ray_capsule_intersection};

    #[test]
    fn parses_profile_linking_blocker_filtering_and_weapon_slots() {
        let sce = "\u{FEFF}Name=Control Test
Timelimit=45.0
PlayerProfile=PlayerChar
AddedBots=MainTarget.bot;Blocker.bot;MainTarget.bot
ScorePerDamage=3.0
ScorePerKill=25.0
ScorePerHit=1.5
InvincibleBots=true
MapName=control_arena.map

[Bot Profile]
Name=Blocker
CharacterProfile=BlockerChar
DodgeProfileNames=FastDodge
NoDodging=false
DisableScoring=true

[Bot Profile]
Name=MainTarget
CharacterProfile=TargetChar
DodgeProfileNames=SmoothDodge
NoDodging=false
DisableScoring=false

[Character Profile]
Name=PlayerChar
WeaponProfileNames=;;BeamLG;;;;;

[Character Profile]
Name=BlockerChar
MaxHealth=1.0
MainBBRadius=1.0
MainBBHeight=2.0

[Character Profile]
Name=TargetChar
MaxHealth=250.0
HealthRegenPerSec=15.0
HealthRegenDelay=0.5
MainBBRadius=58.0
MainBBHeight=320.0
MaxSpeed=1200.0
Acceleration=4000.0
Friction=4.0
BrakingFrictionFactor=2.0
BrakingDeceleration=2048.0
Gravity=1.5
JumpVelocityMin=400.0
JumpVelocityMax=600.0
SpawnOffsetMin=X=-300.0 Y=-200.0 Z=-100.0
SpawnOffsetMax=X=300.0 Y=200.0 Z=150.0

[Dodge Profile]
Name=SmoothDodge
MinTargetDistance=700.0
MaxTargetDistance=1400.0
ToggleLeftRight=true
ToggleForwardBack=true
MinLRTimeChange=0.6
MaxLRTimeChange=1.4
JumpFrequency=0.25

[Weapon Profile]
Name=BeamLG
Category=FullyAuto
TimeBetweenShots=0.046
DamagePerShot=6.0
MagazineMax=100
ReloadTimeFromEmpty=1.2

[Map Data]
{
\"classname\" \"worldspawn\"
( 0 0 0 ) ( 1 0 0 ) ( 0 1 0 ) texture 0 0 0 1 1
}
";

        let loaded = parse_sce(sce, "fallback", None).expect("expected valid .sce parse");
        assert_eq!(loaded.name, "Control Test");
        assert_eq!(loaded.map_name, "control_arena.map");
        assert!((loaded.time_limit - 45.0).abs() < 1e-5);
        // Blocker bot is excluded; 2 instances of MainTarget remain.
        assert_eq!(loaded.bot_count, 2);

        // Scoring
        assert!((loaded.scoring.score_per_damage - 3.0).abs() < 1e-5);
        assert!((loaded.scoring.score_per_kill - 25.0).abs() < 1e-5);
        assert!((loaded.scoring.score_per_hit - 1.5).abs() < 1e-5);

        // Linked weapon from slot 2 (`;;BeamLG;;;;;`)
        assert_eq!(loaded.weapon.name, "BeamLG");
        assert_eq!(loaded.weapon.category, WeaponCategory::FullyAuto);
        assert!((loaded.weapon.time_between_shots - 0.046).abs() < 1e-5);
        assert!((loaded.weapon.damage_per_shot - 6.0).abs() < 1e-5);
        assert_eq!(loaded.weapon.magazine_max, 100);
        assert!((loaded.weapon.reload_time - 1.2).abs() < 1e-5);

        // Linked target bot & unit conversions (cm -> m)
        assert_eq!(loaded.target.name, "MainTarget");
        assert!(loaded.target.invincible);
        assert!((loaded.target.max_health - 250.0).abs() < 1e-5);
        assert!((loaded.target.health_regen_per_sec - 15.0).abs() < 1e-5);
        assert!((loaded.target.health_regen_delay - 0.5).abs() < 1e-5);
        assert!((loaded.target.radius_m - 0.58).abs() < 1e-5);
        assert!((loaded.target.height_m - 3.20).abs() < 1e-5);
        assert_eq!(
            loaded.target.hitbox,
            HitboxShape::Capsule {
                radius: 0.58,
                half_length: (3.20_f32 * 0.5 - 0.58).max(0.0),
            }
        );

        // Movement & dodge
        assert!(!loaded.target.floating);
        assert!((loaded.target.movement.max_walk_speed - 1200.0).abs() < 1e-5);
        assert!((loaded.target.movement.max_acceleration - 4000.0).abs() < 1e-5);
        assert!((loaded.target.movement.gravity_scale - 1.5).abs() < 1e-5);
        assert!((loaded.target.movement.jump_z_velocity - 500.0).abs() < 1e-5);
        assert!(loaded.target.dodge.enabled);
        assert!((loaded.target.dodge.min_distance_cm - 700.0).abs() < 1e-5);
        assert!((loaded.target.dodge.max_distance_cm - 1400.0).abs() < 1e-5);
        assert!((loaded.target.dodge.min_strafe_time - 0.6).abs() < 1e-5);
        assert!((loaded.target.dodge.max_strafe_time - 1.4).abs() < 1e-5);
        assert!((loaded.target.dodge.jump_frequency - 0.25).abs() < 1e-5);

        // UE4 (X_fwd, Y_right, Z_up) cm -> Bevy (X_right=Y_ue, Y_up=Z_ue, Z=-X_ue) meters
        assert_eq!(loaded.target.spawn_offset_min, Vec3::new(-2.0, -1.0, -3.0));
        assert_eq!(loaded.target.spawn_offset_max, Vec3::new(2.0, 1.5, 3.0));
    }

    #[test]
    fn unit_conversion_sphere_vs_capsule_and_floating_gravity_rules() {
        // Explicit [Scenario] header + CapsuleRadius/CapsuleHalfHeight + NoDodging=true
        let sce_floating = "[Scenario]
Name=Floating Reflex
Timelimit=60.0
BotCount=3
ScorePerKill=100.0

[Bot Profile]
Name=Orb
CharacterProfile=OrbChar
DodgeProfileNames=IgnoredDodge
NoDodging=true

[Character Profile]
Name=OrbChar
CapsuleRadius=40.0
CapsuleHalfHeight=42.0
MaxHealth=1.0
HealthRegenPerSec=-2.0
MaxSpeed=800.0
Gravity=2.0

[Dodge Profile]
Name=IgnoredDodge
MinLRTimeChange=0.5
MaxLRTimeChange=1.0

[Weapon Profile]
Name=Clicker
Category=SemiAuto
Damage=100.0
TimeBetweenShots=0.1
ReloadTime=0.75
";

        let loaded = parse_sce(sce_floating, "fallback", None).expect("expected valid parse");
        assert_eq!(loaded.bot_count, 3);
        assert_eq!(loaded.weapon.category, WeaponCategory::SemiAuto);
        assert!((loaded.weapon.damage_per_shot - 100.0).abs() < 1e-5);
        assert!((loaded.weapon.reload_time - 0.75).abs() < 1e-5);

        // Height = 2 * 42 cm = 84 cm = 2.1 * 40 cm => Sphere!
        match loaded.target.hitbox {
            HitboxShape::Sphere { radius } => assert!((radius - 0.40).abs() < 1e-5),
            other => panic!("expected Sphere, got {other:?}"),
        }
        assert!((loaded.target.health_regen_per_sec - (-2.0)).abs() < 1e-5);

        // NoDodging=true disables dodge AI and gravity so targets float in 3D space.
        assert!(loaded.target.no_dodging);
        assert!(!loaded.target.dodge.enabled);
        assert!(loaded.target.floating);
        assert_eq!(loaded.target.movement.gravity_scale, 0.0);
        assert_eq!(loaded.target.movement.jump_z_velocity, 0.0);

        // Slightly taller than 2.1 * radius => Capsule!
        let tall = HitboxShape::from_dimensions_meters(0.40, 0.90);
        match tall {
            HitboxShape::Capsule {
                radius,
                half_length,
            } => {
                assert!((radius - 0.40).abs() < 1e-6);
                assert!((half_length - 0.05).abs() < 1e-6);
                assert!((tall.total_height() - 0.90).abs() < 1e-6);
            }
            other => panic!("expected Capsule, got {other:?}"),
        }
    }

    #[test]
    fn visual_scale_bot_spawn_bounds_and_uncapped_semiauto_parse_accurately() {
        let sce = "Name=Scaled Bot Test
Timelimit=60.0
PlayerProfile=P
AddedBots=ScaledBot.bot

[Bot Profile]
Name=ScaledBot
CharacterProfile=ScaledChar
SpawnOffsetMin=X=-250.0 Y=-100.0 Z=50.0
SpawnOffsetMax=X=250.0 Y=100.0 Z=200.0
SpawnDistanceMin=600.0
SpawnDistanceMax=950.0

[Character Profile]
Name=P
WeaponProfileNames=InstantClick

[Character Profile]
Name=ScaledChar
MainBBRadius=40.0
MainBBHeight=200.0
VisualScale=1.5
MaxHealth=50.0

[Weapon Profile]
Name=InstantClick
Category=SemiAuto
DamagePerShot=25.0
MagazineMax=3
AmmoPerShot=1
AmmoReloadedOnKill=3
CancelReloadOnKill=true
";

        let loaded = parse_sce(sce, "fallback", None).expect("expected valid parse");
        assert!((loaded.target.visual_scale - 1.5).abs() < 1e-6);
        assert!((loaded.target.radius_m - 0.60).abs() < 1e-5);
        assert!((loaded.target.height_m - 3.00).abs() < 1e-5);
        match loaded.target.hitbox {
            HitboxShape::Capsule {
                radius,
                half_length,
            } => {
                assert!((radius - 0.60).abs() < 1e-5);
                assert!((half_length - 0.90).abs() < 1e-5);
            }
            other => panic!("expected scaled Capsule, got {other:?}"),
        }

        // `[Bot Profile]` spawn offsets & distances (UE4 -> Bevy)
        assert_eq!(loaded.target.spawn_offset_min, Vec3::new(-1.0, 0.5, -2.5));
        assert_eq!(loaded.target.spawn_offset_max, Vec3::new(1.0, 2.0, 2.5));
        assert_eq!(loaded.target.spawn_distance_min_m, Some(6.0));
        assert_eq!(loaded.target.spawn_distance_max_m, Some(9.5));

        // Unconfigured SemiAuto `TimeBetweenShots` defaults to 0.0 (no artificial lockout).
        assert_eq!(loaded.weapon.category, WeaponCategory::SemiAuto);
        assert_eq!(loaded.weapon.time_between_shots, 0.0);
        assert_eq!(loaded.weapon.magazine_max, 3);
        assert_eq!(loaded.weapon.ammo_per_shot, 1);
        assert_eq!(loaded.weapon.ammo_reloaded_on_kill, 3);
        assert!(loaded.weapon.cancel_reload_on_kill);
    }

    #[test]
    fn ray_capsule_intersection_hits_cylinder_caps_and_rejects_misses() {
        let center = Vec3::new(0.0, 2.0, -10.0);
        let radius = 0.5;
        let half_length = 1.0; // Total height 3.0 m: spans y in [0.5, 3.5]

        // 1. Direct center hit on cylindrical body
        let ray_mid = Ray3d::new(Vec3::new(0.0, 2.0, 0.0), Dir3::NEG_Z);
        let t_mid = ray_capsule_intersection(ray_mid, center, radius, half_length)
            .expect("expected cylinder wall hit");
        assert!((t_mid - 9.5).abs() < 1e-5, "got {t_mid}");

        // 2. Hit on upper cylinder wall near y = 2.9
        let ray_upper_cyl = Ray3d::new(Vec3::new(0.0, 2.9, 0.0), Dir3::NEG_Z);
        let t_upper = ray_capsule_intersection(ray_upper_cyl, center, radius, half_length)
            .expect("expected upper cylinder hit");
        assert!((t_upper - 9.5).abs() < 1e-5, "got {t_upper}");

        // 3. Hit on top hemisphere cap at y = 3.3 (0.3 m above top cap center y = 3.0)
        let ray_top_cap = Ray3d::new(Vec3::new(0.0, 3.3, 0.0), Dir3::NEG_Z);
        let expected_top = 10.0 - (radius * radius - 0.3_f32 * 0.3).sqrt();
        let t_top = ray_capsule_intersection(ray_top_cap, center, radius, half_length)
            .expect("expected top hemisphere cap hit");
        assert!(
            (t_top - expected_top).abs() < 1e-5,
            "expected {expected_top}, got {t_top}"
        );

        // 4. Hit on bottom hemisphere cap at y = 0.7 (0.3 m below bottom cap center y = 1.0)
        let ray_bot_cap = Ray3d::new(Vec3::new(0.0, 0.7, 0.0), Dir3::NEG_Z);
        let t_bot = ray_capsule_intersection(ray_bot_cap, center, radius, half_length)
            .expect("expected bottom hemisphere cap hit");
        assert!(
            (t_bot - expected_top).abs() < 1e-5,
            "expected {expected_top}, got {t_bot}"
        );

        // 5. Straight vertical downward ray along capsule axis hits top of top cap (y = 3.5)
        let ray_down = Ray3d::new(Vec3::new(0.0, 6.0, -10.0), Dir3::NEG_Y);
        let t_down = ray_capsule_intersection(ray_down, center, radius, half_length)
            .expect("expected axial top-down hit");
        assert!((t_down - 2.5).abs() < 1e-5, "got {t_down}");

        // 6. Miss above top cap (y = 3.55 > 3.5) and off-axis horizontally (x = 0.55 > 0.5)
        assert!(
            ray_capsule_intersection(
                Ray3d::new(Vec3::new(0.0, 3.55, 0.0), Dir3::NEG_Z),
                center,
                radius,
                half_length,
            )
            .is_none()
        );
        assert!(
            ray_capsule_intersection(
                Ray3d::new(Vec3::new(0.55, 2.0, 0.0), Dir3::NEG_Z),
                center,
                radius,
                half_length,
            )
            .is_none()
        );

        // 7. Reject capsule behind camera
        assert!(
            ray_capsule_intersection(
                Ray3d::new(Vec3::new(0.0, 2.0, 0.0), Dir3::NEG_Z),
                Vec3::new(0.0, 2.0, 10.0),
                radius,
                half_length,
            )
            .is_none()
        );

        // 8. Closest hitbox hit mixes spheres and capsules accurately
        let candidates = [
            (
                1u32,
                Vec3::new(0.0, 2.0, -12.0),
                HitboxShape::Sphere { radius: 0.5 },
            ),
            (
                2u32,
                Vec3::new(0.0, 2.0, -8.0),
                HitboxShape::Capsule {
                    radius: 0.5,
                    half_length: 1.0,
                },
            ),
        ];
        let (hit_id, dist) =
            find_closest_hitbox_hit(ray_mid, candidates).expect("expected closest hitbox hit");
        assert_eq!(hit_id, 2u32);
        assert!((dist - 7.5).abs() < 1e-5);
    }

    #[test]
    fn parses_real_test_scenarios_directory_gracefully() {
        let dir = PathBuf::from(DEFAULT_SCENARIOS_DIR);
        if !dir.is_dir() {
            return;
        }

        let scenarios = load_scenarios_from_dir(&dir);
        assert!(
            !scenarios.is_empty(),
            "expected at least one .sce scenario in {}",
            dir.display()
        );

        // Verify alphabetical sorting
        for pair in scenarios.windows(2) {
            assert!(
                pair[0].name.to_ascii_lowercase() <= pair[1].name.to_ascii_lowercase(),
                "scenarios not sorted: '{}' > '{}'",
                pair[0].name,
                pair[1].name
            );
        }

        // Verify all loaded scenarios have sane non-zero dimensions and positive time limit.
        for s in &scenarios {
            assert!(!s.name.is_empty());
            assert!(s.time_limit > 0.0);
            assert!(s.bot_count >= 1);
            assert!(s.target.radius_m >= 0.05);
            assert!(s.target.max_health > 0.0);
        }

        // Spot-check diverse real scenarios if present in `test_scenarios/`.
        if let Some(s) = scenarios
            .iter()
            .find(|s| s.name == "1w3ts Pasu Perfected Micro Goated Larger")
        {
            assert_eq!(s.bot_count, 3);
            assert!((s.map_scale - 4.0).abs() < 1e-5);
            assert_eq!(s.target.hitbox, HitboxShape::Sphere { radius: 1.50 });
            assert!((s.target.radius_m - 1.50).abs() < 1e-5);
            assert!((s.target.height_m - 3.00).abs() < 1e-5);
            assert!((s.player_eye_height_m - 0.0).abs() < 1e-5);
            assert!(s.embedded_map.is_some());
        }

        if let Some(s) = scenarios.iter().find(|s| s.name == "ww4t Voltaic") {
            assert_eq!(s.bot_count, 4);
            assert_eq!(s.weapon.category, WeaponCategory::SemiAuto);
            assert!((s.weapon.damage_per_shot - 25.0).abs() < 1e-5);
            assert!((s.weapon.time_between_shots - 0.1).abs() < 1e-5);
            assert_eq!(s.weapon.magazine_max, 3);
            assert_eq!(s.weapon.ammo_reloaded_on_kill, 3);
            assert!(s.weapon.cancel_reload_on_kill);
            assert_eq!(s.target.hitbox, HitboxShape::Sphere { radius: 0.50 });
            assert!((s.target.max_health - 1.0).abs() < 1e-5);
        }

        if let Some(s) = scenarios.iter().find(|s| s.name == "SmoothBot Perfected") {
            assert_eq!(s.bot_count, 1);
            assert_eq!(s.weapon.category, WeaponCategory::FullyAuto);
            assert!((s.target.radius_m - 0.90).abs() < 1e-4);
            assert!((s.target.height_m - 5.00).abs() < 1e-4);
            assert_eq!(
                s.target.hitbox,
                HitboxShape::Capsule {
                    radius: 0.90,
                    half_length: 1.60,
                }
            );
            assert!((s.target.max_health - 300.0).abs() < 1e-4);
        }

        if let Some(s) = scenarios.iter().find(|s| s.name == "1wall 6targets small") {
            assert_eq!(s.bot_count, 6);
            assert_eq!(s.weapon.category, WeaponCategory::SemiAuto);
            assert!(s.target.floating);
            assert!((s.scoring.score_per_kill - 10.0).abs() < 1e-5);
        }

        if let Some(s) = scenarios.iter().find(|s| s.name == "Smoothsphere Viscose") {
            assert_eq!(s.bot_count, 1);
            assert_eq!(s.weapon.category, WeaponCategory::FullyAuto);
            assert!(s.target.invincible);
            assert!((s.scoring.score_per_damage - 3.0).abs() < 1e-5);
            assert!(matches!(s.target.hitbox, HitboxShape::Sphere { .. }));
            assert!(s.target.dodge.enabled);
        }

        if let Some(s) = scenarios.iter().find(|s| s.name == "Cata IC Fast Strafes") {
            assert_eq!(s.bot_count, 1);
            assert_eq!(s.weapon.category, WeaponCategory::FullyAuto);
            assert!(matches!(s.target.hitbox, HitboxShape::Capsule { .. }));
            assert!((s.target.radius_m - 0.58).abs() < 1e-4);
            assert!((s.target.height_m - 3.20).abs() < 1e-4);
            assert!(s.target.dodge.enabled);
        }

        if let Some(s) = scenarios.iter().find(|s| s.name == "voxTargetSwitch 2") {
            assert_eq!(s.bot_count, 4);
            assert_eq!(s.weapon.category, WeaponCategory::FullyAuto);
            assert!(matches!(s.target.hitbox, HitboxShape::Capsule { .. }));
            assert!((s.scoring.score_per_damage - 0.01).abs() < 1e-5);
        }

        if let Some(s) = scenarios
            .iter()
            .find(|s| s.name == "VT Controlsphere Viscose")
        {
            // Two DisableScoring=true repel bots must be ignored, leaving 1 Sphere Bot.
            assert_eq!(s.bot_count, 1);
            assert_eq!(s.target.name, "Sphere Bot");
            assert!(matches!(s.target.hitbox, HitboxShape::Sphere { .. }));
        }
    }
}
