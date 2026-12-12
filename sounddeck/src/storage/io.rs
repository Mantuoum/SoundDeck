//! File-level helpers for the portable config folder.
//!
//! Config JSON files are written atomically and keep exactly one rolling backup:
//! `name.json` -> `name.json.bak`, with `name.json.tmp` transient. A failed read
//! moves the bad file aside as `name.json.corrupt`, then tries `.tmp`, `.bak`
//! and finally caller defaults. A taken snapshot name gets a numbered suffix
//! (`name.json.corrupt.2`, …) so an earlier snapshot is never overwritten.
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

fn read_text(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    // Some editors prepend a UTF-8 BOM; serde_json rejects it.
    Some(strip_bom(&text).to_string())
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
                // Keep every snapshot: a `.corrupt` name that is already taken
                // gets a numbered suffix instead of being overwritten.
                let kept = match free_path(&sidecar(path, "corrupt")) {
                    Some(corrupt) => {
                        let _ = fs::rename(path, &corrupt);
                        format!("Kept as {}.", file_label(&corrupt))
                    }
                    None => "It was left in place: no free snapshot name.".to_string(),
                };
                warnings.push(format!(
                    "{label} was unreadable ({err}). {kept} Trying a backup."
                ));
            }
        }
    }

    if let Ok(value) = parse_with(&tmp, &parse) {
        match fs::rename(&tmp, path) {
            Ok(()) => warnings.push(format!("{label} recovered from an interrupted save.")),
            Err(_) => {
                // Leave the temp file in place; it is still valid if we need it.
                return value;
            }
        }
        return value;
    }

    if let Ok(value) = parse_with(&bak, &parse) {
        let restored = fs::copy(&bak, path).is_ok();
        warnings.push(if restored {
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
    read_text(path)
        .map(|text| serde_json::from_str::<serde_json::Value>(&text).is_ok())
        .unwrap_or(false)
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
pub fn sweep_tmp(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path
            .file_name()
            .map(|name| name.to_string_lossy().ends_with(".tmp"))
            .unwrap_or(false)
        {
            continue;
        }
        // A temp that still parses is the newest data when the main file could
        // not be replaced, and `load_json` keeps it for exactly that reason.
        // Unparseable garbage (or an unreadable file) is safe to sweep.
        if !parses_as_json(&path) {
            let _ = fs::remove_file(&path);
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
        let good = dir.join("settings.json.tmp");
        let bad = dir.join("libraries.json.tmp");
        fs::write(&good, "{\"kept\": 1}").unwrap();
        fs::write(&bad, "{ broken").unwrap();

        sweep_tmp(&dir);

        assert!(good.exists(), "a valid temp is the newest data; keep it");
        assert!(!bad.exists(), "a garbage temp is safe to sweep");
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
