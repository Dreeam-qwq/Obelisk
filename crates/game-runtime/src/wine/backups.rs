//! Local APFS copy-on-write save backups taken automatically before destructive
//! Wine prefix removal, retaining the last 3 snapshots per prefix.
use crate::wine;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Maximum number of timestamped save backup snapshots kept per prefix.
const MAX_BACKUPS_PER_PREFIX: usize = 3;

/// Maximum individual file size backed up (1 GiB). Larger blobs are almost
/// always shader caches or video captures rather than save data.
const MAX_FILE_BYTES: u64 = 1024 * 1024 * 1024;

/// Maximum directory depth walked inside a save root.
const MAX_WALK_DEPTH: usize = 12;

/// Subdirectories under `drive_c/users/<user>` that commonly store game saves.
const USER_SAVE_ROOTS: [&str; 5] = [
    "AppData/Roaming",
    "AppData/Local",
    "AppData/LocalLow",
    "Documents",
    "Saved Games",
];

/// Directory names (ASCII case-insensitive) skipped during backup walks.
const SKIP_DIR_NAMES: [&str; 22] = [
    "cache",
    "caches",
    "code cache",
    "gpucache",
    "shadercache",
    "shader_cache",
    "dawncache",
    "grshadercache",
    "d3dscache",
    "crashdumps",
    "crashreports",
    "crashes",
    "temp",
    "tmp",
    "temporary internet files",
    "logs",
    "log",
    "microsoft",
    "nvidia",
    "intel",
    "amd",
    "apple",
];

/// File extensions (ASCII case-insensitive) skipped during backup walks.
const SKIP_EXTENSIONS: [&str; 7] = ["log", "dmp", "mdmp", "tmp", "bak", "old", "cache"];

/// Snapshots save data from `prefix` into `<library>/SaveBackups/<name>/<timestamp>/`
/// using APFS copy-on-write clones (falling back to regular copies across volumes).
/// Never follows symlinks, skips caches/logs/>1 GiB files, creates nothing if no
/// save files exist, and prunes older snapshots beyond `MAX_BACKUPS_PER_PREFIX`.
pub fn backup_prefix_saves(library: &Path, prefix: &Path) -> Option<PathBuf> {
    if !prefix.is_dir() {
        return None;
    }
    let prefix_name = sanitize_name(
        prefix
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|n| !n.is_empty() && *n != "prefix")
            .or_else(|| {
                prefix
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
            })
            .unwrap_or("prefix"),
    );

    let profile = wine::profile(prefix);
    let mut roots: Vec<(PathBuf, PathBuf)> = USER_SAVE_ROOTS
        .iter()
        .map(|rel| (profile.join(rel), PathBuf::from("user").join(rel)))
        .collect();
    roots.push((
        prefix.join("drive_c/users/Public/Documents"),
        PathBuf::from("public/Documents"),
    ));

    let mut files_to_copy: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (src_root, rel_root) in roots {
        if let Ok(meta) = fs::symlink_metadata(&src_root)
            && meta.is_dir()
            && !meta.file_type().is_symlink()
        {
            collect_save_files(&src_root, &rel_root, 0, &mut files_to_copy);
        }
    }

    if files_to_copy.is_empty() {
        return None;
    }

    let bucket = library.join("SaveBackups").join(&prefix_name);
    let stamp = timestamp_label(SystemTime::now());
    let mut dest_root = bucket.join(&stamp);
    let mut suffix = 1u32;
    while dest_root.exists() {
        dest_root = bucket.join(format!("{stamp}-{suffix}"));
        suffix += 1;
    }

    let mut copied = 0usize;
    for (src, rel) in files_to_copy {
        let dest = dest_root.join(&rel);
        if let Some(parent) = dest.parent()
            && fs::create_dir_all(parent).is_err()
        {
            continue;
        }
        if clone_or_copy(&src, &dest).is_ok() {
            copied += 1;
        }
    }

    if copied == 0 {
        let _ = fs::remove_dir_all(&dest_root);
        return None;
    }

    prune_old_backups(&bucket, MAX_BACKUPS_PER_PREFIX);
    Some(dest_root)
}

fn collect_save_files(
    dir: &Path,
    rel_dir: &Path,
    depth: usize,
    out: &mut Vec<(PathBuf, PathBuf)>,
) {
    if depth > MAX_WALK_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if ft.is_dir() {
            if should_skip_dir(&name_str) {
                continue;
            }
            collect_save_files(&entry.path(), &rel_dir.join(&name), depth + 1, out);
        } else if ft.is_file() {
            if should_skip_file(&name_str) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.len() == 0 || meta.len() > MAX_FILE_BYTES {
                continue;
            }
            out.push((entry.path(), rel_dir.join(&name)));
        }
    }
}

fn should_skip_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SKIP_DIR_NAMES.iter().any(|skip| lower == *skip)
}

fn should_skip_file(name: &str) -> bool {
    let Some((_, ext)) = name.rsplit_once('.') else {
        return false;
    };
    let lower = ext.to_ascii_lowercase();
    SKIP_EXTENSIONS.iter().any(|skip| lower == *skip)
}

/// Uses Rust's `fs::copy`, which invokes APFS `fclonefileat` copy-on-write
/// cloning automatically on macOS with seamless cross-volume fallback.
fn clone_or_copy(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::copy(src, dst)?;
    Ok(())
}

fn prune_old_backups(bucket: &Path, keep: usize) {
    let Ok(entries) = fs::read_dir(bucket) else {
        return;
    };
    let mut snapshots: Vec<(PathBuf, SystemTime)> = entries
        .flatten()
        .filter_map(|entry| {
            let ft = entry.file_type().ok()?;
            if !ft.is_dir() || ft.is_symlink() {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((entry.path(), modified))
        })
        .collect();
    if snapshots.len() <= keep {
        return;
    }
    snapshots.sort_by_key(|(_, m)| std::cmp::Reverse(*m));
    for (old, _) in snapshots.into_iter().skip(keep) {
        let _ = fs::remove_dir_all(old);
    }
}

fn timestamp_label(now: SystemTime) -> String {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    format!("{secs}")
}

fn sanitize_name(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "prefix".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn backs_up_saves_skips_caches_logs_and_symlinks_and_prunes_to_three() {
        let dir = tempdir().unwrap();
        let library = dir.path().join("Library");
        let prefix = dir.path().join("Prefixes/TestGame");

        let save = wine::profile(&prefix).join("Documents/MyGame/slot1.sav");
        let cache = wine::profile(&prefix).join("AppData/Local/MyGame/ShaderCache/a.bin");
        let log = wine::profile(&prefix).join("AppData/LocalLow/MyGame/Player.log");
        let outside = dir.path().join("secret.txt");
        let link = wine::profile(&prefix).join("Documents/linked.sav");

        fs::create_dir_all(save.parent().unwrap()).unwrap();
        fs::create_dir_all(cache.parent().unwrap()).unwrap();
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&save, b"save-bytes").unwrap();
        fs::write(&cache, b"cache-bytes").unwrap();
        fs::write(&log, b"log-bytes").unwrap();
        fs::write(&outside, b"outside").unwrap();
        std::os::unix::fs::symlink(&outside, &link).unwrap();

        let first = backup_prefix_saves(&library, &prefix).unwrap();
        assert!(first.join("user/Documents/MyGame/slot1.sav").is_file());
        assert!(!first.join("user/AppData/Local/MyGame/ShaderCache/a.bin").exists());
        assert!(!first.join("user/AppData/LocalLow/MyGame/Player.log").exists());
        assert!(!first.join("user/Documents/linked.sav").exists());

        // Take 3 more backups and verify retention caps at 3.
        for _ in 0..3 {
            let _ = backup_prefix_saves(&library, &prefix).unwrap();
        }
        let bucket = library.join("SaveBackups/TestGame");
        let count = fs::read_dir(&bucket).unwrap().count();
        assert_eq!(count, MAX_BACKUPS_PER_PREFIX);
    }

    #[test]
    fn empty_prefix_creates_no_backup_folder() {
        let dir = tempdir().unwrap();
        let library = dir.path().join("Library");
        let prefix = dir.path().join("Prefixes/EmptyGame");
        fs::create_dir_all(&prefix).unwrap();
        fs::write(prefix.join("system.reg"), "").unwrap();

        assert!(backup_prefix_saves(&library, &prefix).is_none());
        assert!(!library.join("SaveBackups").exists());
    }
}
