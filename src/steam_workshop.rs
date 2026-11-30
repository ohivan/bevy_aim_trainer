use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};

use bevy::prelude::*;
use steamworks::{
    AppIDs, AppId, CallbackHandle, Client, DownloadItemResult, ItemState, PublishedFileId,
    UGCQueryType, UGCType,
};

use crate::scenario_runtime::ScenarioCatalog;

/// Steam App ID for KovaaK's (`FPSAimTrainer`).
pub const KOVAAKS_APP_ID: u32 = 824270;

/// Bevy plugin managing background Steam Workshop UGC search and downloading via the
/// locally running Steam client (`steamworks`).
///
/// Use [`SteamWorkshopPlugin::live`] (default) in the real application and
/// [`SteamWorkshopPlugin::offline`] in headless automated tests.
pub struct SteamWorkshopPlugin {
    enable_live_steam: bool,
}

impl Default for SteamWorkshopPlugin {
    fn default() -> Self {
        Self::live()
    }
}

impl SteamWorkshopPlugin {
    /// Initializes Steamworks against App ID `824270`, falling back gracefully to offline
    /// mode if Steam is not running or the user does not own KovaaK's.
    pub fn live() -> Self {
        Self {
            enable_live_steam: true,
        }
    }

    /// Leaves Steam explicitly disconnected without touching the native Steamworks API.
    #[allow(dead_code)]
    pub fn offline() -> Self {
        Self {
            enable_live_steam: false,
        }
    }
}

impl Plugin for SteamWorkshopPlugin {
    fn build(&self, app: &mut App) {
        let state = if self.enable_live_steam {
            SteamWorkshopState::init_live()
        } else {
            SteamWorkshopState::offline()
        };

        app.insert_resource(state)
            .add_message::<ScenarioDownloadReady>()
            .add_systems(Update, pump_steam_workshop_callbacks);
    }
}

/// Per-scenario Workshop download lifecycle state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ScenarioDownloadState {
    #[default]
    Idle,
    Searching,
    Downloading {
        id: u64,
        bytes_downloaded: u64,
        bytes_total: u64,
    },
    Ready(PathBuf),
    Failed(String),
}

impl ScenarioDownloadState {
    /// Returns integer progress percentage (`0..=100`) when downloading with a known total size.
    pub fn progress_percent(&self) -> Option<u8> {
        match self {
            Self::Downloading {
                bytes_downloaded,
                bytes_total,
                ..
            } if *bytes_total > 0 => {
                let pct = ((*bytes_downloaded as u128 * 100) / *bytes_total as u128).min(100);
                Some(pct as u8)
            }
            _ => None,
        }
    }

    /// Returns `true` if a Workshop search or download is currently in progress.
    pub fn is_in_flight(&self) -> bool {
        matches!(self, Self::Searching | Self::Downloading { .. })
    }
}

/// Emitted whenever a requested Workshop scenario finishes installing (or was already
/// installed in Steam's Workshop cache) and has been indexed into [`ScenarioCatalog`].
#[derive(Message, Debug, Clone)]
pub struct ScenarioDownloadReady {
    pub scenario_name: String,
    pub path: PathBuf,
    pub auto_launch: bool,
}

/// Metadata for a single Steam Workshop UGC search hit, decoupled from `steamworks`
/// lifetimes so title-matching logic can be thoroughly unit-tested offline.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkshopCandidate {
    pub published_file_id: u64,
    pub title: String,
    pub file_name: String,
    pub num_upvotes: u32,
    pub score: f32,
}

#[derive(Debug)]
enum WorkshopInternalEvent {
    SearchCompleted {
        scenario_name: String,
        result: Result<Vec<WorkshopCandidate>, String>,
    },
    DownloadCompleted {
        app_id: u32,
        published_file_id: u64,
        error: Option<String>,
    },
}

/// Live Steamworks handle paired with its registered `DownloadItemResult` callback and
/// thread-safe event channel.
pub struct SteamWorkshopClient {
    client: Client,
    _download_callback: CallbackHandle,
    events_tx: mpsc::Sender<WorkshopInternalEvent>,
    events_rx: Mutex<mpsc::Receiver<WorkshopInternalEvent>>,
}

impl SteamWorkshopClient {
    /// Attempts to connect to the running local Steam client for KovaaK's (`824270`).
    /// Never panics: returns `None` if Steam is closed or the license is unavailable.
    pub fn try_init() -> Option<Self> {
        match Client::init_app(AppId(KOVAAKS_APP_ID)) {
            Ok(client) => {
                let (events_tx, events_rx) = mpsc::channel();
                let cb_tx = events_tx.clone();
                let download_callback =
                    client.register_callback::<DownloadItemResult, _>(move |res| {
                        let _ = cb_tx.send(WorkshopInternalEvent::DownloadCompleted {
                            app_id: res.app_id.0,
                            published_file_id: res.published_file_id.0,
                            error: res.error.map(|e| e.to_string()),
                        });
                    });
                info!(
                    "Steamworks initialized for App ID {KOVAAKS_APP_ID}; background Workshop downloads enabled."
                );
                Some(Self {
                    client,
                    _download_callback: download_callback,
                    events_tx,
                    events_rx: Mutex::new(events_rx),
                })
            }
            Err(err) => {
                info!(
                    "Steamworks unavailable ({err}); running in offline mode with local scenarios."
                );
                None
            }
        }
    }
}

#[derive(Debug, Clone)]
struct ScenarioDownloadRecord {
    scenario_name: String,
    state: ScenarioDownloadState,
    auto_launch: bool,
}

/// Resource holding the optional live [`SteamWorkshopClient`] and per-scenario download states.
#[derive(Resource)]
pub struct SteamWorkshopState {
    client: Option<SteamWorkshopClient>,
    downloads: HashMap<String, ScenarioDownloadRecord>,
    active_by_file_id: HashMap<u64, String>,
    ui_revision: u64,
}

impl Default for SteamWorkshopState {
    fn default() -> Self {
        Self::offline()
    }
}

impl SteamWorkshopState {
    /// Attempts to initialize a live Steamworks connection, falling back gracefully to offline.
    pub fn init_live() -> Self {
        Self {
            client: SteamWorkshopClient::try_init(),
            downloads: HashMap::new(),
            active_by_file_id: HashMap::new(),
            ui_revision: 0,
        }
    }

    /// Creates an explicitly offline state without initializing Steamworks.
    pub fn offline() -> Self {
        Self {
            client: None,
            downloads: HashMap::new(),
            active_by_file_id: HashMap::new(),
            ui_revision: 0,
        }
    }

    /// Returns `true` if connected to a running local Steam client.
    pub fn is_connected(&self) -> bool {
        self.client.is_some()
    }

    /// Monotonically incremented whenever download states change in a UI-visible way.
    pub fn ui_revision(&self) -> u64 {
        self.ui_revision
    }

    /// Returns the current [`ScenarioDownloadState`] for `scenario_name` (or `Idle`).
    pub fn state_for(&self, scenario_name: &str) -> ScenarioDownloadState {
        let key = normalize_scenario_key(scenario_name);
        self.downloads
            .get(&key)
            .map(|rec| rec.state.clone())
            .unwrap_or(ScenarioDownloadState::Idle)
    }

    /// Initiates a background Steam Workshop search + download for `scenario_name`.
    ///
    /// Returns `true` if a search/download was started or is already in flight, or `false`
    /// if Steam is offline or the query could not be created.
    pub fn request_scenario_download(&mut self, scenario_name: &str) -> bool {
        let key = normalize_scenario_key(scenario_name);
        if let Some(existing) = self.downloads.get_mut(&key)
            && existing.state.is_in_flight()
        {
            existing.auto_launch = true;
            return true;
        }

        let Some(steam) = self.client.as_ref() else {
            self.mark_failed(scenario_name, "Steam client is offline");
            return false;
        };

        let sanitized: String = scenario_name.chars().filter(|&c| c != '\0').collect();
        let ugc = steam.client.ugc();
        match ugc.query_all(
            UGCQueryType::RankedByTextSearch,
            UGCType::Items,
            AppIDs::ConsumerAppId(AppId(KOVAAKS_APP_ID)),
            1,
        ) {
            Ok(query_handle) => {
                let tx = steam.events_tx.clone();
                let owned_name = scenario_name.to_string();
                query_handle
                    .set_search_text(&sanitized)
                    .set_allow_cached_response(60)
                    .fetch(move |res| {
                        let event_result = match res {
                            Ok(results) => {
                                let candidates = results
                                    .iter()
                                    .flatten()
                                    .map(|item| WorkshopCandidate {
                                        published_file_id: item.published_file_id.0,
                                        title: item.title,
                                        file_name: item.file_name,
                                        num_upvotes: item.num_upvotes,
                                        score: item.score,
                                    })
                                    .collect();
                                Ok(candidates)
                            }
                            Err(err) => Err(format!("Workshop search error: {err}")),
                        };
                        let _ = tx.send(WorkshopInternalEvent::SearchCompleted {
                            scenario_name: owned_name,
                            result: event_result,
                        });
                    });

                self.begin_search(scenario_name);
                true
            }
            Err(err) => {
                self.mark_failed(
                    scenario_name,
                    format!("Failed to create Workshop query: {err}"),
                );
                false
            }
        }
    }

    /// Transitions a scenario to [`ScenarioDownloadState::Searching`].
    pub fn begin_search(&mut self, scenario_name: &str) {
        let key = normalize_scenario_key(scenario_name);
        self.downloads.insert(
            key,
            ScenarioDownloadRecord {
                scenario_name: scenario_name.to_string(),
                state: ScenarioDownloadState::Searching,
                auto_launch: true,
            },
        );
        self.ui_revision = self.ui_revision.wrapping_add(1);
    }

    /// Transitions a scenario to [`ScenarioDownloadState::Downloading`].
    pub fn begin_download(&mut self, scenario_name: &str, published_file_id: u64) {
        let key = normalize_scenario_key(scenario_name);
        let auto_launch = self
            .downloads
            .get(&key)
            .map(|r| r.auto_launch)
            .unwrap_or(true);
        self.downloads.insert(
            key.clone(),
            ScenarioDownloadRecord {
                scenario_name: scenario_name.to_string(),
                state: ScenarioDownloadState::Downloading {
                    id: published_file_id,
                    bytes_downloaded: 0,
                    bytes_total: 0,
                },
                auto_launch,
            },
        );
        self.active_by_file_id.insert(published_file_id, key);
        self.ui_revision = self.ui_revision.wrapping_add(1);
    }

    /// Updates byte progress for an in-flight download, bumping `ui_revision` only when
    /// the displayed percentage bucket changes.
    pub fn update_download_progress(
        &mut self,
        scenario_name: &str,
        bytes_downloaded: u64,
        bytes_total: u64,
    ) {
        let key = normalize_scenario_key(scenario_name);
        let Some(rec) = self.downloads.get_mut(&key) else {
            return;
        };
        let prev_pct = rec.state.progress_percent();
        if let ScenarioDownloadState::Downloading {
            bytes_downloaded: cur_dl,
            bytes_total: cur_tot,
            ..
        } = &mut rec.state
        {
            *cur_dl = bytes_downloaded;
            *cur_tot = bytes_total;
        }
        if rec.state.progress_percent() != prev_pct {
            self.ui_revision = self.ui_revision.wrapping_add(1);
        }
    }

    /// Marks a scenario as [`ScenarioDownloadState::Ready`] and produces a
    /// [`ScenarioDownloadReady`] notification payload.
    pub fn mark_ready(&mut self, scenario_name: &str, path: PathBuf) -> ScenarioDownloadReady {
        let key = normalize_scenario_key(scenario_name);
        let (canonical_name, auto_launch, old_id) = match self.downloads.get(&key) {
            Some(rec) => {
                let id = match rec.state {
                    ScenarioDownloadState::Downloading { id, .. } => Some(id),
                    _ => None,
                };
                (rec.scenario_name.clone(), rec.auto_launch, id)
            }
            None => (scenario_name.to_string(), false, None),
        };
        if let Some(id) = old_id {
            self.active_by_file_id.remove(&id);
        }
        self.downloads.insert(
            key,
            ScenarioDownloadRecord {
                scenario_name: canonical_name.clone(),
                state: ScenarioDownloadState::Ready(path.clone()),
                auto_launch: false,
            },
        );
        self.ui_revision = self.ui_revision.wrapping_add(1);
        ScenarioDownloadReady {
            scenario_name: canonical_name,
            path,
            auto_launch,
        }
    }

    /// Marks a scenario download as [`ScenarioDownloadState::Failed`].
    pub fn mark_failed(&mut self, scenario_name: &str, reason: impl Into<String>) {
        let key = normalize_scenario_key(scenario_name);
        let (canonical_name, old_id) = match self.downloads.get(&key) {
            Some(rec) => {
                let id = match rec.state {
                    ScenarioDownloadState::Downloading { id, .. } => Some(id),
                    _ => None,
                };
                (rec.scenario_name.clone(), id)
            }
            None => (scenario_name.to_string(), None),
        };
        if let Some(id) = old_id {
            self.active_by_file_id.remove(&id);
        }
        self.downloads.insert(
            key,
            ScenarioDownloadRecord {
                scenario_name: canonical_name,
                state: ScenarioDownloadState::Failed(reason.into()),
                auto_launch: false,
            },
        );
        self.ui_revision = self.ui_revision.wrapping_add(1);
    }

    fn drain_internal_events(&self) -> Vec<WorkshopInternalEvent> {
        let Some(steam) = self.client.as_ref() else {
            return Vec::new();
        };
        let Ok(rx) = steam.events_rx.lock() else {
            return Vec::new();
        };
        let mut drained = Vec::new();
        while let Ok(evt) = rx.try_recv() {
            drained.push(evt);
        }
        drained
    }
}

/// Pumps Steamworks callbacks every frame, polls download byte progress, resolves
/// completed Workshop items into [`ScenarioCatalog`], and emits [`ScenarioDownloadReady`].
pub(crate) fn pump_steam_workshop_callbacks(
    mut workshop: ResMut<SteamWorkshopState>,
    mut catalog: ResMut<ScenarioCatalog>,
    mut ready_writer: MessageWriter<ScenarioDownloadReady>,
) {
    if let Some(steam) = workshop.client.as_ref() {
        steam.client.run_callbacks();
    } else {
        return;
    }

    let events = workshop.drain_internal_events();
    for evt in events {
        match evt {
            WorkshopInternalEvent::SearchCompleted {
                scenario_name,
                result,
            } => handle_search_completed(
                &mut workshop,
                &mut catalog,
                &mut ready_writer,
                &scenario_name,
                result,
            ),
            WorkshopInternalEvent::DownloadCompleted {
                app_id,
                published_file_id,
                error,
            } => {
                if app_id != 0 && app_id != KOVAAKS_APP_ID {
                    continue;
                }
                let Some(key) = workshop.active_by_file_id.remove(&published_file_id) else {
                    continue;
                };
                let scenario_name = workshop
                    .downloads
                    .get(&key)
                    .map(|r| r.scenario_name.clone())
                    .unwrap_or_else(|| key.clone());

                if let Some(err) = error {
                    warn!(
                        "Steam Workshop download failed for '{scenario_name}' (id {published_file_id}): {err}"
                    );
                    workshop.mark_failed(&scenario_name, format!("Download failed: {err}"));
                    continue;
                }

                finalize_installed_item(
                    &mut workshop,
                    &mut catalog,
                    &mut ready_writer,
                    &scenario_name,
                    published_file_id,
                );
            }
        }
    }

    // Poll progress and catch silent completion for any active downloads.
    let active_downloads: Vec<(String, u64)> = workshop
        .downloads
        .values()
        .filter_map(|rec| match rec.state {
            ScenarioDownloadState::Downloading { id, .. } => Some((rec.scenario_name.clone(), id)),
            _ => None,
        })
        .collect();

    if active_downloads.is_empty() {
        return;
    }

    let mut progress_updates = Vec::new();
    let mut completed_ids = Vec::new();
    if let Some(steam) = workshop.client.as_ref() {
        let ugc = steam.client.ugc();
        for (scenario_name, id) in active_downloads {
            let file_id = PublishedFileId(id);
            if let Some((downloaded, total)) = ugc.item_download_info(file_id) {
                progress_updates.push((scenario_name.clone(), downloaded, total));
            }
            let item_state = ugc.item_state(file_id);
            if item_state.contains(ItemState::INSTALLED)
                && !item_state.contains(ItemState::DOWNLOADING)
                && !item_state.contains(ItemState::DOWNLOAD_PENDING)
                && !item_state.contains(ItemState::NEEDS_UPDATE)
            {
                completed_ids.push((scenario_name, id));
            }
        }
    }

    for (name, dl, tot) in progress_updates {
        workshop.update_download_progress(&name, dl, tot);
    }
    for (name, id) in completed_ids {
        finalize_installed_item(&mut workshop, &mut catalog, &mut ready_writer, &name, id);
    }
}

fn handle_search_completed(
    workshop: &mut SteamWorkshopState,
    catalog: &mut ScenarioCatalog,
    ready_writer: &mut MessageWriter<ScenarioDownloadReady>,
    scenario_name: &str,
    result: Result<Vec<WorkshopCandidate>, String>,
) {
    let candidates = match result {
        Ok(list) => list,
        Err(err) => {
            warn!("Workshop search failed for '{scenario_name}': {err}");
            workshop.mark_failed(scenario_name, err);
            return;
        }
    };

    let Some(best) = select_best_workshop_match(scenario_name, &candidates) else {
        warn!("No matching Steam Workshop scenario found for '{scenario_name}'");
        workshop.mark_failed(scenario_name, "Not found on Steam Workshop");
        return;
    };

    let file_id = PublishedFileId(best.published_file_id);
    info!(
        "Matched Workshop scenario '{}' -> '{}' (id {})",
        scenario_name, best.title, best.published_file_id
    );

    // Check if Steam already has this item installed locally on disk.
    let already_installed_folder = workshop.client.as_ref().and_then(|steam| {
        let ugc = steam.client.ugc();
        let state = ugc.item_state(file_id);
        if state.contains(ItemState::INSTALLED) && !state.contains(ItemState::NEEDS_UPDATE) {
            ugc.item_install_info(file_id).map(|info| info.folder)
        } else {
            None
        }
    });

    if let Some(folder) = already_installed_folder
        && let Some(sce_path) = find_sce_in_install_folder(Path::new(&folder), scenario_name)
    {
        catalog.register_path(scenario_name, sce_path.clone());
        let ready = workshop.mark_ready(scenario_name, sce_path);
        ready_writer.write(ready);
        return;
    }

    // Trigger background high-priority download via the running Steam client.
    let started = workshop
        .client
        .as_ref()
        .is_some_and(|steam| steam.client.ugc().download_item(file_id, true));

    if started {
        workshop.begin_download(scenario_name, best.published_file_id);
    } else {
        // Some Steam versions return false if already installed; double-check install info.
        let fallback_folder = workshop
            .client
            .as_ref()
            .and_then(|steam| steam.client.ugc().item_install_info(file_id))
            .map(|info| info.folder);
        if let Some(folder) = fallback_folder
            && let Some(sce_path) = find_sce_in_install_folder(Path::new(&folder), scenario_name)
        {
            catalog.register_path(scenario_name, sce_path.clone());
            let ready = workshop.mark_ready(scenario_name, sce_path);
            ready_writer.write(ready);
        } else {
            workshop.mark_failed(scenario_name, "Steam refused Workshop download");
        }
    }
}

fn finalize_installed_item(
    workshop: &mut SteamWorkshopState,
    catalog: &mut ScenarioCatalog,
    ready_writer: &mut MessageWriter<ScenarioDownloadReady>,
    scenario_name: &str,
    published_file_id: u64,
) {
    let install_info = workshop.client.as_ref().and_then(|steam| {
        steam
            .client
            .ugc()
            .item_install_info(PublishedFileId(published_file_id))
    });

    let Some(info) = install_info else {
        workshop.mark_failed(
            scenario_name,
            "Steam reported download complete, but install folder was unavailable",
        );
        return;
    };

    let folder = PathBuf::from(&info.folder);
    let Some(sce_path) = find_sce_in_install_folder(&folder, scenario_name) else {
        workshop.mark_failed(
            scenario_name,
            format!("No .sce file found in Workshop folder {}", folder.display()),
        );
        return;
    };

    info!(
        "Workshop scenario '{}' installed at '{}'",
        scenario_name,
        sce_path.display()
    );
    catalog.register_path(scenario_name, sce_path.clone());
    let ready = workshop.mark_ready(scenario_name, sce_path);
    ready_writer.write(ready);
}

/// Normalizes a scenario title or `.sce` filename for case- and whitespace-insensitive lookups.
pub fn normalize_scenario_key(name: &str) -> String {
    let trimmed = name.trim();
    let without_ext = trimmed
        .strip_suffix(".sce")
        .or_else(|| trimmed.strip_suffix(".SCE"))
        .unwrap_or(trimmed);
    without_ext
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Selects the best matching Steam Workshop candidate for `query_name`.
///
/// Ranking priority:
/// 1. Exact case-sensitive title match
/// 2. Exact case-insensitive title match
/// 3. Normalized title or filename stem match
/// 4. Closest partial title match (prefix/substring, token recall, edit distance, upvote tie-break)
pub fn select_best_workshop_match(
    query_name: &str,
    candidates: &[WorkshopCandidate],
) -> Option<WorkshopCandidate> {
    let query_trim = query_name.trim();
    if query_trim.is_empty() || candidates.is_empty() {
        return None;
    }

    let norm_query = normalize_scenario_key(query_trim);
    let query_tokens: Vec<&str> = norm_query.split_whitespace().collect();

    let mut best: Option<((u8, i32, i32, u32), &WorkshopCandidate)> = None;

    for cand in candidates {
        let title_trim = cand.title.trim();
        let norm_title = normalize_scenario_key(title_trim);
        let norm_file = normalize_scenario_key(&cand.file_name);

        let score_tuple = if title_trim == query_trim {
            (4u8, 10_000i32, 0i32, cand.num_upvotes)
        } else if title_trim.eq_ignore_ascii_case(query_trim) {
            (3u8, 10_000i32, 0i32, cand.num_upvotes)
        } else if norm_title == norm_query || (!norm_file.is_empty() && norm_file == norm_query) {
            (2u8, 10_000i32, 0i32, cand.num_upvotes)
        } else {
            let Some((sim_score, neg_len_diff)) =
                partial_title_match_score(&norm_query, &query_tokens, &norm_title)
            else {
                continue;
            };
            (1u8, sim_score, neg_len_diff, cand.num_upvotes)
        };

        if best.is_none_or(|(best_score, _)| score_tuple > best_score) {
            best = Some((score_tuple, cand));
        }
    }

    best.map(|(_, cand)| cand.clone())
}

fn partial_title_match_score(
    norm_query: &str,
    query_tokens: &[&str],
    norm_title: &str,
) -> Option<(i32, i32)> {
    if norm_title.is_empty() {
        return None;
    }

    let title_tokens: Vec<&str> = norm_title.split_whitespace().collect();
    let matched_query_tokens = query_tokens
        .iter()
        .filter(|qt| title_tokens.contains(qt))
        .count();
    let token_recall = if query_tokens.is_empty() {
        0.0
    } else {
        matched_query_tokens as f32 / query_tokens.len() as f32
    };
    let token_precision = if title_tokens.is_empty() {
        0.0
    } else {
        matched_query_tokens as f32 / title_tokens.len() as f32
    };

    let starts_with = norm_title.starts_with(norm_query);
    let contains_query = norm_title.contains(norm_query);
    let query_contains_title = norm_query.contains(norm_title);

    let max_chars = norm_query.chars().count().max(norm_title.chars().count());
    let edit_dist = levenshtein_distance(norm_query, norm_title);
    let edit_sim = if max_chars > 0 {
        1.0 - (edit_dist as f32 / max_chars as f32)
    } else {
        0.0
    };

    // Reject completely unrelated Workshop items that share neither tokens nor structure.
    if !contains_query && !query_contains_title && token_recall < 0.5 && edit_sim < 0.45 {
        return None;
    }

    let mut score = (token_recall * 3000.0 + token_precision * 2000.0 + edit_sim * 2500.0) as i32;
    if starts_with {
        score += 1800;
    } else if contains_query {
        score += 1200;
    } else if query_contains_title {
        score += 600;
    }

    let len_diff = (norm_title.len() as i32 - norm_query.len() as i32).abs();
    score -= len_diff * 15;
    Some((score, -len_diff))
}

fn levenshtein_distance(a: &str, b: &str) -> usize {
    let b_chars: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr = vec![0usize; b_chars.len() + 1];

    for (i, ca) in a.chars().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b_chars.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    prev[b_chars.len()]
}

/// Parses Steam's `libraryfolders.vdf` text and returns all configured library root paths.
pub fn parse_steam_library_folders_vdf(contents: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for line in contents.lines() {
        let mut tokens = Vec::new();
        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch != '"' {
                continue;
            }
            let mut token = String::new();
            while let Some(inner) = chars.next() {
                if inner == '\\' {
                    if let Some(next_ch) = chars.next() {
                        token.push(next_ch);
                    }
                } else if inner == '"' {
                    break;
                } else {
                    token.push(inner);
                }
            }
            tokens.push(token);
        }

        if tokens.len() >= 2 && tokens[0].eq_ignore_ascii_case("path") && !tokens[1].is_empty() {
            paths.push(PathBuf::from(&tokens[1]));
        }
    }
    paths
}

/// Discovers existing local Steam Workshop (`824270`) and KovaaK's scenario directories
/// on Linux, Windows, and macOS (including secondary libraries in `libraryfolders.vdf`).
pub fn discover_steam_scenario_dirs() -> Vec<PathBuf> {
    let mut steam_roots = Vec::new();

    if cfg!(target_os = "windows") {
        if let Ok(pf86) = env::var("PROGRAMFILES(X86)") {
            steam_roots.push(PathBuf::from(pf86).join("Steam"));
        }
        if let Ok(pf) = env::var("PROGRAMFILES") {
            steam_roots.push(PathBuf::from(pf).join("Steam"));
        }
        steam_roots.push(PathBuf::from("C:/Program Files (x86)/Steam"));
        steam_roots.push(PathBuf::from("C:/Program Files/Steam"));
    } else if cfg!(target_os = "macos") {
        if let Ok(home) = env::var("HOME") {
            steam_roots.push(
                PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("Steam"),
            );
        }
    } else if let Ok(home) = env::var("HOME") {
        let home_path = PathBuf::from(home);
        steam_roots.push(home_path.join(".local/share/Steam"));
        steam_roots.push(home_path.join(".steam/steam"));
        steam_roots.push(home_path.join(".steam/debian-installation"));
        steam_roots.push(home_path.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
    }

    // Expand library roots using `steamapps/libraryfolders.vdf` from each existing Steam root.
    let mut library_roots = Vec::new();
    for root in &steam_roots {
        if !root.is_dir() {
            continue;
        }
        library_roots.push(root.clone());
        let vdf_path = root.join("steamapps").join("libraryfolders.vdf");
        if let Ok(contents) = fs::read_to_string(&vdf_path) {
            library_roots.extend(parse_steam_library_folders_vdf(&contents));
        }
    }

    let mut result = Vec::new();
    let mut seen_canonical = HashSet::new();

    for lib in library_roots {
        let candidates = [
            lib.join("steamapps")
                .join("workshop")
                .join("content")
                .join(KOVAAKS_APP_ID.to_string()),
            lib.join("steamapps")
                .join("common")
                .join("FPSAimTrainer")
                .join("FPSAimTrainer")
                .join("Saved")
                .join("SaveGames")
                .join("Scenarios"),
        ];

        for dir in candidates {
            if !dir.is_dir() {
                continue;
            }
            let dedup_key = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            if seen_canonical.insert(dedup_key) {
                result.push(dir);
            }
        }
    }

    result
}

/// Recursively locates `.sce` files inside `dir` up to `max_depth` directory levels.
pub fn find_sce_files_in_dir(dir: &Path, max_depth: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    collect_sce_files_recursive(dir, max_depth, &mut found);
    found
}

fn collect_sce_files_recursive(dir: &Path, remaining_depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let is_sce = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("sce"));
            if is_sce {
                out.push(path);
            }
        } else if remaining_depth > 0 && path.is_dir() {
            collect_sce_files_recursive(&path, remaining_depth - 1, out);
        }
    }
}

/// Locates the `.sce` file inside a Steam Workshop install folder, preferring a file whose
/// stem matches `preferred_name` if multiple `.sce` files are present.
pub fn find_sce_in_install_folder(folder: &Path, preferred_name: &str) -> Option<PathBuf> {
    let mut files = find_sce_files_in_dir(folder, 3);
    if files.is_empty() {
        return None;
    }
    files.sort();
    let target_key = normalize_scenario_key(preferred_name);
    if let Some(exact) = files.iter().find(|p| {
        p.file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|stem| normalize_scenario_key(stem) == target_key)
    }) {
        return Some(exact.clone());
    }
    files.into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(id: u64, title: &str, upvotes: u32) -> WorkshopCandidate {
        WorkshopCandidate {
            published_file_id: id,
            title: title.to_string(),
            file_name: format!("{title}.sce"),
            num_upvotes: upvotes,
            score: 0.8,
        }
    }

    #[test]
    fn title_matching_prefers_exact_then_case_insensitive_then_closest_partial() {
        // 1. Exact case-sensitive match beats higher-upvoted partial variants
        let candidates = vec![
            candidate(1, "Pasu Voltaic Easy 15% Slower", 900),
            candidate(2, "pasu voltaic easy", 500),
            candidate(3, "Pasu Voltaic Easy", 50),
        ];
        let matched = select_best_workshop_match("Pasu Voltaic Easy", &candidates)
            .expect("exact match should win");
        assert_eq!(matched.published_file_id, 3);

        // 2. Case-insensitive exact match beats partial match
        let ci_candidates = vec![
            candidate(10, "Smoothsphere Viscose Easier", 800),
            candidate(11, "smoothsphere viscose", 10),
        ];
        let ci_matched = select_best_workshop_match("Smoothsphere Viscose", &ci_candidates)
            .expect("case-insensitive match should win");
        assert_eq!(ci_matched.published_file_id, 11);

        // 3. Normalized whitespace / .sce suffix match beats partial match
        let norm_candidates = vec![
            candidate(20, "VT Bounceshot Viscose Medium Extra", 400),
            candidate(21, "VT  Bounceshot   Viscose Medium", 15),
        ];
        let norm_matched =
            select_best_workshop_match("VT Bounceshot Viscose Medium", &norm_candidates)
                .expect("normalized match should win");
        assert_eq!(norm_matched.published_file_id, 21);

        // 4. Partial match ranks closest prefix/tightest length over longer noisy variant
        let partial_candidates = vec![
            candidate(30, "Completely Unrelated Clicking Map", 9999),
            candidate(31, "Air Angelic 4 Voltaic Easy Slower Training Remix", 200),
            candidate(32, "Air Angelic 4 Voltaic Easy", 100),
        ];
        let partial_matched =
            select_best_workshop_match("Air Angelic 4 Voltaic", &partial_candidates)
                .expect("closest partial match should win");
        assert_eq!(partial_matched.published_file_id, 32);

        // 5. Completely unrelated candidates return None
        let unrelated = vec![candidate(40, "Gridshot Ultimate 999", 5000)];
        assert_eq!(
            select_best_workshop_match("VT Controlsphere Viscose", &unrelated),
            None
        );
    }

    #[test]
    fn download_state_transitions_and_progress_buckets_behave_cleanly() {
        let mut state = SteamWorkshopState::offline();
        assert!(!state.is_connected());
        assert_eq!(
            state.state_for("Pasu Voltaic Easy"),
            ScenarioDownloadState::Idle
        );

        let rev0 = state.ui_revision();
        state.begin_search("Pasu Voltaic Easy");
        assert_eq!(
            state.state_for("Pasu Voltaic Easy"),
            ScenarioDownloadState::Searching
        );
        assert!(state.state_for("Pasu Voltaic Easy").is_in_flight());
        assert!(state.ui_revision() > rev0);

        // Transition to Downloading
        state.begin_download("Pasu Voltaic Easy", 123_456);
        assert_eq!(
            state.state_for("pasu voltaic easy"),
            ScenarioDownloadState::Downloading {
                id: 123_456,
                bytes_downloaded: 0,
                bytes_total: 0,
            }
        );
        assert_eq!(
            state.state_for("Pasu Voltaic Easy").progress_percent(),
            None
        );

        // Update progress to 50% -> bumps ui_revision
        let rev_dl = state.ui_revision();
        state.update_download_progress("Pasu Voltaic Easy", 500, 1000);
        assert_eq!(
            state.state_for("Pasu Voltaic Easy").progress_percent(),
            Some(50)
        );
        let rev_50 = state.ui_revision();
        assert!(rev_50 > rev_dl);

        // Sub-percent update still inside 50% bucket -> does not churn ui_revision
        state.update_download_progress("Pasu Voltaic Easy", 504, 1000);
        assert_eq!(state.ui_revision(), rev_50);

        // Mark Ready -> clears active ID map and emits auto_launch = true
        let sce_path = PathBuf::from("workshop/824270/123456/Pasu Voltaic Easy.sce");
        let ready = state.mark_ready("Pasu Voltaic Easy", sce_path.clone());
        assert_eq!(ready.scenario_name, "Pasu Voltaic Easy");
        assert_eq!(ready.path, sce_path);
        assert!(ready.auto_launch);
        assert_eq!(
            state.state_for("Pasu Voltaic Easy"),
            ScenarioDownloadState::Ready(sce_path)
        );
        assert!(!state.active_by_file_id.contains_key(&123_456));

        // Failure transition records message and clears active ID
        state.begin_download("Broken Scenario", 999);
        state.mark_failed("Broken Scenario", "Disk full");
        assert_eq!(
            state.state_for("Broken Scenario"),
            ScenarioDownloadState::Failed("Disk full".to_string())
        );
        assert!(!state.active_by_file_id.contains_key(&999));
    }

    #[test]
    fn parses_steam_library_folders_vdf_across_linux_and_windows_paths() {
        let vdf = r#"
"libraryfolders"
{
    "0"
    {
        "path"      "/home/user/.local/share/Steam"
    }
    "1"
    {
        "path"      "D:\\SteamLibrary"
    }
}
"#;
        let paths = parse_steam_library_folders_vdf(vdf);
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/home/user/.local/share/Steam"),
                PathBuf::from("D:\\SteamLibrary"),
            ]
        );
    }
}
