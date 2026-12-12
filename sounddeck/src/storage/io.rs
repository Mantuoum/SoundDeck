//! File-level helpers for the portable config folder.
//!
//! Config JSON files are written atomically and keep exactly one rolling backup:
//! `name.json` -> `name.json.bak`, with `name.json.tmp` transient. A failed read
//! moves the bad file aside as `name.json.corrupt`, then tries `.tmp`, `.bak`
//! and finally caller defaults. A taken snapshot name gets a numbered suffix
//! (`name.json.corrupt.2`, …) so an earlier snapshot is never overwritten.
//! When the bad file cannot be moved aside at all, it stays where it is: the
//! recovery copy only ever writes into a path that is gone, so the user's file
//! is preserved either way (FR-5.11.3).
//!
//! The guarantee is against a reader seeing a half-written file and against a
//! crash between the temp write and the rename — not against a power cut, because
//! nothing here calls `sync_all` (see `plan.md`). A user-chosen export uses
//! `write_text_atomic`, which keeps the atomic commit but no `.bak`.

use std::fs;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

/// Highest numbered suffix `free_path` tries before giving up.
const MAX_SIDECAR_SUFFIX: u32 = 99;

/// Largest sidecar the sweep will read to judge it. This never applies to a real
/// settings or libraries file: a board with enough bins can legitimately grow
/// past it, and refusing to load the app's own config would rename a valid board
/// to `.corrupt` on the next launch. The cap only stops a stray huge `*.tmp` from
/// being slurped into memory whole.
const MAX_READ_BYTES: u64 = 8 * 1024 * 1024;

pub fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "config.json".to_string());
    path.with_file_name(format!("{name}.{suffix}"))
}

/// `preferred` when nothing is there, otherwise `preferred` with a numbered
/// suffix (`.2`, `.3`, …), or `None` when every candidate is taken.
///
/// Used for sidecars that must never clobber an earlier one: a second corrupt
/// read or a second legacy import keeps the previous snapshot intact.
pub fn free_path(preferred: &Path) -> Option<PathBuf> {
    if !preferred.exists() {
        return Some(preferred.to_path_buf());
    }
    let name = preferred
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| file_label(preferred));
    (2..=MAX_SIDECAR_SUFFIX)
        .map(|index| preferred.with_file_name(format!("{name}.{index}")))
        .find(|candidate| !candidate.exists())
}

/// Read a file as text, dropping an editor's UTF-8 BOM. Uncapped on purpose:
/// every caller is loading the app's own config (main, `.tmp`, `.bak`), and a
/// legitimate board must always load however large it grew.
fn read_text(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    Some(strip_bom(&text).to_string())
}

/// Read a file only when it is no larger than `max_bytes`.
///
/// For relative judgements only — the sweep deciding whether a stray `*.tmp` is
/// garbage. `None` means "do not judge": the file is too big to be a stray
/// sidecar (or could not be read at all), so the caller must leave it alone.
fn read_text_limited(path: &Path, max_bytes: u64) -> Option<String> {
    // Size first: `read_to_string` on a multi-GB file would take the whole file
    // into memory before any parser gets a chance to reject it.
    if fs::metadata(path).ok()?.len() > max_bytes {
        return None;
    }
    read_text(path)
}

/// Editors may prepend a UTF-8 BOM; every reader drops it before parsing.
pub(crate) fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

fn parse_with<T>(path: &Path, parse: &impl Fn(&str) -> Result<T, String>) -> Result<T, String> {
    let text = read_text(path).ok_or_else(|| "missing".to_string())?;
    parse(&text)
}

/// Label used in warnings; a bare file name even for an absolute path.
pub(crate) fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

/// Move an unreadable file aside so the recovery copy cannot overwrite it, and
/// say truthfully what happened (FR-5.11.3).
///
/// A rename that fails leaves the file exactly where it is; the message then
/// reports the failure instead of claiming a snapshot exists.
fn keep_corrupt(path: &Path) -> String {
    // Keep every snapshot: a `.corrupt` name that is already taken gets a
    // numbered suffix instead of being overwritten.
    let Some(corrupt) = free_path(&sidecar(path, "corrupt")) else {
        return "It was left in place: no free snapshot name.".to_string();
    };
    match fs::rename(path, &corrupt) {
        Ok(()) => format!("Kept as {}.", file_label(&corrupt)),
        Err(err) => format!(
            "Could not keep a snapshot ({err}). It was left in place: {}.",
            file_label(path)
        ),
    }
}

/// Load a JSON file, recovering from a leftover temp file or the rolling backup.
///
/// The caller supplies the parser because the libraries file has to read its
/// version before it deserialises (a v2 document would otherwise parse as an
/// empty v3 board). Recovery applies the same parser to every sidecar.
pub fn load_with<T: Default>(
    path: &Path,
    label: &str,
    warnings: &mut Vec<String>,
    parse: impl Fn(&str) -> Result<T, String>,
) -> T {
    let tmp = sidecar(path, "tmp");
    let bak = sidecar(path, "bak");

    let existed = path.exists() || tmp.exists() || bak.exists();

    if path.exists() {
        match parse_with(path, &parse) {
            Ok(value) => {
                let _ = fs::remove_file(&tmp);
                return value;
            }
            Err(err) => {
                warnings.push(format!(
                    "{label} was unreadable ({err}). {} Trying a backup.",
                    keep_corrupt(path)
                ));
            }
        }
    }

    if let Ok(value) = parse_with(&tmp, &parse) {
        // Never rename over a file that is still there: `fs::rename` replaces
        // the target on Windows, so an unreadable main that `keep_corrupt`
        // could not move aside would be destroyed with no snapshot. Load the
        // temp in memory and leave both files exactly where they are.
        if path.exists() {
            warnings.push(format!(
                "{label} loaded from {}; the unreadable file stayed in place.",
                file_label(&tmp)
            ));
            return value;
        }
        if fs::rename(&tmp, path).is_ok() {
            warnings.push(format!("{label} recovered from an interrupted save."));
        }
        // A failed rename leaves the temp in place; the value is still valid.
        return value;
    }

    if let Ok(value) = parse_with(&bak, &parse) {
        // Never copy over a file that is still there: the unreadable main could
        // not be moved aside (no free snapshot name, or a lock), and truncating
        // it with the backup would destroy the only copy of whatever it held.
        warnings.push(if path.exists() {
            format!(
                "{label} loaded from {}; the unreadable file stayed in place.",
                file_label(&bak)
            )
        } else if fs::copy(&bak, path).is_ok() {
            format!("{label} restored from {}.", file_label(&bak))
        } else {
            format!(
                "{label} loaded from {}, but restoring it failed.",
                file_label(&bak)
            )
        });
        return value;
    }

    if existed {
        warnings.push(format!("{label} could not be recovered; using defaults."));
    }
    T::default()
}

/// Load a JSON file whose shape is fixed (settings).
pub fn load_json<T: DeserializeOwned + Default>(
    path: &Path,
    label: &str,
    warnings: &mut Vec<String>,
) -> T {
    load_with(path, label, warnings, |text| {
        serde_json::from_str(text).map_err(|err| err.to_string())
    })
}

/// Whether a file holds a JSON document at all. Only the two paths that must
/// not destroy data on a guess ask this, and neither cares about the shape.
fn parses_as_json(path: &Path) -> bool {
    read_text(path).is_some_and(|text| parses_json_text(&text))
}

fn parses_json_text(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text).is_ok()
}

/// Atomic write with a rolling single backup. Used for the config files, where
/// the previous version is worth keeping.
pub fn write_json_atomic(path: &Path, text: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let tmp = sidecar(path, "tmp");
    let bak = sidecar(path, "bak");
    fs::write(&tmp, text)?;

    // Rotate only a parseable main: a truncated file in the backup slot would
    // overwrite the last known-good backup. If the rotation fails
    // (AV/indexer lock), keep going: the new save is more important.
    if path.exists() && parses_as_json(path) {
        let _ = fs::rename(path, &bak);
    }

    commit_tmp(path, &tmp)
}

/// Atomic write with no backup: for a file the user picked, where a stray
/// `.bak` beside it would be noise (config export).
pub fn write_text_atomic(path: &Path, text: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = sidecar(path, "tmp");
    fs::write(&tmp, text)?;
    commit_tmp(path, &tmp)
}

/// Move the finished temp file into place, retrying when Windows holds the
/// target briefly.
///
/// The live file is never written in place: a copy that dies midway (disk full,
/// AV, a crash) leaves it truncated, and the next save would rotate that partial
/// file into the only backup. The fallback copies to a second temp and renames
/// that in; it is a retry of the same commit, not a lock guarantee.
fn commit_tmp(path: &Path, tmp: &Path) -> anyhow::Result<()> {
    let first = match fs::rename(tmp, path) {
        Ok(()) => return Ok(()),
        Err(err) => err,
    };

    let staged = sidecar(path, "staged");
    let replace = || {
        fs::copy(tmp, &staged)?;
        fs::rename(&staged, path)
    };
    let second = match replace() {
        Ok(()) => return Ok(()),
        // Retry once: an AV/indexer lock is usually gone by the next attempt.
        Err(_) => match replace() {
            Ok(()) => return Ok(()),
            Err(second) => second,
        },
    };

    let _ = fs::remove_file(&staged);
    Err(anyhow::anyhow!(
        "writing {}: rename failed ({first}); staged copy failed twice ({second})",
        file_label(path)
    ))
}

/// Remove leftover temp files after a successful load.
///
/// `configs` are the live config paths whose `.tmp` sidecars may be swept. Only
/// those exact names are considered: a `notes.tmp` a user keeps in the config
/// folder is none of the app's business and is never deleted.
pub fn sweep_tmp(configs: &[&Path]) {
    for &config in configs {
        let tmp = sidecar(config, "tmp");
        if !tmp.exists() {
            continue;
        }
        // A temp that still parses is the newest data when the main file could
        // not be replaced, and `load_with` keeps it for exactly that reason.
        // Unparseable garbage is safe to sweep, but a temp too large to inspect
        // is left alone: it may be an interrupted save of a legitimately large
        // board, and deleting it would discard the newest data on a guess.
        let Some(text) = read_text_limited(&tmp, MAX_READ_BYTES) else {
            continue;
        };
        if !parses_json_text(&text) {
            let _ = fs::remove_file(&tmp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_dir;

    #[test]
    fn corrupt_snapshot_should_not_clobber_an_earlier_one() {
        let dir = test_dir("io-corrupt-twice");
        let path = dir.join("settings.json");
        let mut warnings = Vec::new();

        fs::write(&path, "{ broken one").unwrap();
        let _: serde_json::Value = load_json(&path, "settings.json", &mut warnings);
        fs::write(&path, "{ broken two").unwrap();
        let _: serde_json::Value = load_json(&path, "settings.json", &mut warnings);

        let first = sidecar(&path, "corrupt");
        let second = path.with_file_name("settings.json.corrupt.2");
        assert_eq!(fs::read_to_string(&first).unwrap(), "{ broken one");
        assert_eq!(fs::read_to_string(&second).unwrap(), "{ broken two");
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("settings.json.corrupt.2")),
            "{warnings:?}"
        );
    }

    #[test]
    fn free_path_should_prefer_the_plain_name_then_number_it() {
        let dir = test_dir("io-free-path");
        let preferred = dir.join("libraries.json.corrupt");

        assert_eq!(free_path(&preferred).as_deref(), Some(preferred.as_path()));

        fs::write(&preferred, "first").unwrap();
        let numbered = free_path(&preferred).unwrap();
        assert_eq!(
            numbered.file_name().unwrap().to_string_lossy(),
            "libraries.json.corrupt.2"
        );
    }

    /// A failed commit must leave the live file exactly as it was: the old
    /// truncating copy could destroy the only good file and then its backup.
    #[test]
    fn a_failed_commit_should_leave_the_live_file_untouched() {
        let dir = test_dir("io-commit-fails");
        let path = dir.join("settings.json");
        fs::write(&path, "{\"kept\": true}").unwrap();
        // Never written, so both the rename and the staged copy fail.
        let tmp = sidecar(&path, "tmp");

        assert!(commit_tmp(&path, &tmp).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"kept\": true}");
        assert!(!sidecar(&path, "staged").exists());
    }

    /// A truncated main must not take the backup slot: the previous save is the
    /// last known-good version and the corrupt file already has `.corrupt`.
    #[test]
    fn a_corrupt_main_should_not_rotate_into_the_backup_slot() {
        let dir = test_dir("io-rotate-corrupt");
        let path = dir.join("settings.json");

        write_json_atomic(&path, "{\"save\": 1}").unwrap();
        write_json_atomic(&path, "{\"save\": 2}").unwrap();
        fs::write(&path, "{ truncated").unwrap();
        write_json_atomic(&path, "{\"save\": 3}").unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"save\": 3}");
        assert_eq!(
            fs::read_to_string(sidecar(&path, "bak")).unwrap(),
            "{\"save\": 1}",
            "the last good backup survived a truncated main"
        );
    }

    /// A parseable temp is deliberately kept by `load_json`; only garbage is swept.
    #[test]
    fn sweep_should_keep_a_valid_temp_and_drop_garbage() {
        let dir = test_dir("io-sweep");
        let settings = dir.join("settings.json");
        let libraries = dir.join("libraries.json");
        let good = sidecar(&settings, "tmp");
        let bad = sidecar(&libraries, "tmp");
        fs::write(&good, "{\"kept\": 1}").unwrap();
        fs::write(&bad, "{ broken").unwrap();

        sweep_tmp(&[settings.as_path(), libraries.as_path()]);

        assert!(good.exists(), "a valid temp is the newest data; keep it");
        assert!(!bad.exists(), "a garbage temp is safe to sweep");
    }

    /// The sweep is about the app's own sidecars, not about the folder: a file
    /// the user happens to name `*.tmp` is never touched.
    #[test]
    fn sweep_should_leave_an_unrelated_temp_file_alone() {
        let dir = test_dir("io-sweep-foreign");
        let settings = dir.join("settings.json");
        let notes = dir.join("notes.tmp");
        fs::write(&notes, "{ not even json").unwrap();
        fs::write(sidecar(&settings, "tmp"), "{ broken").unwrap();

        sweep_tmp(&[settings.as_path()]);

        assert!(notes.exists(), "a user's own .tmp is not our garbage");
    }

    /// When no snapshot name is free, the unreadable main stays where it is: the
    /// recovery copy must not truncate it (FR-5.11.3).
    #[test]
    fn a_corrupt_main_should_be_preserved_when_no_snapshot_name_is_free() {
        let dir = test_dir("io-no-free-snapshot");
        let path = dir.join("settings.json");
        let bak = sidecar(&path, "bak");
        fs::write(sidecar(&path, "corrupt"), "earlier").unwrap();
        for index in 2..=MAX_SIDECAR_SUFFIX {
            let taken = path.with_file_name(format!("settings.json.corrupt.{index}"));
            fs::write(taken, "earlier").unwrap();
        }
        fs::write(&path, "{ broken").unwrap();
        fs::write(&bak, "{\"restored\": 1}").unwrap();

        let mut warnings = Vec::new();
        let value: serde_json::Value = load_json(&path, "settings.json", &mut warnings);

        assert_eq!(value["restored"], 1, "the backup is what gets loaded");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{ broken",
            "the unreadable main survived the restore"
        );
        assert!(
            warnings.iter().any(|w| w.contains("left in place")),
            "{warnings:?}"
        );
        assert!(
            warnings.iter().any(|w| w.contains("stayed in place")),
            "the backup warning reports the file it did not overwrite: {warnings:?}"
        );
    }

    /// A temp recovery must never replace a main that could not be moved aside:
    /// `fs::rename` would overwrite it with no snapshot. The temp loads in
    /// memory and both files stay where they are.
    #[test]
    fn a_temp_recovery_should_not_replace_a_main_that_could_not_be_moved_aside() {
        let dir = test_dir("io-tmp-no-free-snapshot");
        let path = dir.join("settings.json");
        let tmp = sidecar(&path, "tmp");
        fs::write(sidecar(&path, "corrupt"), "earlier").unwrap();
        for index in 2..=MAX_SIDECAR_SUFFIX {
            let taken = path.with_file_name(format!("settings.json.corrupt.{index}"));
            fs::write(taken, "earlier").unwrap();
        }
        fs::write(&path, "{ broken").unwrap();
        fs::write(&tmp, "{\"from_tmp\": 1}").unwrap();

        let mut warnings = Vec::new();
        let value: serde_json::Value = load_json(&path, "settings.json", &mut warnings);

        assert_eq!(value["from_tmp"], 1, "the temp is what gets loaded");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{ broken",
            "the unreadable main survived the temp recovery"
        );
        assert!(
            tmp.exists(),
            "the temp is left alone, not renamed over the main"
        );
        assert!(
            warnings.iter().any(|w| w.contains("settings.json.tmp")),
            "the warning names the temp it loaded: {warnings:?}"
        );
        assert!(
            warnings.iter().any(|w| w.contains("stayed in place")),
            "the warning reports the file it did not overwrite: {warnings:?}"
        );
    }

    /// A snapshot that could not be taken is reported as such, never as kept.
    #[test]
    fn a_snapshot_that_cannot_be_taken_should_say_so() {
        let dir = test_dir("io-keep-fails");
        let path = dir.join("settings.json");

        // Nothing at `path`, so the rename has nothing to move.
        let message = keep_corrupt(&path);
        assert!(message.contains("Could not keep a snapshot"), "{message}");
        assert!(
            !message.contains("Kept as"),
            "never claim a snapshot that was not taken: {message}"
        );
    }

    /// The read cap is for stray sidecars, never for the app's own config: a
    /// real board can grow past it, and refusing to load one would rename a
    /// perfectly valid file to `.corrupt` on the next launch.
    #[test]
    fn a_large_valid_libraries_file_should_still_be_loaded() {
        let dir = test_dir("io-large-libraries");
        let path = dir.join("libraries.json");
        // Sparse payload: the size is what matters, the parser ignores the key.
        let pad = "x".repeat(MAX_READ_BYTES as usize + 1024);
        let text = format!(
            "{{\"version\":3,\"pad\":\"{pad}\",\"libraries\":[{{\"id\":1,\"name\":\"Main\",\
             \"bins\":[{{\"id\":7,\"name\":\"Beep\",\"sounds\":[{{\"id\":7,\
             \"path\":\"a.wav\",\"volume\":0.5}}]}}]}}]}}"
        );
        assert!(text.len() as u64 > MAX_READ_BYTES);
        fs::write(&path, &text).unwrap();

        let mut warnings = Vec::new();
        let loaded = load_with(
            &path,
            "libraries.json",
            &mut warnings,
            crate::storage::parse_libraries_text,
        );

        assert_eq!(
            loaded.libraries.len(),
            1,
            "the large board loaded: {warnings:?}"
        );
        assert_eq!(loaded.libraries[0].bins[0].name, "Beep");
        assert_eq!(loaded.libraries[0].bins[0].id, 7);
        assert!(
            !sidecar(&path, "corrupt").exists(),
            "a valid large file is never moved aside"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), text, "left untouched");
    }

    /// The same for settings: the loader reads the file whatever its size.
    #[test]
    fn a_large_valid_settings_file_should_still_be_loaded() {
        let dir = test_dir("io-large-settings");
        let path = dir.join("settings.json");
        let pad = "x".repeat(MAX_READ_BYTES as usize + 1024);
        fs::write(
            &path,
            format!("{{\"marker\":\"loaded\",\"pad\":\"{pad}\"}}"),
        )
        .unwrap();

        let mut warnings = Vec::new();
        let value: serde_json::Value = load_with(&path, "settings.json", &mut warnings, |text| {
            serde_json::from_str(text).map_err(|err| err.to_string())
        });

        assert_eq!(value["marker"], "loaded", "{warnings:?}");
        assert!(!sidecar(&path, "corrupt").exists());
    }

    /// A temp too large to inspect is not garbage: it may be an interrupted save
    /// of a legitimately large board, so the sweep must leave it alone.
    #[test]
    fn an_over_cap_temp_file_should_not_be_swept() {
        let dir = test_dir("io-sweep-large");
        let settings = dir.join("settings.json");
        let tmp = sidecar(&settings, "tmp");
        // Sparse on purpose: the size is what matters, not the bytes.
        fs::File::create(&tmp)
            .unwrap()
            .set_len(MAX_READ_BYTES + 1)
            .unwrap();

        sweep_tmp(&[settings.as_path()]);

        assert!(tmp.exists(), "an over-cap temp is never deleted on a guess");
    }

    /// A config export is a file the user picked: it replaces cleanly and never
    /// leaves a rolling `.bak` (or the temp file) beside it.
    #[test]
    fn an_export_write_leaves_no_backup_beside_it() {
        let dir = test_dir("io-export");
        let path = dir.join("sounddeck-config.json");

        write_text_atomic(&path, "{\"first\": 1}").unwrap();
        write_text_atomic(&path, "{\"second\": 2}").unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"second\": 2}");
        assert!(!sidecar(&path, "bak").exists());
        assert!(!sidecar(&path, "tmp").exists());
    }
}
