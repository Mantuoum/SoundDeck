//! Portable storage: `config/settings.json` + `config/libraries.json`.
//!
//! Both files are JSON, written atomically with one rolling `.bak` each. The
//! legacy single-file `sounddeck.json` is imported once and kept as
//! `sounddeck.v1.json.bak` (numbered if that name is already taken).

pub mod bundle;
pub mod io;
pub mod migrate;

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::audio::engine::clamp_gain_db;
use crate::model::Layout;

pub const SETTINGS_VERSION: u32 = 2;
/// v3 nests sounds inside bins: a bin owns the card, the name and the hotkey,
/// while each sound carries its own path, volume, trim and RAM flag.
pub const LIBRARIES_VERSION: u32 = 3;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    pub active_library: u64,
    pub theme: String,
    pub layout: Layout,
    pub monitor_device: Option<String>,
    pub cable_device: Option<String>,
    pub monitor_name: Option<String>,
    pub cable_name: Option<String>,
    pub monitor_volume: f32,
    pub cable_volume: f32,
    pub master_gain_db: f32,
    pub link_volumes: bool,
    pub preload_hotkey_sounds: bool,
    /// Fire hotkeys while SoundDeck itself is focused. Off by default so a chord
    /// typed into search or rename cannot trigger a bin.
    pub hotkeys_while_focused: bool,
    /// RAM budget in MB for decoded, resident audio (Settings → Playback → Memory).
    pub ram_budget_mb: u32,
    /// Shows the loop player in the sidebar. Does not auto-start playback.
    pub loop_enabled: bool,
    /// Referenced file for the looping track; same path rules as sounds.
    pub loop_path: Option<String>,
    /// Linear loop level, independent of the Monitor/Cable volumes.
    pub loop_volume: f32,
    /// Route the loop to the monitor output.
    pub loop_on_monitor: bool,
    /// Route the loop to the cable output.
    pub loop_on_cable: bool,
    pub animate_ui: bool,
    /// Minimize hides to the tray instead of the taskbar.
    pub minimize_to_tray: bool,
    /// Show the master-gain slider in the board sidebar.
    pub show_gain_slider: bool,
    /// Ctrl+Tab / Ctrl+Shift+Tab cycle the library tabs. Off by default; while
    /// off the chords are not consumed (F2).
    pub cycle_tabs_ctrl_tab: bool,
    /// Show RAM/disk state (card chips, counts, toolbar pill). Off by default.
    pub show_ram_state: bool,
    /// Enables the global stop-all hotkey and its sidebar button.
    pub stop_all_hotkey_enabled: bool,
    /// Label form of the stop-all hotkey, e.g. "Ctrl+Alt+S".
    pub stop_all_hotkey: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            active_library: 1,
            theme: "graphite".to_string(),
            layout: Layout::Grid,
            monitor_device: None,
            cable_device: None,
            monitor_name: None,
            cable_name: None,
            monitor_volume: 1.0,
            cable_volume: 1.0,
            master_gain_db: 0.0,
            link_volumes: true,
            preload_hotkey_sounds: true,
            hotkeys_while_focused: false,
            ram_budget_mb: crate::model::RAM_BUDGET_DEFAULT_MB,
            loop_enabled: false,
            loop_path: None,
            loop_volume: 1.0,
            loop_on_monitor: true,
            loop_on_cable: true,
            animate_ui: true,
            minimize_to_tray: false,
            show_gain_slider: true,
            cycle_tabs_ctrl_tab: false,
            show_ram_state: false,
            stop_all_hotkey_enabled: false,
            stop_all_hotkey: None,
        }
    }
}

impl Settings {
    pub fn normalize(&mut self) {
        // One shape for every version, so the stamp is always the current one: a
        // newer stamp carried into a save would label v2 content as a version it
        // is not, and a reader trusting the stamp would then be wrong.
        self.version = SETTINGS_VERSION;
        self.monitor_volume = finite_or(self.monitor_volume, 1.0).clamp(0.0, 1.0);
        self.cable_volume = finite_or(self.cable_volume, 1.0).clamp(0.0, 1.0);
        self.master_gain_db = finite_or(self.master_gain_db, 0.0).clamp(0.0, 12.0);
        // A hand-edited file may pad any of these: an untrimmed device name no
        // longer matches the silent sentinel, so the silenced slot would resolve
        // to a real device again (FR-5.5.9).
        trimmed_option(&mut self.monitor_device);
        trimmed_option(&mut self.cable_device);
        trimmed_option(&mut self.monitor_name);
        trimmed_option(&mut self.cable_name);
        trimmed_option(&mut self.loop_path);
        self.loop_volume = finite_or(self.loop_volume, 1.0).clamp(0.0, 1.0);
        self.ram_budget_mb = self.ram_budget_mb.clamp(
            crate::model::RAM_BUDGET_MIN_MB,
            crate::model::RAM_BUDGET_MAX_MB,
        );
        trimmed_option(&mut self.stop_all_hotkey);
    }

    /// Every field back to its default. Settings only: libraries, sounds and
    /// audio files are a different file and are never part of a reset.
    pub fn reset_all(&mut self) {
        *self = Self::default();
        self.normalize();
    }

    /// Keep `active_library` on a tab that exists; the first one is the fallback.
    pub fn clamp_active_library(&mut self, library_ids: &[u64]) {
        if library_ids.contains(&self.active_library) {
            return;
        }
        if let Some(first) = library_ids.first() {
            self.active_library = *first;
        }
    }
}

/// NaN and infinity from a hand-edited file would otherwise reach the mixer and
/// the meters, where they turn into silent audio and broken layout.
fn finite_or(value: f32, fallback: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        fallback
    }
}

/// Free text from a hand-edited file: trimmed, and a blank value is no value.
fn trimmed_option(value: &mut Option<String>) {
    *value = value.take().and_then(|text| {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    });
}

/// First id at or above `from` that no entry holds, falling back to the low ids
/// once the counter saturates. A hostile `u64::MAX` id from a hand-edited file
/// must neither overflow the increment nor spin the search (D14/B38 class):
/// `seen` is finite, so one of the first `len + 1` ids is always free.
fn next_free_id(seen: &HashSet<u64>, from: u64) -> u64 {
    if from != 0 && !seen.contains(&from) {
        return from;
    }
    (1..=seen.len() as u64 + 1)
        .find(|id| !seen.contains(id))
        .unwrap_or(1)
}

/// One audio file inside a bin. The card, the name and the hotkey belong to the
/// bin; a file keeps only what is about the file itself.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundConfig {
    pub id: u64,
    pub path: String,
    pub volume: f32,
    /// Per-sound trim in dB, applied on top of `volume` (FR-5.3.17).
    pub gain_db: f32,
    /// `None` on old files means "inherit the global preload setting".
    pub ram: Option<bool>,
}

impl Default for SoundConfig {
    fn default() -> Self {
        Self {
            id: 0,
            path: String::new(),
            volume: 1.0,
            gain_db: 0.0,
            ram: None,
        }
    }
}

/// One triggerable bin: the card, its name and hotkey, and the files it plays.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct BinConfig {
    pub id: u64,
    pub name: String,
    pub hotkey: Option<String>,
    pub sounds: Vec<SoundConfig>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct LibraryConfig {
    pub id: u64,
    pub name: String,
    pub bins: Vec<BinConfig>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LibrariesFile {
    pub version: u32,
    pub libraries: Vec<LibraryConfig>,
}

impl Default for LibrariesFile {
    fn default() -> Self {
        Self {
            version: LIBRARIES_VERSION,
            libraries: vec![LibraryConfig {
                id: 1,
                name: "Main".into(),
                bins: Vec::new(),
            }],
        }
    }
}

impl LibrariesFile {
    /// Canonical ids, names, ranges, an empty-bin sweep and a board-wide
    /// duplicate sweep. Returns the warnings worth showing (duplicate files that
    /// were dropped), so the load path can log them.
    pub fn normalize(&mut self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.version < LIBRARIES_VERSION {
            self.version = LIBRARIES_VERSION;
        }
        if self.libraries.is_empty() {
            self.libraries.push(LibraryConfig {
                id: 1,
                name: "Main".into(),
                bins: Vec::new(),
            });
        }

        // Unique, non-zero library ids and names.
        let mut seen_libraries = HashSet::new();
        let mut next_library = 1u64;
        for library in &mut self.libraries {
            if library.id == 0 || !seen_libraries.insert(library.id) {
                library.id = next_free_id(&seen_libraries, next_library);
                seen_libraries.insert(library.id);
            }
            next_library = next_library.max(library.id.saturating_add(1));
            if library.name.trim().is_empty() {
                library.name = format!("Library {}", library.id);
            }
        }

        normalise_bin_ids(self);
        normalise_sound_ids(self);
        normalise_bin_fields(self);
        drop_duplicate_paths(self, &mut warnings);
        // A duplicate sweep can empty a bin (every file was a duplicate).
        for library in &mut self.libraries {
            library.bins.retain(|bin| !bin.sounds.is_empty());
        }
        warnings
    }
}

/// Bins key their card, hotkey and undo entry: ids are globally unique and never
/// zero. The first generated id is 1, matching `App::next_bin_id`.
fn normalise_bin_ids(file: &mut LibrariesFile) {
    let mut max_bin = 0u64;
    for library in &file.libraries {
        for bin in &library.bins {
            max_bin = max_bin.max(bin.id);
        }
    }
    let mut next_bin = max_bin.saturating_add(1);
    let mut seen = HashSet::new();
    for library in &mut file.libraries {
        for bin in &mut library.bins {
            if bin.id == 0 || !seen.insert(bin.id) {
                bin.id = next_free_id(&seen, next_bin);
                seen.insert(bin.id);
                next_bin = next_bin.max(bin.id.saturating_add(1));
            }
        }
    }
}

/// Members key playback, locks and undo, so they are globally unique too, in
/// their own id space (a bin and its single member may share a number).
fn normalise_sound_ids(file: &mut LibrariesFile) {
    let mut max_sound = 0u64;
    for library in &file.libraries {
        for bin in &library.bins {
            for sound in &bin.sounds {
                max_sound = max_sound.max(sound.id);
            }
        }
    }
    let mut next_sound = max_sound.saturating_add(1);
    let mut seen = HashSet::new();
    for library in &mut file.libraries {
        for bin in &mut library.bins {
            for sound in &mut bin.sounds {
                if sound.id == 0 || !seen.insert(sound.id) {
                    // Same saturation rule as the library ids: a hand-edited
                    // `u64::MAX` plus a duplicate must not overflow the counter.
                    sound.id = next_free_id(&seen, next_sound);
                    seen.insert(sound.id);
                    next_sound = next_sound.max(sound.id.saturating_add(1));
                }
            }
        }
    }
}

/// Names and ranges. Blank paths are dropped here because a member with no path
/// can never play (the file itself is never created or moved).
fn normalise_bin_fields(file: &mut LibrariesFile) {
    for library in &mut file.libraries {
        for bin in &mut library.bins {
            if bin.name.trim().is_empty() {
                bin.name = format!("Bin {}", bin.id);
            }
            bin.sounds.retain(|sound| !sound.path.trim().is_empty());
            for sound in &mut bin.sounds {
                sound.volume = finite_or(sound.volume, 1.0).clamp(0.0, 1.0);
                // The trim range lives with the engine (FR-5.3.17); a file
                // written before the range shrank loads at the new floor.
                sound.gain_db = clamp_gain_db(sound.gain_db);
            }
        }
    }
}

/// A file may appear only once on the whole board (FR-5.3.2). Comparison is on
/// the *stored string*, not the filesystem: a load must never canonicalise over
/// a network share, and the same normalised form is what the bundle check reads.
fn drop_duplicate_paths(file: &mut LibrariesFile, warnings: &mut Vec<String>) {
    let mut claimed = HashSet::new();
    let mut dropped = 0usize;
    for library in &mut file.libraries {
        for bin in &mut library.bins {
            let before = bin.sounds.len();
            bin.sounds
                .retain(|sound| claimed.insert(normalised_path(&sound.path)));
            dropped += before - bin.sounds.len();
        }
    }
    if dropped > 0 {
        warnings.push(format!(
            "Dropped {dropped} duplicate sound{} from libraries.json",
            if dropped == 1 { "" } else { "s" }
        ));
    }
}

/// Duplicate-detection key for a stored path: trimmed, forward slashes, lower
/// case, because Windows paths compare case-insensitively.
pub fn normalised_path(path: &str) -> String {
    path.trim().replace('\\', "/").to_lowercase()
}

/// The v2 file shape: one file per card. Kept only so a 0.6.0 file upgrades.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct LibrariesFileV2 {
    version: u32,
    libraries: Vec<LibraryV2>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct LibraryV2 {
    id: u64,
    name: String,
    sounds: Vec<SoundV2>,
}

#[derive(Debug, Deserialize)]
#[serde(default)]
struct SoundV2 {
    id: u64,
    name: String,
    path: String,
    hotkey: Option<String>,
    volume: f32,
    gain_db: f32,
    ram: Option<bool>,
}

impl Default for SoundV2 {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            path: String::new(),
            hotkey: None,
            volume: 1.0,
            gain_db: 0.0,
            ram: None,
        }
    }
}

/// Parse the libraries file at whatever version it is, upgrading v2 in memory.
///
/// This is mandatory, not a nicety: every config struct is container-
/// `#[serde(default)]` and serde ignores unknown fields, so a v2 document would
/// deserialise into a v3 file with no bins — an empty board, silently.
pub fn parse_libraries_text(text: &str) -> Result<LibrariesFile, String> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|err| err.to_string())?;
    parse_libraries_value(&value)
}

/// The same rule for a bundle's `libraries` member, which is already parsed.
pub fn parse_libraries_value(value: &serde_json::Value) -> Result<LibrariesFile, String> {
    let version = value
        .get("version")
        .and_then(|version| version.as_u64())
        .unwrap_or(0);
    // A file without a version stamp is judged by shape: only v3 libraries carry
    // `bins`. Every library is inspected, not just the first: one empty tab at
    // the front (it has no `bins` key) must not make a whole v3 board look v2,
    // because the v2 upgrade would then produce no bins and `normalize()` would
    // keep the tabs empty — the board wiped, silently.
    let looks_v3 = value
        .get("libraries")
        .and_then(|libraries| libraries.as_array())
        .map(|libraries| {
            libraries
                .iter()
                .any(|library| library.get("bins").is_some())
        })
        .unwrap_or(false);

    if version >= LIBRARIES_VERSION as u64 || (version == 0 && looks_v3) {
        serde_json::from_value(value.clone()).map_err(|err| err.to_string())
    } else {
        let old: LibrariesFileV2 =
            serde_json::from_value(value.clone()).map_err(|err| err.to_string())?;
        Ok(upgrade_v2(old))
    }
}

/// v2 → v3: every old card becomes a one-file bin that keeps its id, name and
/// hotkey; the file keeps its id, path, volume, trim and RAM flag.
fn upgrade_v2(old: LibrariesFileV2) -> LibrariesFile {
    LibrariesFile {
        version: LIBRARIES_VERSION,
        libraries: old
            .libraries
            .into_iter()
            .map(|library| LibraryConfig {
                id: library.id,
                name: library.name,
                bins: library
                    .sounds
                    .into_iter()
                    .map(|sound| BinConfig {
                        id: sound.id,
                        name: sound.name,
                        hotkey: sound.hotkey,
                        sounds: vec![SoundConfig {
                            id: sound.id,
                            path: sound.path,
                            volume: sound.volume,
                            gain_db: sound.gain_db,
                            ram: sound.ram,
                        }],
                    })
                    .collect(),
            })
            .collect(),
    }
}

pub struct Loaded {
    pub settings: Settings,
    pub libraries: Vec<LibraryConfig>,
    pub warnings: Vec<String>,
}

fn dir_of(base: &Path) -> std::path::PathBuf {
    base.join("config")
}

pub fn settings_path(base: &Path) -> std::path::PathBuf {
    dir_of(base).join("settings.json")
}

pub fn libraries_path(base: &Path) -> std::path::PathBuf {
    dir_of(base).join("libraries.json")
}

/// Load both files, importing the legacy single config on first run.
pub fn load(base: &Path) -> Loaded {
    let settings_file = settings_path(base);
    let libraries_file = libraries_path(base);
    let legacy = base.join(crate::model::CONFIG_FILE);
    let mut warnings = Vec::new();
    let configs: [&Path; 2] = [settings_file.as_path(), libraries_file.as_path()];

    // Import only when neither new file exists. A half-written config (say
    // libraries.json beside a missing settings.json) is recovered from its
    // sidecars and defaults; it must never be overwritten by the legacy import.
    if legacy.exists() && !(settings_file.exists() || libraries_file.exists()) {
        if let Some(loaded) = migrate::import(base, &mut warnings) {
            io::sweep_tmp(&configs);
            // `import` returns its own warnings inside `loaded`.
            return loaded;
        }
    }

    let mut settings: Settings = io::load_json(&settings_file, "settings.json", &mut warnings);
    // Version-aware: a 0.6.0 (v2) file upgrades in memory instead of parsing as
    // an empty board (see `parse_libraries_text`).
    let mut libraries: LibrariesFile = io::load_with(
        &libraries_file,
        "libraries.json",
        &mut warnings,
        parse_libraries_text,
    );

    settings.normalize();
    warnings.extend(libraries.normalize());
    fix_active_library(&mut settings, &libraries.libraries);

    io::sweep_tmp(&configs);

    Loaded {
        settings,
        libraries: libraries.libraries,
        warnings,
    }
}

pub fn save_settings(path: &Path, settings: &Settings) -> anyhow::Result<()> {
    io::write_json_atomic(path, &serialize_settings(settings)?)
}

pub fn save_libraries(path: &Path, libraries: &[LibraryConfig]) -> anyhow::Result<()> {
    io::write_json_atomic(path, &serialize_libraries(libraries)?)
}

pub fn serialize_settings(settings: &Settings) -> anyhow::Result<String> {
    Ok(serde_json::to_string_pretty(settings)?)
}

/// The libraries file exactly as it is written. Borrowing the tabs keeps one
/// serialization path for the fingerprint and the write, with no `to_vec()`.
/// Field order must match [`LibrariesFile`] so the bytes are identical.
#[derive(Serialize)]
pub(crate) struct LibrariesRef<'a> {
    version: u32,
    libraries: &'a [LibraryConfig],
}

impl<'a> LibrariesRef<'a> {
    pub(crate) fn new(libraries: &'a [LibraryConfig]) -> Self {
        Self {
            version: LIBRARIES_VERSION,
            libraries,
        }
    }
}

pub fn serialize_libraries(libraries: &[LibraryConfig]) -> anyhow::Result<String> {
    Ok(serde_json::to_string_pretty(&LibrariesRef::new(libraries))?)
}

/// Keep `active_library` on a real tab. The config load and an imported bundle
/// both go through this one rule.
pub fn fix_active_library(settings: &mut Settings, libraries: &[LibraryConfig]) {
    let ids: Vec<u64> = libraries.iter().map(|library| library.id).collect();
    settings.clamp_active_library(&ids);
}

/// Fresh scratch directory for one storage test, keyed by test name.
#[cfg(test)]
pub fn test_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("sounddeck-store-{}-{}", std::process::id(), name));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;

    fn temp_base(name: &str) -> PathBuf {
        test_dir(name)
    }

    fn sound(id: u64, name: &str) -> SoundConfig {
        SoundConfig {
            id,
            path: format!("audio/{name}.wav"),
            volume: 1.0,
            gain_db: 0.0,
            ram: None,
        }
    }

    fn bin(id: u64, name: &str, sounds: Vec<SoundConfig>) -> BinConfig {
        BinConfig {
            id,
            name: name.into(),
            hotkey: None,
            sounds,
        }
    }

    #[test]
    fn roundtrip_settings_and_libraries() {
        let base = temp_base("roundtrip");
        let settings = Settings {
            active_library: 2,
            master_gain_db: 3.5,
            animate_ui: false,
            loop_enabled: true,
            loop_path: Some("C:\\loops\\rain.flac".to_string()),
            loop_volume: 0.42,
            loop_on_monitor: false,
            loop_on_cable: true,
            minimize_to_tray: true,
            show_gain_slider: false,
            ..Settings::default()
        };

        let libraries = vec![
            LibraryConfig {
                id: 1,
                name: "Main".into(),
                bins: vec![bin(1, "airhorn", vec![sound(1, "airhorn")])],
            },
            LibraryConfig {
                id: 2,
                name: "Voices".into(),
                bins: vec![bin(
                    2,
                    "hello",
                    vec![SoundConfig {
                        gain_db: -6.5,
                        ..sound(2, "hello")
                    }],
                )],
            },
        ];

        save_settings(&settings_path(&base), &settings).unwrap();
        save_libraries(&libraries_path(&base), &libraries).unwrap();

        let loaded = load(&base);
        assert_eq!(loaded.settings.active_library, 2);
        assert_eq!(loaded.settings.master_gain_db, 3.5);
        assert!(!loaded.settings.animate_ui);
        assert!(loaded.settings.loop_enabled);
        assert_eq!(
            loaded.settings.loop_path.as_deref(),
            Some("C:\\loops\\rain.flac")
        );
        assert!((loaded.settings.loop_volume - 0.42).abs() < 1e-6);
        assert!(!loaded.settings.loop_on_monitor);
        assert!(loaded.settings.loop_on_cable);
        assert!(loaded.settings.minimize_to_tray);
        assert!(!loaded.settings.show_gain_slider);
        assert_eq!(loaded.libraries.len(), 2);
        assert_eq!(loaded.libraries[1].bins[0].name, "hello");
        assert!((loaded.libraries[1].bins[0].sounds[0].gain_db + 6.5).abs() < 1e-6);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    }

    /// The fingerprint and the write share one serializer; its bytes must stay
    /// identical to the owned `LibrariesFile` form readers already expect.
    #[test]
    fn libraries_serialize_to_the_owned_file_form() {
        let libraries = vec![LibraryConfig {
            id: 3,
            name: "Voices".into(),
            bins: vec![bin(9, "hello", vec![sound(9, "hello")])],
        }];
        let owned = LibrariesFile {
            version: LIBRARIES_VERSION,
            libraries: libraries.clone(),
        };
        assert_eq!(
            serialize_libraries(&libraries).unwrap(),
            serde_json::to_string_pretty(&owned).unwrap()
        );
    }

    /// The trap this codebase keeps hitting: every struct is container-
    /// `#[serde(default)]` and serde ignores unknown fields, so a 0.6.0 (v2)
    /// document deserialises into a v3 file with no bins. The version check has
    /// to happen before the shape.
    #[test]
    fn a_v2_file_upgrades_to_one_file_bins() {
        let text = json!({
            "version": 2,
            "libraries": [{
                "id": 1,
                "name": "Main",
                "sounds": [
                    { "id": 7, "name": "Airhorn", "path": "audio/airhorn.wav",
                      "hotkey": "Alt+1", "volume": 0.8, "gain_db": 2.5, "ram": true },
                    { "id": 8, "name": "Hello", "path": "audio/hello.wav",
                      "hotkey": null, "volume": 1.0, "gain_db": 0.0, "ram": null }
                ]
            }]
        })
        .to_string();

        let mut file = parse_libraries_text(&text).expect("v2 parses");
        file.normalize();
        assert_eq!(file.version, LIBRARIES_VERSION);
        assert_eq!(file.libraries[0].bins.len(), 2);
        let first = &file.libraries[0].bins[0];
        assert_eq!(first.id, 7);
        assert_eq!(first.name, "Airhorn");
        assert_eq!(first.hotkey.as_deref(), Some("Alt+1"));
        assert_eq!(first.sounds.len(), 1);
        assert_eq!(first.sounds[0].id, 7);
        assert_eq!(first.sounds[0].path, "audio/airhorn.wav");
        assert!((first.sounds[0].volume - 0.8).abs() < 1e-6);
        assert!((first.sounds[0].gain_db - 2.5).abs() < 1e-6);
        assert_eq!(first.sounds[0].ram, Some(true));
    }

    /// A hand-written file with no stamp is judged by shape: only v3 libraries
    /// carry `bins`.
    #[test]
    fn a_v2_file_without_a_version_stamp_still_upgrades() {
        let text = json!({
            "libraries": [{
                "id": 1,
                "name": "Main",
                "sounds": [{ "id": 3, "name": "Old", "path": "audio/old.wav" }]
            }]
        })
        .to_string();
        let file = parse_libraries_text(&text).expect("shape decides");
        assert_eq!(file.libraries[0].bins[0].sounds[0].id, 3);
    }

    /// An unstamped v3 board whose first tab is empty (no `bins` key at all)
    /// must still be read as v3. Judging by the first library alone sent it down
    /// the v2 upgrade, which produced no bins: the board was wiped silently.
    #[test]
    fn an_unstamped_v3_file_with_an_empty_first_tab_should_keep_later_bins() {
        let text = json!({
            "libraries": [
                { "id": 1, "name": "Empty" },
                { "id": 2, "name": "Main", "bins": [{
                    "id": 4, "name": "Laughs", "hotkey": "Ctrl+1",
                    "sounds": [{ "id": 4, "path": "audio/a.wav" }]
                }] }
            ]
        })
        .to_string();

        let mut file = parse_libraries_text(&text).expect("shape decides");
        file.normalize();

        assert_eq!(file.version, LIBRARIES_VERSION);
        assert_eq!(file.libraries.len(), 2);
        assert_eq!(
            file.libraries[1].bins[0].name, "Laughs",
            "the later tab's bins survived the shape check"
        );
        assert_eq!(file.libraries[1].bins[0].sounds[0].path, "audio/a.wav");
    }

    #[test]
    fn a_v3_file_keeps_its_bins() {
        let text = json!({
            "version": 3,
            "libraries": [{
                "id": 1,
                "name": "Main",
                "bins": [{
                    "id": 4, "name": "Laughs", "hotkey": "Ctrl+1",
                    "sounds": [
                        { "id": 4, "path": "audio/a.wav" },
                        { "id": 9, "path": "audio/b.wav", "ram": false }
                    ]
                }]
            }]
        })
        .to_string();
        let file = parse_libraries_text(&text).expect("v3 parses");
        assert_eq!(file.libraries[0].bins[0].sounds.len(), 2);
        assert_eq!(file.libraries[0].bins[0].hotkey.as_deref(), Some("Ctrl+1"));
    }

    #[test]
    fn duplicate_paths_are_dropped_board_wide() {
        let mut file = LibrariesFile {
            version: LIBRARIES_VERSION,
            libraries: vec![LibraryConfig {
                id: 1,
                name: "Main".into(),
                bins: vec![
                    bin(1, "one", vec![sound(1, "a")]),
                    bin(2, "two", vec![sound(2, "A")]),
                ],
            }],
        };
        // `audio/a.wav` and `audio/A.wav` are the same file on Windows.
        file.libraries[0].bins[1].sounds[0].path = "audio/A.wav".into();
        let warnings = file.normalize();
        assert_eq!(
            file.libraries[0].bins.len(),
            1,
            "the bin emptied by the duplicate sweep is dropped"
        );
        assert_eq!(file.libraries[0].bins[0].name, "one");
        assert!(warnings.iter().any(|line| line.contains("duplicate")));
    }

    #[test]
    fn empty_bins_and_blank_paths_are_dropped() {
        let mut file = LibrariesFile {
            version: LIBRARIES_VERSION,
            libraries: vec![LibraryConfig {
                id: 1,
                name: "Main".into(),
                bins: vec![
                    bin(1, "empty", Vec::new()),
                    bin(2, "blank", vec![SoundConfig::default()]),
                ],
            }],
        };
        file.normalize();
        assert!(file.libraries[0].bins.is_empty());
    }

    #[test]
    fn loop_outputs_default_to_on_for_old_files() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert!(settings.loop_on_monitor);
        assert!(settings.loop_on_cable);
        assert!(!settings.minimize_to_tray);
        assert!(settings.show_gain_slider);
        assert!(
            !settings.cycle_tabs_ctrl_tab,
            "Ctrl+Tab stays opt-in for old files"
        );
    }

    #[test]
    fn loop_settings_normalize() {
        let mut settings = Settings::default();
        assert!(!settings.loop_enabled);
        assert!(settings.loop_path.is_none());

        settings.loop_path = Some("   ".into());
        settings.normalize();
        assert!(settings.loop_path.is_none());

        settings.loop_path = Some(" C:\\loops\\rain.mp3 ".into());
        settings.normalize();
        assert_eq!(settings.loop_path.as_deref(), Some("C:\\loops\\rain.mp3"));

        // Disabling the feature keeps the path.
        settings.loop_enabled = false;
        settings.normalize();
        assert_eq!(settings.loop_path.as_deref(), Some("C:\\loops\\rain.mp3"));

        settings.loop_volume = 2.5;
        settings.normalize();
        assert!((settings.loop_volume - 1.0).abs() < 1e-6);
        settings.loop_volume = -1.0;
        settings.normalize();
        assert_eq!(settings.loop_volume, 0.0);
    }

    /// Device ids and names are hand-editable: a padded silent label must still
    /// match the sentinel, or the silenced slot resolves to a real device again.
    #[test]
    fn device_fields_should_be_trimmed_when_a_file_is_hand_edited() {
        let mut settings = Settings {
            monitor_device: Some(" dev-a ".into()),
            cable_device: Some("   ".into()),
            monitor_name: Some(" None (silent) ".into()),
            cable_name: Some(" Cable ".into()),
            ..Settings::default()
        };
        settings.normalize();

        assert_eq!(settings.monitor_device.as_deref(), Some("dev-a"));
        assert_eq!(settings.cable_device, None, "a blank id is unset");
        assert_eq!(
            settings.monitor_name.as_deref(),
            Some("None (silent)"),
            "the silent label must survive a stray space"
        );
        assert_eq!(settings.cable_name.as_deref(), Some("Cable"));
    }

    /// The settings shape is fixed, so a stamp from a newer build is overwritten
    /// rather than written back: v2 content labelled with a newer version would
    /// mislead every future reader.
    #[test]
    fn a_newer_settings_stamp_should_be_written_back_as_the_current_one() {
        let mut settings = Settings {
            version: SETTINGS_VERSION + 7,
            ..Settings::default()
        };
        settings.normalize();
        assert_eq!(settings.version, SETTINGS_VERSION);
    }

    #[test]
    fn the_ram_budget_defaults_and_clamps_on_load() {
        let mut settings = Settings::default();
        assert_eq!(settings.ram_budget_mb, crate::model::RAM_BUDGET_DEFAULT_MB);

        settings.ram_budget_mb = 0;
        settings.normalize();
        assert_eq!(settings.ram_budget_mb, crate::model::RAM_BUDGET_MIN_MB);

        settings.ram_budget_mb = 99_999;
        settings.normalize();
        assert_eq!(settings.ram_budget_mb, crate::model::RAM_BUDGET_MAX_MB);

        // A value inside the range is kept as written.
        settings.ram_budget_mb = 64;
        settings.normalize();
        assert_eq!(settings.ram_budget_mb, 64);
    }

    /// Recovery is version-aware too: a `.bak` written by 0.6.0 upgrades through
    /// the same parser as the main file.
    #[test]
    fn a_v2_backup_recovers_and_upgrades() {
        let base = temp_base("v2-bak");
        fs::create_dir_all(base.join("config")).unwrap();
        let main = libraries_path(&base);
        let bak = io::sidecar(&main, "bak");
        fs::write(
            &bak,
            json!({
                "version": 2,
                "libraries": [{
                    "id": 1,
                    "name": "Main",
                    "sounds": [{ "id": 5, "name": "Kept", "path": "audio/kept.wav" }]
                }]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(&main, "{ broken").unwrap();

        let loaded = load(&base);
        assert_eq!(loaded.libraries[0].bins.len(), 1);
        assert_eq!(loaded.libraries[0].bins[0].name, "Kept");
        assert_eq!(loaded.libraries[0].bins[0].sounds[0].id, 5);
    }

    /// The 0.6.0 → 0.7.0 gate, end to end: a real v2 config on disk loads as
    /// one-file bins with no warnings and no lost hotkeys.
    #[test]
    fn a_real_v2_config_loads_as_bins() {
        let base = temp_base("v2-load");
        fs::create_dir_all(base.join("config")).unwrap();
        fs::write(
            libraries_path(&base),
            json!({
                "version": 2,
                "libraries": [
                    { "id": 1, "name": "Main", "sounds": [
                        { "id": 4, "name": "Airhorn", "path": "audio/airhorn.wav",
                          "hotkey": "Ctrl+1", "volume": 0.8, "gain_db": -3.0, "ram": true },
                        { "id": 9, "name": "Hello", "path": "audio/hello.wav",
                          "hotkey": null, "volume": 1.0, "gain_db": 0.0, "ram": null }
                    ] },
                    { "id": 2, "name": "Voices", "sounds": [] }
                ]
            })
            .to_string(),
        )
        .unwrap();
        fs::write(settings_path(&base), "{}").unwrap();

        let loaded = load(&base);
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
        assert_eq!(loaded.libraries.len(), 2);
        let bins = &loaded.libraries[0].bins;
        assert_eq!(bins.len(), 2);
        assert_eq!(bins[0].name, "Airhorn");
        assert_eq!(bins[0].hotkey.as_deref(), Some("Ctrl+1"));
        assert_eq!(bins[0].sounds[0].path, "audio/airhorn.wav");
        assert_eq!(bins[0].sounds[0].ram, Some(true));
        assert!((bins[0].sounds[0].gain_db + 3.0).abs() < 1e-6);
        assert_eq!(bins[1].name, "Hello");
        assert!(bins[1].hotkey.is_none());

        // The next save writes v3 (the `.bak` keeps the 0.6.0 file).
        save_libraries(&libraries_path(&base), &loaded.libraries).unwrap();
        let text = fs::read_to_string(libraries_path(&base)).unwrap();
        assert!(text.contains("\"version\": 3"));
        assert!(text.contains("\"bins\""));
    }

    #[test]
    fn migrates_legacy_single_file() {
        let base = temp_base("migrate");
        let legacy = json!({
            "version": 1,
            "sounds": [
                { "id": 7, "name": "Airhorn", "path": "audio/airhorn.wav", "hotkey": "Alt+1", "volume": 0.8, "ram": true, "library_id": 1 },
                { "id": 8, "name": "Hello", "path": "audio/hello.wav", "hotkey": null, "volume": 1.0, "ram": null, "library_id": 99 }
            ],
            "libraries": [ { "id": 1, "name": "Main" }, { "id": 2, "name": "Voices" } ],
            "active_library": 2,
            "monitor_device": "dev-a",
            "cable_device": "dev-b",
            "monitor_name": "Headphones",
            "cable_name": "Cable",
            "monitor_volume": 0.8,
            "cable_volume": 0.6,
            "master_gain_db": 2.0,
            "link_volumes": false,
            "preload_hotkey_sounds": true,
            "theme": "macchiato",
            "layout": "list",
            "window_size": [1000.0, 700.0],
            "next_id": 9
        });
        fs::write(base.join(crate::model::CONFIG_FILE), legacy.to_string()).unwrap();

        let loaded = load(&base);
        assert_eq!(loaded.libraries.len(), 2);
        // Library 99 does not exist, so Hello joins the first tab.
        assert_eq!(loaded.libraries[0].bins.len(), 2);
        assert_eq!(loaded.libraries[1].bins.len(), 0);
        assert_eq!(loaded.settings.active_library, 2);
        assert_eq!(loaded.settings.theme, "macchiato");
        assert_eq!(loaded.settings.layout, Layout::List);
        assert!(!loaded.settings.link_volumes);

        assert!(settings_path(&base).exists());
        assert!(libraries_path(&base).exists());
        assert!(!base.join(crate::model::CONFIG_FILE).exists());
        assert!(base.join("sounddeck.v1.json.bak").exists());

        // Re-loading uses the new files, not the backup.
        let again = load(&base);
        assert_eq!(again.libraries[0].bins.len(), 2);
    }

    /// A legacy file beside a half-existing board is not imported: the board is
    /// the newer data and the import would have rotated it away.
    #[test]
    fn a_legacy_file_beside_an_existing_libraries_file_is_not_imported() {
        let base = temp_base("migrate-alongside");
        fs::write(
            base.join(crate::model::CONFIG_FILE),
            json!({
                "version": 1,
                "sounds": [{
                    "id": 7, "name": "Legacy", "path": "audio/legacy.wav",
                    "hotkey": null, "volume": 1.0, "ram": null, "library_id": 1
                }],
                "libraries": [ { "id": 1, "name": "Main" } ],
                "theme": "macchiato",
            })
            .to_string(),
        )
        .unwrap();
        save_libraries(
            &libraries_path(&base),
            &[LibraryConfig {
                id: 1,
                name: "Main".into(),
                bins: vec![bin(1, "kept", vec![sound(1, "kept")])],
            }],
        )
        .unwrap();

        let loaded = load(&base);

        assert_eq!(loaded.libraries[0].bins.len(), 1);
        assert_eq!(loaded.libraries[0].bins[0].name, "kept");
        // settings.json did not exist, so it comes from defaults, not the import.
        assert!(
            !settings_path(&base).exists(),
            "an import would have written settings.json over the board"
        );
        assert_eq!(
            loaded.settings.theme,
            Settings::default().theme,
            "the legacy theme must not be imported"
        );
        // The legacy file is left for a user who still wants it.
        assert!(base.join(crate::model::CONFIG_FILE).exists());
        assert!(!base.join("sounddeck.v1.json.bak").exists());
    }

    #[test]
    fn restores_from_backup_when_main_is_corrupt() {
        let base = temp_base("bak");
        let first = vec![LibraryConfig {
            id: 1,
            name: "Main".into(),
            bins: vec![bin(1, "first", vec![sound(1, "first")])],
        }];
        let second = vec![LibraryConfig {
            id: 1,
            name: "Main".into(),
            bins: vec![bin(2, "second", vec![sound(2, "second")])],
        }];
        save_libraries(&libraries_path(&base), &first).unwrap();
        save_libraries(&libraries_path(&base), &second).unwrap();

        fs::write(libraries_path(&base), "{ broken").unwrap();

        let loaded = load(&base);
        assert_eq!(loaded.libraries[0].bins[0].name, "first");
        assert!(libraries_path(&base)
            .with_file_name("libraries.json.corrupt")
            .exists());
        assert!(loaded.warnings.iter().any(|w| w.contains("restored")));
    }

    #[test]
    fn promotes_tmp_after_interrupted_save() {
        let base = temp_base("tmp");
        let libraries = vec![LibraryConfig {
            id: 1,
            name: "Main".into(),
            bins: vec![bin(3, "three", vec![sound(3, "three")])],
        }];
        save_libraries(&libraries_path(&base), &libraries).unwrap();
        let main = libraries_path(&base);
        let tmp = io::sidecar(&main, "tmp");
        fs::copy(&main, &tmp).unwrap();
        fs::remove_file(&main).unwrap();

        let loaded = load(&base);
        assert_eq!(loaded.libraries[0].bins[0].name, "three");
        assert!(main.exists());
        assert!(!tmp.exists());
    }

    #[test]
    fn tolerates_bom_and_keeps_one_backup() {
        let base = temp_base("bom");
        let settings = Settings {
            master_gain_db: 1.0,
            ..Settings::default()
        };
        let json = format!(
            "\u{feff}{}",
            serde_json::to_string_pretty(&settings).unwrap()
        );
        fs::create_dir_all(base.join("config")).unwrap();
        fs::write(settings_path(&base), json).unwrap();

        let loaded = load(&base);
        assert_eq!(loaded.settings.master_gain_db, 1.0);
        let tmp = settings_path(&base).with_file_name("settings.json.tmp");
        assert!(!tmp.exists());
    }

    #[test]
    fn normalizes_duplicate_ids_and_empty_names() {
        let mut file = LibrariesFile {
            version: 1,
            libraries: vec![
                LibraryConfig {
                    id: 0,
                    name: String::new(),
                    bins: vec![
                        BinConfig {
                            id: 0,
                            name: String::new(),
                            hotkey: None,
                            sounds: vec![sound(0, "first"), sound(0, "second")],
                        },
                        BinConfig {
                            id: 0,
                            name: "dup".into(),
                            hotkey: None,
                            sounds: vec![sound(0, "third")],
                        },
                    ],
                },
                LibraryConfig {
                    id: 0,
                    name: "Second".into(),
                    bins: Vec::new(),
                },
            ],
        };
        file.normalize();

        assert_eq!(file.libraries.len(), 2);
        assert_ne!(file.libraries[0].id, file.libraries[1].id);
        let bins = &file.libraries[0].bins;
        assert_eq!(bins.len(), 2);
        assert_ne!(bins[0].id, bins[1].id);
        assert_ne!(bins[0].sounds[0].id, bins[0].sounds[1].id);
        assert!(!file.libraries[0].name.is_empty());
        assert!(!bins[0].name.is_empty());
    }

    /// The trim is a member field like any other: defaulted on old files, clamped
    /// on load, and written back through the same struct serde already handles.
    #[test]
    fn a_sound_trim_defaults_to_unity_and_clamps_on_load() {
        let old: SoundConfig =
            serde_json::from_str("{\"id\": 1, \"path\": \"a.wav\", \"volume\": 0.5}").unwrap();
        assert_eq!(old.gain_db, 0.0, "a file from before the feature is unity");

        let mut file = LibrariesFile {
            version: LIBRARIES_VERSION,
            libraries: vec![LibraryConfig {
                id: 1,
                name: "Main".into(),
                bins: vec![bin(
                    1,
                    "loudness",
                    vec![
                        SoundConfig {
                            gain_db: 30.0,
                            ..sound(1, "loud")
                        },
                        SoundConfig {
                            gain_db: -90.0,
                            ..sound(2, "quiet")
                        },
                        SoundConfig {
                            gain_db: -20.0,
                            ..sound(3, "old-floor")
                        },
                        SoundConfig {
                            gain_db: f32::NAN,
                            ..sound(4, "nan")
                        },
                        SoundConfig {
                            gain_db: -7.5,
                            ..sound(5, "kept")
                        },
                    ],
                )],
            }],
        };
        file.normalize();

        let sounds = &file.libraries[0].bins[0].sounds;
        assert_eq!(sounds[0].gain_db, 12.0);
        assert_eq!(sounds[1].gain_db, -12.0, "the floor is -12 dB now");
        assert_eq!(
            sounds[2].gain_db, -12.0,
            "a trim stored under the old -24 dB floor loads at the new one"
        );
        assert_eq!(sounds[3].gain_db, 0.0, "a hand-edited NaN becomes unity");
        assert_eq!(sounds[4].gain_db, -7.5, "an in-range trim survives");
    }

    #[test]
    fn generated_sound_ids_should_start_at_one() {
        // Member ids are generated in document order and share their own space:
        // an empty board must not start at 2.
        let mut file = LibrariesFile::default();
        file.libraries[0].bins.push(BinConfig {
            id: 0,
            name: "empty".into(),
            hotkey: None,
            sounds: vec![sound(0, "a"), sound(0, "b")],
        });
        file.normalize();

        let bin = &file.libraries[0].bins[0];
        assert_eq!(bin.id, 1);
        assert_eq!(bin.sounds[0].id, 1);
        assert_eq!(bin.sounds[1].id, 2, "member ids have their own counter");
    }

    #[test]
    fn generated_sound_ids_should_stay_above_existing_ones() {
        let mut file = LibrariesFile {
            version: LIBRARIES_VERSION,
            libraries: vec![
                LibraryConfig {
                    id: 1,
                    name: "Main".into(),
                    bins: vec![bin(4, "four", vec![sound(4, "four"), sound(0, "five")])],
                },
                LibraryConfig {
                    id: 2,
                    name: "Other".into(),
                    bins: vec![bin(5, "dup", vec![sound(4, "dup")])],
                },
            ],
        };
        file.normalize();

        assert_eq!(file.libraries[0].bins[0].sounds[0].id, 4);
        assert_eq!(file.libraries[0].bins[0].sounds[1].id, 5);
        assert_eq!(file.libraries[1].bins[0].sounds[0].id, 6);
        // Bins have their own space: the ids above are 4 and 5 and stay.
        assert_eq!(file.libraries[0].bins[0].id, 4);
        assert_eq!(file.libraries[1].bins[0].id, 5);
    }

    #[test]
    fn generated_library_ids_should_saturate_on_a_hostile_max_id() {
        // `u64::MAX` from a hand-edited file used to overflow `id + 1` (a debug
        // panic) and to spin the "next free id" search.
        let mut file = LibrariesFile {
            version: LIBRARIES_VERSION,
            libraries: vec![
                LibraryConfig {
                    id: u64::MAX,
                    name: "Max".into(),
                    bins: Vec::new(),
                },
                LibraryConfig {
                    id: 0,
                    name: "Zero".into(),
                    bins: Vec::new(),
                },
                LibraryConfig {
                    id: u64::MAX,
                    name: "Dup".into(),
                    bins: Vec::new(),
                },
            ],
        };
        file.normalize();

        assert_eq!(file.libraries[0].id, u64::MAX);
        assert_eq!(
            file.libraries[1].id, 1,
            "the search falls back to the low ids"
        );
        assert_eq!(file.libraries[2].id, 2);
    }

    #[test]
    fn hostile_sound_ids_should_normalize_unique_when_counter_saturates() {
        // A hand-edited file with `u64::MAX` plus duplicates and zeros: the old
        // `next_sound += 1` assigned a duplicate and then overflowed (debug
        // panic on user data). Ids must come out unique and never wrap.
        let mut file = LibrariesFile {
            version: LIBRARIES_VERSION,
            libraries: vec![
                LibraryConfig {
                    id: 1,
                    name: "Main".into(),
                    bins: vec![bin(
                        1,
                        "one",
                        vec![
                            sound(u64::MAX, "max"),
                            sound(0, "zero"),
                            sound(u64::MAX, "dup"),
                        ],
                    )],
                },
                LibraryConfig {
                    id: 2,
                    name: "Other".into(),
                    bins: vec![bin(2, "two", vec![sound(0, "other"), sound(1, "one")])],
                },
            ],
        };
        file.normalize();

        let ids: Vec<u64> = file
            .libraries
            .iter()
            .flat_map(|library| library.bins.iter())
            .flat_map(|bin| bin.sounds.iter().map(|sound| sound.id))
            .collect();
        assert_eq!(ids.len(), 5);
        assert_eq!(ids[0], u64::MAX, "existing ids are preserved");
        assert!(!ids.contains(&0), "no member keeps the reserved zero id");
        let unique: std::collections::HashSet<u64> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len(), "ids collide: {ids:?}");
        assert!(
            ids.iter().filter(|id| **id != u64::MAX).all(|id| *id < 8),
            "the saturated counter falls back to the low ids: {ids:?}"
        );
    }

    #[test]
    fn empty_library_file_gets_main() {
        let mut file = LibrariesFile {
            version: 1,
            libraries: Vec::new(),
        };
        file.normalize();
        assert_eq!(file.libraries.len(), 1);
        assert_eq!(file.libraries[0].name, "Main");
    }

    /// Every field away from its default, so a reset has something to change.
    fn non_default_settings() -> Settings {
        Settings {
            version: SETTINGS_VERSION,
            active_library: 7,
            theme: "mocha".into(),
            layout: Layout::List,
            monitor_device: Some("mon-a".into()),
            cable_device: Some("cable-a".into()),
            monitor_name: Some("Headphones".into()),
            cable_name: Some("Cable".into()),
            monitor_volume: 0.5,
            cable_volume: 0.4,
            master_gain_db: 3.0,
            link_volumes: false,
            preload_hotkey_sounds: false,
            hotkeys_while_focused: true,
            ram_budget_mb: 64,
            loop_enabled: true,
            loop_path: Some("audio/rain.flac".into()),
            loop_volume: 0.6,
            loop_on_monitor: false,
            loop_on_cable: false,
            animate_ui: false,
            minimize_to_tray: true,
            show_gain_slider: false,
            cycle_tabs_ctrl_tab: true,
            show_ram_state: true,
            stop_all_hotkey_enabled: true,
            stop_all_hotkey: Some("Ctrl+Alt+S".into()),
        }
    }

    /// Fields with no settings page: they live on the board (devices, volumes,
    /// layout, active tab) or on the loop card, and only "Reset all settings"
    /// restores them.
    const BOARD_OWNED: &[&str] = &[
        "version",
        "active_library",
        "layout",
        "monitor_device",
        "cable_device",
        "monitor_name",
        "cable_name",
        "monitor_volume",
        "cable_volume",
        "master_gain_db",
        "link_volumes",
        "loop_volume",
    ];

    /// Fields with a control on a Settings page. Reset-all is the only reset now,
    /// so this list is the drift guard's other half: a field added to `Settings`
    /// must either get a row here or be board-owned.
    const SETTINGS_PAGE_FIELDS: &[&str] = &[
        "theme",
        "preload_hotkey_sounds",
        "hotkeys_while_focused",
        "ram_budget_mb",
        "loop_enabled",
        "loop_path",
        "loop_on_monitor",
        "loop_on_cable",
        "animate_ui",
        "minimize_to_tray",
        "show_gain_slider",
        "cycle_tabs_ctrl_tab",
        "show_ram_state",
        "stop_all_hotkey_enabled",
        "stop_all_hotkey",
    ];

    /// Drift guard: a settings field must be shown on a Settings page or be
    /// board-owned. A new field added to `Settings` and forgotten in both fails
    /// here with its own name; a stale name in either list fails too.
    #[test]
    fn every_settings_field_is_owned_by_a_control_or_the_board() {
        let all_keys: HashSet<String> = serde_json::from_str::<serde_json::Value>(
            &serialize_settings(&Settings::default()).unwrap(),
        )
        .unwrap()
        .as_object()
        .expect("settings serialize to an object")
        .keys()
        .cloned()
        .collect();

        let mut covered: HashSet<String> = HashSet::new();
        for key in BOARD_OWNED.iter().chain(SETTINGS_PAGE_FIELDS) {
            assert!(
                all_keys.contains(*key),
                "{key} is classified but is not a Settings field any more"
            );
            covered.insert((*key).to_string());
        }

        let missing: Vec<&String> = all_keys.difference(&covered).collect();
        assert!(
            missing.is_empty(),
            "settings fields have no Settings control and are not board-owned: {missing:?}"
        );
    }

    #[test]
    fn reset_all_should_equal_the_defaults() {
        let mut settings = non_default_settings();
        settings.reset_all();

        let mut expected = Settings::default();
        expected.normalize();
        assert_eq!(
            serialize_settings(&settings).unwrap(),
            serialize_settings(&expected).unwrap()
        );

        // The libraries file is a separate value: a settings reset has no path
        // to it, so its bytes stay exactly as they were (SPEC FR-5.9.12).
        let libraries = vec![LibraryConfig {
            id: 9,
            name: "Keep".into(),
            bins: vec![bin(9, "nine", vec![sound(9, "nine")])],
        }];
        let before = serialize_libraries(&libraries).unwrap();
        settings.reset_all();
        assert_eq!(serialize_libraries(&libraries).unwrap(), before);
    }

    #[test]
    fn active_library_clamps_to_an_existing_tab() {
        let mut settings = Settings {
            active_library: 99,
            ..Settings::default()
        };
        settings.clamp_active_library(&[4, 5]);
        assert_eq!(settings.active_library, 4);
        // A tab that exists is left alone, and an empty board keeps the value.
        settings.active_library = 5;
        settings.clamp_active_library(&[4, 5]);
        assert_eq!(settings.active_library, 5);
        settings.clamp_active_library(&[]);
        assert_eq!(settings.active_library, 5);
    }
}
