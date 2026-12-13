//! A setting asks a question, not for access. Only the live app can provide
//! the private directory. No reply, late reply or incompatible target: play
//! normally, without a mount. No socket exists until the app sees Running.
use super::*;
use crate::{pe, wine};
use std::os::unix::fs::MetadataExt;

fn supported(config: &wine::Config, target: &Target) -> bool {
    cfg!(all(target_os = "macos", target_arch = "aarch64"))
        && config.settings.engine == wine::Engine::Linux
        && target.executable == Path::new("/bin/bash")
        && target.arguments.len() >= 9
        && target.arguments[0] == "-c"
        && target.arguments[2] == "obelisk-linux-engine"
        && target.arguments[1] == wine::linux_engine::LAUNCHER
        && Path::new(&target.arguments[3]) == config.runtime
        && target
            .program
            .as_deref()
            .and_then(pe::Program::open)
            .is_some_and(|pe| pe.machine() == pe::Machine::X86_64)
        && crate::voile::supports_linux_camera(&config.runtime)
}

fn mount(target: &mut Target, directory: &Path, uid: u32) -> bool {
    let Some(suffix) = directory
        .to_str()
        .and_then(|path| path.strip_prefix("/private/tmp/obelisk-camera-"))
    else {
        return false;
    };
    if suffix.len() != 8 || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }
    let Ok(meta) = directory.symlink_metadata() else {
        return false;
    };
    if !meta.is_dir()
        || meta.uid() != uid
        || meta.mode() & 0o077 != 0
        || !std::fs::read_dir(directory).is_ok_and(|mut entries| entries.next().is_none())
    {
        return false;
    }
    // Insert before all other options, never among the game's own arguments.
    target.arguments.splice(
        7..7,
        [
            "--bind".to_owned(),
            format!("/run/obelisk-camera={}:ro", directory.display()),
        ],
    );
    true
}

impl<P: Provider> Session<P> {
    pub(super) async fn offer_camera(
        &self,
        config: &wine::Config,
        key: &str,
        target: &mut Target,
    ) -> Result<(), Error> {
        let available = supported(config, target);
        let (send, mut answer) = tokio::sync::oneshot::channel();
        let uid = {
            let mut state = self.state.lock().unwrap();
            state.camera = Some(CameraOffer {
                title: target
                    .environment
                    .get(wine::linux_engine::APP_NAME)
                    .cloned()
                    .unwrap_or_default(),
                key: key.to_owned(),
                engine: config.runtime.join("engine/fexdarwin-run"),
                supported: available,
            });
            state.camera_answer = available.then_some(send);
            state.record.revision += 1;
            state.record.supervisor.uid
        };
        self.notify();
        if !available {
            return Ok(());
        }
        let deadline = Instant::now() + Duration::from_secs(30);
        let mounted = loop {
            self.check()?;
            if Instant::now() >= deadline {
                break false;
            }
            if let Ok(reply) = tokio::time::timeout(Duration::from_millis(100), &mut answer).await {
                break Instant::now() < deadline
                    && reply
                        .ok()
                        .flatten()
                        .is_some_and(|path| mount(target, &path, uid));
            }
        };
        if !mounted {
            let mut state = self.state.lock().unwrap();
            state.camera_answer = None;
            state.camera = None;
            state.record.revision += 1;
            drop(state);
            self.notify();
        }
        Ok(())
    }
}
