use std::collections::HashMap;

use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::prelude::*;

use crate::bot_movement::CM_TO_METERS;
use crate::player_camera::{
    CAMERA_EYE_HEIGHT, CameraLook, apply_camera_spawn, spawn_player_camera,
};
use crate::sce_parser::LoadedScenario;
use crate::scenario_runtime::{TARGET_PLANE_Z, handle_reset, handle_shooting, setup_targets};
use crate::scenario_runtime::ScenarioChanged;
use crate::themes::{
    ActiveThemeMaterials, CeilingSurface, FloorSurface, RampSurface, WallSurface,
};
use crate::{ARENA_DEPTH, ARENA_WIDTH, WALL_HEIGHT};

const FALLBACK_WALL_THICKNESS: f32 = 0.5;
const JSON_BASE_UNIT_CM: f32 = 100.0;
const CYLINDER_SEGMENTS: usize = 24;
const TUBE_SEGMENTS: usize = 32;
const CONCAVE_SEGMENTS: usize = 12;
const SPHERE_RINGS: usize = 10;
const SPHERE_SECTORS: usize = 16;

/// Plugin managing KovaaK's embedded map geometry (`.map` Reflex and `.json` Map Editor),
/// invisible clip-brush containment bounds, player camera spawn placement, and fallback graybox.
pub struct MapLoaderPlugin;

impl Plugin for MapLoaderPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ActiveMapBounds>()
            .add_systems(
                Startup,
                setup_map_for_initial_scenario
                    .after(spawn_player_camera)
                    .before(setup_targets),
            )
            .add_systems(
                Update,
                reload_map_on_scenario_change
                    .after(handle_shooting)
                    .before(handle_reset),
            );
    }
}

/// Axis-aligned 3D bounding box in Bevy world meters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb3 {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb3 {
    pub fn new(min: Vec3, max: Vec3) -> Self {
        Self {
            min: min.min(max),
            max: min.max(max),
        }
    }

    pub fn from_points(points: &[Vec3]) -> Option<Self> {
        let mut iter = points.iter().copied();
        let first = iter.next()?;
        let mut min = first;
        let mut max = first;
        for p in iter {
            min = min.min(p);
            max = max.max(p);
        }
        Some(Self { min, max })
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            min: self.min.min(other.min),
            max: self.max.max(other.max),
        }
    }

    pub fn center(self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    #[allow(dead_code)]
    pub fn size(self) -> Vec3 {
        self.max - self.min
    }
}

/// Oriented 3D box volume (used by JSON `SpawnVolume` entities) in Bevy world meters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrientedBox3 {
    pub origin: Vec3,
    pub axis_u: Vec3,
    pub axis_v: Vec3,
    pub axis_w: Vec3,
}

impl OrientedBox3 {
    pub fn sample(self, u: f32, v: f32, w: f32) -> Vec3 {
        self.origin + self.axis_u * u + self.axis_v * v + self.axis_w * w
    }

    pub fn center(self) -> Vec3 {
        self.sample(0.5, 0.5, 0.5)
    }

    pub fn aabb(self) -> Aabb3 {
        let corners = [
            self.sample(0.0, 0.0, 0.0),
            self.sample(1.0, 0.0, 0.0),
            self.sample(0.0, 1.0, 0.0),
            self.sample(1.0, 1.0, 0.0),
            self.sample(0.0, 0.0, 1.0),
            self.sample(1.0, 0.0, 1.0),
            self.sample(0.0, 1.0, 1.0),
            self.sample(1.0, 1.0, 1.0),
        ];
        Aabb3::from_points(&corners).unwrap_or(Aabb3::new(self.origin, self.origin))
    }
}

/// Brush visibility and collision classification across Reflex `.map` and KovaaK's `.json` maps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrushKind {
    /// Normal solid geometry: rendered as lit static mesh and blocks movement.
    Solid,
    /// Decorative geometry (`DefaultNoCollision`): rendered visually, no movement collision.
    VisualOnly,
    /// Player/bot movement-only clip brush (`PLAYER CLIP`, `editor_clip`, `Clip`):
    /// never rendered and never blocks hitscan rays.
    PlayerClip,
    /// Weapon-only clip brush (`WEAPON CLIP`, `editor_weaponclip`): never rendered.
    WeaponClip,
    /// Full clip brush (`FULL CLIP`, `editor_fullclip`, `FullClip`): never rendered, blocks movement.
    FullClip,
}

impl BrushKind {
    /// Returns `true` when this brush should be triangulated and rendered visually.
    pub fn is_visible(self) -> bool {
        matches!(self, Self::Solid | Self::VisualOnly)
    }

    /// Returns `true` when this brush constrains bot/player movement.
    pub fn blocks_movement(self) -> bool {
        matches!(self, Self::Solid | Self::PlayerClip | Self::FullClip)
    }
}

/// Classifies a Reflex texture path or KovaaK's JSON brush name into a [`BrushKind`].
pub fn classify_brush_kind(name_or_texture: &str) -> BrushKind {
    let lower = name_or_texture.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return BrushKind::Solid;
    }

    if lower.contains("fullclip") || lower.contains("full clip") || lower.contains("full_clip") {
        return BrushKind::FullClip;
    }
    if lower.contains("weaponclip")
        || lower.contains("weapon clip")
        || lower.contains("weapon_clip")
    {
        return BrushKind::WeaponClip;
    }
    if lower.contains("playerclip")
        || lower.contains("player clip")
        || lower.contains("player_clip")
        || lower.contains("editor_clip")
        || lower == "clip"
    {
        return BrushKind::PlayerClip;
    }
    if lower.contains("nocollision") || lower.contains("no_collision") {
        return BrushKind::VisualOnly;
    }

    BrushKind::Solid
}

/// World-space triangle with outward unit normal in Bevy meters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MapTriangle {
    pub positions: [Vec3; 3],
    pub normal: Vec3,
}

/// Parsed map brush holding classification, world AABB, and optional visible surface triangles.
#[derive(Debug, Clone, PartialEq)]
pub struct MapBrush {
    pub kind: BrushKind,
    pub aabb: Aabb3,
    pub triangles: Vec<MapTriangle>,
}

/// Movement-only collision primitive derived from solid and clip brushes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MapCollider {
    Box {
        aabb: Aabb3,
        kind: BrushKind,
    },
    HollowCylinder {
        center_xz: Vec2,
        inner_radius: f32,
        outer_radius: f32,
        y_min: f32,
        y_max: f32,
        kind: BrushKind,
    },
    SolidCylinder {
        center_xz: Vec2,
        radius: f32,
        y_min: f32,
        y_max: f32,
        kind: BrushKind,
    },
}

/// Parsed player or bot spawn point in Bevy world meters.
#[derive(Debug, Clone, PartialEq)]
pub struct MapSpawnPoint {
    pub position: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    /// Bitmask: bit 0 = Team 1 (teamA), bit 1 = Team 2 (teamB).
    pub team_mask: u8,
    /// Optional profile restriction list from JSON `PermittedCharacterProfiles`.
    pub permitted_profiles: Vec<String>,
}

/// Parsed bot spawn volume box in Bevy world meters.
#[derive(Debug, Clone, PartialEq)]
pub struct MapSpawnVolume {
    pub volume: OrientedBox3,
    /// Bitmask: bit 0 = Team 1, bit 1 = Team 2.
    pub team_mask: u8,
    pub permitted_profiles: Vec<String>,
}

/// Fully parsed embedded map geometry and spawn entities in Bevy world meters.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedMap {
    pub brushes: Vec<MapBrush>,
    pub colliders: Vec<MapCollider>,
    pub spawn_points: Vec<MapSpawnPoint>,
    pub spawn_volumes: Vec<MapSpawnVolume>,
    pub world_aabb: Aabb3,
}

impl ParsedMap {
    pub fn visible_brush_count(&self) -> usize {
        self.brushes.iter().filter(|b| b.kind.is_visible()).count()
    }

    #[allow(dead_code)]
    pub fn clip_brush_count(&self) -> usize {
        self.brushes.iter().filter(|b| !b.kind.is_visible()).count()
    }
}

/// Active scenario's resolved arena bounds, player spawn, bot spawn region, and clip colliders.
#[derive(Resource, Debug, Clone)]
pub struct ActiveMapBounds {
    pub has_embedded_map: bool,
    #[allow(dead_code)]
    pub arena_bounds: Aabb3,
    #[allow(dead_code)]
    pub player_spawn_pos: Vec3,
    pub player_camera_pos: Vec3,
    pub player_look: CameraLook,
    pub bot_spawn_points: Vec<Vec3>,
    pub bot_spawn_volumes: Vec<OrientedBox3>,
    pub bot_bounds: Aabb3,
    pub bot_floor_y: f32,
    pub bot_ceiling_y: f32,
    pub movement_colliders: Vec<MapCollider>,
    pub spawn_distance_min_m: f32,
    pub spawn_distance_max_m: f32,
    pub spawn_distance_avg_m: f32,
}

impl Default for ActiveMapBounds {
    fn default() -> Self {
        Self::default_graybox()
    }
}

impl ActiveMapBounds {
    /// Default `24m x 24m x 8m` fallback graybox bounds used when a `.sce` has no embedded map.
    pub fn default_graybox() -> Self {
        let half_w = ARENA_WIDTH * 0.5;
        let half_d = ARENA_DEPTH * 0.5;
        let arena_bounds = Aabb3::new(
            Vec3::new(-half_w, 0.0, -half_d),
            Vec3::new(half_w, WALL_HEIGHT, half_d),
        );
        let default_dist = TARGET_PLANE_Z.abs();
        Self {
            has_embedded_map: false,
            arena_bounds,
            player_spawn_pos: Vec3::ZERO,
            player_camera_pos: Vec3::new(0.0, CAMERA_EYE_HEIGHT, 0.0),
            player_look: CameraLook::default(),
            bot_spawn_points: Vec::new(),
            bot_spawn_volumes: Vec::new(),
            bot_bounds: arena_bounds,
            bot_floor_y: 0.0,
            bot_ceiling_y: WALL_HEIGHT,
            movement_colliders: Vec::new(),
            spawn_distance_min_m: default_dist,
            spawn_distance_max_m: default_dist,
            spawn_distance_avg_m: default_dist,
        }
    }
}

/// Marker component attached to spawned map geometry entities (both embedded maps and graybox).
#[derive(Component)]
pub struct MapGeometryEntity;

/// Shared materials for arena floor, walls, and ceiling so depth cues stay crisp across maps.
#[derive(Resource)]
pub(crate) struct MapMaterials {
    floor: Handle<StandardMaterial>,
    wall_z: Handle<StandardMaterial>,
    wall_x: Handle<StandardMaterial>,
    ceiling: Handle<StandardMaterial>,
}

/// Converts a UE4 left-handed Z-up centimeter vector `(X_fwd, Y_right, Z_up)` to Bevy
/// right-handed Y-up meters `(X_right, Y_up, -Z_fwd)`.
pub fn ue4_cm_to_bevy_meters(ue_cm: Vec3) -> Vec3 {
    Vec3::new(ue_cm.y, ue_cm.z, -ue_cm.x) * CM_TO_METERS
}

/// Converts a raw KovaaK's JSON map coordinate (UE4 Z-up, unscaled by `MapScale`) into Bevy meters.
pub fn ue4_map_to_bevy_meters(ue_raw: Vec3, map_scale: f32) -> Vec3 {
    ue4_cm_to_bevy_meters(ue_raw * map_scale)
}

/// Converts a raw Reflex `.map` coordinate (Y-up, `+Z` forward, unscaled by `MapScale`) into Bevy meters.
pub fn reflex_map_to_bevy_meters(reflex_raw: Vec3, map_scale: f32) -> Vec3 {
    Vec3::new(reflex_raw.x, reflex_raw.y, -reflex_raw.z) * (map_scale * CM_TO_METERS)
}

/// Extracts the raw embedded map section following `[Map Data]` (or `[MapData]`) from a `.sce` string.
pub fn extract_map_data_section(sce_content: &str) -> Option<&str> {
    let stripped = sce_content.trim_start_matches('\u{FEFF}');
    let mut offset = 0usize;
    for raw_line in stripped.split_inclusive('\n') {
        let trimmed = raw_line.trim();
        let next_offset = offset + raw_line.len();
        if trimmed.eq_ignore_ascii_case("[map data]") || trimmed.eq_ignore_ascii_case("[mapdata]") {
            let rest = stripped[next_offset..].trim();
            return (!rest.is_empty()).then_some(rest);
        }
        offset = next_offset;
    }
    None
}

/// Parses an embedded KovaaK's map block (either `.json` Map Editor or Reflex `.map` v8 format).
pub fn parse_embedded_map(map_data: &str, map_scale: f32) -> Option<ParsedMap> {
    let trimmed = map_data.trim();
    if trimmed.is_empty() {
        return None;
    }
    let scale = if map_scale.is_finite() && map_scale > 0.0 {
        map_scale
    } else {
        1.0
    };

    if trimmed.starts_with('{') {
        parse_json_map(trimmed, scale)
    } else if trimmed
        .get(..10)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("reflex map"))
        || trimmed.contains("\n\tbrush")
        || trimmed.contains("\nbrush")
    {
        parse_reflex_map(trimmed, scale)
    } else {
        None
    }
}

// ============================================================================
// Reflex `.map` v8 Parser
// ============================================================================

fn parse_reflex_map(data: &str, map_scale: f32) -> Option<ParsedMap> {
    let lines: Vec<&str> = data.lines().collect();

    // If a `global` section exists, skip any preceding `prefab <name>` template blocks.
    let start_idx = lines
        .iter()
        .position(|line| line.trim().eq_ignore_ascii_case("global"))
        .map(|idx| idx + 1)
        .unwrap_or(0);

    let mut brushes = Vec::new();
    let mut colliders = Vec::new();
    let mut spawn_points = Vec::new();

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        None,
        BrushHeader,
        BrushVertices,
        BrushFaces,
        Entity,
    }

    let mut section = Section::None;
    let mut cur_verts: Vec<Vec3> = Vec::new();
    let mut cur_faces: Vec<(Vec<usize>, String)> = Vec::new();

    let mut cur_entity_type = String::new();
    let mut cur_entity_pos = Vec3::ZERO;
    let mut cur_entity_angles = Vec3::ZERO;
    let mut cur_team_a = true;
    let mut cur_team_b = true;

    let flush_brush = |verts: &mut Vec<Vec3>,
                       faces: &mut Vec<(Vec<usize>, String)>,
                       brushes: &mut Vec<MapBrush>,
                       colliders: &mut Vec<MapCollider>| {
        if verts.is_empty() {
            faces.clear();
            return;
        }
        let Some(aabb) = Aabb3::from_points(verts) else {
            verts.clear();
            faces.clear();
            return;
        };

        // Determine brush kind from face textures.
        let mut kind = BrushKind::Solid;
        for (_, tex) in faces.iter() {
            let k = classify_brush_kind(tex);
            if k != BrushKind::Solid {
                kind = k;
                break;
            }
        }

        let centroid = verts.iter().copied().sum::<Vec3>() / (verts.len() as f32);
        let mut triangles = Vec::new();
        if kind.is_visible() {
            for (indices, _) in faces.iter() {
                triangulate_convex_polygon(verts, indices, centroid, &mut triangles);
            }
        }

        if kind.blocks_movement() {
            colliders.push(MapCollider::Box { aabb, kind });
        }
        brushes.push(MapBrush {
            kind,
            aabb,
            triangles,
        });

        verts.clear();
        faces.clear();
    };

    let flush_entity = |entity_type: &mut String,
                        pos: &mut Vec3,
                        angles: &mut Vec3,
                        team_a: &mut bool,
                        team_b: &mut bool,
                        spawn_points: &mut Vec<MapSpawnPoint>| {
        if entity_type.eq_ignore_ascii_case("PlayerSpawn") {
            let team_mask = (if *team_a { 1 } else { 0 }) | (if *team_b { 2 } else { 0 });
            spawn_points.push(MapSpawnPoint {
                position: reflex_map_to_bevy_meters(*pos, map_scale),
                yaw: -angles.x.to_radians(),
                pitch: (-angles.y.to_radians()).clamp(-1.4, 1.4),
                team_mask,
                permitted_profiles: Vec::new(),
            });
        }
        entity_type.clear();
        *pos = Vec3::ZERO;
        *angles = Vec3::ZERO;
        *team_a = true;
        *team_b = true;
    };

    for &raw_line in &lines[start_idx..] {
        let s = raw_line.trim();
        if s.is_empty() {
            continue;
        }

        if s == "brush" {
            match section {
                Section::BrushHeader | Section::BrushVertices | Section::BrushFaces => {
                    flush_brush(&mut cur_verts, &mut cur_faces, &mut brushes, &mut colliders);
                }
                Section::Entity => {
                    flush_entity(
                        &mut cur_entity_type,
                        &mut cur_entity_pos,
                        &mut cur_entity_angles,
                        &mut cur_team_a,
                        &mut cur_team_b,
                        &mut spawn_points,
                    );
                }
                Section::None => {}
            }
            section = Section::BrushHeader;
            continue;
        }

        if s == "entity" {
            match section {
                Section::BrushHeader | Section::BrushVertices | Section::BrushFaces => {
                    flush_brush(&mut cur_verts, &mut cur_faces, &mut brushes, &mut colliders);
                }
                Section::Entity => {
                    flush_entity(
                        &mut cur_entity_type,
                        &mut cur_entity_pos,
                        &mut cur_entity_angles,
                        &mut cur_team_a,
                        &mut cur_team_b,
                        &mut spawn_points,
                    );
                }
                Section::None => {}
            }
            section = Section::Entity;
            continue;
        }

        if s == "vertices" && matches!(section, Section::BrushHeader | Section::BrushFaces) {
            section = Section::BrushVertices;
            continue;
        }
        if s == "faces" && matches!(section, Section::BrushHeader | Section::BrushVertices) {
            section = Section::BrushFaces;
            continue;
        }
        if s.starts_with("prefab ") {
            match section {
                Section::BrushHeader | Section::BrushVertices | Section::BrushFaces => {
                    flush_brush(&mut cur_verts, &mut cur_faces, &mut brushes, &mut colliders);
                }
                Section::Entity => {
                    flush_entity(
                        &mut cur_entity_type,
                        &mut cur_entity_pos,
                        &mut cur_entity_angles,
                        &mut cur_team_a,
                        &mut cur_team_b,
                        &mut spawn_points,
                    );
                }
                Section::None => {}
            }
            section = Section::None;
            continue;
        }

        match section {
            Section::BrushVertices => {
                let mut parts = s.split_whitespace();
                if let (Some(xs), Some(ys), Some(zs)) = (parts.next(), parts.next(), parts.next())
                    && let (Ok(x), Ok(y), Ok(z)) =
                        (xs.parse::<f32>(), ys.parse::<f32>(), zs.parse::<f32>())
                    && x.is_finite()
                    && y.is_finite()
                    && z.is_finite()
                {
                    cur_verts.push(reflex_map_to_bevy_meters(Vec3::new(x, y, z), map_scale));
                }
            }
            Section::BrushFaces => {
                // Format: u_off v_off u_scale v_scale rot idx0 idx1 idx2 ... 0xFLAGS [texture]
                let tokens: Vec<&str> = s.split_whitespace().collect();
                if tokens.len() >= 9
                    && let Some(hex_pos) = tokens
                        .iter()
                        .skip(5)
                        .position(|t| t.starts_with("0x") || t.starts_with("0X"))
                        .map(|p| p + 5)
                {
                    let indices: Vec<usize> = tokens[5..hex_pos]
                        .iter()
                        .filter_map(|t| t.parse::<usize>().ok())
                        .collect();
                    let tex = if hex_pos + 1 < tokens.len() {
                        tokens[hex_pos + 1..].join(" ")
                    } else {
                        String::new()
                    };
                    if indices.len() >= 3 {
                        cur_faces.push((indices, tex));
                    }
                }
            }
            Section::Entity => {
                let tokens: Vec<&str> = s.split_whitespace().collect();
                if tokens.len() >= 2 && tokens[0] == "type" {
                    cur_entity_type = tokens[1].to_string();
                } else if tokens.len() >= 5 && tokens[0] == "Vector3" {
                    if let (Ok(x), Ok(y), Ok(z)) = (
                        tokens[2].parse::<f32>(),
                        tokens[3].parse::<f32>(),
                        tokens[4].parse::<f32>(),
                    ) {
                        if tokens[1].eq_ignore_ascii_case("position") {
                            cur_entity_pos = Vec3::new(x, y, z);
                        } else if tokens[1].eq_ignore_ascii_case("angles") {
                            cur_entity_angles = Vec3::new(x, y, z);
                        }
                    }
                } else if tokens.len() >= 3 && tokens[0] == "Bool8" {
                    let val = tokens[2] != "0" && !tokens[2].eq_ignore_ascii_case("false");
                    if tokens[1].eq_ignore_ascii_case("teamA") {
                        cur_team_a = val;
                    } else if tokens[1].eq_ignore_ascii_case("teamB") {
                        cur_team_b = val;
                    }
                }
            }
            Section::None | Section::BrushHeader => {}
        }
    }

    match section {
        Section::BrushHeader | Section::BrushVertices | Section::BrushFaces => {
            flush_brush(&mut cur_verts, &mut cur_faces, &mut brushes, &mut colliders);
        }
        Section::Entity => {
            flush_entity(
                &mut cur_entity_type,
                &mut cur_entity_pos,
                &mut cur_entity_angles,
                &mut cur_team_a,
                &mut cur_team_b,
                &mut spawn_points,
            );
        }
        Section::None => {}
    }

    finalize_parsed_map(brushes, colliders, spawn_points, Vec::new())
}

/// Triangulates a convex polygon face (handling Reflex's reversed winding after `Z -> -Z`)
/// and verifies the triangle normal points outward relative to `brush_centroid`.
fn triangulate_convex_polygon(
    verts: &[Vec3],
    indices: &[usize],
    brush_centroid: Vec3,
    out: &mut Vec<MapTriangle>,
) {
    if indices.len() < 3 {
        return;
    }

    let poly: Vec<Vec3> = indices
        .iter()
        .filter_map(|&idx| verts.get(idx).copied())
        .collect();
    if poly.len() < 3 {
        return;
    }

    let face_center = poly.iter().copied().sum::<Vec3>() / (poly.len() as f32);
    let outward_hint = face_center - brush_centroid;

    // Default reversed fan `(v0, v_{i+1}, v_i)` accounts for Reflex Z-flip.
    let mut flip = false;
    for i in 1..poly.len() - 1 {
        let e1 = poly[i + 1] - poly[0];
        let e2 = poly[i] - poly[0];
        let n = e1.cross(e2);
        if n.length_squared() > 1e-8 {
            if n.dot(outward_hint) < 0.0 {
                flip = true;
            }
            break;
        }
    }

    for i in 1..poly.len() - 1 {
        let (a, b, c) = if flip {
            (poly[0], poly[i], poly[i + 1])
        } else {
            (poly[0], poly[i + 1], poly[i])
        };
        let raw_n = (b - a).cross(c - a);
        let len_sq = raw_n.length_squared();
        if len_sq > 1e-10 {
            out.push(MapTriangle {
                positions: [a, b, c],
                normal: raw_n / len_sq.sqrt(),
            });
        }
    }
}

// ============================================================================
// KovaaK's JSON Map Editor (`"version": "1.0.0"`) Parser
// ============================================================================

#[derive(Debug, Clone)]
enum JsonVal {
    Null,
    Bool,
    Number(f64),
    Str(String),
    Array(Vec<JsonVal>),
    Object(HashMap<String, JsonVal>),
}

impl JsonVal {
    fn as_object(&self) -> Option<&HashMap<String, JsonVal>> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[JsonVal]> {
        match self {
            Self::Array(arr) => Some(arr),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) => Some(*n),
            Self::Str(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    }
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.skip_ws();
        self.bytes.get(self.pos).copied()
    }

    fn parse_value(&mut self) -> Option<JsonVal> {
        match self.peek()? {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => self.parse_string().map(JsonVal::Str),
            b't' => self.parse_literal(b"true", JsonVal::Bool),
            b'f' => self.parse_literal(b"false", JsonVal::Bool),
            b'n' => self.parse_literal(b"null", JsonVal::Null),
            b'-' | b'0'..=b'9' => self.parse_number().map(JsonVal::Number),
            _ => None,
        }
    }

    fn parse_literal(&mut self, expected: &[u8], val: JsonVal) -> Option<JsonVal> {
        self.skip_ws();
        if self.bytes.get(self.pos..self.pos + expected.len()) == Some(expected) {
            self.pos += expected.len();
            Some(val)
        } else {
            None
        }
    }

    fn parse_string(&mut self) -> Option<String> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'"') {
            return None;
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Some(out),
                b'\\' => {
                    let esc = *self.bytes.get(self.pos)?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hex = std::str::from_utf8(self.bytes.get(self.pos..self.pos + 4)?)
                                .ok()?;
                            self.pos += 4;
                            if let Ok(code) = u32::from_str_radix(hex, 16)
                                && let Some(ch) = char::from_u32(code)
                            {
                                out.push(ch);
                            }
                        }
                        other => out.push(other as char),
                    }
                }
                _ => {
                    // Copy raw UTF-8 chunk up to next quote/backslash
                    let start = self.pos - 1;
                    while self.pos < self.bytes.len()
                        && self.bytes[self.pos] != b'"'
                        && self.bytes[self.pos] != b'\\'
                    {
                        self.pos += 1;
                    }
                    let slice = &self.bytes[start..self.pos];
                    out.push_str(&String::from_utf8_lossy(slice));
                }
            }
        }
        None
    }

    fn parse_number(&mut self) -> Option<f64> {
        self.skip_ws();
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while self.pos < self.bytes.len()
            && matches!(
                self.bytes[self.pos],
                b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'
            )
        {
            self.pos += 1;
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).ok()?;
        s.parse::<f64>().ok()
    }

    fn parse_array(&mut self) -> Option<JsonVal> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'[') {
            return None;
        }
        self.pos += 1;
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Some(JsonVal::Array(items));
        }
        loop {
            items.push(self.parse_value()?);
            match self.peek()? {
                b',' => {
                    self.pos += 1;
                }
                b']' => {
                    self.pos += 1;
                    return Some(JsonVal::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_object(&mut self) -> Option<JsonVal> {
        self.skip_ws();
        if self.bytes.get(self.pos) != Some(&b'{') {
            return None;
        }
        self.pos += 1;
        let mut map = HashMap::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Some(JsonVal::Object(map));
        }
        loop {
            let key = self.parse_string()?;
            if self.peek() != Some(b':') {
                return None;
            }
            self.pos += 1;
            let val = self.parse_value()?;
            map.insert(key, val);
            match self.peek()? {
                b',' => {
                    self.pos += 1;
                }
                b'}' => {
                    self.pos += 1;
                    return Some(JsonVal::Object(map));
                }
                _ => return None,
            }
        }
    }
}

fn parse_csv_vec3(raw: &str) -> Option<Vec3> {
    let mut parts = raw.split(',').map(|s| s.trim().parse::<f32>().ok());
    let x = parts.next()??;
    let y = parts.next()??;
    let z = parts.next()??;
    if x.is_finite() && y.is_finite() && z.is_finite() {
        Some(Vec3::new(x, y, z))
    } else {
        None
    }
}

/// Applies KovaaK's JSON UE4 `(roll_x, pitch_y, yaw_z)` rotation (degrees) to a UE4 local point.
fn rotate_ue4_point(p: Vec3, rot_deg: Vec3) -> Vec3 {
    let roll = rot_deg.x.to_radians();
    let pitch = rot_deg.y.to_radians();
    let yaw = rot_deg.z.to_radians();

    // 1. Roll around +X
    let (sr, cr) = roll.sin_cos();
    let p1 = Vec3::new(p.x, p.y * cr - p.z * sr, p.y * sr + p.z * cr);

    // 2. Pitch around +Y (positive pitch lifts +X toward +Z)
    let (sp, cp) = pitch.sin_cos();
    let p2 = Vec3::new(p1.x * cp - p1.z * sp, p1.y, p1.x * sp + p1.z * cp);

    // 3. Yaw around +Z (positive yaw rotates +X toward +Y)
    let (sy, cy) = yaw.sin_cos();
    Vec3::new(p2.x * cy - p2.y * sy, p2.x * sy + p2.y * cy, p2.z)
}

/// Transforms a local UE4 brush vertex (in `[0, 100]` or `[-50, 50]` base cm) to Bevy world meters.
fn transform_json_local_to_bevy(
    local_cm: Vec3,
    loc_ue: Vec3,
    rot_deg: Vec3,
    scale_ue: Vec3,
    map_scale: f32,
) -> Vec3 {
    let scaled = local_cm * scale_ue;
    let rotated = rotate_ue4_point(scaled, rot_deg);
    let world_ue = loc_ue + rotated;
    ue4_map_to_bevy_meters(world_ue, map_scale)
}

#[allow(clippy::too_many_arguments)]
fn push_ue4_tri(
    a_local: Vec3,
    b_local: Vec3,
    c_local: Vec3,
    loc_ue: Vec3,
    rot_deg: Vec3,
    scale_ue: Vec3,
    map_scale: f32,
    out: &mut Vec<MapTriangle>,
) {
    // UE4 -> Bevy swaps handedness (det = -1), so swap `(b, c)` to preserve outward CCW winding!
    let a = transform_json_local_to_bevy(a_local, loc_ue, rot_deg, scale_ue, map_scale);
    let b = transform_json_local_to_bevy(c_local, loc_ue, rot_deg, scale_ue, map_scale);
    let c = transform_json_local_to_bevy(b_local, loc_ue, rot_deg, scale_ue, map_scale);
    let raw_n = (b - a).cross(c - a);
    let len_sq = raw_n.length_squared();
    if len_sq > 1e-10 {
        out.push(MapTriangle {
            positions: [a, b, c],
            normal: raw_n / len_sq.sqrt(),
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn push_ue4_quad(
    v0: Vec3,
    v1: Vec3,
    v2: Vec3,
    v3: Vec3,
    loc_ue: Vec3,
    rot_deg: Vec3,
    scale_ue: Vec3,
    map_scale: f32,
    out: &mut Vec<MapTriangle>,
) {
    push_ue4_tri(v0, v1, v2, loc_ue, rot_deg, scale_ue, map_scale, out);
    push_ue4_tri(v0, v2, v3, loc_ue, rot_deg, scale_ue, map_scale, out);
}

fn build_ue4_corner_box_tris(
    loc_ue: Vec3,
    rot_deg: Vec3,
    scale_ue: Vec3,
    map_scale: f32,
    out: &mut Vec<MapTriangle>,
) -> Aabb3 {
    let u = JSON_BASE_UNIT_CM;
    let corners_local = [
        Vec3::new(0.0, 0.0, 0.0), // 0
        Vec3::new(u, 0.0, 0.0),   // 1
        Vec3::new(u, u, 0.0),     // 2
        Vec3::new(0.0, u, 0.0),   // 3
        Vec3::new(0.0, 0.0, u),   // 4
        Vec3::new(u, 0.0, u),     // 5
        Vec3::new(u, u, u),       // 6
        Vec3::new(0.0, u, u),     // 7
    ];

    let world_corners: Vec<Vec3> = corners_local
        .iter()
        .map(|&p| transform_json_local_to_bevy(p, loc_ue, rot_deg, scale_ue, map_scale))
        .collect();
    let aabb = Aabb3::from_points(&world_corners).unwrap_or(Aabb3::new(Vec3::ZERO, Vec3::ZERO));

    // Faces ordered so right-hand cross product in UE4 points OUTWARD; `push_ue4_quad` flips
    // winding for the UE4 -> Bevy reflection. Verify: for top face (4, 5, 6, 7):
    // In UE4, (v5 - v4) x (v6 - v4) = (+X) x (+X + Y) = +Z (outward UP!).
    let faces = [
        (4, 5, 6, 7), // +Z top
        (0, 3, 2, 1), // -Z bottom
        (1, 2, 6, 5), // +X
        (0, 4, 7, 3), // -X
        (3, 7, 6, 2), // +Y
        (0, 1, 5, 4), // -Y
    ];
    for (i0, i1, i2, i3) in faces {
        push_ue4_quad(
            corners_local[i0],
            corners_local[i1],
            corners_local[i2],
            corners_local[i3],
            loc_ue,
            rot_deg,
            scale_ue,
            map_scale,
            out,
        );
    }

    aabb
}

fn build_ue4_cylinder_tris(
    loc_ue: Vec3,
    rot_deg: Vec3,
    scale_ue: Vec3,
    map_scale: f32,
    hollow: bool,
    out: &mut Vec<MapTriangle>,
) -> Aabb3 {
    let r = JSON_BASE_UNIT_CM * 0.5;
    let h = JSON_BASE_UNIT_CM;
    let segs = if hollow {
        TUBE_SEGMENTS
    } else {
        CYLINDER_SEGMENTS
    };

    let mut sample_pts = Vec::with_capacity(segs * 2);
    let ring = |radius: f32, z: f32| -> Vec<Vec3> {
        (0..segs)
            .map(|i| {
                let a = (i as f32 / segs as f32) * std::f32::consts::TAU;
                Vec3::new(a.cos() * radius, a.sin() * radius, z)
            })
            .collect()
    };

    let bot_outer = ring(r, 0.0);
    let top_outer = ring(r, h);
    for &p in bot_outer.iter().chain(top_outer.iter()) {
        sample_pts.push(transform_json_local_to_bevy(
            p, loc_ue, rot_deg, scale_ue, map_scale,
        ));
    }

    let aabb = Aabb3::from_points(&sample_pts).unwrap_or(Aabb3::new(Vec3::ZERO, Vec3::ZERO));

    // Outer wall
    for i in 0..segs {
        let j = (i + 1) % segs;
        push_ue4_quad(
            bot_outer[i],
            bot_outer[j],
            top_outer[j],
            top_outer[i],
            loc_ue,
            rot_deg,
            scale_ue,
            map_scale,
            out,
        );
    }

    if hollow {
        // Inner wall (facing inward so players inside cylindrical arenas like VT Controlsphere see the wall!)
        let r_in = r * 0.94;
        let bot_inner = ring(r_in, 0.0);
        let top_inner = ring(r_in, h);
        for i in 0..segs {
            let j = (i + 1) % segs;
            push_ue4_quad(
                bot_inner[j],
                bot_inner[i],
                top_inner[i],
                top_inner[j],
                loc_ue,
                rot_deg,
                scale_ue,
                map_scale,
                out,
            );
            // Top & bottom rims
            push_ue4_quad(
                top_outer[i],
                top_outer[j],
                top_inner[j],
                top_inner[i],
                loc_ue,
                rot_deg,
                scale_ue,
                map_scale,
                out,
            );
            push_ue4_quad(
                bot_inner[i],
                bot_inner[j],
                bot_outer[j],
                bot_outer[i],
                loc_ue,
                rot_deg,
                scale_ue,
                map_scale,
                out,
            );
        }
    } else {
        // Solid top & bottom caps
        let bot_center = Vec3::new(0.0, 0.0, 0.0);
        let top_center = Vec3::new(0.0, 0.0, h);
        for i in 0..segs {
            let j = (i + 1) % segs;
            push_ue4_tri(
                top_center,
                top_outer[i],
                top_outer[j],
                loc_ue,
                rot_deg,
                scale_ue,
                map_scale,
                out,
            );
            push_ue4_tri(
                bot_center,
                bot_outer[j],
                bot_outer[i],
                loc_ue,
                rot_deg,
                scale_ue,
                map_scale,
                out,
            );
        }
    }

    aabb
}

fn build_ue4_concave_corner_tris(
    loc_ue: Vec3,
    rot_deg: Vec3,
    scale_ue: Vec3,
    map_scale: f32,
    out: &mut Vec<MapTriangle>,
) -> Aabb3 {
    // Quarter-circle corner filler inside `[0, 100]^3`: solid corner at `(0, 0)` with curved
    // concave face facing `(100, 100)`.
    let u = JSON_BASE_UNIT_CM;
    let mut arc_bot = Vec::with_capacity(CONCAVE_SEGMENTS + 1);
    let mut arc_top = Vec::with_capacity(CONCAVE_SEGMENTS + 1);
    for i in 0..=CONCAVE_SEGMENTS {
        let t = (i as f32 / CONCAVE_SEGMENTS as f32) * std::f32::consts::FRAC_PI_2;
        let x = u - t.cos() * u;
        let y = u - t.sin() * u;
        arc_bot.push(Vec3::new(x, y, 0.0));
        arc_top.push(Vec3::new(x, y, u));
    }

    let c_bot = Vec3::new(0.0, 0.0, 0.0);
    let c_top = Vec3::new(0.0, 0.0, u);
    let mut pts = vec![
        transform_json_local_to_bevy(c_bot, loc_ue, rot_deg, scale_ue, map_scale),
        transform_json_local_to_bevy(c_top, loc_ue, rot_deg, scale_ue, map_scale),
    ];
    for &p in arc_bot.iter().chain(arc_top.iter()) {
        pts.push(transform_json_local_to_bevy(
            p, loc_ue, rot_deg, scale_ue, map_scale,
        ));
    }
    let aabb = Aabb3::from_points(&pts).unwrap_or(Aabb3::new(Vec3::ZERO, Vec3::ZERO));

    for i in 0..CONCAVE_SEGMENTS {
        // Curved inward-facing wall
        push_ue4_quad(
            arc_bot[i + 1],
            arc_bot[i],
            arc_top[i],
            arc_top[i + 1],
            loc_ue,
            rot_deg,
            scale_ue,
            map_scale,
            out,
        );
        // Top cap
        push_ue4_tri(
            c_top,
            arc_top[i + 1],
            arc_top[i],
            loc_ue,
            rot_deg,
            scale_ue,
            map_scale,
            out,
        );
        // Bottom cap
        push_ue4_tri(
            c_bot,
            arc_bot[i],
            arc_bot[i + 1],
            loc_ue,
            rot_deg,
            scale_ue,
            map_scale,
            out,
        );
    }

    aabb
}

fn build_ue4_sphere_tris(
    loc_ue: Vec3,
    rot_deg: Vec3,
    scale_ue: Vec3,
    map_scale: f32,
    out: &mut Vec<MapTriangle>,
) -> Aabb3 {
    let r = JSON_BASE_UNIT_CM * 0.5;
    let mut pts = Vec::new();
    let sample = |ring: usize, sec: usize| -> Vec3 {
        let phi = (ring as f32 / SPHERE_RINGS as f32) * std::f32::consts::PI;
        let theta = (sec as f32 / SPHERE_SECTORS as f32) * std::f32::consts::TAU;
        Vec3::new(
            r * phi.sin() * theta.cos(),
            r * phi.sin() * theta.sin(),
            r * (1.0 - phi.cos()),
        )
    };

    for ring in 0..SPHERE_RINGS {
        for sec in 0..SPHERE_SECTORS {
            let p00 = sample(ring, sec);
            let p10 = sample(ring + 1, sec);
            let p11 = sample(ring + 1, sec + 1);
            let p01 = sample(ring, sec + 1);
            pts.push(transform_json_local_to_bevy(
                p00, loc_ue, rot_deg, scale_ue, map_scale,
            ));
            pts.push(transform_json_local_to_bevy(
                p10, loc_ue, rot_deg, scale_ue, map_scale,
            ));
            push_ue4_quad(
                p00, p10, p11, p01, loc_ue, rot_deg, scale_ue, map_scale, out,
            );
        }
    }

    Aabb3::from_points(&pts).unwrap_or(Aabb3::new(Vec3::ZERO, Vec3::ZERO))
}

fn build_ue4_ramp_tris(
    loc_ue: Vec3,
    rot_deg: Vec3,
    scale_ue: Vec3,
    map_scale: f32,
    out: &mut Vec<MapTriangle>,
) -> Aabb3 {
    let u = JSON_BASE_UNIT_CM;
    let v = [
        Vec3::new(0.0, 0.0, 0.0), // 0
        Vec3::new(u, 0.0, 0.0),   // 1
        Vec3::new(u, u, 0.0),     // 2
        Vec3::new(0.0, u, 0.0),   // 3
        Vec3::new(u, 0.0, u),     // 4
        Vec3::new(u, u, u),       // 5
    ];
    let world_pts: Vec<Vec3> = v
        .iter()
        .map(|&p| transform_json_local_to_bevy(p, loc_ue, rot_deg, scale_ue, map_scale))
        .collect();
    let aabb = Aabb3::from_points(&world_pts).unwrap_or(Aabb3::new(Vec3::ZERO, Vec3::ZERO));

    push_ue4_quad(
        v[0], v[3], v[2], v[1], loc_ue, rot_deg, scale_ue, map_scale, out,
    ); // bottom
    push_ue4_quad(
        v[1], v[2], v[5], v[4], loc_ue, rot_deg, scale_ue, map_scale, out,
    ); // back +X
    push_ue4_quad(
        v[0], v[4], v[5], v[3], loc_ue, rot_deg, scale_ue, map_scale, out,
    ); // slope
    push_ue4_tri(v[0], v[1], v[4], loc_ue, rot_deg, scale_ue, map_scale, out); // -Y side
    push_ue4_tri(v[3], v[5], v[2], loc_ue, rot_deg, scale_ue, map_scale, out); // +Y side

    aabb
}

fn parse_json_map(data: &str, map_scale: f32) -> Option<ParsedMap> {
    let mut parser = JsonParser::new(data);
    let root = parser.parse_value()?;
    let root_obj = root.as_object()?;
    let objects = root_obj.get("objects")?.as_array()?;

    let mut brushes = Vec::new();
    let mut colliders = Vec::new();
    let mut spawn_points = Vec::new();
    let mut spawn_volumes = Vec::new();

    for item in objects {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let obj_type = obj.get("type").and_then(JsonVal::as_str).unwrap_or("");
        let name = obj.get("name").and_then(JsonVal::as_str).unwrap_or("");
        let loc_ue = obj
            .get("location")
            .and_then(JsonVal::as_str)
            .and_then(parse_csv_vec3)
            .unwrap_or(Vec3::ZERO);
        let rot_deg = obj
            .get("rotation")
            .and_then(JsonVal::as_str)
            .and_then(parse_csv_vec3)
            .unwrap_or(Vec3::ZERO);
        let scale_ue = obj
            .get("scale")
            .and_then(JsonVal::as_str)
            .and_then(parse_csv_vec3)
            .unwrap_or(Vec3::ONE);

        if obj_type.eq_ignore_ascii_case("brush") {
            let kind = classify_brush_kind(name);
            let mesh_name = obj.get("mesh").and_then(JsonVal::as_str).unwrap_or("Cube");
            let mut triangles = Vec::new();

            let mesh_lower = mesh_name.to_ascii_lowercase();
            let aabb = if kind.is_visible() {
                match mesh_lower.as_str() {
                    "tube" => build_ue4_cylinder_tris(
                        loc_ue,
                        rot_deg,
                        scale_ue,
                        map_scale,
                        true,
                        &mut triangles,
                    ),
                    "cylinder" | "torus" | "pipe" | "pipe90" | "widecapsule" | "narrowcapsule" => {
                        build_ue4_cylinder_tris(
                            loc_ue,
                            rot_deg,
                            scale_ue,
                            map_scale,
                            false,
                            &mut triangles,
                        )
                    }
                    "concave" => build_ue4_concave_corner_tris(
                        loc_ue,
                        rot_deg,
                        scale_ue,
                        map_scale,
                        &mut triangles,
                    ),
                    "sphere" | "dome" => {
                        build_ue4_sphere_tris(loc_ue, rot_deg, scale_ue, map_scale, &mut triangles)
                    }
                    "ramp" | "halframp" | "wedgea" | "wedgeb" => {
                        build_ue4_ramp_tris(loc_ue, rot_deg, scale_ue, map_scale, &mut triangles)
                    }
                    _ => build_ue4_corner_box_tris(
                        loc_ue,
                        rot_deg,
                        scale_ue,
                        map_scale,
                        &mut triangles,
                    ),
                }
            } else {
                // Invisible clip brush: compute exact world AABB without generating render triangles.
                compute_json_brush_aabb(&mesh_lower, loc_ue, rot_deg, scale_ue, map_scale)
            };

            if kind.blocks_movement() {
                let collider = match mesh_lower.as_str() {
                    "tube" => {
                        let center = ue4_map_to_bevy_meters(loc_ue, map_scale);
                        let outer_r = (scale_ue.x.abs().max(scale_ue.y.abs()))
                            * (JSON_BASE_UNIT_CM * 0.5)
                            * map_scale
                            * CM_TO_METERS;
                        MapCollider::HollowCylinder {
                            center_xz: Vec2::new(center.x, center.z),
                            inner_radius: outer_r * 0.94,
                            outer_radius: outer_r,
                            y_min: aabb.min.y,
                            y_max: aabb.max.y,
                            kind,
                        }
                    }
                    "cylinder" | "dome" | "sphere" => {
                        let center = ue4_map_to_bevy_meters(loc_ue, map_scale);
                        let radius = (scale_ue.x.abs().max(scale_ue.y.abs()))
                            * (JSON_BASE_UNIT_CM * 0.5)
                            * map_scale
                            * CM_TO_METERS;
                        MapCollider::SolidCylinder {
                            center_xz: Vec2::new(center.x, center.z),
                            radius,
                            y_min: aabb.min.y,
                            y_max: aabb.max.y,
                            kind,
                        }
                    }
                    _ => MapCollider::Box { aabb, kind },
                };
                colliders.push(collider);
            }

            brushes.push(MapBrush {
                kind,
                aabb,
                triangles,
            });
        } else if obj_type.eq_ignore_ascii_case("gameObject")
            && (name.eq_ignore_ascii_case("SpawnPoint") || name.eq_ignore_ascii_case("SpawnVolume"))
        {
            let mut team_mask: u8 = 0;
            let mut permitted_profiles: Vec<String> = Vec::new();
            if let Some(props) = obj.get("properties").and_then(JsonVal::as_array) {
                for prop in props {
                    let Some(pmap) = prop.as_object() else {
                        continue;
                    };
                    let pname = pmap.get("name").and_then(JsonVal::as_str).unwrap_or("");
                    if pname.eq_ignore_ascii_case("TeamMask")
                        && let Some(v) = pmap.get("value").and_then(JsonVal::as_f64)
                    {
                        team_mask = (v.round() as i32).clamp(0, 255) as u8;
                    } else if pname.eq_ignore_ascii_case("PermittedCharacterProfiles")
                        && let Some(raw) = pmap.get("value").and_then(JsonVal::as_str)
                    {
                        for entry in raw.split([';', ',']) {
                            let e = entry.trim();
                            if !e.is_empty() {
                                permitted_profiles.push(e.to_string());
                            }
                        }
                    }
                }
            }

            if name.eq_ignore_ascii_case("SpawnPoint") {
                spawn_points.push(MapSpawnPoint {
                    position: ue4_map_to_bevy_meters(loc_ue, map_scale),
                    yaw: -rot_deg.z.to_radians(),
                    pitch: rot_deg.y.to_radians().clamp(-1.4, 1.4),
                    team_mask,
                    permitted_profiles,
                });
            } else {
                // `SpawnVolume` uses corner-pivoted `[0, 100]^3` local coordinates.
                let u = JSON_BASE_UNIT_CM;
                let origin =
                    transform_json_local_to_bevy(Vec3::ZERO, loc_ue, rot_deg, scale_ue, map_scale);
                let p_u = transform_json_local_to_bevy(
                    Vec3::new(u, 0.0, 0.0),
                    loc_ue,
                    rot_deg,
                    scale_ue,
                    map_scale,
                );
                let p_v = transform_json_local_to_bevy(
                    Vec3::new(0.0, u, 0.0),
                    loc_ue,
                    rot_deg,
                    scale_ue,
                    map_scale,
                );
                let p_w = transform_json_local_to_bevy(
                    Vec3::new(0.0, 0.0, u),
                    loc_ue,
                    rot_deg,
                    scale_ue,
                    map_scale,
                );
                spawn_volumes.push(MapSpawnVolume {
                    volume: OrientedBox3 {
                        origin,
                        axis_u: p_u - origin,
                        axis_v: p_v - origin,
                        axis_w: p_w - origin,
                    },
                    team_mask,
                    permitted_profiles,
                });
            }
        }
    }

    finalize_parsed_map(brushes, colliders, spawn_points, spawn_volumes)
}

fn compute_json_brush_aabb(
    mesh_lower: &str,
    loc_ue: Vec3,
    rot_deg: Vec3,
    scale_ue: Vec3,
    map_scale: f32,
) -> Aabb3 {
    let u = JSON_BASE_UNIT_CM;
    let r = u * 0.5;
    let centered_xy = matches!(
        mesh_lower,
        "tube" | "cylinder" | "torus" | "sphere" | "dome" | "pipe" | "pipe90"
    );
    let (x0, x1, y0, y1) = if centered_xy {
        (-r, r, -r, r)
    } else {
        (0.0, u, 0.0, u)
    };
    let corners = [
        Vec3::new(x0, y0, 0.0),
        Vec3::new(x1, y0, 0.0),
        Vec3::new(x1, y1, 0.0),
        Vec3::new(x0, y1, 0.0),
        Vec3::new(x0, y0, u),
        Vec3::new(x1, y0, u),
        Vec3::new(x1, y1, u),
        Vec3::new(x0, y1, u),
    ];
    let world_pts: Vec<Vec3> = corners
        .iter()
        .map(|&p| transform_json_local_to_bevy(p, loc_ue, rot_deg, scale_ue, map_scale))
        .collect();
    Aabb3::from_points(&world_pts).unwrap_or(Aabb3::new(Vec3::ZERO, Vec3::ZERO))
}

fn finalize_parsed_map(
    brushes: Vec<MapBrush>,
    colliders: Vec<MapCollider>,
    spawn_points: Vec<MapSpawnPoint>,
    spawn_volumes: Vec<MapSpawnVolume>,
) -> Option<ParsedMap> {
    if brushes.is_empty() && spawn_points.is_empty() && spawn_volumes.is_empty() {
        return None;
    }

    let mut world_aabb: Option<Aabb3> = None;
    for b in &brushes {
        world_aabb = Some(match world_aabb {
            Some(prev) => prev.union(b.aabb),
            None => b.aabb,
        });
    }
    for sp in &spawn_points {
        let p_box = Aabb3::new(
            sp.position - Vec3::splat(2.0),
            sp.position + Vec3::splat(2.0),
        );
        world_aabb = Some(match world_aabb {
            Some(prev) => prev.union(p_box),
            None => p_box,
        });
    }
    for sv in &spawn_volumes {
        let v_box = sv.volume.aabb();
        world_aabb = Some(match world_aabb {
            Some(prev) => prev.union(v_box),
            None => v_box,
        });
    }

    Some(ParsedMap {
        brushes,
        colliders,
        spawn_points,
        spawn_volumes,
        world_aabb: world_aabb?,
    })
}

// ============================================================================
// Spawn & Playable Bounds Resolution
// ============================================================================

fn profile_matches(permitted: &[String], profile_name: &str) -> bool {
    if profile_name.is_empty() {
        return false;
    }
    permitted
        .iter()
        .any(|p| p.eq_ignore_ascii_case(profile_name))
}

fn select_player_spawn<'a>(
    map: &'a ParsedMap,
    player_team: u8,
    player_profile_name: &str,
) -> Option<&'a MapSpawnPoint> {
    let team_bit = if player_team == 2 { 2u8 } else { 1u8 };
    let team_spawns: Vec<&MapSpawnPoint> = map
        .spawn_points
        .iter()
        .filter(|sp| (sp.team_mask & team_bit) != 0)
        .collect();

    if team_spawns.is_empty() {
        return map.spawn_points.first();
    }

    // 1. Exact profile match (critical for maps like `VT Controlsphere Viscose` where Repel bots share TeamMask=1).
    if let Some(sp) = team_spawns
        .iter()
        .copied()
        .find(|sp| profile_matches(&sp.permitted_profiles, player_profile_name))
    {
        return Some(sp);
    }
    // 2. Literal "player" match.
    if let Some(sp) = team_spawns
        .iter()
        .copied()
        .find(|sp| profile_matches(&sp.permitted_profiles, "player"))
    {
        return Some(sp);
    }
    // 3. Unrestricted spawn on the player's team.
    if let Some(sp) = team_spawns
        .iter()
        .copied()
        .find(|sp| sp.permitted_profiles.is_empty())
    {
        return Some(sp);
    }

    team_spawns.first().copied()
}

fn select_bot_spawns(
    map: &ParsedMap,
    player_team: u8,
    target_char_name: &str,
) -> (Vec<Vec3>, Vec<OrientedBox3>) {
    let bot_team_bit = if player_team == 2 { 1u8 } else { 2u8 };

    // Filter bot SpawnPoints by team bit, preferring profile-matched or unrestricted spawns.
    let team_points: Vec<&MapSpawnPoint> = map
        .spawn_points
        .iter()
        .filter(|sp| (sp.team_mask & bot_team_bit) != 0)
        .collect();
    let matched_points: Vec<Vec3> = team_points
        .iter()
        .filter(|sp| profile_matches(&sp.permitted_profiles, target_char_name))
        .map(|sp| sp.position)
        .collect();
    let bot_points = if !matched_points.is_empty() {
        matched_points
    } else {
        let unrestricted: Vec<Vec3> = team_points
            .iter()
            .filter(|sp| sp.permitted_profiles.is_empty())
            .map(|sp| sp.position)
            .collect();
        if !unrestricted.is_empty() {
            unrestricted
        } else {
            team_points.iter().map(|sp| sp.position).collect()
        }
    };

    // Filter bot SpawnVolumes similarly.
    let team_vols: Vec<&MapSpawnVolume> = map
        .spawn_volumes
        .iter()
        .filter(|sv| (sv.team_mask & bot_team_bit) != 0)
        .collect();
    let matched_vols: Vec<OrientedBox3> = team_vols
        .iter()
        .filter(|sv| profile_matches(&sv.permitted_profiles, target_char_name))
        .map(|sv| sv.volume)
        .collect();
    let bot_volumes = if !matched_vols.is_empty() {
        matched_vols
    } else {
        let unrestricted: Vec<OrientedBox3> = team_vols
            .iter()
            .filter(|sv| sv.permitted_profiles.is_empty())
            .map(|sv| sv.volume)
            .collect();
        if !unrestricted.is_empty() {
            unrestricted
        } else {
            team_vols.iter().map(|sv| sv.volume).collect()
        }
    };

    (bot_points, bot_volumes)
}

/// Computes the interior playable cavity AABB around the bot spawn seed, respecting both
/// solid walls and invisible `PLAYER CLIP` / `FULL CLIP` containment brushes.
fn compute_bot_playable_bounds(
    map: &ParsedMap,
    bot_spawn_points: &[Vec3],
    bot_spawn_volumes: &[OrientedBox3],
    player_camera_pos: Vec3,
    target_half_height: f32,
) -> (Aabb3, f32, f32) {
    let mut seed_points: Vec<Vec3> = bot_spawn_points.to_vec();
    for v in bot_spawn_volumes {
        seed_points.push(v.center());
    }

    let seed_center = if !seed_points.is_empty() {
        seed_points.iter().copied().sum::<Vec3>() / (seed_points.len() as f32)
    } else {
        map.world_aabb.center()
    };

    let seed_aabb =
        Aabb3::from_points(&seed_points).unwrap_or_else(|| Aabb3::new(seed_center, seed_center));

    // Probe slightly above ground-level spawns so floors at `y == seed.y` register below
    // and walls starting at `y == seed.y` overlap vertically.
    let probe = seed_center + Vec3::Y * target_half_height.clamp(0.25, 1.0);
    let probe_y_min = seed_aabb.min.y.min(probe.y);
    let probe_y_max = seed_aabb.max.y.max(probe.y);

    let mut min_x = map.world_aabb.min.x;
    let mut max_x = map.world_aabb.max.x;
    let mut min_y = map.world_aabb.min.y;
    let mut max_y = map.world_aabb.max.y;
    let mut min_z = map.world_aabb.min.z;
    let mut max_z = map.world_aabb.max.z;

    let eps = 0.05;

    for collider in &map.colliders {
        match *collider {
            MapCollider::Box { aabb: b, .. } => {
                let overlaps_x =
                    b.max.x >= seed_aabb.min.x - eps && b.min.x <= seed_aabb.max.x + eps;
                let overlaps_y = b.max.y >= probe_y_min - eps && b.min.y <= probe_y_max + eps;
                let overlaps_z =
                    b.max.z >= seed_aabb.min.z - eps && b.min.z <= seed_aabb.max.z + eps;

                // X walls / clip dividers (must cover probe Y and overlap seed Z)
                if overlaps_y && overlaps_z {
                    if b.max.x <= seed_aabb.min.x + eps {
                        min_x = min_x.max(b.max.x);
                    }
                    if b.min.x >= seed_aabb.max.x - eps {
                        max_x = max_x.min(b.min.x);
                    }
                }

                // Z walls / clip dividers (must cover probe Y and overlap seed X)
                if overlaps_y && overlaps_x {
                    if b.max.z <= seed_aabb.min.z + eps {
                        min_z = min_z.max(b.max.z);
                    }
                    if b.min.z >= seed_aabb.max.z - eps {
                        max_z = max_z.min(b.min.z);
                    }
                }

                // Floor & ceiling / clip planes (must overlap seed X and seed Z)
                if overlaps_x && overlaps_z {
                    if b.max.y <= probe.y + eps {
                        min_y = min_y.max(b.max.y);
                    }
                    if b.min.y >= probe.y - eps {
                        max_y = max_y.min(b.min.y);
                    }
                }
            }
            MapCollider::HollowCylinder {
                center_xz,
                inner_radius,
                y_min,
                y_max,
                ..
            } => {
                // If bot seed is inside this hollow cylinder, tighten XZ bounds to its interior.
                let seed_xz = Vec2::new(seed_center.x, seed_center.z);
                if seed_xz.distance(center_xz) < inner_radius
                    && probe.y >= y_min - eps
                    && probe.y <= y_max + eps
                {
                    min_x = min_x.max(center_xz.x - inner_radius);
                    max_x = max_x.min(center_xz.x + inner_radius);
                    min_z = min_z.max(center_xz.y - inner_radius);
                    max_z = max_z.min(center_xz.y + inner_radius);
                }
            }
            MapCollider::SolidCylinder { .. } => {}
        }
    }

    // Ensure non-inverted bounds (fall back to seed_aabb padded around spawns if a map has unusual geometry).
    if min_x >= max_x - 0.1 {
        min_x = seed_aabb.min.x.min(map.world_aabb.min.x);
        max_x = seed_aabb.max.x.max(map.world_aabb.max.x);
    }
    if min_z >= max_z - 0.1 {
        min_z = seed_aabb.min.z.min(map.world_aabb.min.z);
        max_z = seed_aabb.max.z.max(map.world_aabb.max.z);
    }
    if min_y >= max_y - 0.1 {
        min_y = seed_aabb.min.y.min(player_camera_pos.y - 2.0);
        max_y = (min_y + 16.0).max(seed_aabb.max.y + 4.0);
    }

    let bot_bounds = Aabb3::new(
        Vec3::new(min_x, min_y, min_z),
        Vec3::new(max_x, max_y, max_z),
    );
    (bot_bounds, min_y, max_y)
}

/// Resolves [`ActiveMapBounds`] for `scenario` from its parsed embedded map (or the graybox fallback).
pub fn resolve_active_map_bounds(scenario: &LoadedScenario) -> ActiveMapBounds {
    let Some(map) = scenario.embedded_map.as_ref() else {
        let mut fallback = ActiveMapBounds::default_graybox();
        let cfg = &scenario.target;
        let d_min = cfg.spawn_distance_min_m.or_else(|| {
            (cfg.dodge.min_distance_cm > 0.0).then_some(cfg.dodge.min_distance_cm * CM_TO_METERS)
        });
        let d_max = cfg.spawn_distance_max_m.or_else(|| {
            (cfg.dodge.max_distance_cm > 0.0).then_some(cfg.dodge.max_distance_cm * CM_TO_METERS)
        });
        let (min_m, max_m) = match (d_min, d_max) {
            (Some(a), Some(b)) => (a.min(b), a.max(b)),
            (Some(a), None) => (a, a),
            (None, Some(b)) => (b, b),
            (None, None) => (TARGET_PLANE_Z.abs(), TARGET_PLANE_Z.abs()),
        };
        fallback.spawn_distance_min_m = min_m;
        fallback.spawn_distance_max_m = max_m;
        fallback.spawn_distance_avg_m = (min_m + max_m) * 0.5;
        return fallback;
    };

    let (bot_spawn_points, bot_spawn_volumes) =
        select_bot_spawns(map, scenario.player_team, &scenario.target_char_name);

    let (player_spawn_pos, mut player_look) = if let Some(ps) =
        select_player_spawn(map, scenario.player_team, &scenario.player_profile_name)
    {
        (
            ps.position,
            CameraLook {
                yaw: ps.yaw,
                pitch: ps.pitch,
            },
        )
    } else {
        (
            Vec3::new(
                map.world_aabb.center().x,
                map.world_aabb.min.y,
                map.world_aabb.center().z,
            ),
            CameraLook::default(),
        )
    };

    let player_camera_pos =
        player_spawn_pos + scenario.player_spawn_offset_m + Vec3::Y * scenario.player_eye_height_m;

    // If no player spawn existed, orient camera horizontally toward the bot spawn centroid.
    if select_player_spawn(map, scenario.player_team, &scenario.player_profile_name).is_none()
        && let Some(first_bot) = bot_spawn_points
            .first()
            .copied()
            .or_else(|| bot_spawn_volumes.first().map(|v| v.center()))
    {
        let dir = first_bot - player_camera_pos;
        if dir.xz().length_squared() > 1e-4 {
            player_look.yaw = (-dir.x).atan2(-dir.z);
        }
    }

    let (bot_bounds, bot_floor_y, bot_ceiling_y) = compute_bot_playable_bounds(
        map,
        &bot_spawn_points,
        &bot_spawn_volumes,
        player_camera_pos,
        scenario.target.hitbox.half_height(),
    );

    // Compute representative player-to-bot spawn distances in meters.
    let mut dist_min = f32::INFINITY;
    let mut dist_max = 0.0_f32;
    let mut dist_sum = 0.0_f32;
    let mut dist_count = 0usize;

    for &pt in &bot_spawn_points {
        let d = pt.distance(player_camera_pos);
        dist_min = dist_min.min(d);
        dist_max = dist_max.max(d);
        dist_sum += d;
        dist_count += 1;
    }
    for vol in &bot_spawn_volumes {
        let d = vol.center().distance(player_camera_pos);
        dist_min = dist_min.min(d);
        dist_max = dist_max.max(d);
        dist_sum += d;
        dist_count += 1;
    }

    let (spawn_distance_min_m, spawn_distance_max_m, spawn_distance_avg_m) = if dist_count > 0 {
        (dist_min, dist_max, dist_sum / (dist_count as f32))
    } else {
        let fallback_d = bot_bounds.center().distance(player_camera_pos);
        (fallback_d, fallback_d, fallback_d)
    };

    ActiveMapBounds {
        has_embedded_map: true,
        arena_bounds: map.world_aabb,
        player_spawn_pos,
        player_camera_pos,
        player_look,
        bot_spawn_points,
        bot_spawn_volumes,
        bot_bounds,
        bot_floor_y,
        bot_ceiling_y,
        movement_colliders: map.colliders.clone(),
        spawn_distance_min_m,
        spawn_distance_max_m,
        spawn_distance_avg_m,
    }
}

// ============================================================================
// Bevy Mesh Construction & Scene Spawning
// ============================================================================

const WORLD_UV_TILES_PER_METER: f32 = 0.25;

fn planar_world_uv(p: Vec3, n: Vec3) -> [f32; 2] {
    if n.y.abs() > 0.65 {
        [p.x * WORLD_UV_TILES_PER_METER, p.z * WORLD_UV_TILES_PER_METER]
    } else if n.x.abs() > n.z.abs() {
        [p.z * WORLD_UV_TILES_PER_METER, p.y * WORLD_UV_TILES_PER_METER]
    } else {
        [p.x * WORLD_UV_TILES_PER_METER, p.y * WORLD_UV_TILES_PER_METER]
    }
}

fn fallback_tangent(n: Vec3) -> [f32; 4] {
    let ref_axis = if n.y.abs() > 0.9 { Vec3::X } else { Vec3::Y };
    let t = ref_axis.cross(n).normalize_or_zero();
    if t.length_squared() > 0.5 {
        [t.x, t.y, t.z, 1.0]
    } else {
        [1.0, 0.0, 0.0, 1.0]
    }
}

fn compute_triangle_tangent(p: [Vec3; 3], uv: [[f32; 2]; 3], n: Vec3) -> [f32; 4] {
    let dp1 = p[1] - p[0];
    let dp2 = p[2] - p[0];
    let duv1 = Vec2::from(uv[1]) - Vec2::from(uv[0]);
    let duv2 = Vec2::from(uv[2]) - Vec2::from(uv[0]);
    let det = duv1.x * duv2.y - duv1.y * duv2.x;
    if det.abs() <= 1e-8 {
        return fallback_tangent(n);
    }
    let inv = 1.0 / det;
    let raw_t = (dp1 * duv2.y - dp2 * duv1.y) * inv;
    let raw_b = (dp2 * duv1.x - dp1 * duv2.x) * inv;
    let ortho_t = (raw_t - n * n.dot(raw_t)).normalize_or_zero();
    if ortho_t.length_squared() <= 0.5 {
        return fallback_tangent(n);
    }
    let w = if n.cross(ortho_t).dot(raw_b) < 0.0 {
        -1.0
    } else {
        1.0
    };
    [ortho_t.x, ortho_t.y, ortho_t.z, w]
}

/// Rescales vertex UVs on primitive graybox meshes (`Plane3d`, `Cuboid`) to match world-space
/// planar meter density (`0.25` tiles/m) and attaches analytic tangents for PBR normal mapping.
fn apply_world_space_uvs_and_tangents(mut mesh: Mesh) -> Mesh {
    let Some(VertexAttributeValues::Float32x3(positions)) =
        mesh.attribute(Mesh::ATTRIBUTE_POSITION).cloned()
    else {
        return mesh;
    };
    let Some(VertexAttributeValues::Float32x3(normals)) =
        mesh.attribute(Mesh::ATTRIBUTE_NORMAL).cloned()
    else {
        return mesh;
    };

    let mut uvs = Vec::with_capacity(positions.len());
    let mut tangents = Vec::with_capacity(positions.len());
    for (&p_arr, &n_arr) in positions.iter().zip(normals.iter()) {
        let p = Vec3::from(p_arr);
        let n = Vec3::from(n_arr).normalize_or_zero();
        uvs.push(planar_world_uv(p, n));
        let tangent = if n.y.abs() > 0.65 {
            [1.0, 0.0, 0.0, if n.y >= 0.0 { -1.0 } else { 1.0 }]
        } else if n.x.abs() > n.z.abs() {
            [0.0, 0.0, 1.0, if n.x >= 0.0 { -1.0 } else { 1.0 }]
        } else {
            [1.0, 0.0, 0.0, if n.z >= 0.0 { 1.0 } else { -1.0 }]
        };
        tangents.push(tangent);
    }

    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_TANGENT, tangents);
    mesh
}

fn build_mesh_from_triangles(tris: &[MapTriangle]) -> Option<Mesh> {
    if tris.is_empty() {
        return None;
    }

    let mut positions: Vec<[f32; 3]> = Vec::with_capacity(tris.len() * 3);
    let mut normals: Vec<[f32; 3]> = Vec::with_capacity(tris.len() * 3);
    let mut uvs: Vec<[f32; 2]> = Vec::with_capacity(tris.len() * 3);
    let mut tangents: Vec<[f32; 4]> = Vec::with_capacity(tris.len() * 3);
    let mut indices: Vec<u32> = Vec::with_capacity(tris.len() * 3);

    for tri in tris {
        let base = positions.len() as u32;
        let n = tri.normal;
        let tri_uvs = [
            planar_world_uv(tri.positions[0], n),
            planar_world_uv(tri.positions[1], n),
            planar_world_uv(tri.positions[2], n),
        ];
        let tangent = compute_triangle_tangent(tri.positions, tri_uvs, n);
        for idx in 0..3 {
            positions.push(tri.positions[idx].to_array());
            normals.push(n.to_array());
            uvs.push(tri_uvs[idx]);
            tangents.push(tangent);
        }
        indices.extend_from_slice(&[base, base + 1, base + 2]);
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_TANGENT, tangents);
    mesh.insert_indices(Indices::U32(indices));
    Some(mesh)
}

#[derive(Clone, Copy)]
enum SurfaceBatchKind {
    Floor,
    Wall,
    Ceiling,
    Ramp,
}

fn spawn_embedded_map_meshes(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    mats: &MapMaterials,
    theme_mats: Option<&ActiveThemeMaterials>,
    map: &ParsedMap,
) {
    let mut floor_tris = Vec::new();
    let mut ramp_tris = Vec::new();
    let mut wall_z_tris = Vec::new();
    let mut wall_x_tris = Vec::new();
    let mut ceiling_tris = Vec::new();

    for brush in &map.brushes {
        if !brush.kind.is_visible() {
            continue;
        }
        for &tri in &brush.triangles {
            if tri.normal.y > 0.92 {
                floor_tris.push(tri);
            } else if tri.normal.y > 0.15 {
                ramp_tris.push(tri);
            } else if tri.normal.y < -0.65 {
                ceiling_tris.push(tri);
            } else if tri.normal.z.abs() >= tri.normal.x.abs() {
                wall_z_tris.push(tri);
            } else {
                wall_x_tris.push(tri);
            }
        }
    }

    let floor_mat = theme_mats
        .map(|t| t.floor.clone())
        .unwrap_or_else(|| mats.floor.clone());
    let wall_z_mat = theme_mats
        .map(|t| t.wall.clone())
        .unwrap_or_else(|| mats.wall_z.clone());
    let wall_x_mat = theme_mats
        .map(|t| t.wall.clone())
        .unwrap_or_else(|| mats.wall_x.clone());
    let ceiling_mat = theme_mats
        .map(|t| t.ceiling.clone())
        .unwrap_or_else(|| mats.ceiling.clone());
    let ramp_mat = theme_mats
        .map(|t| t.ramp.clone())
        .unwrap_or_else(|| mats.floor.clone());

    let batches: [(&str, SurfaceBatchKind, Vec<MapTriangle>, Handle<StandardMaterial>); 5] = [
        ("Map Floor Geometry", SurfaceBatchKind::Floor, floor_tris, floor_mat),
        ("Map Ramp Geometry", SurfaceBatchKind::Ramp, ramp_tris, ramp_mat),
        ("Map Wall Z Geometry", SurfaceBatchKind::Wall, wall_z_tris, wall_z_mat),
        ("Map Wall X Geometry", SurfaceBatchKind::Wall, wall_x_tris, wall_x_mat),
        ("Map Ceiling Geometry", SurfaceBatchKind::Ceiling, ceiling_tris, ceiling_mat),
    ];

    for (label, kind, tris, mat) in batches {
        if let Some(mesh) = build_mesh_from_triangles(&tris) {
            let mut entity = commands.spawn((
                Name::new(label),
                MapGeometryEntity,
                Mesh3d(meshes.add(mesh)),
                MeshMaterial3d(mat),
                Transform::IDENTITY,
            ));
            match kind {
                SurfaceBatchKind::Floor => {
                    entity.insert(FloorSurface);
                }
                SurfaceBatchKind::Wall => {
                    entity.insert(WallSurface);
                }
                SurfaceBatchKind::Ceiling => {
                    entity.insert(CeilingSurface);
                }
                SurfaceBatchKind::Ramp => {
                    entity.insert(RampSurface);
                }
            }
        }
    }
}

fn spawn_fallback_graybox(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    mats: &MapMaterials,
    theme_mats: Option<&ActiveThemeMaterials>,
) {
    let half_w = ARENA_WIDTH * 0.5;
    let half_d = ARENA_DEPTH * 0.5;
    let half_h = WALL_HEIGHT * 0.5;
    let half_t = FALLBACK_WALL_THICKNESS * 0.5;

    let floor_mat = theme_mats
        .map(|t| t.floor.clone())
        .unwrap_or_else(|| mats.floor.clone());
    let wall_z_mat = theme_mats
        .map(|t| t.wall.clone())
        .unwrap_or_else(|| mats.wall_z.clone());
    let wall_x_mat = theme_mats
        .map(|t| t.wall.clone())
        .unwrap_or_else(|| mats.wall_x.clone());

    let floor_mesh = meshes.add(apply_world_space_uvs_and_tangents(
        Plane3d::default().mesh().size(ARENA_WIDTH, ARENA_DEPTH).into(),
    ));
    commands.spawn((
        Name::new("Graybox Floor"),
        MapGeometryEntity,
        FloorSurface,
        Mesh3d(floor_mesh),
        MeshMaterial3d(floor_mat),
        Transform::IDENTITY,
    ));

    let ns_wall_mesh = meshes.add(apply_world_space_uvs_and_tangents(
        Cuboid::new(
            ARENA_WIDTH + FALLBACK_WALL_THICKNESS * 2.0,
            WALL_HEIGHT,
            FALLBACK_WALL_THICKNESS,
        )
        .into(),
    ));
    let ew_wall_mesh = meshes.add(apply_world_space_uvs_and_tangents(
        Cuboid::new(FALLBACK_WALL_THICKNESS, WALL_HEIGHT, ARENA_DEPTH).into(),
    ));

    // North (front, -Z)
    commands.spawn((
        Name::new("Graybox Wall North"),
        MapGeometryEntity,
        WallSurface,
        Mesh3d(ns_wall_mesh.clone()),
        MeshMaterial3d(wall_z_mat),
        Transform::from_xyz(0.0, half_h, -(half_d + half_t)),
    ));
    // South (back, +Z)
    commands.spawn((
        Name::new("Graybox Wall South"),
        MapGeometryEntity,
        WallSurface,
        Mesh3d(ns_wall_mesh),
        MeshMaterial3d(wall_x_mat.clone()),
        Transform::from_xyz(0.0, half_h, half_d + half_t),
    ));
    // West (left, -X)
    commands.spawn((
        Name::new("Graybox Wall West"),
        MapGeometryEntity,
        WallSurface,
        Mesh3d(ew_wall_mesh.clone()),
        MeshMaterial3d(wall_x_mat.clone()),
        Transform::from_xyz(-(half_w + half_t), half_h, 0.0),
    ));
    // East (right, +X)
    commands.spawn((
        Name::new("Graybox Wall East"),
        MapGeometryEntity,
        WallSurface,
        Mesh3d(ew_wall_mesh),
        MeshMaterial3d(wall_x_mat),
        Transform::from_xyz(half_w + half_t, half_h, 0.0),
    ));
}

fn spawn_map_for_scenario(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    mats: &MapMaterials,
    theme_mats: Option<&ActiveThemeMaterials>,
    scenario: &LoadedScenario,
) -> ActiveMapBounds {
    let bounds = resolve_active_map_bounds(scenario);
    if let Some(parsed_map) = scenario.embedded_map.as_ref()
        && parsed_map.visible_brush_count() > 0
    {
        spawn_embedded_map_meshes(commands, meshes, mats, theme_mats, parsed_map);
    } else {
        spawn_fallback_graybox(commands, meshes, mats, theme_mats);
    }
    bounds
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn setup_map_for_initial_scenario(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    theme_mats: Option<Res<ActiveThemeMaterials>>,
    scenario: Res<LoadedScenario>,
    mut map_bounds: ResMut<ActiveMapBounds>,
    mut camera: Option<Single<(&mut Transform, &mut CameraLook), With<Camera3d>>>,
) {
    let mats = MapMaterials {
        floor: materials.add(StandardMaterial {
            base_color: Color::srgb(0.26, 0.29, 0.33),
            perceptual_roughness: 0.92,
            ..default()
        }),
        wall_z: materials.add(StandardMaterial {
            base_color: Color::srgb(0.45, 0.52, 0.60),
            perceptual_roughness: 0.85,
            ..default()
        }),
        wall_x: materials.add(StandardMaterial {
            base_color: Color::srgb(0.56, 0.59, 0.64),
            perceptual_roughness: 0.85,
            ..default()
        }),
        ceiling: materials.add(StandardMaterial {
            base_color: Color::srgb(0.64, 0.68, 0.73),
            perceptual_roughness: 0.95,
            ..default()
        }),
    };

    let resolved = spawn_map_for_scenario(
        &mut commands,
        &mut meshes,
        &mats,
        theme_mats.as_deref(),
        &scenario,
    );
    if let Some(ref mut cam) = camera {
        let (tf, look) = &mut **cam;
        apply_camera_spawn(tf, look, resolved.player_camera_pos, resolved.player_look);
    }

    *map_bounds = resolved;
    commands.insert_resource(mats);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reload_map_on_scenario_change(
    mut commands: Commands,
    mut scenario_changed: MessageReader<ScenarioChanged>,
    scenario: Res<LoadedScenario>,
    mut meshes: ResMut<Assets<Mesh>>,
    mats: Res<MapMaterials>,
    theme_mats: Option<Res<ActiveThemeMaterials>>,
    mut map_bounds: ResMut<ActiveMapBounds>,
    existing_geometry: Query<Entity, With<MapGeometryEntity>>,
    mut camera: Option<Single<(&mut Transform, &mut CameraLook), With<Camera3d>>>,
) {
    if scenario_changed.read().count() == 0 {
        return;
    }

    for entity in &existing_geometry {
        commands.entity(entity).despawn();
    }

    let resolved = spawn_map_for_scenario(
        &mut commands,
        &mut meshes,
        &mats,
        theme_mats.as_deref(),
        &scenario,
    );
    if let Some(ref mut cam) = camera {
        let (tf, look) = &mut **cam;
        apply_camera_spawn(tf, look, resolved.player_camera_pos, resolved.player_look);
    }

    *map_bounds = resolved;
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::sce_parser::{
        DEFAULT_SCENARIOS_DIR, load_scenario_from_file, load_scenarios_from_dir,
    };

    #[test]
    fn classifies_clip_and_solid_brush_types_accurately() {
        assert_eq!(classify_brush_kind(""), BrushKind::Solid);
        assert_eq!(classify_brush_kind("Default"), BrushKind::Solid);
        assert_eq!(
            classify_brush_kind("common/materials/stone/stone"),
            BrushKind::Solid
        );
        assert_eq!(
            classify_brush_kind("DefaultNoCollision"),
            BrushKind::VisualOnly
        );

        // PlayerClip variants
        for label in [
            "Clip",
            "PLAYER CLIP",
            "player_clip",
            "internal/editor/textures/editor_clip",
        ] {
            let k = classify_brush_kind(label);
            assert_eq!(k, BrushKind::PlayerClip, "label: {label}");
            assert!(!k.is_visible());
            assert!(k.blocks_movement());
        }

        // WeaponClip variants
        for label in [
            "WEAPON CLIP",
            "WeaponClip",
            "internal/editor/textures/editor_weaponclip",
        ] {
            let k = classify_brush_kind(label);
            assert_eq!(k, BrushKind::WeaponClip, "label: {label}");
            assert!(!k.is_visible());
            assert!(!k.blocks_movement());
        }

        // FullClip variants
        for label in [
            "FULL CLIP",
            "FullClip",
            "internal/editor/textures/editor_fullclip",
        ] {
            let k = classify_brush_kind(label);
            assert_eq!(k, BrushKind::FullClip, "label: {label}");
            assert!(!k.is_visible());
            assert!(k.blocks_movement());
        }
    }

    #[test]
    fn reflex_brush_triangulation_outward_normals_and_clip_filtering() {
        let reflex = "reflex map version 8
global
\tentity
\t\ttype WorldSpawn
\tbrush
\t\tvertices
\t\t\t-100.0 0.0 100.0
\t\t\t100.0 0.0 100.0
\t\t\t100.0 0.0 -100.0
\t\t\t-100.0 0.0 -100.0
\t\t\t-100.0 -20.0 100.0
\t\t\t100.0 -20.0 100.0
\t\t\t100.0 -20.0 -100.0
\t\t\t-100.0 -20.0 -100.0
\t\tfaces
\t\t\t0 0 1 1 0 0 1 2 3 0x00000000
\t\t\t0 0 1 1 0 6 5 4 7 0x00000000
\t\t\t0 0 1 1 0 2 1 5 6 0x00000000
\t\t\t0 0 1 1 0 0 3 7 4 0x00000000
\t\t\t0 0 1 1 0 3 2 6 7 0x00000000
\t\t\t0 0 1 1 0 1 0 4 5 0x00000000
\tbrush
\t\tvertices
\t\t\t-100.0 200.0 100.0
\t\t\t100.0 200.0 100.0
\t\t\t100.0 200.0 -100.0
\t\t\t-100.0 200.0 -100.0
\t\t\t-100.0 180.0 100.0
\t\t\t100.0 180.0 100.0
\t\t\t100.0 180.0 -100.0
\t\t\t-100.0 180.0 -100.0
\t\tfaces
\t\t\t0 0 1 1 0 0 1 2 3 0x00000000 internal/editor/textures/editor_clip
\t\t\t0 0 1 1 0 6 5 4 7 0x00000000 internal/editor/textures/editor_clip
\t\t\t0 0 1 1 0 2 1 5 6 0x00000000 internal/editor/textures/editor_clip
\t\t\t0 0 1 1 0 0 3 7 4 0x00000000 internal/editor/textures/editor_clip
\t\t\t0 0 1 1 0 3 2 6 7 0x00000000 internal/editor/textures/editor_clip
\t\t\t0 0 1 1 0 1 0 4 5 0x00000000 internal/editor/textures/editor_clip
\tentity
\t\ttype PlayerSpawn
\t\tVector3 position 0.0 0.0 -80.0
\t\tVector3 angles 0.0 0.0 0.0
\t\tBool8 teamB 0
\tentity
\t\ttype PlayerSpawn
\t\tVector3 position 0.0 0.0 80.0
\t\tVector3 angles 180.0 0.0 0.0
\t\tBool8 teamA 0
";

        let map = parse_embedded_map(reflex, 2.0).expect("expected valid Reflex map");
        assert_eq!(map.brushes.len(), 2);
        assert_eq!(map.visible_brush_count(), 1);
        assert_eq!(map.clip_brush_count(), 1);
        assert_eq!(map.colliders.len(), 2);

        // Solid floor brush: X in [-2, 2], Y in [-0.4, 0], Z in [-2, 2]; 6 quads = 12 triangles.
        let floor = &map.brushes[0];
        assert_eq!(floor.kind, BrushKind::Solid);
        assert_eq!(floor.triangles.len(), 12);
        assert!((floor.aabb.min - Vec3::new(-2.0, -0.4, -2.0)).length() < 1e-5);
        assert!((floor.aabb.max - Vec3::new(2.0, 0.0, 2.0)).length() < 1e-5);

        // Top face triangles must have upward normal (+Y).
        let top_tris: Vec<&MapTriangle> = floor
            .triangles
            .iter()
            .filter(|t| t.positions.iter().all(|p| p.y.abs() < 1e-4))
            .collect();
        assert_eq!(top_tris.len(), 2);
        for t in top_tris {
            assert!(
                t.normal.y > 0.99,
                "expected top floor face normal +Y, got {:?}",
                t.normal
            );
        }

        // Clip brush: zero render triangles, valid AABB and movement collider.
        let clip = &map.brushes[1];
        assert_eq!(clip.kind, BrushKind::PlayerClip);
        assert!(clip.triangles.is_empty());
        assert!((clip.aabb.min.y - 3.6).abs() < 1e-5);
        assert!((clip.aabb.max.y - 4.0).abs() < 1e-5);

        // Spawns: teamA_only (teamB=0 -> mask 1) at z = +1.6m, teamB_only (teamA=0 -> mask 2) at z = -1.6m.
        assert_eq!(map.spawn_points.len(), 2);
        assert_eq!(map.spawn_points[0].team_mask, 1);
        assert!((map.spawn_points[0].position - Vec3::new(0.0, 0.0, 1.6)).length() < 1e-5);
        assert_eq!(map.spawn_points[1].team_mask, 2);
        assert!((map.spawn_points[1].position - Vec3::new(0.0, 0.0, -1.6)).length() < 1e-5);
    }

    #[test]
    fn json_map_parses_corner_cube_clip_filter_and_spawn_volume() {
        let json = r#"{
            "objects": [
                {
                    "type": "brush",
                    "name": "Default",
                    "mesh": "Cube",
                    "location": "0.0, 0.0, -10.0",
                    "rotation": "0.0, 0.0, 0.0",
                    "scale": "10.0, 20.0, 0.1"
                },
                {
                    "type": "brush",
                    "name": "Clip",
                    "mesh": "Cube",
                    "location": "500.0, 0.0, 0.0",
                    "rotation": "0.0, 0.0, 0.0",
                    "scale": "0.1, 20.0, 5.0"
                },
                {
                    "type": "gameObject",
                    "name": "SpawnPoint",
                    "location": "100.0, 1000.0, 0.0",
                    "rotation": "0.0, 0.0, 0.0",
                    "scale": "0.25, 0.25, 0.25",
                    "properties": [
                        { "name": "TeamMask", "value": 1 },
                        { "name": "PermittedCharacterProfiles", "value": "Player" }
                    ]
                },
                {
                    "type": "gameObject",
                    "name": "SpawnVolume",
                    "location": "700.0, 500.0, 100.0",
                    "rotation": "0.0, 0.0, 0.0",
                    "scale": "2.0, 10.0, 3.0",
                    "properties": [
                        { "name": "TeamMask", "value": 2 }
                    ]
                }
            ],
            "version": "1.0.0"
        }"#;

        let map = parse_embedded_map(json, 1.0).expect("expected valid JSON map");
        assert_eq!(map.visible_brush_count(), 1);
        assert_eq!(map.clip_brush_count(), 1);
        assert_eq!(map.brushes[0].triangles.len(), 12);
        assert!(map.brushes[1].triangles.is_empty());

        // Floor spans UE4 X=[0,1000], Y=[0,2000], Z=[-10,0] -> Bevy X=[0,20], Y=[-0.1,0], Z=[-10,0]
        assert!((map.brushes[0].aabb.min - Vec3::new(0.0, -0.1, -10.0)).length() < 1e-4);
        assert!((map.brushes[0].aabb.max - Vec3::new(20.0, 0.0, 0.0)).length() < 1e-4);

        // Player spawn & bot spawn volume parsed
        assert_eq!(map.spawn_points.len(), 1);
        assert_eq!(map.spawn_points[0].team_mask, 1);
        assert_eq!(map.spawn_volumes.len(), 1);
        assert_eq!(map.spawn_volumes[0].team_mask, 2);
        let vol_center = map.spawn_volumes[0].volume.center();
        // UE4 center = (800, 1000, 250) cm -> Bevy (10.0, 2.5, -8.0) m
        assert!((vol_center - Vec3::new(10.0, 2.5, -8.0)).length() < 1e-4);
    }

    #[test]
    fn parses_real_pasu_and_tracking_embedded_maps_with_exact_scale_and_distances() {
        let dir = PathBuf::from(DEFAULT_SCENARIOS_DIR);
        if !dir.is_dir() {
            return;
        }

        // 1. 1w3ts Pasu Perfected Micro Goated Larger (JSON map, MapScale=4.0, MainBBRadius=150cm)
        let pasu_path = dir.join("1w3ts Pasu Perfected Micro Goated Larger.sce");
        if pasu_path.is_file() {
            let pasu = load_scenario_from_file(&pasu_path).expect("parse Pasu .sce");
            assert!((pasu.map_scale - 4.0).abs() < 1e-4);
            assert!((pasu.target.radius_m - 1.50).abs() < 1e-4);
            assert!(pasu.embedded_map.is_some());
            let map = pasu.embedded_map.as_ref().unwrap();
            assert!(map.visible_brush_count() >= 6);
            assert_eq!(map.clip_brush_count(), 1);

            let bounds = resolve_active_map_bounds(&pasu);
            assert!(bounds.has_embedded_map);
            assert_eq!(bounds.bot_spawn_points.len(), 3);
            // Targets are 136.9 m to 217.6 m from player (matching MapScale=4.0!).
            assert!(
                bounds.spawn_distance_min_m > 130.0 && bounds.spawn_distance_max_m < 225.0,
                "unexpected Pasu distances: min={} max={}",
                bounds.spawn_distance_min_m,
                bounds.spawn_distance_max_m
            );
            // Clip wall at X_b = -4.80 m must bound bots on the player-facing side!
            assert!(
                bounds.bot_bounds.min.x > -6.0 && bounds.bot_bounds.min.x < 0.0,
                "expected Pasu clip divider wall to set bot_bounds.min.x near -4.8 m, got {}",
                bounds.bot_bounds.min.x
            );
            // Player camera must face toward the bot spawns (dot > 0.99).
            let cam_fwd = bounds.player_look.rotation() * Vec3::NEG_Z;
            let to_bot = (bounds.bot_spawn_points[0] - bounds.player_camera_pos).normalize();
            assert!(
                cam_fwd.dot(to_bot) > 0.99,
                "Pasu camera not facing bot: fwd={cam_fwd:?} to_bot={to_bot:?}"
            );
        }

        // 2. Controlsphere SuperbAim Viscose (Reflex .map, MapScale=4.0)
        let ctrl_path = dir.join("Controlsphere SuperbAim Viscose.sce");
        if ctrl_path.is_file() {
            let ctrl = load_scenario_from_file(&ctrl_path).expect("parse Controlsphere .sce");
            assert!((ctrl.map_scale - 4.0).abs() < 1e-4);
            let map = ctrl
                .embedded_map
                .as_ref()
                .expect("Controlsphere embedded map");
            assert_eq!(map.visible_brush_count(), 5);
            assert_eq!(map.clip_brush_count(), 5);
            let bounds = resolve_active_map_bounds(&ctrl);
            // Player at (416, 0, -256), Bot at (-64, 0, -256), MapScale=4 -> horizontal dist = 19.2 m
            assert!(
                (bounds.spawn_distance_avg_m - 19.2).abs() < 0.5,
                "expected Controlsphere distance ~19.2m, got {}",
                bounds.spawn_distance_avg_m
            );
            let cam_fwd = bounds.player_look.rotation() * Vec3::NEG_Z;
            let to_bot = (bounds.bot_spawn_points[0] - bounds.player_camera_pos)
                .with_y(0.0)
                .normalize();
            assert!(
                cam_fwd.dot(to_bot) > 0.99,
                "Controlsphere camera not facing bot: fwd={cam_fwd:?} to_bot={to_bot:?}"
            );
        }

        // 3. SmoothBot Perfected (JSON map, MapScale=10.0)
        let smooth_path = dir.join("SmoothBot Perfected.sce");
        if smooth_path.is_file() {
            let smooth = load_scenario_from_file(&smooth_path).expect("parse SmoothBot .sce");
            assert!((smooth.map_scale - 10.0).abs() < 1e-4);
            let bounds = resolve_active_map_bounds(&smooth);
            assert!(bounds.has_embedded_map);
            assert_eq!(bounds.bot_spawn_points.len(), 4);
            assert!(
                bounds.arena_bounds.size().x > 120.0,
                "expected 128m SmoothBot arena, got {:?}",
                bounds.arena_bounds.size()
            );
        }

        // 4. All scenarios in `test_scenarios/` parse their embedded maps with valid finite bounds.
        let all = load_scenarios_from_dir(&dir);
        assert!(!all.is_empty());
        for s in &all {
            let map = s
                .embedded_map
                .as_ref()
                .unwrap_or_else(|| panic!("expected embedded map in '{}'", s.name));
            assert!(
                map.visible_brush_count() > 0,
                "expected visible brushes in '{}'",
                s.name
            );
            let bounds = resolve_active_map_bounds(s);
            assert!(bounds.player_camera_pos.is_finite());
            assert!(bounds.bot_bounds.min.is_finite() && bounds.bot_bounds.max.is_finite());
            assert!(
                !bounds.bot_spawn_points.is_empty() || !bounds.bot_spawn_volumes.is_empty(),
                "expected bot spawns in '{}'",
                s.name
            );
        }
    }
}
