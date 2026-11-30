use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use bevy::audio::{AudioPlayer, AudioSource, Decodable, PlaybackSettings, Volume};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::scenario_runtime::handle_shooting;

pub const DEFAULT_SOUNDS_DIR: &str = "sounds";
pub const NONE_SOUND_ID: &str = "__none__";
pub const NONE_SOUND_NAME: &str = "None (Off)";
pub const DEFAULT_HIT_SOUND_ID: &str = "Aimgod_Hitsound.ogg";
pub const DEFAULT_KILL_SOUND_ID: &str = "Bell2.ogg";
pub const DEFAULT_SOUND_VOLUME: f32 = 0.6;
pub const MIN_SOUND_VOLUME: f32 = 0.0;
pub const MAX_SOUND_VOLUME: f32 = 2.0;

const SUPPORTED_AUDIO_EXTENSIONS: [&str; 5] = ["ogg", "oga", "wav", "mp3", "flac"];

/// The three configurable combat sound slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SoundSlot {
    Shoot,
    Hit,
    Kill,
}

impl SoundSlot {
    pub const ALL: [SoundSlot; 3] = [SoundSlot::Shoot, SoundSlot::Hit, SoundSlot::Kill];

    pub const fn label(self) -> &'static str {
        match self {
            SoundSlot::Shoot => "Shoot Sound",
            SoundSlot::Hit => "Hit Sound",
            SoundSlot::Kill => "Kill Sound",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            SoundSlot::Shoot => "Shoot",
            SoundSlot::Hit => "Hit",
            SoundSlot::Kill => "Kill",
        }
    }
}

/// Plugin that discovers audio files from `sounds/`, manages [`SoundRegistry`] and [`SoundConfig`],
/// and spawns one-shot Bevy [`AudioPlayer`] entities in response to [`PlaySoundEvent`] messages.
pub struct SoundPlugin {
    sounds_dir: PathBuf,
}

impl Default for SoundPlugin {
    fn default() -> Self {
        Self {
            sounds_dir: PathBuf::from(DEFAULT_SOUNDS_DIR),
        }
    }
}

impl SoundPlugin {
    #[allow(dead_code)]
    pub fn from_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            sounds_dir: dir.into(),
        }
    }
}

impl Plugin for SoundPlugin {
    fn build(&self, app: &mut App) {
        if !app.world().contains_resource::<Assets<AudioSource>>() {
            app.init_resource::<Assets<AudioSource>>();
        }

        let registry = if let Some(existing) = app.world().get_resource::<SoundRegistry>() {
            existing.clone()
        } else {
            let loaded = {
                let mut sources = app.world_mut().resource_mut::<Assets<AudioSource>>();
                SoundRegistry::load_from_dir(&self.sounds_dir, &mut sources)
            };
            app.insert_resource(loaded.clone());
            loaded
        };

        if !app.world().contains_resource::<SoundConfig>() {
            let mut config = SoundConfig::default();
            config.sanitize_against(&registry);
            app.insert_resource(config);
        }

        app.add_message::<PlaySoundEvent>()
            .add_systems(Update, play_sound_events.after(handle_shooting));
    }
}

/// Metadata and decoded asset handle for a single selectable sound effect.
#[derive(Debug, Clone)]
pub struct SoundEntry {
    /// Stable identifier (`"__none__"` or audio filename such as `"Aimgod_Hitsound.ogg"`).
    pub id: String,
    /// Human-readable display name shown in the settings picker.
    pub name: String,
    /// Lowercase file extension (`"ogg"`, `"wav"`, etc.), or empty for `"None (Off)"`.
    pub extension: String,
    /// Source file path (`None` for `"None (Off)"`).
    #[allow(dead_code)]
    pub path: Option<PathBuf>,
    /// Loaded Bevy [`AudioSource`] handle (`None` for `"None (Off)"`).
    pub source: Option<Handle<AudioSource>>,
}

/// Registry holding the built-in `None (Off)` option plus all valid audio files in `sounds/`.
#[derive(Resource, Debug, Clone)]
pub struct SoundRegistry {
    entries: Vec<SoundEntry>,
}

impl SoundRegistry {
    /// Scans `dir` for supported audio files (`.ogg`, `.oga`, `.wav`, `.mp3`, `.flac`), validates
    /// that each file can be decoded, inserts them into `audio_sources`, and builds a sorted
    /// catalog starting with `None (Off)`.
    pub fn load_from_dir(dir: &Path, audio_sources: &mut Assets<AudioSource>) -> Self {
        let mut entries = vec![SoundEntry {
            id: NONE_SOUND_ID.to_string(),
            name: NONE_SOUND_NAME.to_string(),
            extension: String::new(),
            path: None,
            source: None,
        }];

        let mut sound_paths = Vec::new();
        if let Ok(read_dir) = fs::read_dir(dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                if path.is_file()
                    && path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(is_supported_audio_extension)
                {
                    sound_paths.push(path);
                }
            }
        }

        sound_paths.sort_by(|a, b| {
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

        for path in sound_paths {
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let display_name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(file_name)
                .to_string();
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();

            match load_audio_source(&path) {
                Ok(source) => {
                    let handle = audio_sources.add(source);
                    entries.push(SoundEntry {
                        id: file_name.to_string(),
                        name: display_name,
                        extension,
                        path: Some(path),
                        source: Some(handle),
                    });
                }
                Err(err) => {
                    warn!("Skipping sound '{}': {err}", path.display());
                }
            }
        }

        info!(
            "Loaded {} sound files from {}",
            entries.len().saturating_sub(1),
            dir.display()
        );
        Self { entries }
    }

    pub fn entries(&self) -> &[SoundEntry] {
        &self.entries
    }

    pub fn file_count(&self) -> usize {
        self.entries.len().saturating_sub(1)
    }

    pub fn find_by_id(&self, id: &str) -> Option<&SoundEntry> {
        self.entries.iter().find(|e| {
            e.id == id || e.id.eq_ignore_ascii_case(id) || e.name.eq_ignore_ascii_case(id)
        })
    }

    pub fn resolve(&self, id: &str) -> &SoundEntry {
        self.find_by_id(id).unwrap_or(&self.entries[0])
    }

    pub fn index_of(&self, id: &str) -> usize {
        self.entries
            .iter()
            .position(|e| {
                e.id == id || e.id.eq_ignore_ascii_case(id) || e.name.eq_ignore_ascii_case(id)
            })
            .unwrap_or(0)
    }

    pub fn cycle_id(&self, current_id: &str, delta: isize) -> String {
        if self.entries.is_empty() {
            return NONE_SOUND_ID.to_string();
        }
        let len = self.entries.len() as isize;
        let current_idx = self.index_of(current_id) as isize;
        let next_idx = (current_idx + delta).rem_euclid(len) as usize;
        self.entries[next_idx].id.clone()
    }
}

/// Active player sound selections and linear volumes for shooting, hitting, and killing.
#[derive(Resource, Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundConfig {
    pub shoot_sound_id: String,
    pub hit_sound_id: String,
    pub kill_sound_id: String,
    pub shoot_volume: f32,
    pub hit_volume: f32,
    pub kill_volume: f32,
}

impl Default for SoundConfig {
    fn default() -> Self {
        Self {
            shoot_sound_id: NONE_SOUND_ID.to_string(),
            hit_sound_id: DEFAULT_HIT_SOUND_ID.to_string(),
            kill_sound_id: DEFAULT_KILL_SOUND_ID.to_string(),
            shoot_volume: DEFAULT_SOUND_VOLUME,
            hit_volume: DEFAULT_SOUND_VOLUME,
            kill_volume: DEFAULT_SOUND_VOLUME,
        }
    }
}

impl SoundConfig {
    pub fn sound_id(&self, slot: SoundSlot) -> &str {
        match slot {
            SoundSlot::Shoot => &self.shoot_sound_id,
            SoundSlot::Hit => &self.hit_sound_id,
            SoundSlot::Kill => &self.kill_sound_id,
        }
    }

    pub fn set_sound_id(&mut self, slot: SoundSlot, id: String) {
        match slot {
            SoundSlot::Shoot => self.shoot_sound_id = id,
            SoundSlot::Hit => self.hit_sound_id = id,
            SoundSlot::Kill => self.kill_sound_id = id,
        }
    }

    pub fn volume(&self, slot: SoundSlot) -> f32 {
        let raw = match slot {
            SoundSlot::Shoot => self.shoot_volume,
            SoundSlot::Hit => self.hit_volume,
            SoundSlot::Kill => self.kill_volume,
        };
        sanitize_volume(raw)
    }

    pub fn set_volume(&mut self, slot: SoundSlot, volume: f32) {
        let clamped = sanitize_volume(volume);
        match slot {
            SoundSlot::Shoot => self.shoot_volume = clamped,
            SoundSlot::Hit => self.hit_volume = clamped,
            SoundSlot::Kill => self.kill_volume = clamped,
        }
    }

    pub fn sanitize_against(&mut self, registry: &SoundRegistry) {
        self.shoot_sound_id = registry.resolve(&self.shoot_sound_id).id.clone();
        self.hit_sound_id = registry.resolve(&self.hit_sound_id).id.clone();
        self.kill_sound_id = registry.resolve(&self.kill_sound_id).id.clone();
        self.shoot_volume = sanitize_volume(self.shoot_volume);
        self.hit_volume = sanitize_volume(self.hit_volume);
        self.kill_volume = sanitize_volume(self.kill_volume);
    }
}

/// Message emitted whenever a combat sound or Settings UI sound preview should play.
#[derive(Message, Debug, Clone)]
pub struct PlaySoundEvent {
    pub slot: SoundSlot,
    /// Optional explicit sound ID to preview instead of the active selection in [`SoundConfig`].
    pub override_sound_id: Option<String>,
}

impl PlaySoundEvent {
    pub fn slot(slot: SoundSlot) -> Self {
        Self {
            slot,
            override_sound_id: None,
        }
    }

    pub fn preview(slot: SoundSlot, sound_id: impl Into<String>) -> Self {
        Self {
            slot,
            override_sound_id: Some(sound_id.into()),
        }
    }
}

/// Marker component attached to spawned one-shot sound playback entities.
#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct CombatSoundPlayback {
    pub slot: SoundSlot,
}

fn is_supported_audio_extension(ext: &str) -> bool {
    SUPPORTED_AUDIO_EXTENSIONS
        .iter()
        .any(|supported| ext.eq_ignore_ascii_case(supported))
}

fn sanitize_volume(v: f32) -> f32 {
    if v.is_finite() {
        ((v.clamp(MIN_SOUND_VOLUME, MAX_SOUND_VOLUME)) * 100.0).round() / 100.0
    } else {
        DEFAULT_SOUND_VOLUME
    }
}

fn load_audio_source(path: &Path) -> Result<AudioSource, String> {
    let bytes = fs::read(path).map_err(|e| format!("read error: {e}"))?;
    if bytes.is_empty() {
        return Err("audio file is empty".to_string());
    }
    let source = AudioSource {
        bytes: bytes.into(),
    };
    // Validate the container/codec eagerly so malformed files are skipped at startup rather than
    // panicking inside Bevy's audio playback system during gameplay.
    let probe = source.clone();
    catch_unwind(AssertUnwindSafe(move || {
        let _decoder = probe.decoder();
    }))
    .map_err(|_| "unsupported or corrupted audio stream".to_string())?;
    Ok(source)
}

pub(crate) fn play_sound_events(
    mut commands: Commands,
    mut events: MessageReader<PlaySoundEvent>,
    registry: Res<SoundRegistry>,
    config: Res<SoundConfig>,
) {
    // Deduplicate identical (slot, sound_id) triggers within a single frame so frame-time spikes
    // never stack duplicate samples at multiplied volume.
    let mut played_this_frame: Vec<(SoundSlot, String)> = Vec::new();

    for event in events.read() {
        let requested_id = event
            .override_sound_id
            .as_deref()
            .unwrap_or_else(|| config.sound_id(event.slot));
        let entry = registry.resolve(requested_id);
        let Some(ref handle) = entry.source else {
            continue;
        };

        let volume = config.volume(event.slot);
        if volume <= 0.0 {
            continue;
        }

        let key = (event.slot, entry.id.clone());
        if played_this_frame.contains(&key) {
            continue;
        }
        played_this_frame.push(key);

        commands.spawn((
            Name::new(format!("Sound Playback ({:?}: {})", event.slot, entry.name)),
            CombatSoundPlayback { slot: event.slot },
            AudioPlayer::new(handle.clone()),
            PlaybackSettings::DESPAWN.with_volume(Volume::Linear(volume)),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_all_committed_sounds_from_directory() {
        let mut sources = Assets::<AudioSource>::default();
        let registry = SoundRegistry::load_from_dir(Path::new(DEFAULT_SOUNDS_DIR), &mut sources);

        // Built-in None (Off) + all 20 audio files in sounds/
        assert!(
            registry.file_count() >= 20,
            "expected at least 20 audio files in sounds/, got {}",
            registry.file_count()
        );
        assert_eq!(registry.entries()[0].id, NONE_SOUND_ID);
        assert!(registry.entries()[0].source.is_none());

        let hit = registry
            .find_by_id("Aimgod_Hitsound.ogg")
            .expect("expected Aimgod_Hitsound.ogg to load");
        assert_eq!(hit.extension, "ogg");
        assert!(hit.source.is_some());

        let wav = registry
            .find_by_id("osu-hit.wav")
            .expect("expected osu-hit.wav to load");
        assert_eq!(wav.extension, "wav");
        assert!(wav.source.is_some());

        let bell = registry
            .find_by_id("Bell2.ogg")
            .expect("expected Bell2.ogg to load");
        assert!(bell.source.is_some());
    }

    #[test]
    fn missing_sounds_dir_falls_back_to_none() {
        let mut sources = Assets::<AudioSource>::default();
        let registry =
            SoundRegistry::load_from_dir(Path::new("nonexistent_sounds_dir"), &mut sources);
        assert_eq!(registry.entries().len(), 1);
        assert_eq!(registry.file_count(), 0);
        assert_eq!(registry.entries()[0].id, NONE_SOUND_ID);
        assert_eq!(registry.resolve("missing.ogg").id, NONE_SOUND_ID);
    }

    #[test]
    fn cycling_wraps_cleanly_in_both_directions() {
        let mut sources = Assets::<AudioSource>::default();
        let registry = SoundRegistry::load_from_dir(Path::new(DEFAULT_SOUNDS_DIR), &mut sources);

        let last_id = registry.entries().last().unwrap().id.clone();
        assert_eq!(registry.cycle_id(NONE_SOUND_ID, -1), last_id);
        assert_eq!(registry.cycle_id(&last_id, 1), NONE_SOUND_ID);
        assert_eq!(
            registry.cycle_id(NONE_SOUND_ID, 1),
            registry.entries()[1].id
        );
    }

    #[test]
    fn sound_config_sanitizes_unknown_ids_and_clamps_volumes() {
        let mut sources = Assets::<AudioSource>::default();
        let registry = SoundRegistry::load_from_dir(Path::new(DEFAULT_SOUNDS_DIR), &mut sources);

        let mut config = SoundConfig {
            shoot_sound_id: "does_not_exist.ogg".to_string(),
            hit_sound_id: "aimgod_hitsound.ogg".to_string(),
            kill_sound_id: "Bell2.ogg".to_string(),
            shoot_volume: -0.5,
            hit_volume: 5.0,
            kill_volume: f32::NAN,
        };
        config.sanitize_against(&registry);

        assert_eq!(config.shoot_sound_id, NONE_SOUND_ID);
        assert_eq!(config.hit_sound_id, "Aimgod_Hitsound.ogg");
        assert_eq!(config.kill_sound_id, "Bell2.ogg");
        assert_eq!(config.shoot_volume, MIN_SOUND_VOLUME);
        assert_eq!(config.hit_volume, MAX_SOUND_VOLUME);
        assert_eq!(config.kill_volume, DEFAULT_SOUND_VOLUME);
    }
}
