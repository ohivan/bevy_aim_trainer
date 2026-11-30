use std::fs;
use std::path::{Path, PathBuf};

use bevy::asset::RenderAssetUsages;
use bevy::image::{CompressedImageFormats, ImageSampler, ImageType};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::scenario_runtime::{
    CROSSHAIR_BASE_COLOR, CrosshairDot, CrosshairHitFlash, handle_reset,
};

pub const DEFAULT_CROSSHAIRS_DIR: &str = "crosshairs";
pub const DEFAULT_DOT_CROSSHAIR_ID: &str = "__default_dot__";
pub const DEFAULT_DOT_CROSSHAIR_NAME: &str = "Default Dot";
pub const DEFAULT_DOT_SIZE_PX: f32 = 4.0;
pub const MIN_CROSSHAIR_SCALE: f32 = 0.25;
pub const MAX_CROSSHAIR_SCALE: f32 = 4.0;

/// Plugin that discovers `.png` crosshairs from `crosshairs/`, manages [`CrosshairRegistry`]
/// and [`CrosshairConfig`], and keeps the centered HUD crosshair synced live.
pub struct CrosshairPlugin {
    crosshairs_dir: PathBuf,
}

impl Default for CrosshairPlugin {
    fn default() -> Self {
        Self {
            crosshairs_dir: PathBuf::from(DEFAULT_CROSSHAIRS_DIR),
        }
    }
}

impl CrosshairPlugin {
    #[allow(dead_code)]
    pub fn from_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            crosshairs_dir: dir.into(),
        }
    }
}

impl Plugin for CrosshairPlugin {
    fn build(&self, app: &mut App) {
        if !app.world().contains_resource::<Assets<Image>>() {
            app.init_resource::<Assets<Image>>();
        }
        if !app.world().contains_resource::<CrosshairConfig>() {
            app.init_resource::<CrosshairConfig>();
        }
        if !app.world().contains_resource::<CrosshairRegistry>() {
            let registry = {
                let mut images = app.world_mut().resource_mut::<Assets<Image>>();
                CrosshairRegistry::load_from_dir(&self.crosshairs_dir, &mut images)
            };
            app.insert_resource(registry);
        }

        app.add_systems(PostStartup, sync_crosshair_appearance)
            .add_systems(Update, sync_crosshair_appearance.after(handle_reset));
    }
}

/// Metadata and GPU texture handle for a single selectable crosshair.
#[derive(Debug, Clone)]
pub struct CrosshairEntry {
    /// Stable identifier (`"__default_dot__"` or PNG filename such as `"1dot.png"`).
    pub id: String,
    /// Human-readable display name shown in the settings picker.
    pub name: String,
    /// Source file path (`None` for the built-in `Default Dot`).
    #[allow(dead_code)]
    pub path: Option<PathBuf>,
    /// Native pixel dimensions `(width, height)`.
    pub size: UVec2,
    /// Tight centered crop rectangle for crisp preview thumbnails in the settings menu.
    pub preview_rect: Option<Rect>,
    /// Loaded Bevy image handle (`None` for the built-in `Default Dot`).
    pub image: Option<Handle<Image>>,
}

/// Registry holding the built-in `Default Dot` plus all `.png` crosshairs discovered in `crosshairs/`.
#[derive(Resource, Debug, Clone)]
pub struct CrosshairRegistry {
    entries: Vec<CrosshairEntry>,
}

impl CrosshairRegistry {
    /// Scans `dir` for `.png` files, decodes them into `images`, and builds a sorted catalog
    /// starting with the built-in `Default Dot`.
    pub fn load_from_dir(dir: &Path, images: &mut Assets<Image>) -> Self {
        let mut entries = vec![CrosshairEntry {
            id: DEFAULT_DOT_CROSSHAIR_ID.to_string(),
            name: DEFAULT_DOT_CROSSHAIR_NAME.to_string(),
            path: None,
            size: UVec2::splat(DEFAULT_DOT_SIZE_PX as u32),
            preview_rect: None,
            image: None,
        }];

        let mut png_paths = Vec::new();
        if let Ok(read_dir) = fs::read_dir(dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                if path.is_file()
                    && path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
                {
                    png_paths.push(path);
                }
            }
        }

        png_paths.sort_by(|a, b| {
            let a_name = a
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let b_name = b
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            a_name.cmp(&b_name).then_with(|| a.cmp(b))
        });

        for path in png_paths {
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let display_name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(file_name)
                .to_string();

            match load_png_crosshair(&path) {
                Ok((image, size, preview_rect)) => {
                    let handle = images.add(image);
                    entries.push(CrosshairEntry {
                        id: file_name.to_string(),
                        name: display_name,
                        path: Some(path),
                        size,
                        preview_rect,
                        image: Some(handle),
                    });
                }
                Err(err) => {
                    warn!("Skipping crosshair '{}': {err}", path.display());
                }
            }
        }

        info!("Loaded {} crosshairs from {}", entries.len(), dir.display());
        Self { entries }
    }

    pub fn entries(&self) -> &[CrosshairEntry] {
        &self.entries
    }

    pub fn find_by_id(&self, id: &str) -> Option<&CrosshairEntry> {
        self.entries.iter().find(|e| {
            e.id == id || e.id.eq_ignore_ascii_case(id) || e.name.eq_ignore_ascii_case(id)
        })
    }

    pub fn resolve(&self, id: &str) -> &CrosshairEntry {
        self.find_by_id(id).unwrap_or(&self.entries[0])
    }
}

/// Active player crosshair selection, scale, tint, and hit-flash preference.
#[derive(Resource, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CrosshairConfig {
    pub selected_id: String,
    pub scale: f32,
    pub tint: [f32; 4],
    pub hit_flash_enabled: bool,
}

impl Default for CrosshairConfig {
    fn default() -> Self {
        Self {
            selected_id: DEFAULT_DOT_CROSSHAIR_ID.to_string(),
            scale: 1.0,
            tint: [1.0, 1.0, 1.0, 1.0],
            hit_flash_enabled: true,
        }
    }
}

impl CrosshairConfig {
    pub fn clamped_scale(&self) -> f32 {
        if self.scale.is_finite() {
            self.scale.clamp(MIN_CROSSHAIR_SCALE, MAX_CROSSHAIR_SCALE)
        } else {
            1.0
        }
    }

    pub fn tint_color(&self) -> Color {
        let [r, g, b, a] = self.tint;
        if (r - 1.0).abs() < 1e-5
            && (g - 1.0).abs() < 1e-5
            && (b - 1.0).abs() < 1e-5
            && (a - 1.0).abs() < 1e-5
        {
            CROSSHAIR_BASE_COLOR
        } else {
            Color::srgba(
                sanitize_unit(r),
                sanitize_unit(g),
                sanitize_unit(b),
                sanitize_unit(a),
            )
        }
    }
}

/// Marker component for the centered HUD image crosshair node.
#[derive(Component)]
pub(crate) struct CrosshairImage;

fn sanitize_unit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        1.0
    }
}

fn load_png_crosshair(path: &Path) -> Result<(Image, UVec2, Option<Rect>), String> {
    let bytes = fs::read(path).map_err(|e| format!("read error: {e}"))?;
    let image = Image::from_buffer(
        &bytes,
        ImageType::Extension("png"),
        CompressedImageFormats::NONE,
        true,
        ImageSampler::nearest(),
        RenderAssetUsages::default(),
    )
    .map_err(|e| format!("decode error: {e}"))?;

    let size = image.size();
    if size.x == 0 || size.y == 0 {
        return Err("image has zero dimensions".to_string());
    }
    let preview_rect = compute_preview_crop_rect(&image);
    Ok((image, size, preview_rect))
}

/// Computes a square center-preserving crop rectangle around non-transparent pixels
/// so crosshairs with large transparent margins (e.g., `128x128` or `268x268`) stay
/// legible inside settings preview tiles.
pub fn compute_preview_crop_rect(image: &Image) -> Option<Rect> {
    let w = image.width();
    let h = image.height();
    let bytes = image.data.as_deref()?;
    if bytes.len() < (w as usize) * (h as usize) * 4 {
        return None;
    }

    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut found = false;

    for y in 0..h {
        let row_offset = (y as usize) * (w as usize) * 4;
        for x in 0..w {
            let alpha = bytes[row_offset + (x as usize) * 4 + 3];
            if alpha > 8 {
                found = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }

    if !found {
        return None;
    }

    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;
    let dx = (cx - min_x as f32).max(max_x as f32 + 1.0 - cx);
    let dy = (cy - min_y as f32).max(max_y as f32 + 1.0 - cy);
    let max_half = (w.min(h) as f32) * 0.5;
    let min_half = 12.0_f32.min(max_half);
    let half = (dx.max(dy) + 4.0).clamp(min_half, max_half);

    // Only apply a crop if it meaningfully trims transparent padding.
    if half * 2.0 >= (w.max(h) as f32) - 4.0 {
        return None;
    }

    Some(Rect::new(
        (cx - half).max(0.0),
        (cy - half).max(0.0),
        (cx + half).min(w as f32),
        (cy + half).min(h as f32),
    ))
}

#[allow(clippy::type_complexity)]
pub(crate) fn sync_crosshair_appearance(
    registry: Res<CrosshairRegistry>,
    config: Res<CrosshairConfig>,
    flash: Option<Res<CrosshairHitFlash>>,
    mut last_applied: Local<Option<CrosshairConfig>>,
    mut dot_q: Query<
        (&mut Node, &mut Visibility, &mut BackgroundColor),
        (With<CrosshairDot>, Without<CrosshairImage>),
    >,
    mut img_q: Query<
        (&mut Node, &mut Visibility, &mut ImageNode),
        (With<CrosshairImage>, Without<CrosshairDot>),
    >,
) {
    if last_applied.as_ref() == Some(&*config) {
        return;
    }
    *last_applied = Some(config.clone());

    let entry = registry.resolve(&config.selected_id);
    let scale = config.clamped_scale();
    let is_flashing =
        flash.as_deref().is_some_and(|f| f.remaining > 0.0) && config.hit_flash_enabled;
    let active_color = if is_flashing {
        crate::scenario_runtime::CROSSHAIR_HIT_FLASH_COLOR
    } else {
        config.tint_color()
    };

    if let Some(ref handle) = entry.image {
        if let Ok((mut node, mut vis, _)) = dot_q.single_mut() {
            node.display = Display::None;
            *vis = Visibility::Hidden;
        }
        if let Ok((mut node, mut vis, mut img_node)) = img_q.single_mut() {
            node.display = Display::Flex;
            node.width = Val::Px((entry.size.x as f32 * scale).max(1.0));
            node.height = Val::Px((entry.size.y as f32 * scale).max(1.0));
            *vis = Visibility::Visible;
            img_node.image = handle.clone();
            img_node.rect = None;
            img_node.color = active_color;
        }
    } else {
        if let Ok((mut node, mut vis, mut bg)) = dot_q.single_mut() {
            node.display = Display::Flex;
            let px = (DEFAULT_DOT_SIZE_PX * scale).max(1.0);
            node.width = Val::Px(px);
            node.height = Val::Px(px);
            *vis = Visibility::Visible;
            *bg = BackgroundColor(active_color);
        }
        if let Ok((mut node, mut vis, _)) = img_q.single_mut() {
            node.display = Display::None;
            *vis = Visibility::Hidden;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_all_committed_crosshairs_from_directory() {
        let mut images = Assets::<Image>::default();
        let registry =
            CrosshairRegistry::load_from_dir(Path::new(DEFAULT_CROSSHAIRS_DIR), &mut images);

        // Built-in Default Dot + all 25 PNG files in crosshairs/
        assert!(
            registry.entries().len() >= 26,
            "expected Default Dot + 25 PNG crosshairs, got {}",
            registry.entries().len()
        );
        assert_eq!(registry.entries()[0].id, DEFAULT_DOT_CROSSHAIR_ID);
        assert!(registry.entries()[0].image.is_none());

        // Spot-check specific user-provided crosshairs including paletted rxcross3.png & large 1dot.png/godplus.png
        let one_dot = registry
            .find_by_id("1dot.png")
            .expect("expected 1dot.png to load");
        assert_eq!(one_dot.size, UVec2::new(128, 128));
        assert!(
            one_dot.preview_rect.is_some(),
            "padded 128x128 1dot.png should compute a tighter preview crop rect"
        );

        let rx = registry
            .find_by_id("rxcross3.png")
            .expect("expected paletted rxcross3.png to load");
        assert_eq!(rx.size, UVec2::new(32, 32));
        assert!(rx.image.is_some());

        let godplus = registry
            .find_by_id("godplus.png")
            .expect("expected godplus.png to load");
        assert_eq!(godplus.size, UVec2::new(268, 268));
        assert!(godplus.preview_rect.is_some());
    }

    #[test]
    fn missing_crosshairs_dir_falls_back_to_default_dot() {
        let mut images = Assets::<Image>::default();
        let registry =
            CrosshairRegistry::load_from_dir(Path::new("nonexistent_crosshairs_dir"), &mut images);
        assert_eq!(registry.entries().len(), 1);
        assert_eq!(registry.entries()[0].id, DEFAULT_DOT_CROSSHAIR_ID);
        assert_eq!(registry.resolve("missing.png").id, DEFAULT_DOT_CROSSHAIR_ID);
    }
}
