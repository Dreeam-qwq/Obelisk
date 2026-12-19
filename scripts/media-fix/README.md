# Local Voile media build for Obelisk FX

The [Voile Linux build](https://github.com/Dreeam-qwq/Voile/commit/bf6985c06efb30f182ae23658ff057423780d9cd)
supersedes the local 1.26.2 decoder patch. With 852×480 H.264 a seek could abort
with `video meta uses 864x480 instead of 852x480`. Upstream gst-libav
[!8963](https://gitlab.freedesktop.org/gstreamer/gstreamer/-/merge_requests/8963)
changed H.264 pool handling. Use its released implementation, not a per-game
plugin override.

On Apple silicon, build the linked Voile branch per its README. This script
uses its `build/linux/sysroot` and `build/linux/src`, not a release archive.
Place Voile beside Obelisk or set `VOILE_SOURCE`. Use a trusted FX
v0.1.14-metalfx installation on debian-root-trixie-20261109 as the base
(default: Obelisk's Voile/current; override with `FX_RUNTIME`).

From this folder, with jq on PATH and a new destination on the same APFS volume:

```sh
mkdir -p .build
./build.sh "$PWD/.build/current"
VOILE_LINUX="$PWD/.build/current/linux" python3 test.py --repeat 2
```

To include macOS input source switching, build the matching local
`voile-lkd` branch (`dev/fx` based on `v0.1.14-metalfx`, commit `4404cd0`).
Use this instead of the build command above, then run the same regression:

```sh
../../../voile-lkd/wsd/build.sh
FX_WSD="$PWD/../../../voile-lkd/wsd/bin/wsd" ./build.sh "$PWD/.build/current"
```

Only use your own trusted wsd build; an ad hoc signature checks integrity, not
authorship. In the game application menu use **Switch Input Source**, or the
enabled macOS Control-Space and Control-Option-Space shortcuts. This changes
the host input source, not Wine IME composition or the game's Tab binding.

By default this clones the entire FX runtime and overlays only the guest GStreamer
core, selected base components, scanner, gst-libav and license files.
It keeps FX's streaming plugins, FFmpeg, Wine, overlay metadata and macOS
engine. It checks the elements in a fresh guest home before publishing the
clone, and records the version under `linux.gstreamer` in its runtime.json.
Neither command changes the installed runtime, release pin, feed or game.
For local use only; check license and source obligations before distribution.
An FX overlay refresh can replace local changes.

The test needs Zig 0.14.1 (PATH or `ZIG`), Python 3.10+ and ffmpeg with
libx264. It serves generated HLS on loopback and runs a Windows IMFSourceReader
in a temporary home. It checks system plugin loading, NV12 and I420 dimensions,
sample sizes, six seeks, 2,832 samples, EOS and exit status. Without
`VOILE_LINUX` it tests the installed FX runtime read-only. Stock Voile without
FX is not an HLS control.

## Audio renderer crash during HLS playback

This is separate from the decoder issue above. The FX Wine build at
`320857e` can reset a null audio client on `IMFStreamSink::Flush`. The
[Voile dev/camera overlay](https://github.com/Dreeam-qwq/Voile/tree/dev/camera)
needs `dev/camera/wine-mf-sar-flush.patch` (Wine 53b53452 and 37fd158b).
Build the overlay with that patch before updating prefixes. The GStreamer
build script alone does not replace Wine.

On launch, Obelisk copies the selected Linux Voile runtime's `mf.dll` over
the two known broken copies in existing prefixes, identified by SHA-256.
It leaves Proton, missing DLLs and other builds alone. A runtime without
the Wine fix cannot repair the crash. Run Voile's `tests/mf-sar-flush.c`
in a fresh guest prefix with audio output to exercise flush before setting
a media type, with a type and after shutdown. The video seek probe does
not exercise this audio sink.
