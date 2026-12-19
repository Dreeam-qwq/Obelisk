//! Auto-detection of NW.js and Electron games so they receive the Chromium
//! flags needed to render reliably under Wine on macOS without a blank window
//! or crashed GPU helper process.
use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

/// Maximum Chromium major version that still needs `--disable-direct-composition`
/// when `v8_context_snapshot.bin` is absent (older NW.js / Electron builds).
const MAX_LEGACY_CHROMIUM_MAJOR: u32 = 63;

/// Maximum bytes read from a single binary while scanning for its Chromium version.
const VERSION_SCAN_LIMIT: usize = 96 * 1024 * 1024;

/// Chunk size and overlap for streaming ASCII version scans.
const SCAN_CHUNK_SIZE: usize = 256 * 1024;
const SCAN_OVERLAP: usize = 32;

/// Extra Chromium arguments to append when `install` / `executable` is an
/// NW.js or Electron game (and not a regular game embedding CEF).
pub(crate) fn extra_arguments(
    install: &Path,
    executable: &Path,
    existing: &[String],
) -> Vec<String> {
    let mut dirs: Vec<PathBuf> = Vec::with_capacity(2);
    if let Some(parent) = executable.parent() {
        dirs.push(parent.to_path_buf());
    }
    if dirs.first().map(PathBuf::as_path) != Some(install) {
        dirs.push(install.to_path_buf());
    }

    let Some((dir, kind)) = dirs.iter().find_map(|d| detect_dir(d).map(|k| (d, k))) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let has_any = |flags: &[&str]| {
        existing.iter().any(|arg| {
            let lower = arg.to_ascii_lowercase();
            flags.iter().any(|flag| lower == *flag)
        })
    };

    if !has_any(&["--in-process-gpu", "--disable-gpu", "--single-process"]) {
        out.push("--in-process-gpu".to_owned());
    }

    if !has_any(&["--disable-direct-composition"]) && !dir.join("v8_context_snapshot.bin").is_file()
    {
        let probe_binary = match kind {
            ShellKind::NwJs => {
                let nw = dir.join("nw.dll");
                if nw.is_file() {
                    nw
                } else {
                    executable.to_path_buf()
                }
            }
            ShellKind::Electron => executable.to_path_buf(),
        };
        if let Some(major) = detect_chromium_major(&probe_binary)
            && major <= MAX_LEGACY_CHROMIUM_MAJOR
        {
            out.push("--disable-direct-composition".to_owned());
        }
    }

    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShellKind {
    NwJs,
    Electron,
}

fn detect_dir(dir: &Path) -> Option<ShellKind> {
    if !dir.is_dir() {
        return None;
    }
    // Games embedding CEF (e.g. launchers or in-game webviews) should not be
    // treated as NW.js or Electron apps.
    if dir.join("libcef.dll").is_file() {
        return None;
    }
    if dir.join("nw.dll").is_file() || dir.join("nw_elf.dll").is_file() {
        return Some(ShellKind::NwJs);
    }
    let has_app_bundle = dir.join("resources/app.asar").is_file()
        || dir.join("resources/app/package.json").is_file();
    let has_icu = dir.join("icudtl.dat").is_file();
    let has_v8 =
        dir.join("v8_context_snapshot.bin").is_file() || dir.join("snapshot_blob.bin").is_file();
    if has_app_bundle && has_icu && has_v8 {
        return Some(ShellKind::Electron);
    }
    None
}

/// Scans `binary` for Chromium version strings (`<major>.0.<build>.<patch>`)
/// and returns the modal (most frequent) major version in `30..=200`.
fn detect_chromium_major(binary: &Path) -> Option<u32> {
    let mut file = File::open(binary).ok()?;
    let mut counts: HashMap<u32, usize> = HashMap::new();
    let mut buf = vec![0u8; SCAN_CHUNK_SIZE + SCAN_OVERLAP];
    let mut carry = 0usize;
    let mut total_read = 0usize;

    loop {
        let limit = (VERSION_SCAN_LIMIT.saturating_sub(total_read)).min(SCAN_CHUNK_SIZE);
        if limit == 0 {
            break;
        }
        let n = file.read(&mut buf[carry..carry + limit]).ok()?;
        if n == 0 {
            break;
        }
        total_read += n;
        let window_len = carry + n;
        scan_version_tokens(&buf[..window_len], &mut counts);

        if window_len > SCAN_OVERLAP {
            let tail_start = window_len - SCAN_OVERLAP;
            buf.copy_within(tail_start..window_len, 0);
            carry = SCAN_OVERLAP;
        } else {
            carry = window_len;
        }
    }

    counts
        .into_iter()
        .max_by(|(maj_a, cnt_a), (maj_b, cnt_b)| cnt_a.cmp(cnt_b).then_with(|| maj_a.cmp(maj_b)))
        .map(|(major, _)| major)
}

/// Finds ASCII tokens matching `^(?:[3-9][0-9]|1[0-9]{2}|200)\.0\.[0-9]{3,5}\.[0-9]{1,4}$`
/// bounded by non-digit / non-dot characters and increments `counts[major]`.
fn scan_version_tokens(bytes: &[u8], counts: &mut HashMap<u32, usize>) {
    let len = bytes.len();
    let mut i = 0;
    while i + 8 < len {
        // Look for `.0.` as a fast anchor.
        if bytes[i] == b'.' && bytes[i + 1] == b'0' && bytes[i + 2] == b'.' {
            // Walk backwards for 2..=3 digits of major version.
            let mut start = i;
            while start > 0 && bytes[start - 1].is_ascii_digit() && i - start < 4 {
                start -= 1;
            }
            let major_len = i - start;
            let left_ok =
                start == 0 || (!bytes[start - 1].is_ascii_digit() && bytes[start - 1] != b'.');

            if left_ok
                && (2..=3).contains(&major_len)
                && let Ok(major_str) = std::str::from_utf8(&bytes[start..i])
                && let Ok(major) = major_str.parse::<u32>()
                && (30..=200).contains(&major)
            {
                // Parse build digits (3..=5 digits) after `.0.`.
                let b_start = i + 3;
                let mut b_end = b_start;
                while b_end < len && bytes[b_end].is_ascii_digit() && b_end - b_start < 6 {
                    b_end += 1;
                }
                let build_len = b_end - b_start;
                if (3..=5).contains(&build_len) && b_end < len && bytes[b_end] == b'.' {
                    // Parse patch digits (1..=4 digits) after `.`.
                    let p_start = b_end + 1;
                    let mut p_end = p_start;
                    while p_end < len && bytes[p_end].is_ascii_digit() && p_end - p_start < 5 {
                        p_end += 1;
                    }
                    let patch_len = p_end - p_start;
                    let right_ok = p_end == len
                        || (!bytes[p_end].is_ascii_digit() && bytes[p_end] != b'.');
                    if right_ok && (1..=4).contains(&patch_len) {
                        *counts.entry(major).or_insert(0) += 1;
                        i = p_end;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn non_chromium_game_gets_no_extra_arguments() {
        let dir = tempdir().unwrap();
        let exe = dir.path().join("Game.exe");
        fs::write(&exe, b"MZ").unwrap();
        assert!(extra_arguments(dir.path(), &exe, &[]).is_empty());
    }

    #[test]
    fn cef_game_is_not_treated_as_nwjs_or_electron() {
        let dir = tempdir().unwrap();
        let exe = dir.path().join("Game.exe");
        fs::write(&exe, b"MZ").unwrap();
        fs::write(dir.path().join("libcef.dll"), b"").unwrap();
        fs::write(dir.path().join("nw.dll"), b"").unwrap();
        assert!(extra_arguments(dir.path(), &exe, &[]).is_empty());
    }

    #[test]
    fn modern_nwjs_gets_in_process_gpu_only() {
        let dir = tempdir().unwrap();
        let exe = dir.path().join("Game.exe");
        fs::write(&exe, b"MZ").unwrap();
        fs::write(dir.path().join("nw.dll"), b"85.0.4183.121").unwrap();
        fs::write(dir.path().join("v8_context_snapshot.bin"), b"").unwrap();
        assert_eq!(
            extra_arguments(dir.path(), &exe, &[]),
            vec!["--in-process-gpu"]
        );
    }

    #[test]
    fn legacy_nwjs_gets_disable_direct_composition_too() {
        let dir = tempdir().unwrap();
        let exe = dir.path().join("Game.exe");
        fs::write(&exe, b"MZ").unwrap();
        fs::write(
            dir.path().join("nw.dll"),
            b"junk Chrome/56.0.2924.87 and 56.0.2924.87 and 90.0.4430.212 tail",
        )
        .unwrap();
        assert_eq!(
            extra_arguments(dir.path(), &exe, &[]),
            vec!["--in-process-gpu", "--disable-direct-composition"]
        );
    }

    #[test]
    fn electron_app_gets_in_process_gpu_and_respects_existing_flags() {
        let dir = tempdir().unwrap();
        let exe = dir.path().join("App.exe");
        fs::create_dir_all(dir.path().join("resources")).unwrap();
        fs::write(&exe, b"MZ").unwrap();
        fs::write(dir.path().join("resources/app.asar"), b"").unwrap();
        fs::write(dir.path().join("icudtl.dat"), b"").unwrap();
        fs::write(dir.path().join("v8_context_snapshot.bin"), b"").unwrap();

        assert_eq!(
            extra_arguments(dir.path(), &exe, &[]),
            vec!["--in-process-gpu"]
        );
        assert!(extra_arguments(dir.path(), &exe, &["--disable-gpu".to_owned()]).is_empty());
        assert!(extra_arguments(dir.path(), &exe, &["--SINGLE-PROCESS".to_owned()]).is_empty());
    }

    #[test]
    fn legacy_electron_without_v8_snapshot_scans_executable() {
        let dir = tempdir().unwrap();
        let exe = dir.path().join("App.exe");
        fs::create_dir_all(dir.path().join("resources/app")).unwrap();
        fs::write(&exe, b"Electron 61.0.3163.100 build").unwrap();
        fs::write(dir.path().join("resources/app/package.json"), b"{}").unwrap();
        fs::write(dir.path().join("icudtl.dat"), b"").unwrap();
        fs::write(dir.path().join("snapshot_blob.bin"), b"").unwrap();

        assert_eq!(
            extra_arguments(dir.path(), &exe, &[]),
            vec!["--in-process-gpu", "--disable-direct-composition"]
        );
        assert_eq!(
            extra_arguments(
                dir.path(),
                &exe,
                &["--disable-direct-composition".to_owned()]
            ),
            vec!["--in-process-gpu"]
        );
    }
}
