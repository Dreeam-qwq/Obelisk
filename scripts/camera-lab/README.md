# Camera v1 — isolated DirectShow development

This is a **synthetic** integration test, not an installer or a camera service for players.
No AVFoundation devices, user prefixes or game files are used. The standalone
[settings and consent tests](#m3--settings-and-live-launch-consent) need no Wine
checkout or prototype. The older DirectShow matrix below additionally needs the
unpublished local `scripts/camera-bridge` prototype (probe, launcher and baseline
sources); those files are not part of this checkout or CI.

## Run on Apple silicon

Use a trusted, stock Voile v26.3.0-27 release on APFS, Zig 0.14.1, macOS command line tools
and Python 3.11+. Pass absolute paths. Do not point these at the shared `current`.
Each command prints its private lab path in /private/tmp. The tools set
`OBELISK_LIBRARY_DIRECTORY` there, clone the release and build only in a second
private Wine copy. No shell launcher or installer from the original experiment is run
in place. Remove only the printed lab after its processes exit if you no longer need it.

```sh
cd scripts/camera-lab
export ZIG=/absolute/path/to/zig
release="/absolute/path/to/Voile/v26.3.0-27"
python3 -B synthetic.py "$release"
python3 -B integration.py "$release" /path/to/voile-wine /path/to/generated/windows
```

The second command requires this branch's Wine changes (`dlls/{avicap32,qcap}`
and `include/wine/obelisk_camera.h`). For the standalone build, generated IDL headers
such as strmif.h came from `usr/include/wine/wine/windows` in Debian's
`libwine-dev_11.0~repack-3_amd64.deb` (SHA-256
`026fb62e17206f6880a7fcbb54eb437b5914de629ec5808a47a25e02988e7864`).
Use an extracted directory, not a system installation. Source headers take precedence.
This is a targeted build of both Linux Unix modules. The PE-side bounds check is
compile-tested, not linked into the test release. A normal Voile build must use the
matching Wine submodule before distribution. Do not package these test binaries.

| Case | Expected result |
| --- | --- |
| Baseline, no host then old synthetic host | No camera, then 10 changing 640×480 RGB32 frames |
| New Wine, no camera mount | No bridge device |
| Two simultaneous FEX sessions given the same mount | Only the designated session sees the camera |
| Stop and restart the same graph | 10 sessions, 10 changing frames each; four corner colours, orientation and alpha checked |
| Unsupported handshake / busy | No enumeration / Run fails without capture |
| Incorrect length, truncated or stalled frame | No completed sample; the negative probes deliberately report failure |

Use the final matrix result, not just the first PASS line. Wine may log 0x80040209
when a graph is stopped with a frame in flight. An error during streaming is not a pass.

## Session boundaries for the application integration

```text
account + installation → supervisor::Client handoff → supervisor::session::serve/run
  authenticate / cloud / target / prepare_host → admission lock → helper.spawn/admit/confirm
  → game-exec → linux_engine/launch.sh → wsd + render + input + FEX → Wine + children
  → wineserver -w → wrapper finish trap → game.exit → launch.stopped → cloud settlement
```

* Before spawn, cancellation must drop a pending capability. After spawn, the
  supervisor owns the game and reaps failed admissions. The game may continue
  even if the app disappears (`supervisor/client.rs`, `session.rs`, and
  `a_detached_session_keeps_its_game_reserved_and_recovers`). A recovered client
  must not restore an old camera grant. Account revocation must stop capture
  even when the game itself keeps running. Neighbours share launch settings.
* The signed app must own consent, device selection and capture and retain
  a revocable session-bound connection to the supervisor. Stop on app disconnect,
  cancellation, failed exec, quit, revocation, sleep or device loss. A new grant
  requires explicit action. Do not put raw device IDs or tokens in launch logs.
* `linux_engine.rs::boot` has its own FEX binds; never expose the camera there.
  Only an approved game launch should add a private read-only directory via
  `launch.sh --bind`, separate from the supervisor control socket. Do not expose it
  in the permanent prefix or to prerequisites. The supervisor adds this bind
  just before admission. `supports_linux_camera` checks compatibility, not authorization.
* The M1 fixture starts a dedicated Darwin session with setsid before exec. Its server
  checks UID, peer PID, session ID and the FEX executable via LOCAL_PEERTOKEN.
  A socket path or UID alone is not a grant. This does not isolate code within
  one game. Production must bind the actual admitted leader's lifetime to the
  server, validate signed identities and prove the same property across the
  real exec helper, including leader exit and PID reuse. Never silently weaken
  checks if the actual launcher lacks a distinct session.
* Hardware acceptance requires a signed app to verify TCC, camera entitlement,
  usage description, revocation and release. The synthetic host neither proves real device behaviour nor acts as
  a grant for a game. Keep this path disabled on Proton, Rosetta and 32-bit Wine.

## Native macOS session (M2)

The app's Objective-C bridge in `apps/macos/Obelisk/Camera` owns capture. It
is not a daemon. The M1 C fixture is only a protocol fault injector. The M2
test instead links the same session service and pixel conversion as the app
with a fake source, without requesting TCC access or discovering devices.

1. Only the user's explicit enable action may call
   `OBCameraSession.requestVideoAccess`. Save only the hash of the selected
   device's unique ID. Never substitute a default device, persist a grant for neighbours,
   or put the ID in diagnostics. Only a video input/output is added.
2. For a supported, approved launch, hold a fresh session object in the app,
   bound to the account and admission, not to a window. Pass its private
   `directory` as a read-only camera mount for that launch alone. Before game
   admission the directory has no listener. After confirmation, call
   `activate(withSupervisor:game:engine:)` with both live identities from
   the supervisor record and the trusted runtime's FEX executable. Never
   infer the PIDs from a game name, the frontmost window or guest data.
3. The worker rechecks PID/UID/birth time and parentage, and pins the FEX
   executable path and CodeDirectory hash against the kernel peer audit token.
   Wine clients launched by a Windows child process may be reparented to
   launchd. For those clients only, require both the admitted wrapper's own
   process group and its live supervisor's private Darwin session. A sibling
   guest in the same session gets no device. This is not a sandbox between
   components inside one game.
4. Query and reserve do not open the camera. First pull starts capture on the
   worker. At most one source streams at a time. AVFoundation drops late
   frames; only the latest BGRA buffer is held. The connection sets rotation
   and disables mirroring, Accelerate scales with letterboxing, and the host
   sends bottom-up BGR24. Stop/idle allows reopening within the same grant.
   The `state` property reports waiting, capturing and terminal errors.
5. Explicitly stop or drop the lease on cancellation, loss of supervision,
   account revocation, player stop and session end. Sleep, app termination,
   identity loss and device interruption also end the lease. Revoked leases
   cannot be activated again. No default camera is enabled.

### Synthetic validation

After the M1 integration run, with `rcodesign` 0.29.0 in `.build` or specified
by `RCODESIGN`, set `CAMERA_LAB_KEY` to the basename of a local self-signed
PEM certificate/key pair (`.crt`, `.key`) outside the checkout. Default:
`~/Library/Application Support/ObeliskCameraLab/lab`. Keep keys private.
The build verifies the leaf fingerprint and uses no timestamp service.
The local identity is **not** an Apple development identity and changes
neither the app's Apple signature requirement nor system trust.

```sh
cd scripts/camera-lab
bash build-native.sh
python3 -B native.py /private/tmp/camera-XXXXXXXX  # path printed by integration.py
```

Use Python 3.11+ for the native lab. The launcher supplies synthetic supervisor
identities. The reparented case uses Windows cmd.exe to launch the probe
and a competing guest in another process group. Tests cover padded
rows, letterboxing, asymmetric quadrants, ten start/stop cycles, simultaneous
guests, stale identity, cancellation, denial, restriction, busy, frame timeout,
unplug, stop, detachment, sleep, quit and wrapper death after streaming.
Negative cases intentionally print probe failures; check `PASS <case>`.
No camera frames are logged. This does not validate a signed Obelisk launch,
TCC attribution, real-device rotation, first-frame latency or LED release.

## M3 — settings and live launch consent

With a compatible build, select Linux in Launch Settings, then Camera →
Show Cameras. This is the only button that can request macOS video access.
Choose a device by name. Only its SHA-256 key is saved as a local installation
choice, not the raw device ID or a grant. Old settings, reset and switching
away from Linux leave the camera off. Changes apply on the next launch.

The supervisor checks the selected runtime and the launched x86-64 PE, then
asks the app via a live Observe reply. A new approval is required for **each**
launch, including the same installation under a different account. Play
Without Camera, no reply within 30 seconds, or missing permission/device:
continue without a mount. The one-shot answer travels over the existing
control socket. Neither the grant nor the private host directory goes in the
journal or launch diagnostics. Only the final game target gets the read-only
bind. A recovered session cannot restore it.

Select **Obelisk Mac Camera** in the game. The Obelisk menu bar item shows
waiting, in use or an error. Stop Sharing Camera ends this grant for good;
restart the game and allow again to resume. Closing a window alone is not
detaching the app: the menu bar control remains available. Signing out,
losing supervision or exiting the game ends access.

Synthetic checks from the repository root, using development bindings:

```sh
cargo test --locked -p game-runtime -p obelisk-bridge --lib
./scripts/build-rust.sh
bash scripts/camera-lab/test-control.sh "$PWD/target/aarch64-apple-darwin/debug"
```

The Rust fixture exercises the supervisor process, control socket, real Linux
target construction and fake exec helper. The Swift executable links the
generated bindings and production controller with a fake catalog and lease;
no UI or camera permission request is made. The native lab above tests the
signed service separately through FEX/Wine. These do not replace a full
Xcode app build, permission testing or an in-game acceptance run.
