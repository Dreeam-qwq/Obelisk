//! The 64-bit libraries the guest needs before Wine can start a game.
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
    Ok(())
}
