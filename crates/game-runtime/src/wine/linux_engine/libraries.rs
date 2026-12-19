//! Libraries installed in the guest prefix before Wine starts a game.
use super::{Config, Error, WINE_DLLS};
use crate::pe::{Machine, Program};
use obelisk_core::install;
use std::path::{Path, PathBuf};

/// The prefix must carry the selected runtime's Neptune libraries.
const GRAPHICS: [&str; 3] = ["d3d11.dll", "dxgi.dll", "d3d12.dll"];
/// The bridge to Neptune and the pair implementing SystemFunction036.
/// Wine normally copies these when it creates the prefix.
const BUILTINS: [&str; 3] = ["nptunix.dll", "advapi32.dll", "cryptbase.dll"];

fn usable(path: &Path) -> bool {
    Program::open(path).is_some_and(|program| {
        program.machine() == Machine::X86_64 && program.has_complete_sections()
    })
}

/// Paths relative to the runtime, also used to repair a release from its
/// verified archive. A truncated file or a redirected file cannot serve.
pub(crate) fn missing(runtime: &Path) -> Vec<PathBuf> {
    missing_in(runtime, WINE_DLLS)
}

/// [`missing`] for the Wine tree whose 64-bit DLLs are in `wine_dlls`,
/// relative to the runtime: Obelisk FX's Proton variants keep their own.
pub(super) fn missing_in(runtime: &Path, wine_dlls: &str) -> Vec<PathBuf> {
    GRAPHICS
        .iter()
        .map(|name| Path::new("windows").join(name))
        .chain(BUILTINS.iter().map(|name| Path::new(wine_dlls).join(name)))
        .filter(|relative| {
            !install::checked_file_path(runtime, relative).is_ok_and(|path| usable(&path))
        })
        .collect()
}

/// Repair an older, incomplete prefix in place. Keep existing native
/// libraries and never write through a link in the Windows directory.
/// `wine_dlls` is the selected Wine tree's 64-bit DLL folder.
pub(super) fn furnish(config: &Config, wine_dlls: &str) -> Result<(), Error> {
    let system = Path::new("drive_c/windows/system32");
    install::ensure_directory(&config.prefix, system).map_err(|_| Error::Storage)?;
    for (folder, names) in [("windows", GRAPHICS), (wine_dlls, BUILTINS)] {
        for name in names {
            let relative = system.join(name);
            let destination = install::checked_file_path(&config.prefix, &relative)
                .map_err(|_| Error::Storage)?;
            if folder == wine_dlls && usable(&destination) {
                continue;
            }
            let source = config.runtime.join(folder).join(name);
            crate::files::copy_library(&source, &destination)?;
        }
    }
    if wine_dlls == WINE_DLLS {
        // Overlay updates don't change Wine's release number, so wineboot
        // leaves the old audio renderer in existing Voile prefixes.
        refresh_mf(
            &config.runtime,
            &config.prefix,
            "wine/lib/wine/x86_64-windows/mf.dll",
            "drive_c/windows/system32/mf.dll",
            Machine::X86_64,
            "e8f2a5fa4f12fece07f43561be1189c4f07bac40c97888223e5aee628e1e0f99",
        )?;
        refresh_mf(
            &config.runtime,
            &config.prefix,
            "wine/lib/wine/i386-windows/mf.dll",
            "drive_c/windows/syswow64/mf.dll",
            Machine::X86,
            "1dc9dec27db5f14a1ee3f67f020d78ed0415e3d9f1b30c7e973b8bde65c4bd84",
        )?;
    }
    Ok(())
}

/// Only replace the exact FX build that crashed on IMFStreamSink::Flush.
/// Don't install Media Foundation where absent or overwrite native DLLs.
fn refresh_mf(
    runtime: &Path,
    prefix: &Path,
    source: &str,
    destination: &str,
    machine: Machine,
    old_sha: &str,
) -> Result<(), Error> {
    let Ok(copy) = install::checked_file_path(prefix, Path::new(destination)) else {
        return Ok(());
    };
    if copy.metadata().is_ok_and(|m| m.len() <= 1024 * 1024)
        && crate::sha(&copy).is_ok_and(|sha| sha == old_sha)
        && Program::installed(runtime, Path::new(source)).is_some_and(|pe| pe.machine() == machine)
    {
        crate::files::copy_library(&runtime.join(source), &copy)?;
    }
    Ok(())
}

#[test]
fn only_refresh_the_known_crashing_media_foundation_library() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = root.join("runtime.dll");
    let copy = root.join("prefix.dll");
    fs::write(&copy, b"old").unwrap();
    let old = crate::sha(&copy).unwrap();
    let refresh = || refresh_mf(root, root, "runtime.dll", "prefix.dll", Machine::X86_64, &old);
    fs::write(&source, b"partial").unwrap();
    refresh().unwrap();
    assert_eq!(fs::read(&copy).unwrap(), b"old");
    let patched = crate::wine::tests::pe();
    fs::write(&source, &patched).unwrap();
    refresh().unwrap();
    assert_eq!(fs::read(&copy).unwrap(), patched);
    fs::write(&copy, b"native").unwrap();
    refresh().unwrap();
    assert_eq!(fs::read(&copy).unwrap(), b"native");
    fs::remove_file(&copy).unwrap();
    refresh().unwrap();
    assert!(!copy.exists());
    let target = root.join("target");
    fs::write(&target, b"old").unwrap();
    std::os::unix::fs::symlink(&target, &copy).unwrap();
    refresh().unwrap();
    assert!(copy.is_symlink());
    assert_eq!(fs::read(target).unwrap(), b"old");
}
