use std::fs;
use std::path::{Path, PathBuf};

use bevy::asset::RenderAssetUsages;
use bevy::image::{
    ImageAddressMode, ImageFilterMode, ImageLoaderSettings, ImageSampler, ImageSamplerDescriptor,
};
use bevy::light::NotShadowCaster;
use bevy::math::Affine2;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use serde::{Deserialize, Serialize};

use crate::map_loader::setup_map_for_initial_scenario;
use crate::sce_parser::HitboxShape;
use crate::scenario_runtime::{
    TARGET_BASE_COLOR, TARGET_HIT_FLASH_COLOR, Target, TargetAssets, find_closest_hitbox_hit,
    handle_shooting, setup_targets,
};

pub const DEFAULT_THEMES_DIR: &str = "themes";
pub const DEFAULT_THEME_NAME: &str = "clover-alternate";

pub const DEFAULT_SCENE_BRIGHTNESS: f32 = 1.0;
pub const MIN_SCENE_BRIGHTNESS: f32 = 0.30;
pub const MAX_SCENE_BRIGHTNESS: f32 = 1.50;

const SKY_DOME_RADIUS_SCALE: f32 = -500.0;
const SUN_VISIBLE_ILLUMINANCE: f32 = 4_000.0;
const SUN_VISIBLE_AMBIENT_BRIGHTNESS: f32 = 220.0;
const SUN_HIDDEN_AMBIENT_BRIGHTNESS: f32 = 380.0;
const SURFACE_FULL_BRIGHT_SCALE: f32 = 0.45;
const SKY_BASE_BRIGHTNESS: f32 = 0.80;
const MAX_HDR_GLOW_BOOST: f32 = 16.0;

/// User-adjustable scene brightness multiplier applied uniformly across ambient light,
/// directional sun illuminance, surface full-bright emissive, and sky intensity.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct SceneBrightness {
    pub scale: f32,
}

impl Default for SceneBrightness {
    fn default() -> Self {
        Self {
            scale: DEFAULT_SCENE_BRIGHTNESS,
        }
    }
}

impl SceneBrightness {
    pub fn clamped_scale(&self) -> f32 {
        if self.scale.is_finite() {
            ((self.scale.clamp(MIN_SCENE_BRIGHTNESS, MAX_SCENE_BRIGHTNESS)) * 100.0).round()
                / 100.0
        } else {
            DEFAULT_SCENE_BRIGHTNESS
        }
    }
}

/// Plugin managing KovaaK's / yanori.gg theme loading, PBR material mapping,
/// procedural grid/checker/solid fallbacks, live surface updates, target color/glow
/// overrides, and procedural sky dome + sun lighting.
pub struct ThemePlugin {
    themes_dir: PathBuf,
}

impl Default for ThemePlugin {
    fn default() -> Self {
        Self {
            themes_dir: PathBuf::from(DEFAULT_THEMES_DIR),
        }
    }
}

impl ThemePlugin {
    #[allow(dead_code)]
    pub fn from_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            themes_dir: dir.into(),
        }
    }
}

impl Plugin for ThemePlugin {
    fn build(&self, app: &mut App) {
        if !app.world().contains_resource::<Assets<Image>>() {
            app.init_resource::<Assets<Image>>();
        }
        if !app.world().contains_resource::<ClearColor>() {
            app.init_resource::<ClearColor>();
        }
        if !app.world().contains_resource::<SceneBrightness>() {
            app.init_resource::<SceneBrightness>();
        }
        if !app.world().contains_resource::<ThemeRegistry>() {
            let registry = ThemeRegistry::load_from_dir(&self.themes_dir);
            app.insert_resource(registry);
        }

        app.add_message::<ThemeChanged>()
            .add_systems(
                Startup,
                setup_theme_assets_and_sky
                    .before(setup_map_for_initial_scenario)
                    .before(setup_targets),
            )
            .add_systems(PostStartup, apply_active_theme)
            .add_systems(
                Update,
                (
                    generate_mipmaps_for_theme_textures,
                    handle_theme_hotkey,
                    apply_active_theme,
                    sync_sky_dome_to_camera,
                )
                    .chain(),
            )
            .add_systems(
                Update,
                update_target_look_at_materials
                    .after(handle_shooting)
                    .after(apply_active_theme),
            );
    }
}

/// Marker component for arena wall meshes updated live when switching themes.
#[derive(Component, Debug, Default, Clone, Copy)]
pub struct WallSurface;

/// Marker component for arena floor meshes updated live when switching themes.
#[derive(Component, Debug, Default, Clone, Copy)]
pub struct FloorSurface;

/// Marker component for arena ceiling meshes updated live when switching themes.
#[derive(Component, Debug, Default, Clone, Copy)]
pub struct CeilingSurface;

/// Marker component for arena ramp / sloped meshes updated live when switching themes.
#[derive(Component, Debug, Default, Clone, Copy)]
pub struct RampSurface;

/// Marker component for the unlit inward-facing procedural sky dome sphere.
#[derive(Component, Debug, Default, Clone, Copy)]
pub struct SkyDome;

/// Message emitted whenever the active theme changes.
#[derive(Message, Debug, Clone, Copy)]
pub struct ThemeChanged;

/// KovaaK's `0.0..=1.0` RGB vector (`{ "x": r, "y": g, "z": b }`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeVec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Default for ThemeVec3 {
    fn default() -> Self {
        Self::WHITE
    }
}

impl ThemeVec3 {
    pub const WHITE: Self = Self {
        x: 1.0,
        y: 1.0,
        z: 1.0,
    };
    pub const BLACK: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };
    pub const YELLOW: Self = Self {
        x: 1.0,
        y: 1.0,
        z: 0.0,
    };

    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub fn to_color(self) -> Color {
        Color::srgb(
            sanitize_unit(self.x),
            sanitize_unit(self.y),
            sanitize_unit(self.z),
        )
    }

    pub fn to_linear_rgba(self) -> LinearRgba {
        self.to_color().to_linear()
    }
}

/// KovaaK's `0..=255` RGBA color struct used by `skyColor` (`{ "r", "g", "b", "a" }`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeColorRgba8 {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Default for ThemeColorRgba8 {
    fn default() -> Self {
        Self {
            r: 255,
            g: 255,
            b: 255,
            a: 255,
        }
    }
}

impl ThemeColorRgba8 {
    pub fn to_color(self) -> Color {
        Color::srgba(
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            self.a as f32 / 255.0,
        )
    }

    pub fn to_rgb_f32(self) -> [f32; 3] {
        [
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
        ]
    }
}

fn sanitize_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn default_theme_name() -> String {
    DEFAULT_THEME_NAME.to_string()
}

fn default_wall_material() -> String {
    "MARBLE POLISHED".to_string()
}

fn default_floor_material() -> String {
    "BRICK CLAY BEVELED".to_string()
}

fn default_one() -> f32 {
    1.0
}

fn default_roughness() -> f32 {
    0.85
}

fn default_zero() -> f32 {
    0.0
}

fn default_white() -> ThemeVec3 {
    ThemeVec3::WHITE
}

fn default_black() -> ThemeVec3 {
    ThemeVec3::BLACK
}

fn default_yellow() -> ThemeVec3 {
    ThemeVec3::YELLOW
}

fn default_enemy_roughness() -> f32 {
    0.35
}

/// Complete KovaaK's / yanori.gg visual theme definition.
///
/// Every field carries a safe default so partial JSON files always deserialize cleanly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct KovaakTheme {
    #[serde(default = "default_theme_name")]
    pub theme_name: String,

    // Wall surface
    #[serde(default = "default_wall_material")]
    pub wall_material: String,
    #[serde(default = "default_roughness")]
    pub wall_roughness: f32,
    #[serde(default = "default_zero")]
    pub wall_metallic: f32,
    #[serde(default = "default_zero")]
    pub wall_full_bright: f32,
    #[serde(default = "default_white")]
    pub wall_tint: ThemeVec3,
    #[serde(default = "default_one")]
    pub wall_texture_scale: f32,

    // Floor surface
    #[serde(default = "default_floor_material")]
    pub floor_material: String,
    #[serde(default = "default_roughness")]
    pub floor_roughness: f32,
    #[serde(default = "default_zero")]
    pub floor_metallic: f32,
    #[serde(default = "default_zero")]
    pub floor_full_bright: f32,
    #[serde(default = "default_white")]
    pub floor_tint: ThemeVec3,
    #[serde(default = "default_one")]
    pub floor_texture_scale: f32,

    // Ceiling surface
    #[serde(default = "default_wall_material")]
    pub ceiling_material: String,
    #[serde(default = "default_roughness")]
    pub ceiling_roughness: f32,
    #[serde(default = "default_zero")]
    pub ceiling_metallic: f32,
    #[serde(default = "default_zero")]
    pub ceiling_full_bright: f32,
    #[serde(default = "default_white")]
    pub ceiling_tint: ThemeVec3,
    #[serde(default = "default_one")]
    pub ceiling_texture_scale: f32,

    // Ramp surface
    #[serde(default = "default_wall_material")]
    pub ramp_material: String,
    #[serde(default = "default_roughness")]
    pub ramp_roughness: f32,
    #[serde(default = "default_zero")]
    pub ramp_metallic: f32,
    #[serde(default = "default_zero")]
    pub ramp_full_bright: f32,
    #[serde(default = "default_white")]
    pub ramp_tint: ThemeVec3,
    #[serde(default = "default_one")]
    pub ramp_texture_scale: f32,

    // Enemy visual overrides
    pub override_enemy_head_color: bool,
    pub override_enemy_body_color: bool,
    pub set_enemy_body_color_as_attack_color: bool,
    #[serde(default = "default_enemy_roughness")]
    pub enemy_color_roughness: f32,
    #[serde(default = "default_zero")]
    pub enemy_color_metallic: f32,
    #[serde(default = "default_zero")]
    pub enemy_color_full_bright: f32,
    #[serde(default = "default_black")]
    pub enemy_head_color: ThemeVec3,
    #[serde(default = "default_white")]
    pub enemy_head_color_on_hit: ThemeVec3,
    #[serde(default = "default_yellow")]
    pub enemy_head_color_on_look_at: ThemeVec3,
    #[serde(default = "default_black")]
    pub enemy_body_color: ThemeVec3,
    #[serde(default = "default_white")]
    pub enemy_body_color_on_hit: ThemeVec3,
    #[serde(default = "default_yellow")]
    pub enemy_body_color_on_look_at: ThemeVec3,
    pub change_enemy_color_on_hit: bool,
    pub change_enemy_color_on_look_at: bool,
    #[serde(default = "default_one")]
    pub team_glow_up_head: f32,
    #[serde(default = "default_one")]
    pub team_glow_up_body: f32,
    #[serde(default = "default_one")]
    pub enemy_glow_up_head: f32,
    #[serde(default = "default_one")]
    pub enemy_glow_up_body: f32,
    #[serde(default = "default_one")]
    pub enemy_glow_up_head_on_hit: f32,
    #[serde(default = "default_one")]
    pub enemy_glow_up_body_on_hit: f32,
    #[serde(default = "default_one")]
    pub enemy_glow_up_head_on_look_at: f32,
    #[serde(default = "default_one")]
    pub enemy_glow_up_body_on_look_at: f32,

    // Sky & lighting
    pub sky_preset_id: i32,
    pub cloud_cover_id: i32,
    pub solid_sky_color: bool,
    pub sun_visible: bool,
    pub sky_color: ThemeColorRgba8,
}

impl Default for KovaakTheme {
    fn default() -> Self {
        Self::clover_alternate_builtin()
    }
}

/// Extracted surface parameters for one of `wall`, `floor`, `ceiling`, or `ramp`.
#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceMaterialParams<'a> {
    pub material_name: &'a str,
    pub roughness: f32,
    pub metallic: f32,
    pub full_bright: f32,
    pub tint: ThemeVec3,
    pub texture_scale: f32,
}

impl KovaakTheme {
    /// Built-in fallback matching `themes/clover-alternate.json`.
    pub fn clover_alternate_builtin() -> Self {
        Self {
            theme_name: DEFAULT_THEME_NAME.to_string(),
            wall_material: "MARBLE POLISHED".to_string(),
            wall_roughness: 1.0,
            wall_metallic: 1.0,
            wall_full_bright: 0.55,
            wall_tint: ThemeVec3::WHITE,
            wall_texture_scale: 1.0,
            floor_material: "BRICK CLAY BEVELED".to_string(),
            floor_roughness: 0.29096046,
            floor_metallic: 0.0,
            floor_full_bright: 0.80,
            floor_tint: ThemeVec3::WHITE,
            floor_texture_scale: 1.0,
            ceiling_material: "MARBLE POLISHED".to_string(),
            ceiling_roughness: 1.0,
            ceiling_metallic: 1.0,
            ceiling_full_bright: 0.57287824,
            ceiling_tint: ThemeVec3::WHITE,
            ceiling_texture_scale: 1.0,
            ramp_material: "MARBLE POLISHED".to_string(),
            ramp_roughness: 1.0,
            ramp_metallic: 0.72,
            ramp_full_bright: 0.55,
            ramp_tint: ThemeVec3::WHITE,
            ramp_texture_scale: 1.0,
            override_enemy_head_color: true,
            override_enemy_body_color: true,
            set_enemy_body_color_as_attack_color: false,
            enemy_color_roughness: 0.15028356,
            enemy_color_metallic: 0.49555162,
            enemy_color_full_bright: 0.10,
            enemy_head_color: ThemeVec3::BLACK,
            enemy_head_color_on_hit: ThemeVec3::WHITE,
            enemy_head_color_on_look_at: ThemeVec3::YELLOW,
            enemy_body_color: ThemeVec3::BLACK,
            enemy_body_color_on_hit: ThemeVec3::WHITE,
            enemy_body_color_on_look_at: ThemeVec3::new(1.0, 0.7758222, 0.0),
            change_enemy_color_on_hit: false,
            change_enemy_color_on_look_at: false,
            team_glow_up_head: 1.0,
            team_glow_up_body: 1.0,
            enemy_glow_up_head: 1.0,
            enemy_glow_up_body: 1.0,
            enemy_glow_up_head_on_hit: 1.0,
            enemy_glow_up_body_on_hit: 1.0,
            enemy_glow_up_head_on_look_at: 1.0,
            enemy_glow_up_body_on_look_at: 1000.0,
            sky_preset_id: 6,
            cloud_cover_id: 0,
            solid_sky_color: false,
            sun_visible: false,
            sky_color: ThemeColorRgba8::default(),
        }
    }

    pub fn from_json_str(json: &str) -> Result<Self, serde_json::Error> {
        let stripped = json.trim_start_matches('\u{FEFF}');
        serde_json::from_str(stripped)
    }

    pub fn load_from_file(path: &Path) -> Result<Self, String> {
        let content = fs::read_to_string(path)
            .map_err(|err| format!("failed to read theme '{}': {err}", path.display()))?;
        let mut theme = Self::from_json_str(&content)
            .map_err(|err| format!("failed to parse theme '{}': {err}", path.display()))?;
        if theme.theme_name.trim().is_empty()
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        {
            theme.theme_name = stem.to_string();
        }
        Ok(theme)
    }

    pub fn wall_params(&self) -> SurfaceMaterialParams<'_> {
        SurfaceMaterialParams {
            material_name: &self.wall_material,
            roughness: self.wall_roughness,
            metallic: self.wall_metallic,
            full_bright: self.wall_full_bright,
            tint: self.wall_tint,
            texture_scale: self.wall_texture_scale,
        }
    }

    pub fn floor_params(&self) -> SurfaceMaterialParams<'_> {
        SurfaceMaterialParams {
            material_name: &self.floor_material,
            roughness: self.floor_roughness,
            metallic: self.floor_metallic,
            full_bright: self.floor_full_bright,
            tint: self.floor_tint,
            texture_scale: self.floor_texture_scale,
        }
    }

    pub fn ceiling_params(&self) -> SurfaceMaterialParams<'_> {
        SurfaceMaterialParams {
            material_name: &self.ceiling_material,
            roughness: self.ceiling_roughness,
            metallic: self.ceiling_metallic,
            full_bright: self.ceiling_full_bright,
            tint: self.ceiling_tint,
            texture_scale: self.ceiling_texture_scale,
        }
    }

    pub fn ramp_params(&self) -> SurfaceMaterialParams<'_> {
        SurfaceMaterialParams {
            material_name: &self.ramp_material,
            roughness: self.ramp_roughness,
            metallic: self.ramp_metallic,
            full_bright: self.ramp_full_bright,
            tint: self.ramp_tint,
            texture_scale: self.ramp_texture_scale,
        }
    }
}

/// Resolved PBR or procedural material category for a KovaaK's surface material name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThemeMaterialKind {
    Marble005,
    Bricks064,
    Bricks085,
    Concrete006,
    Concrete010,
    Grid,
    Checker,
    SolidFallback,
}

impl ThemeMaterialKind {
    /// Returns the lowercase ambientCG file prefix inside `assets/textures/materials/`
    /// when backed by disk PBR textures, or `None` for procedural textures.
    pub fn pbr_asset_prefix(self) -> Option<&'static str> {
        match self {
            Self::Marble005 => Some("marble_005"),
            Self::Bricks064 => Some("bricks_064"),
            Self::Bricks085 => Some("bricks_085"),
            Self::Concrete006 => Some("concrete_006"),
            Self::Concrete010 => Some("concrete_010"),
            Self::Grid | Self::Checker | Self::SolidFallback => None,
        }
    }
}

/// Maps a KovaaK's material string (case-insensitive) to a [`ThemeMaterialKind`].
pub fn resolve_material_kind(material_name: &str) -> ThemeMaterialKind {
    let normalized = material_name.trim().to_ascii_uppercase();
    match normalized.as_str() {
        "MARBLE POLISHED" => ThemeMaterialKind::Marble005,
        "BRICK CLAY BEVELED" | "BRICK CLAY NEW" => ThemeMaterialKind::Bricks064,
        "BRICK CLAY OLD" => ThemeMaterialKind::Bricks085,
        "CONCRETE POURED" => ThemeMaterialKind::Concrete006,
        "CONCRETE TILES" => ThemeMaterialKind::Concrete010,
        "GRID" => ThemeMaterialKind::Grid,
        "CHECKER" => ThemeMaterialKind::Checker,
        "SOLID" | "BASIC WALL" | "BASIC FLOOR" => ThemeMaterialKind::SolidFallback,
        other if other.starts_with("GRID ") => ThemeMaterialKind::Grid,
        other if other.starts_with("CHECKER ") => ThemeMaterialKind::Checker,
        _ => ThemeMaterialKind::SolidFallback,
    }
}

/// Registry holding all loaded `themes/*.json` themes and the currently active index.
#[derive(Resource, Debug, Clone)]
pub struct ThemeRegistry {
    themes: Vec<KovaakTheme>,
    active_index: usize,
    revision: u64,
}

impl Default for ThemeRegistry {
    fn default() -> Self {
        Self::load_from_dir(Path::new(DEFAULT_THEMES_DIR))
    }
}

impl ThemeRegistry {
    /// Loads every `*.json` file in `dir`, selecting `clover-alternate` as default when present.
    pub fn load_from_dir(dir: &Path) -> Self {
        let mut paths = Vec::new();
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file()
                    && path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
                {
                    paths.push(path);
                }
            }
        }
        paths.sort_by(|a, b| {
            a.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
                .cmp(
                    &b.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase(),
                )
        });

        let mut themes = Vec::new();
        for path in paths {
            match KovaakTheme::load_from_file(&path) {
                Ok(theme) => themes.push(theme),
                Err(err) => warn!("{err}"),
            }
        }

        if themes.is_empty() {
            themes.push(KovaakTheme::clover_alternate_builtin());
        }

        let active_index = themes
            .iter()
            .position(|t| t.theme_name.eq_ignore_ascii_case(DEFAULT_THEME_NAME))
            .unwrap_or(0);

        Self {
            themes,
            active_index,
            revision: 1,
        }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn from_themes(mut themes: Vec<KovaakTheme>) -> Self {
        if themes.is_empty() {
            themes.push(KovaakTheme::clover_alternate_builtin());
        }
        let active_index = themes
            .iter()
            .position(|t| t.theme_name.eq_ignore_ascii_case(DEFAULT_THEME_NAME))
            .unwrap_or(0);
        Self {
            themes,
            active_index,
            revision: 1,
        }
    }

    pub fn themes(&self) -> &[KovaakTheme] {
        &self.themes
    }

    pub fn active_index(&self) -> usize {
        self.active_index
    }

    pub fn active_theme(&self) -> &KovaakTheme {
        &self.themes[self.active_index]
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn select_index(&mut self, index: usize) -> bool {
        if index >= self.themes.len() || index == self.active_index {
            return false;
        }
        self.active_index = index;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    #[allow(dead_code)]
    pub fn select_by_name(&mut self, name: &str) -> bool {
        if let Some(idx) = self
            .themes
            .iter()
            .position(|t| t.theme_name.eq_ignore_ascii_case(name))
        {
            self.select_index(idx)
        } else {
            false
        }
    }

    pub fn cycle_next(&mut self) -> bool {
        if self.themes.len() <= 1 {
            return false;
        }
        let next = (self.active_index + 1) % self.themes.len();
        self.select_index(next)
    }

    pub fn cycle_prev(&mut self) -> bool {
        if self.themes.len() <= 1 {
            return false;
        }
        let prev = if self.active_index == 0 {
            self.themes.len() - 1
        } else {
            self.active_index - 1
        };
        self.select_index(prev)
    }
}

/// Repeating trilinear + 16x anisotropic sampler descriptor so PBR and procedural textures
/// stay sharp at grazing angles without moiré shimmering across distant floors and walls.
pub fn repeat_sampler_descriptor() -> ImageSamplerDescriptor {
    let mut desc = ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        address_mode_w: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        ..ImageSamplerDescriptor::linear()
    };
    desc.set_anisotropic_filter(16);
    desc
}

fn srgb_u8_to_linear(v: u8) -> f32 {
    let s = v as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb_u8(v: f32) -> u8 {
    let clamped = v.clamp(0.0, 1.0);
    let s = if clamped <= 0.0031308 {
        clamped * 12.92
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

/// Generates a full 2D mipmap chain down to `1x1` in place on `image` so hardware trilinear
/// and 16x anisotropic filtering eliminate aliasing/moiré shimmering on floors and walls.
///
/// Supports `Rgba8UnormSrgb` (gamma-correct linear averaging), `Rgba8Unorm`, and `Rgba16Unorm`
/// (including unit-vector renormalization when `is_normal_map` is `true`, and non-square sizes).
pub fn generate_mipmaps_in_place(image: &mut Image, is_normal_map: bool) -> bool {
    if image.texture_descriptor.mip_level_count > 1
        || image.texture_descriptor.dimension != TextureDimension::D2
        || image.texture_descriptor.size.depth_or_array_layers != 1
    {
        return false;
    }

    let base_w = image.texture_descriptor.size.width;
    let base_h = image.texture_descriptor.size.height;
    if base_w <= 1 && base_h <= 1 {
        return false;
    }

    let format = image.texture_descriptor.format;
    let bytes_per_pixel = match format {
        TextureFormat::Rgba8UnormSrgb | TextureFormat::Rgba8Unorm => 4usize,
        TextureFormat::Rgba16Unorm => 8usize,
        _ => return false,
    };

    let Some(data) = image.data.as_mut() else {
        return false;
    };
    let expected_base_bytes = (base_w as usize) * (base_h as usize) * bytes_per_pixel;
    if data.len() != expected_base_bytes {
        return false;
    }

    let srgb_lut: [f32; 256] = std::array::from_fn(|i| srgb_u8_to_linear(i as u8));

    let mut cur_w = base_w as usize;
    let mut cur_h = base_h as usize;
    let mut prev_start = 0usize;
    let mut mip_count = 1u32;

    // Reserve ~1/3 extra bytes for the full mip pyramid.
    data.reserve(expected_base_bytes / 3 + bytes_per_pixel * 16);

    while cur_w > 1 || cur_h > 1 {
        let next_w = (cur_w / 2).max(1);
        let next_h = (cur_h / 2).max(1);
        let next_start = data.len();
        let next_len = next_w * next_h * bytes_per_pixel;
        let mut next_level = vec![0u8; next_len];

        let prev_slice = &data[prev_start..next_start];

        match format {
            TextureFormat::Rgba8UnormSrgb => {
                for ny in 0..next_h {
                    let y0 = (ny * 2).min(cur_h - 1);
                    let y1 = (ny * 2 + 1).min(cur_h - 1);
                    for nx in 0..next_w {
                        let x0 = (nx * 2).min(cur_w - 1);
                        let x1 = (nx * 2 + 1).min(cur_w - 1);

                        let idxs = [
                            (y0 * cur_w + x0) * 4,
                            (y0 * cur_w + x1) * 4,
                            (y1 * cur_w + x0) * 4,
                            (y1 * cur_w + x1) * 4,
                        ];
                        let mut r = 0.0_f32;
                        let mut g = 0.0_f32;
                        let mut b = 0.0_f32;
                        let mut a = 0u32;
                        for i in idxs {
                            r += srgb_lut[prev_slice[i] as usize];
                            g += srgb_lut[prev_slice[i + 1] as usize];
                            b += srgb_lut[prev_slice[i + 2] as usize];
                            a += prev_slice[i + 3] as u32;
                        }
                        let dst = (ny * next_w + nx) * 4;
                        next_level[dst] = linear_to_srgb_u8(r * 0.25);
                        next_level[dst + 1] = linear_to_srgb_u8(g * 0.25);
                        next_level[dst + 2] = linear_to_srgb_u8(b * 0.25);
                        next_level[dst + 3] = ((a + 2) / 4) as u8;
                    }
                }
            }
            TextureFormat::Rgba8Unorm => {
                for ny in 0..next_h {
                    let y0 = (ny * 2).min(cur_h - 1);
                    let y1 = (ny * 2 + 1).min(cur_h - 1);
                    for nx in 0..next_w {
                        let x0 = (nx * 2).min(cur_w - 1);
                        let x1 = (nx * 2 + 1).min(cur_w - 1);

                        let idxs = [
                            (y0 * cur_w + x0) * 4,
                            (y0 * cur_w + x1) * 4,
                            (y1 * cur_w + x0) * 4,
                            (y1 * cur_w + x1) * 4,
                        ];
                        let dst = (ny * next_w + nx) * 4;
                        if is_normal_map {
                            let mut sum = Vec3::ZERO;
                            for i in idxs {
                                let nx_v = prev_slice[i] as f32 / 255.0 * 2.0 - 1.0;
                                let ny_v = prev_slice[i + 1] as f32 / 255.0 * 2.0 - 1.0;
                                let nz_v = prev_slice[i + 2] as f32 / 255.0 * 2.0 - 1.0;
                                sum += Vec3::new(nx_v, ny_v, nz_v);
                            }
                            let n = sum.try_normalize().unwrap_or(Vec3::Z);
                            next_level[dst] = ((n.x * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
                            next_level[dst + 1] = ((n.y * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
                            next_level[dst + 2] = ((n.z * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
                            next_level[dst + 3] = 255;
                        } else {
                            for c in 0..4 {
                                let avg = (prev_slice[idxs[0] + c] as u32
                                    + prev_slice[idxs[1] + c] as u32
                                    + prev_slice[idxs[2] + c] as u32
                                    + prev_slice[idxs[3] + c] as u32
                                    + 2)
                                    / 4;
                                next_level[dst + c] = avg as u8;
                            }
                        }
                    }
                }
            }
            TextureFormat::Rgba16Unorm => {
                let read_u16 = |slice: &[u8], off: usize| -> u16 {
                    u16::from_ne_bytes([slice[off], slice[off + 1]])
                };
                for ny in 0..next_h {
                    let y0 = (ny * 2).min(cur_h - 1);
                    let y1 = (ny * 2 + 1).min(cur_h - 1);
                    for nx in 0..next_w {
                        let x0 = (nx * 2).min(cur_w - 1);
                        let x1 = (nx * 2 + 1).min(cur_w - 1);

                        let idxs = [
                            (y0 * cur_w + x0) * 8,
                            (y0 * cur_w + x1) * 8,
                            (y1 * cur_w + x0) * 8,
                            (y1 * cur_w + x1) * 8,
                        ];
                        let dst = (ny * next_w + nx) * 8;
                        if is_normal_map {
                            let mut sum = Vec3::ZERO;
                            for i in idxs {
                                let nx_v = read_u16(prev_slice, i) as f32 / 65535.0 * 2.0 - 1.0;
                                let ny_v = read_u16(prev_slice, i + 2) as f32 / 65535.0 * 2.0 - 1.0;
                                let nz_v = read_u16(prev_slice, i + 4) as f32 / 65535.0 * 2.0 - 1.0;
                                sum += Vec3::new(nx_v, ny_v, nz_v);
                            }
                            let n = sum.try_normalize().unwrap_or(Vec3::Z);
                            let enc = [
                                ((n.x * 0.5 + 0.5) * 65535.0).round().clamp(0.0, 65535.0) as u16,
                                ((n.y * 0.5 + 0.5) * 65535.0).round().clamp(0.0, 65535.0) as u16,
                                ((n.z * 0.5 + 0.5) * 65535.0).round().clamp(0.0, 65535.0) as u16,
                                u16::MAX,
                            ];
                            for (c, val) in enc.into_iter().enumerate() {
                                next_level[dst + c * 2..dst + c * 2 + 2]
                                    .copy_from_slice(&val.to_ne_bytes());
                            }
                        } else {
                            for c in 0..4 {
                                let avg = (read_u16(prev_slice, idxs[0] + c * 2) as u32
                                    + read_u16(prev_slice, idxs[1] + c * 2) as u32
                                    + read_u16(prev_slice, idxs[2] + c * 2) as u32
                                    + read_u16(prev_slice, idxs[3] + c * 2) as u32
                                    + 2)
                                    / 4;
                                next_level[dst + c * 2..dst + c * 2 + 2]
                                    .copy_from_slice(&(avg as u16).to_ne_bytes());
                            }
                        }
                    }
                }
            }
            _ => unreachable!(),
        }

        data.extend_from_slice(&next_level);
        prev_start = next_start;
        cur_w = next_w;
        cur_h = next_h;
        mip_count += 1;
    }

    image.texture_descriptor.mip_level_count = mip_count;
    true
}

/// Procedurally generates a crisp `256x256` light-base grid texture with thin border lines
/// so KovaaK's `*Tint` colors it cleanly.
pub fn generate_grid_image() -> Image {
    const SIZE: u32 = 256;
    let mut data = Vec::with_capacity((SIZE * SIZE * 4) as usize);

    for y in 0..SIZE {
        for x in 0..SIZE {
            let is_outer_border = x < 2 || y < 2 || x == SIZE - 1 || y == SIZE - 1;
            let is_mid_line = x == SIZE / 2 || y == SIZE / 2;
            let rgba = if is_outer_border {
                [150u8, 154, 162, 255]
            } else if is_mid_line {
                [208u8, 211, 218, 255]
            } else {
                [244u8, 245, 248, 255]
            };
            data.extend_from_slice(&rgba);
        }
    }

    let mut image = Image::new(
        Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    image.sampler = ImageSampler::Descriptor(repeat_sampler_descriptor());
    generate_mipmaps_in_place(&mut image, false);
    image
}

/// Procedurally generates a `256x256` 2x2 subtle checker texture.
pub fn generate_checker_image() -> Image {
    const SIZE: u32 = 256;
    const HALF: u32 = SIZE / 2;
    let mut data = Vec::with_capacity((SIZE * SIZE * 4) as usize);

    for y in 0..SIZE {
        for x in 0..SIZE {
            let even = ((x / HALF) + (y / HALF)).is_multiple_of(2);
            let rgba = if even {
                [242u8, 243, 246, 255]
            } else {
                [204u8, 207, 214, 255]
            };
            data.extend_from_slice(&rgba);
        }
    }

    let mut image = Image::new(
        Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    image.sampler = ImageSampler::Descriptor(repeat_sampler_descriptor());
    generate_mipmaps_in_place(&mut image, false);
    image
}

/// Procedurally generates a `16x16` solid white texture for `"SOLID"`, `"BASIC WALL"`,
/// `"BASIC FLOOR"`, and any unmapped material fallback.
pub fn generate_solid_white_image() -> Image {
    const SIZE: u32 = 16;
    let data = vec![255u8; (SIZE * SIZE * 4) as usize];
    let mut image = Image::new(
        Extent3d {
            width: SIZE,
            height: SIZE,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    image.sampler = ImageSampler::Descriptor(repeat_sampler_descriptor());
    generate_mipmaps_in_place(&mut image, false);
    image
}

/// Returns `(zenith, horizon, nadir)` RGB triplets (`0.0..=1.0`) for KovaaK's `skyPresetId`.
fn sky_preset_palette(sky_preset_id: i32) -> ([f32; 3], [f32; 3], [f32; 3]) {
    match sky_preset_id {
        // 0: Clear daylight sky
        0 => ([0.22, 0.50, 0.88], [0.74, 0.88, 0.98], [0.58, 0.64, 0.72]),
        // 1: Warm sunset
        1 => ([0.20, 0.22, 0.48], [0.96, 0.58, 0.36], [0.36, 0.24, 0.28]),
        // 2: Deep night
        2 => ([0.04, 0.06, 0.14], [0.12, 0.17, 0.28], [0.06, 0.07, 0.11]),
        // 3: Cool overcast
        3 => ([0.52, 0.57, 0.64], [0.78, 0.81, 0.85], [0.46, 0.49, 0.54]),
        // 4: Pastel dawn
        4 => ([0.44, 0.48, 0.76], [0.95, 0.76, 0.78], [0.56, 0.50, 0.58]),
        // 5: Twilight dusk
        5 => ([0.16, 0.11, 0.32], [0.68, 0.36, 0.52], [0.18, 0.13, 0.22]),
        // 6: Bright clean studio sky (used by clover-alternate)
        6 => ([0.82, 0.86, 0.92], [0.96, 0.97, 0.99], [0.76, 0.79, 0.84]),
        // Default: crisp neutral daylight
        _ => ([0.34, 0.58, 0.88], [0.80, 0.90, 0.98], [0.60, 0.66, 0.74]),
    }
}

fn lerp_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn mul_rgb(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        (a[0] * b[0]).clamp(0.0, 1.0),
        (a[1] * b[1]).clamp(0.0, 1.0),
        (a[2] * b[2]).clamp(0.0, 1.0),
    ]
}

/// Procedurally generates an equirectangular vertical sky gradient image tinted by
/// `sky_preset_id` and `sky_color`, with optional soft cloud bands when `cloud_cover_id > 0`.
pub fn generate_sky_gradient_image(
    sky_preset_id: i32,
    cloud_cover_id: i32,
    sky_color: ThemeColorRgba8,
) -> Image {
    const WIDTH: u32 = 256;
    const HEIGHT: u32 = 128;

    let (zenith, horizon, nadir) = sky_preset_palette(sky_preset_id);
    let tint = sky_color.to_rgb_f32();
    let cloud_strength = if cloud_cover_id > 0 {
        (0.18 + 0.14 * (cloud_cover_id.min(4) as f32)).clamp(0.0, 0.72)
    } else {
        0.0
    };

    let mut data = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);

    for y in 0..HEIGHT {
        // v = 0 at north pole (zenith), 0.5 at horizon, 1.0 at south pole (nadir)
        let v = y as f32 / (HEIGHT - 1) as f32;
        let base_rgb = if v <= 0.5 {
            let t = (v * 2.0).powf(0.85);
            lerp_rgb(zenith, horizon, t)
        } else {
            let t = ((v - 0.5) * 2.0).powf(0.75);
            lerp_rgb(horizon, nadir, t)
        };

        for x in 0..WIDTH {
            let u = x as f32 / WIDTH as f32;
            let mut rgb = mul_rgb(base_rgb, tint);

            if cloud_strength > 0.0 && v < 0.52 {
                // Smooth horizon-faded horizontal cloud bands in the upper sky dome.
                let angle = u * std::f32::consts::TAU;
                let band_a =
                    (v * 22.0 + (angle * 2.0).sin() * 0.9 + (angle * 5.0).cos() * 0.35).sin() * 0.5
                        + 0.5;
                let band_b = (v * 38.0 + (angle * 3.0 + 1.4).cos() * 1.1).sin() * 0.5 + 0.5;
                let mask = ((band_a * 0.65 + band_b * 0.35) - 0.48).clamp(0.0, 1.0) * 1.9;
                let elevation_fade =
                    ((v / 0.12).clamp(0.0, 1.0)) * (((0.52 - v) / 0.16).clamp(0.0, 1.0));
                let blend = (mask * elevation_fade * cloud_strength).clamp(0.0, 0.85);
                let cloud_rgb = mul_rgb([0.98, 0.98, 1.0], tint);
                rgb = lerp_rgb(rgb, cloud_rgb, blend);
            }

            data.push((rgb[0] * 255.0).round() as u8);
            data.push((rgb[1] * 255.0).round() as u8);
            data.push((rgb[2] * 255.0).round() as u8);
            data.push(255u8);
        }
    }

    let mut image = Image::new(
        Extent3d {
            width: WIDTH,
            height: HEIGHT,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::ClampToEdge,
        address_mode_w: ImageAddressMode::ClampToEdge,
        ..ImageSamplerDescriptor::linear()
    });
    image
}

/// Set of OpenGL PBR image handles for one ambientCG material.
#[derive(Debug, Clone)]
struct PbrTextureSet {
    color: Handle<Image>,
    normal: Option<Handle<Image>>,
    roughness: Option<Handle<Image>>,
}

/// Library holding loaded ambientCG PBR maps and procedural textures.
#[derive(Resource, Debug, Clone)]
pub struct ThemeTextureLibrary {
    marble_005: PbrTextureSet,
    bricks_064: PbrTextureSet,
    bricks_085: PbrTextureSet,
    concrete_006: PbrTextureSet,
    concrete_010: PbrTextureSet,
    grid: Handle<Image>,
    checker: Handle<Image>,
    solid_white: Handle<Image>,
}

/// Queue of loaded PBR image assets awaiting one-time CPU mipmap chain generation.
#[derive(Resource, Default)]
struct PendingMipmapTextures {
    entries: Vec<(AssetId<Image>, bool)>,
}

impl ThemeTextureLibrary {
    fn collect_pbr_mipmap_targets(&self) -> Vec<(AssetId<Image>, bool)> {
        let mut out = Vec::with_capacity(15);
        for set in [
            &self.marble_005,
            &self.bricks_064,
            &self.bricks_085,
            &self.concrete_006,
            &self.concrete_010,
        ] {
            if set.color.id() != self.solid_white.id() {
                out.push((set.color.id(), false));
            }
            if let Some(ref normal) = set.normal {
                out.push((normal.id(), true));
            }
            if let Some(ref roughness) = set.roughness {
                out.push((roughness.id(), false));
            }
        }
        out
    }

    fn load(asset_server: Option<&AssetServer>, images: &mut Assets<Image>) -> Self {
        let grid = images.add(generate_grid_image());
        let checker = images.add(generate_checker_image());
        let solid_white = images.add(generate_solid_white_image());

        let load_set = |prefix: &str| -> PbrTextureSet {
            if let Some(server) = asset_server {
                let color_path = format!("textures/materials/{prefix}_color.png");
                let normal_path = format!("textures/materials/{prefix}_normal.png");
                let roughness_path = format!("textures/materials/{prefix}_roughness.png");

                let color = server
                    .load_builder()
                    .with_settings(|settings: &mut ImageLoaderSettings| {
                        settings.is_srgb = true;
                        settings.sampler = ImageSampler::Descriptor(repeat_sampler_descriptor());
                    })
                    .load(color_path);
                let normal = server
                    .load_builder()
                    .with_settings(|settings: &mut ImageLoaderSettings| {
                        settings.is_srgb = false;
                        settings.sampler = ImageSampler::Descriptor(repeat_sampler_descriptor());
                    })
                    .load(normal_path);
                let roughness = server
                    .load_builder()
                    .with_settings(|settings: &mut ImageLoaderSettings| {
                        settings.is_srgb = false;
                        settings.sampler = ImageSampler::Descriptor(repeat_sampler_descriptor());
                    })
                    .load(roughness_path);

                PbrTextureSet {
                    color,
                    normal: Some(normal),
                    roughness: Some(roughness),
                }
            } else {
                // Headless test mode without AssetServer: use procedural fallback cleanly.
                PbrTextureSet {
                    color: solid_white.clone(),
                    normal: None,
                    roughness: None,
                }
            }
        };

        let load_kind = |kind: ThemeMaterialKind| {
            load_set(kind.pbr_asset_prefix().expect("PBR material kind prefix"))
        };

        Self {
            marble_005: load_kind(ThemeMaterialKind::Marble005),
            bricks_064: load_kind(ThemeMaterialKind::Bricks064),
            bricks_085: load_kind(ThemeMaterialKind::Bricks085),
            concrete_006: load_kind(ThemeMaterialKind::Concrete006),
            concrete_010: load_kind(ThemeMaterialKind::Concrete010),
            grid,
            checker,
            solid_white,
        }
    }

    fn resolve_textures(&self, kind: ThemeMaterialKind) -> PbrTextureSet {
        match kind {
            ThemeMaterialKind::Marble005 => self.marble_005.clone(),
            ThemeMaterialKind::Bricks064 => self.bricks_064.clone(),
            ThemeMaterialKind::Bricks085 => self.bricks_085.clone(),
            ThemeMaterialKind::Concrete006 => self.concrete_006.clone(),
            ThemeMaterialKind::Concrete010 => self.concrete_010.clone(),
            ThemeMaterialKind::Grid => PbrTextureSet {
                color: self.grid.clone(),
                normal: None,
                roughness: None,
            },
            ThemeMaterialKind::Checker => PbrTextureSet {
                color: self.checker.clone(),
                normal: None,
                roughness: None,
            },
            ThemeMaterialKind::SolidFallback => PbrTextureSet {
                color: self.solid_white.clone(),
                normal: None,
                roughness: None,
            },
        }
    }

    pub fn build_surface_material(&self, params: &SurfaceMaterialParams<'_>) -> StandardMaterial {
        self.build_surface_material_with_brightness(params, DEFAULT_SCENE_BRIGHTNESS)
    }

    pub fn build_surface_material_with_brightness(
        &self,
        params: &SurfaceMaterialParams<'_>,
        brightness_scale: f32,
    ) -> StandardMaterial {
        let kind = resolve_material_kind(params.material_name);
        let tex = self.resolve_textures(kind);

        let base_color = params.tint.to_color();
        let tint_linear = params.tint.to_linear_rgba();
        let full_bright = if params.full_bright.is_finite() {
            params.full_bright.max(0.0)
        } else {
            0.0
        };
        let scaled_full_bright = full_bright * SURFACE_FULL_BRIGHT_SCALE * brightness_scale;
        let emissive = LinearRgba::rgb(
            tint_linear.red * scaled_full_bright,
            tint_linear.green * scaled_full_bright,
            tint_linear.blue * scaled_full_bright,
        );
        let emissive_texture = (scaled_full_bright > 0.0).then(|| tex.color.clone());

        let scale = if params.texture_scale.is_finite() && params.texture_scale > 0.0 {
            params.texture_scale.clamp(0.05, 64.0)
        } else {
            1.0
        };

        StandardMaterial {
            base_color,
            base_color_texture: Some(tex.color),
            normal_map_texture: tex.normal,
            metallic_roughness_texture: tex.roughness,
            perceptual_roughness: sanitize_unit(params.roughness),
            metallic: sanitize_unit(params.metallic),
            emissive,
            emissive_texture,
            uv_transform: Affine2::from_scale(Vec2::splat(scale)),
            ..default()
        }
    }
}

/// Shared active theme `StandardMaterial` handles for arena surfaces and the sky dome.
#[derive(Resource, Debug, Clone)]
pub struct ActiveThemeMaterials {
    pub wall: Handle<StandardMaterial>,
    pub floor: Handle<StandardMaterial>,
    pub ceiling: Handle<StandardMaterial>,
    pub ramp: Handle<StandardMaterial>,
    pub sky: Handle<StandardMaterial>,
    applied_revision: u64,
    applied_brightness: Option<f32>,
    applied_target_shape: Option<HitboxShape>,
}

fn setup_theme_assets_and_sky(
    mut commands: Commands,
    asset_server: Option<Res<AssetServer>>,
    registry: Res<ThemeRegistry>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let library = ThemeTextureLibrary::load(asset_server.as_deref(), &mut images);
    let theme = registry.active_theme();

    let wall = materials.add(library.build_surface_material(&theme.wall_params()));
    let floor = materials.add(library.build_surface_material(&theme.floor_params()));
    let ceiling = materials.add(library.build_surface_material(&theme.ceiling_params()));
    let ramp = materials.add(library.build_surface_material(&theme.ramp_params()));

    let sky_image = images.add(generate_sky_gradient_image(
        theme.sky_preset_id,
        theme.cloud_cover_id,
        theme.sky_color,
    ));
    let sky = materials.add(StandardMaterial {
        base_color: Color::linear_rgb(
            SKY_BASE_BRIGHTNESS,
            SKY_BASE_BRIGHTNESS,
            SKY_BASE_BRIGHTNESS,
        ),
        base_color_texture: Some(sky_image),
        unlit: true,
        double_sided: true,
        cull_mode: None,
        fog_enabled: false,
        ..default()
    });

    // Unlit inward-facing sky dome sphere (`Vec3::splat(-500.0)`).
    commands.spawn((
        Name::new("Theme Sky Dome"),
        SkyDome,
        NotShadowCaster,
        Mesh3d(meshes.add(Sphere::new(1.0).mesh().uv(32, 18))),
        MeshMaterial3d(sky.clone()),
        Transform::from_scale(Vec3::splat(SKY_DOME_RADIUS_SCALE)),
        if theme.solid_sky_color {
            Visibility::Hidden
        } else {
            Visibility::Visible
        },
    ));

    let pending_mipmaps = PendingMipmapTextures {
        entries: library.collect_pbr_mipmap_targets(),
    };
    commands.insert_resource(pending_mipmaps);
    commands.insert_resource(library);
    commands.insert_resource(ActiveThemeMaterials {
        wall,
        floor,
        ceiling,
        ramp,
        sky,
        // Force `apply_active_theme` in PostStartup to sync ClearColor, lighting,
        // map surfaces, and TargetAssets on the initial frame.
        applied_revision: u64::MAX,
        applied_brightness: None,
        applied_target_shape: None,
    });
}

/// Generates full mipmap chains once for each disk-loaded ambientCG PNG texture as soon
/// as `AssetServer` finishes decoding it, eliminating moiré shimmering at oblique angles.
fn generate_mipmaps_for_theme_textures(
    mut pending: ResMut<PendingMipmapTextures>,
    mut images: ResMut<Assets<Image>>,
) {
    if pending.entries.is_empty() {
        return;
    }

    pending.entries.retain(|&(id, is_normal_map)| {
        let Some(mut image) = images.get_mut(id) else {
            // Still loading asynchronously from disk; retry on the next frame.
            return true;
        };
        generate_mipmaps_in_place(&mut image, is_normal_map);
        image.sampler = ImageSampler::Descriptor(repeat_sampler_descriptor());
        false
    });
}

fn handle_theme_hotkey(
    keys: Res<ButtonInput<KeyCode>>,
    mut registry: ResMut<ThemeRegistry>,
    mut theme_changed: MessageWriter<ThemeChanged>,
) {
    if keys.just_pressed(KeyCode::F2) && registry.cycle_next() {
        theme_changed.write(ThemeChanged);
    }
}

fn build_target_materials_for_theme(
    theme: &KovaakTheme,
    shape: HitboxShape,
) -> (StandardMaterial, StandardMaterial, StandardMaterial) {
    let is_head_like = matches!(shape, HitboxShape::Sphere { .. });
    let use_head = is_head_like && theme.override_enemy_head_color;
    let use_body = theme.override_enemy_body_color;

    let roughness = sanitize_unit(theme.enemy_color_roughness);
    let metallic = sanitize_unit(theme.enemy_color_metallic);
    let full_bright = if theme.enemy_color_full_bright.is_finite() {
        theme.enemy_color_full_bright.max(0.0)
    } else {
        0.0
    };

    let make_emissive = |color: ThemeVec3, glow_up: f32, min_emissive: f32| -> LinearRgba {
        let lin = color.to_linear_rgba();
        let boost = if glow_up.is_finite() {
            (glow_up - 1.0).clamp(0.0, MAX_HDR_GLOW_BOOST)
        } else {
            0.0
        };
        let mult = (full_bright + boost).max(min_emissive);
        LinearRgba::rgb(lin.red * mult, lin.green * mult, lin.blue * mult)
    };

    let base_material = if use_head {
        StandardMaterial {
            base_color: theme.enemy_head_color.to_color(),
            perceptual_roughness: roughness,
            metallic,
            emissive: make_emissive(theme.enemy_head_color, theme.enemy_glow_up_head, 0.0),
            ..default()
        }
    } else if use_body {
        StandardMaterial {
            base_color: theme.enemy_body_color.to_color(),
            perceptual_roughness: roughness,
            metallic,
            emissive: make_emissive(theme.enemy_body_color, theme.enemy_glow_up_body, 0.0),
            ..default()
        }
    } else {
        StandardMaterial {
            base_color: TARGET_BASE_COLOR,
            perceptual_roughness: 0.35,
            ..default()
        }
    };

    let (look_at_color, look_at_glow) = if use_head {
        (
            theme.enemy_head_color_on_look_at,
            theme.enemy_glow_up_head_on_look_at,
        )
    } else {
        (
            theme.enemy_body_color_on_look_at,
            theme.enemy_glow_up_body_on_look_at,
        )
    };
    let look_at_material = if theme.change_enemy_color_on_look_at {
        StandardMaterial {
            base_color: look_at_color.to_color(),
            perceptual_roughness: roughness,
            metallic,
            emissive: make_emissive(look_at_color, look_at_glow, 0.0),
            ..default()
        }
    } else {
        base_material.clone()
    };

    let (hit_color, hit_glow) = if use_head {
        (
            theme.enemy_head_color_on_hit,
            theme.enemy_glow_up_head_on_hit,
        )
    } else {
        (
            theme.enemy_body_color_on_hit,
            theme.enemy_glow_up_body_on_hit,
        )
    };
    let hit_flash_material = if theme.change_enemy_color_on_hit {
        StandardMaterial {
            base_color: hit_color.to_color(),
            perceptual_roughness: roughness,
            metallic,
            emissive: make_emissive(hit_color, hit_glow, 0.35),
            ..default()
        }
    } else {
        StandardMaterial {
            base_color: TARGET_HIT_FLASH_COLOR,
            emissive: LinearRgba::rgb(1.8, 1.5, 0.35),
            perceptual_roughness: 0.2,
            ..default()
        }
    };

    (base_material, look_at_material, hit_flash_material)
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn apply_active_theme(
    registry: Res<ThemeRegistry>,
    library: Res<ThemeTextureLibrary>,
    scene_brightness: Option<Res<SceneBrightness>>,
    mut active_mats: ResMut<ActiveThemeMaterials>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut clear_color: ResMut<ClearColor>,
    mut ambient_light: Option<ResMut<GlobalAmbientLight>>,
    target_assets: Option<Res<TargetAssets>>,
    mut theme_changed: MessageReader<ThemeChanged>,
    mut sky_domes: Query<&mut Visibility, (With<SkyDome>, Without<DirectionalLight>)>,
    mut sun_lights: Query<
        (&mut DirectionalLight, &mut Visibility),
        (With<DirectionalLight>, Without<SkyDome>),
    >,
    mut surfaces: Query<(
        &mut MeshMaterial3d<StandardMaterial>,
        Has<WallSurface>,
        Has<FloorSurface>,
        Has<CeilingSurface>,
        Has<RampSurface>,
    )>,
) {
    let explicit_msg = theme_changed.read().count() > 0;
    let current_shape = target_assets.as_ref().map(|a| a.shape);
    let brightness = scene_brightness
        .as_deref()
        .map(SceneBrightness::clamped_scale)
        .unwrap_or(DEFAULT_SCENE_BRIGHTNESS);
    let brightness_dirty = active_mats
        .applied_brightness
        .is_none_or(|prev| (prev - brightness).abs() > 1e-4);
    let theme_dirty =
        explicit_msg || active_mats.applied_revision != registry.revision() || brightness_dirty;
    let target_shape_dirty = current_shape != active_mats.applied_target_shape;

    if !theme_dirty && !target_shape_dirty {
        return;
    }

    let theme = registry.active_theme();

    if theme_dirty {
        // 1. Update arena surface materials in place.
        if let Some(mut mat) = materials.get_mut(&active_mats.wall) {
            *mat = library.build_surface_material_with_brightness(&theme.wall_params(), brightness);
        }
        if let Some(mut mat) = materials.get_mut(&active_mats.floor) {
            *mat = library.build_surface_material_with_brightness(&theme.floor_params(), brightness);
        }
        if let Some(mut mat) = materials.get_mut(&active_mats.ceiling) {
            *mat =
                library.build_surface_material_with_brightness(&theme.ceiling_params(), brightness);
        }
        if let Some(mut mat) = materials.get_mut(&active_mats.ramp) {
            *mat = library.build_surface_material_with_brightness(&theme.ramp_params(), brightness);
        }

        // Ensure every tagged arena mesh uses the active theme handles.
        for (mut mat_handle, is_wall, is_floor, is_ceiling, is_ramp) in &mut surfaces {
            let desired = if is_wall {
                &active_mats.wall
            } else if is_floor {
                &active_mats.floor
            } else if is_ceiling {
                &active_mats.ceiling
            } else if is_ramp {
                &active_mats.ramp
            } else {
                continue;
            };
            if mat_handle.0 != *desired {
                mat_handle.0 = desired.clone();
            }
        }

        // 2. Update sky dome and ClearColor.
        if theme.solid_sky_color {
            let base = theme.sky_color.to_color();
            clear_color.0 = if (brightness - 1.0).abs() < 1e-4 {
                base
            } else {
                let lin = base.to_linear();
                Color::LinearRgba(LinearRgba::rgb(
                    (lin.red * brightness).clamp(0.0, 1.0),
                    (lin.green * brightness).clamp(0.0, 1.0),
                    (lin.blue * brightness).clamp(0.0, 1.0),
                ))
            };
            for mut vis in &mut sky_domes {
                *vis = Visibility::Hidden;
            }
        } else {
            let sky_img = images.add(generate_sky_gradient_image(
                theme.sky_preset_id,
                theme.cloud_cover_id,
                theme.sky_color,
            ));
            let sky_scale = (SKY_BASE_BRIGHTNESS * brightness).clamp(0.0, 2.0);
            if let Some(mut sky_mat) = materials.get_mut(&active_mats.sky) {
                sky_mat.base_color = Color::linear_rgb(sky_scale, sky_scale, sky_scale);
                sky_mat.base_color_texture = Some(sky_img);
            }
            let (_, horizon, _) = sky_preset_palette(theme.sky_preset_id);
            let tinted = mul_rgb(horizon, theme.sky_color.to_rgb_f32());
            let horizon_lin = Color::srgb(tinted[0], tinted[1], tinted[2]).to_linear();
            clear_color.0 = Color::LinearRgba(LinearRgba::rgb(
                (horizon_lin.red * sky_scale).clamp(0.0, 1.0),
                (horizon_lin.green * sky_scale).clamp(0.0, 1.0),
                (horizon_lin.blue * sky_scale).clamp(0.0, 1.0),
            ));
            for mut vis in &mut sky_domes {
                *vis = Visibility::Visible;
            }
        }

        // 3. Toggle DirectionalLight visibility/shadows and adjust GlobalAmbientLight.
        for (mut light, mut vis) in &mut sun_lights {
            if theme.sun_visible {
                *vis = Visibility::Visible;
                light.illuminance = SUN_VISIBLE_ILLUMINANCE * brightness;
                light.shadow_maps_enabled = true;
            } else {
                *vis = Visibility::Hidden;
                light.illuminance = 0.0;
                light.shadow_maps_enabled = false;
            }
        }
        if let Some(ref mut ambient) = ambient_light {
            let base_ambient = if theme.sun_visible {
                SUN_VISIBLE_AMBIENT_BRIGHTNESS
            } else {
                SUN_HIDDEN_AMBIENT_BRIGHTNESS
            };
            ambient.brightness = base_ambient * brightness;
        }

        active_mats.applied_revision = registry.revision();
        active_mats.applied_brightness = Some(brightness);
    }

    // 4. Update target base, look-at, and hit-flash materials in place.
    if let Some(t_assets) = target_assets.as_deref() {
        let (base_mat, look_at_mat, hit_mat) =
            build_target_materials_for_theme(theme, t_assets.shape);
        if let Some(mut m) = materials.get_mut(&t_assets.base_material) {
            *m = base_mat;
        }
        if let Some(mut m) = materials.get_mut(&t_assets.look_at_material) {
            *m = look_at_mat;
        }
        if let Some(mut m) = materials.get_mut(&t_assets.hit_flash_material) {
            *m = hit_mat;
        }
        active_mats.applied_target_shape = Some(t_assets.shape);
    }
}

/// Keeps the inward-facing `SkyDome` centered on the player camera so it never clips on large maps.
fn sync_sky_dome_to_camera(
    camera: Option<Single<&Transform, With<Camera3d>>>,
    mut sky_domes: Query<&mut Transform, (With<SkyDome>, Without<Camera3d>)>,
) {
    let Some(cam_tf) = camera else {
        return;
    };
    for mut sky_tf in &mut sky_domes {
        if sky_tf.translation != cam_tf.translation {
            sky_tf.translation = cam_tf.translation;
        }
    }
}

/// Applies `enemyBodyColorOnLookAt` / `enemyHeadColorOnLookAt` + HDR glow when the player's
/// crosshair ray intersects a bot and `changeEnemyColorOnLookAt` is enabled in the active theme.
fn update_target_look_at_materials(
    registry: Res<ThemeRegistry>,
    target_assets: Option<Res<TargetAssets>>,
    camera: Option<Single<&Transform, With<Camera3d>>>,
    mut targets: Query<
        (
            Entity,
            &Transform,
            &Target,
            &mut MeshMaterial3d<StandardMaterial>,
        ),
        Without<Camera3d>,
    >,
) {
    let Some(target_assets) = target_assets else {
        return;
    };
    let theme = registry.active_theme();

    if !theme.change_enemy_color_on_look_at {
        for (_, _, target, mut mat) in &mut targets {
            if target.hit_flash_timer <= 0.0 && mat.0 == target_assets.look_at_material {
                mat.0 = target_assets.base_material.clone();
            }
        }
        return;
    }

    let Some(cam_tf) = camera else {
        return;
    };
    let ray = Ray3d::new(cam_tf.translation, cam_tf.forward());
    let hovered = find_closest_hitbox_hit(
        ray,
        targets
            .iter()
            .map(|(entity, tf, target, _)| (entity, tf.translation, target.shape)),
    )
    .map(|(entity, _)| entity);

    for (entity, _, target, mut mat) in &mut targets {
        // Active hit flash takes priority over hover look-at color.
        if target.hit_flash_timer > 0.0 {
            continue;
        }
        let desired = if Some(entity) == hovered {
            &target_assets.look_at_material
        } else {
            &target_assets.base_material
        };
        if mat.0 != *desired {
            mat.0 = desired.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_clover_alternate_json_accurately() {
        let path = PathBuf::from(DEFAULT_THEMES_DIR).join("clover-alternate.json");
        let theme = KovaakTheme::load_from_file(&path)
            .expect("expected themes/clover-alternate.json to parse cleanly");

        assert_eq!(theme.theme_name, "clover-alternate");
        assert_eq!(theme.wall_material, "MARBLE POLISHED");
        assert!((theme.wall_roughness - 1.0).abs() < 1e-5);
        assert!((theme.wall_metallic - 1.0).abs() < 1e-5);
        assert!((theme.wall_full_bright - 0.55).abs() < 1e-4);
        assert_eq!(theme.wall_tint, ThemeVec3::WHITE);
        assert!((theme.wall_texture_scale - 1.0).abs() < 1e-5);

        assert_eq!(theme.floor_material, "BRICK CLAY BEVELED");
        assert!((theme.floor_roughness - 0.29096046).abs() < 1e-5);
        assert!((theme.floor_full_bright - 0.80).abs() < 1e-4);

        assert_eq!(theme.ceiling_material, "MARBLE POLISHED");
        assert_eq!(theme.ramp_material, "MARBLE POLISHED");
        assert!((theme.ramp_metallic - 0.72).abs() < 1e-4);

        assert!(theme.override_enemy_body_color);
        assert!(theme.override_enemy_head_color);
        assert_eq!(theme.enemy_body_color, ThemeVec3::BLACK);
        assert_eq!(theme.enemy_head_color, ThemeVec3::BLACK);
        assert!((theme.enemy_glow_up_body_on_look_at - 1000.0).abs() < 1e-3);
        assert!(!theme.change_enemy_color_on_look_at);
        assert!(!theme.change_enemy_color_on_hit);

        assert_eq!(theme.sky_preset_id, 6);
        assert_eq!(theme.cloud_cover_id, 0);
        assert!(!theme.solid_sky_color);
        assert!(!theme.sun_visible);
        assert_eq!(
            theme.sky_color,
            ThemeColorRgba8 {
                r: 255,
                g: 255,
                b: 255,
                a: 255
            }
        );
    }

    #[test]
    fn partial_theme_json_deserializes_with_safe_defaults() {
        let partial = r#"{ "themeName": "minimal-custom", "solidSkyColor": true, "skyColor": { "r": 12, "g": 34, "b": 56, "a": 255 } }"#;
        let theme = KovaakTheme::from_json_str(partial).expect("partial JSON must deserialize");

        assert_eq!(theme.theme_name, "minimal-custom");
        assert!(theme.solid_sky_color);
        assert_eq!(theme.sky_color.r, 12);
        assert_eq!(theme.sky_color.g, 34);
        assert_eq!(theme.sky_color.b, 56);
        assert_eq!(theme.sky_color.a, 255);
        assert_eq!(theme.wall_tint, ThemeVec3::WHITE);
        assert!((theme.wall_texture_scale - 1.0).abs() < 1e-5);
    }

    #[test]
    fn resolves_pbr_procedural_and_unknown_fallback_material_names() {
        assert_eq!(
            resolve_material_kind("MARBLE POLISHED"),
            ThemeMaterialKind::Marble005
        );
        assert_eq!(
            resolve_material_kind("  marble polished "),
            ThemeMaterialKind::Marble005
        );
        assert_eq!(
            resolve_material_kind("BRICK CLAY BEVELED"),
            ThemeMaterialKind::Bricks064
        );
        assert_eq!(
            resolve_material_kind("BRICK CLAY NEW"),
            ThemeMaterialKind::Bricks064
        );
        assert_eq!(
            resolve_material_kind("BRICK CLAY OLD"),
            ThemeMaterialKind::Bricks085
        );
        assert_eq!(
            resolve_material_kind("CONCRETE POURED"),
            ThemeMaterialKind::Concrete006
        );
        assert_eq!(
            resolve_material_kind("CONCRETE TILES"),
            ThemeMaterialKind::Concrete010
        );
        assert_eq!(resolve_material_kind("GRID"), ThemeMaterialKind::Grid);
        assert_eq!(resolve_material_kind("GRID 8"), ThemeMaterialKind::Grid);
        assert_eq!(resolve_material_kind("CHECKER"), ThemeMaterialKind::Checker);

        // Explicit and unknown fallbacks resolve cleanly to SolidFallback without panicking.
        for fallback_name in [
            "SOLID",
            "BASIC WALL",
            "BASIC FLOOR",
            "PURE COLOR",
            "SOME FUTURE KOVAAK MATERIAL",
            "",
        ] {
            assert_eq!(
                resolve_material_kind(fallback_name),
                ThemeMaterialKind::SolidFallback,
                "expected fallback for '{fallback_name}'"
            );
            assert_eq!(
                resolve_material_kind(fallback_name).pbr_asset_prefix(),
                None
            );
        }

        // Verify all mapped PBR files actually exist in assets/textures/materials/.
        let assets_dir = PathBuf::from("assets").join("textures").join("materials");
        for kind in [
            ThemeMaterialKind::Marble005,
            ThemeMaterialKind::Bricks064,
            ThemeMaterialKind::Bricks085,
            ThemeMaterialKind::Concrete006,
            ThemeMaterialKind::Concrete010,
        ] {
            let prefix = kind.pbr_asset_prefix().expect("PBR prefix");
            for suffix in ["color", "normal", "roughness"] {
                let p = assets_dir.join(format!("{prefix}_{suffix}.png"));
                assert!(p.is_file(), "expected PBR texture asset at {}", p.display());
            }
        }
    }

    #[test]
    fn generates_procedural_grid_checker_solid_and_sky_images() {
        let grid = generate_grid_image();
        assert_eq!(grid.texture_descriptor.size.width, 256);
        assert_eq!(grid.texture_descriptor.size.height, 256);
        let expected_256_mip_bytes: usize =
            (0..=8).map(|lvl| (256usize >> lvl) * (256usize >> lvl) * 4).sum();
        assert_eq!(grid.texture_descriptor.mip_level_count, 9);
        let grid_data = grid.data.as_ref().expect("grid pixels");
        assert_eq!(grid_data.len(), expected_256_mip_bytes);
        // Border pixel (0,0) is darker than interior pixel (64,64).
        let border_luma = grid_data[0];
        let interior_idx = (64 * 256 + 64) * 4;
        let interior_luma = grid_data[interior_idx];
        assert!(border_luma < interior_luma);
        assert!(matches!(
            grid.sampler,
            ImageSampler::Descriptor(ref d)
                if d.address_mode_u == ImageAddressMode::Repeat
                    && d.address_mode_v == ImageAddressMode::Repeat
                    && d.mipmap_filter == ImageFilterMode::Linear
                    && d.anisotropy_clamp == 16
        ));

        let checker = generate_checker_image();
        assert_eq!(checker.texture_descriptor.size.width, 256);
        assert_eq!(checker.texture_descriptor.size.height, 256);
        assert_eq!(checker.texture_descriptor.mip_level_count, 9);
        let checker_data = checker.data.as_ref().expect("checker pixels");
        assert_eq!(checker_data.len(), expected_256_mip_bytes);
        // Quadrant (0,0) differs from quadrant (1,0) at x=160, y=16.
        let q0 = checker_data[(16 * 256 + 16) * 4];
        let q1 = checker_data[(16 * 256 + 160) * 4];
        assert_ne!(q0, q1);

        let solid = generate_solid_white_image();
        assert_eq!(solid.texture_descriptor.size.width, 16);
        assert_eq!(solid.texture_descriptor.size.height, 16);
        assert_eq!(solid.texture_descriptor.mip_level_count, 5);
        assert!(
            solid
                .data
                .as_ref()
                .expect("solid pixels")
                .iter()
                .all(|&b| b == 255)
        );

        let sky_clear = generate_sky_gradient_image(0, 0, ThemeColorRgba8::default());
        let sky_cloudy = generate_sky_gradient_image(0, 3, ThemeColorRgba8::default());
        assert_eq!(sky_clear.texture_descriptor.size.width, 256);
        assert_eq!(sky_clear.texture_descriptor.size.height, 128);
        assert_ne!(
            sky_clear.data.as_ref().unwrap(),
            sky_cloudy.data.as_ref().unwrap(),
            "cloudCoverId > 0 should modulate sky gradient pixels"
        );
    }

    #[test]
    fn theme_plugin_headless_app_applies_surfaces_sky_lighting_and_f2_cycle() {
        let mut theme_a = KovaakTheme::clover_alternate_builtin();
        theme_a.theme_name = "clover-alternate".to_string();
        theme_a.solid_sky_color = false;
        theme_a.sun_visible = false;

        let mut theme_b = KovaakTheme::clover_alternate_builtin();
        theme_b.theme_name = "solid-sun".to_string();
        theme_b.wall_material = "UNKNOWN_MAT".to_string();
        theme_b.wall_tint = ThemeVec3::new(0.25, 0.50, 0.75);
        theme_b.wall_full_bright = 0.4;
        theme_b.wall_texture_scale = 2.0;
        theme_b.solid_sky_color = true;
        theme_b.sun_visible = true;
        theme_b.sky_color = ThemeColorRgba8 {
            r: 20,
            g: 40,
            b: 60,
            a: 255,
        };

        let mut app = App::new();
        app.insert_resource(ThemeRegistry::from_themes(vec![theme_a, theme_b]))
            .add_plugins((MinimalPlugins, ThemePlugin::default()))
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .init_resource::<ButtonInput<KeyCode>>()
            .insert_resource(GlobalAmbientLight {
                color: Color::WHITE,
                brightness: 450.0,
                affects_lightmapped_meshes: false,
            });

        // Spawn a sun light + tagged wall surface before initial update.
        let placeholder_mat = app
            .world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial::default());
        app.world_mut().spawn((
            DirectionalLight::default(),
            Transform::from_xyz(5.0, 10.0, 5.0),
        ));
        let wall_entity = app
            .world_mut()
            .spawn((WallSurface, MeshMaterial3d(placeholder_mat)))
            .id();

        app.update();

        // Initial theme: clover-alternate (gradient sky visible, sun hidden, ambient boosted).
        let sky_vis = *app
            .world_mut()
            .query_filtered::<&Visibility, With<SkyDome>>()
            .single(app.world())
            .expect("SkyDome");
        assert_eq!(sky_vis, Visibility::Visible);

        let (sun_light, sun_vis) = app
            .world_mut()
            .query::<(&DirectionalLight, &Visibility)>()
            .single(app.world())
            .expect("DirectionalLight");
        assert_eq!(*sun_vis, Visibility::Hidden);
        assert!(!sun_light.shadow_maps_enabled);
        assert!(
            (app.world().resource::<GlobalAmbientLight>().brightness
                - SUN_HIDDEN_AMBIENT_BRIGHTNESS)
                .abs()
                < 1e-3
        );

        // Press F2 to cycle to `solid-sun`.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::F2);
        app.update();

        assert_eq!(
            app.world()
                .resource::<ThemeRegistry>()
                .active_theme()
                .theme_name,
            "solid-sun"
        );
        let sky_vis = *app
            .world_mut()
            .query_filtered::<&Visibility, With<SkyDome>>()
            .single(app.world())
            .expect("SkyDome");
        assert_eq!(sky_vis, Visibility::Hidden);

        let expected_clear = Color::srgba(20.0 / 255.0, 40.0 / 255.0, 60.0 / 255.0, 1.0).to_srgba();
        let actual_clear = app.world().resource::<ClearColor>().0.to_srgba();
        assert!((actual_clear.red - expected_clear.red).abs() < 1e-4);
        assert!((actual_clear.green - expected_clear.green).abs() < 1e-4);
        assert!((actual_clear.blue - expected_clear.blue).abs() < 1e-4);

        let (sun_light, sun_vis) = app
            .world_mut()
            .query::<(&DirectionalLight, &Visibility)>()
            .single(app.world())
            .expect("DirectionalLight");
        assert_eq!(*sun_vis, Visibility::Visible);
        assert!(sun_light.shadow_maps_enabled);

        // Verify fallback wall material updated live with tint, scale, and full-bright emissive.
        let wall_mat_handle = app
            .world()
            .entity(wall_entity)
            .get::<MeshMaterial3d<StandardMaterial>>()
            .expect("wall material")
            .0
            .clone();
        let wall_mat = app
            .world()
            .resource::<Assets<StandardMaterial>>()
            .get(&wall_mat_handle)
            .expect("wall StandardMaterial");
        assert_eq!(wall_mat.uv_transform, Affine2::from_scale(Vec2::splat(2.0)));
        assert!(wall_mat.emissive.blue > wall_mat.emissive.red);
    }

    #[test]
    fn generates_mipmaps_for_non_square_16bit_normal_maps() {
        // Simulates ambientCG 16-bit non-square normal map (like bricks_085_normal.png: 1024x512).
        let w = 8u32;
        let h = 4u32;
        let mut raw = Vec::with_capacity((w * h * 8) as usize);
        let flat_normal: [u16; 4] = [32768, 32768, u16::MAX, u16::MAX];
        for _ in 0..(w * h) {
            for ch in flat_normal {
                raw.extend_from_slice(&ch.to_ne_bytes());
            }
        }
        let mut img = Image::new(
            Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            raw,
            TextureFormat::Rgba16Unorm,
            RenderAssetUsages::default(),
        );
        assert!(generate_mipmaps_in_place(&mut img, true));
        // 8x4 -> 4x2 -> 2x1 -> 1x1 = 4 mip levels
        assert_eq!(img.texture_descriptor.mip_level_count, 4);
        let expected_bytes = (8 * 4 + 4 * 2 + 2 * 1 + 1 * 1) * 8;
        let data = img.data.as_ref().expect("mipmapped normal data");
        assert_eq!(data.len(), expected_bytes);

        // Final 1x1 mip pixel should remain a unit +Z normal.
        let last = &data[expected_bytes - 8..expected_bytes];
        let nx = u16::from_ne_bytes([last[0], last[1]]) as f32 / 65535.0 * 2.0 - 1.0;
        let ny = u16::from_ne_bytes([last[2], last[3]]) as f32 / 65535.0 * 2.0 - 1.0;
        let nz = u16::from_ne_bytes([last[4], last[5]]) as f32 / 65535.0 * 2.0 - 1.0;
        assert!(nx.abs() < 0.01 && ny.abs() < 0.01 && (nz - 1.0).abs() < 0.01);

        // Idempotent when called a second time.
        assert!(!generate_mipmaps_in_place(&mut img, true));
    }

    #[test]
    fn scene_brightness_scales_ambient_sun_and_surface_emissive_live() {
        let mut theme = KovaakTheme::default();
        theme.theme_name = "bright-test".into();
        theme.sun_visible = true;
        theme.wall_full_bright = 0.8;
        theme.wall_tint = ThemeVec3::new(1.0, 1.0, 1.0);

        let mut app = App::new();
        app.insert_resource(ThemeRegistry::from_themes(vec![theme]))
            .add_plugins((MinimalPlugins, ThemePlugin::default()))
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .init_resource::<ButtonInput<KeyCode>>()
            .insert_resource(GlobalAmbientLight {
                color: Color::WHITE,
                brightness: SUN_VISIBLE_AMBIENT_BRIGHTNESS,
                affects_lightmapped_meshes: false,
            });
        app.world_mut().spawn((
            DirectionalLight::default(),
            Transform::from_xyz(5.0, 10.0, 5.0),
        ));
        app.update();

        let base_ambient = app.world().resource::<GlobalAmbientLight>().brightness;
        let base_sun = app
            .world_mut()
            .query::<&DirectionalLight>()
            .single(app.world())
            .expect("DirectionalLight")
            .illuminance;
        let wall_handle = app.world().resource::<ActiveThemeMaterials>().wall.clone();
        let base_emissive = app
            .world()
            .resource::<Assets<StandardMaterial>>()
            .get(&wall_handle)
            .expect("wall material")
            .emissive
            .red;

        // Reduce SceneBrightness to 50% and verify ambient, sun, and surface emissive all halve.
        app.world_mut().resource_mut::<SceneBrightness>().scale = 0.5;
        app.update();

        let dim_ambient = app.world().resource::<GlobalAmbientLight>().brightness;
        let dim_sun = app
            .world_mut()
            .query::<&DirectionalLight>()
            .single(app.world())
            .expect("DirectionalLight")
            .illuminance;
        let dim_emissive = app
            .world()
            .resource::<Assets<StandardMaterial>>()
            .get(&wall_handle)
            .expect("wall material")
            .emissive
            .red;

        assert!((dim_ambient - base_ambient * 0.5).abs() < 1e-3);
        assert!((dim_sun - base_sun * 0.5).abs() < 1e-3);
        assert!((dim_emissive - base_emissive * 0.5).abs() < 1e-4);
    }
}
