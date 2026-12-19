//! Discovers game-engine logs (Unity `Player.log` and Unreal `Saved/Logs/*.log`)
//! inside a Windows game installation and its Obelisk Wine prefixes so bug reports
//! carry engine-level crash context automatically.
use crate::wine::{self, Engine};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

/// Maximum age of an Unreal Engine log to attach automatically.
const MAX_UNREAL_LOG_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// Maximum total engine log files returned per game.
const MAX_ENGINE_LOGS: usize = 4;

/// Discovers Unity `Player.log` and recent Unreal `Saved/Logs/*.log` files for
/// a Windows game installed at `install` whose prefixes live under `prefixes_root`.
pub fn discover(install: &Path, prefixes_root: &Path) -> Vec<PathBuf> {
    let prefixes = candidate_prefixes(install, prefixes_root);
    let mut found: Vec<(PathBuf, SystemTime)> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let now = SystemTime::now();

    // 1. Unity Player.log via `<install>/*_Data/app.info` (and 1 level nested).
    let app_infos = find_unity_app_infos(install);
    for (company, product) in app_infos {
        for prefix in &prefixes {
            let local_low = wine::profile(prefix)
                .join("AppData/LocalLow")
                .join(&company)
                .join(&product);
            let primary = local_low.join("Player.log");
            let prev = local_low.join("Player-prev.log");
            if let Some(m) = non_empty_modified(&primary) {
                push_unique(&mut found, &mut seen, primary, m);
            } else if let Some(m) = non_empty_modified(&prev) {
                push_unique(&mut found, &mut seen, prev, m);
            }
        }
    }

    // 2. Unreal Engine `Saved/Logs/*.log` in install dir and prefix AppData/Local.
    let mut unreal_dirs = Vec::new();
    unreal_dirs.push(install.join("Saved/Logs"));
    if let Ok(entries) = fs::read_dir(install) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                let candidate = entry.path().join("Saved/Logs");
                if candidate.is_dir() {
                    unreal_dirs.push(candidate);
                }
            }
        }
    }
    for prefix in &prefixes {
        let local_app_data = wine::profile(prefix).join("AppData/Local");
        if let Ok(entries) = fs::read_dir(local_app_data) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    let candidate = entry.path().join("Saved/Logs");
                    if candidate.is_dir() {
                        unreal_dirs.push(candidate);
                    }
                }
            }
        }
    }

    let mut unreal_logs: Vec<(PathBuf, SystemTime)> = Vec::new();
    for dir in unreal_dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_log = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("log"));
            if !is_log {
                continue;
            }
            if let Some(m) = non_empty_modified(&path)
                && now.duration_since(m).unwrap_or_default() <= MAX_UNREAL_LOG_AGE
            {
                unreal_logs.push((path, m));
            }
        }
    }
    unreal_logs.sort_by_key(|(_, m)| std::cmp::Reverse(*m));
    for (path, m) in unreal_logs.into_iter().take(2) {
        push_unique(&mut found, &mut seen, path, m);
    }

    found.sort_by_key(|(_, m)| std::cmp::Reverse(*m));
    found
        .into_iter()
        .take(MAX_ENGINE_LOGS)
        .map(|(path, _)| path)
        .collect()
}

fn candidate_prefixes(install: &Path, prefixes_root: &Path) -> Vec<PathBuf> {
    [
        Engine::Rosetta,
        Engine::Arm64,
        Engine::Linux,
        Engine::ProtonExperimental,
        Engine::ProtonGe,
    ]
    .into_iter()
    .filter_map(|engine| engine.prefix(prefixes_root, wine::Install::new(install)).ok())
    .filter(|prefix| prefix.is_dir())
    .collect()
}

fn find_unity_app_infos(install: &Path) -> Vec<(String, String)> {
    let mut results = Vec::new();
    let mut search_roots = vec![install.to_path_buf()];
    if let Ok(entries) = fs::read_dir(install) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                let path = entry.path();
                if let Some(name) = path.file_name().and_then(|n| n.to_str())
                    && !name.ends_with("_Data")
                {
                    search_roots.push(path);
                }
            }
        }
    }

    for root in search_roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let is_unity_data = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with("_Data"));
            if !is_unity_data {
                continue;
            }
            let app_info = path.join("app.info");
            if let Ok(text) = fs::read_to_string(&app_info) {
                let mut lines = text.lines().map(str::trim);
                if let (Some(company), Some(product)) = (lines.next(), lines.next())
                    && is_safe_path_segment(company)
                    && is_safe_path_segment(product)
                {
                    results.push((company.to_owned(), product.to_owned()));
                }
            }
        }
    }
    results
}

fn is_safe_path_segment(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && !s.contains(['/', '\\', '\0'])
}

fn non_empty_modified(path: &Path) -> Option<SystemTime> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }
    meta.modified().ok()
}

fn push_unique(
    found: &mut Vec<(PathBuf, SystemTime)>,
    seen: &mut HashSet<PathBuf>,
    path: PathBuf,
    modified: SystemTime,
) {
    let key = path.canonicalize().unwrap_or_else(|_| path.clone());
    if seen.insert(key) {
        found.push((path, modified));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn discovers_unity_player_log_and_unreal_saved_logs() {
        let dir = tempdir().unwrap();
        let install = dir.path().join("Games/MyGame");
        let prefixes = dir.path().join("Prefixes");
        let prefix = prefixes.join("MyGame");

        // Unity app.info + Player.log
        fs::create_dir_all(install.join("MyGame_Data")).unwrap();
        fs::write(install.join("MyGame_Data/app.info"), "AcmeCorp\nSuperGame\n").unwrap();
        let player_log = wine::profile(&prefix).join("AppData/LocalLow/AcmeCorp/SuperGame/Player.log");
        fs::create_dir_all(player_log.parent().unwrap()).unwrap();
        fs::write(&player_log, "Initialize engine version: 2022.3\n").unwrap();

        // Unreal Saved/Logs/*.log
        let ue_log = wine::profile(&prefix).join("AppData/Local/UnrealProj/Saved/Logs/UnrealProj.log");
        fs::create_dir_all(ue_log.parent().unwrap()).unwrap();
        fs::write(&ue_log, "LogInit: Display: Running engine\n").unwrap();

        let logs = discover(&install, &prefixes);
        assert!(logs.contains(&player_log));
        assert!(logs.contains(&ue_log));
    }

    #[test]
    fn rejects_path_traversal_in_unity_app_info() {
        let dir = tempdir().unwrap();
        let install = dir.path().join("Games/BadGame");
        let prefixes = dir.path().join("Prefixes");
        fs::create_dir_all(install.join("Bad_Data")).unwrap();
        fs::write(install.join("Bad_Data/app.info"), "../etc\npasswd\n").unwrap();
        fs::create_dir_all(prefixes.join("BadGame")).unwrap();

        assert!(discover(&install, &prefixes).is_empty());
    }
}
