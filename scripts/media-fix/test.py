#!/usr/bin/env python3
"""Run an isolated HLS seek regression against the installed FX guest, read-only."""
import argparse
import functools
import http.server
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time

HERE = Path(__file__).resolve().parent
DEFAULT = Path.home() / "Library/Application Support/com.zagrios.obelisk/Voile/current/linux"
RUNTIME = Path(os.environ.get("VOILE_LINUX", DEFAULT))
ENGINE = RUNTIME / "engine"
ZIG = shutil.which(os.environ.get("ZIG", "zig"))


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def handle(self):
        try:
            super().handle()
        except (BrokenPipeError, ConnectionResetError):
            pass  # A seek may cancel an in-flight segment request.

    def log_message(self, *args):
        pass


def probe(root, port, fmt):
    env = dict(os.environ, FEXDARWIN_LKD="1", FEXDARWIN_ROOT=str(RUNTIME / "root"),
               FEXDARWIN_ROOT_RO="1",
               FEXDARWIN_BIND=f"/opt/wine={RUNTIME}/wine:ro;/opt/obelisk={RUNTIME}/guest:ro;"
                              f"/opt/game={root}/game:ro;"
                              f"/home/user={root}/home;/run/obelisk={root}/run")
    guest = ["HOME=/home/user", "USER=user", "LOGNAME=user", "PATH=/opt/wine/bin:/usr/bin:/bin",
             "WINEPREFIX=/home/user/prefix", "WINEARCH=win64", "WINEDEBUG=-all",
             "WINEDLLOVERRIDES=mscoree,mshtml=;winemenubuilder.exe=d",
             "GST_DEBUG=1,GST_PLUGIN_LOADING:4", "GST_DEBUG_NO_COLOR=1",
             f"URL=http://127.0.0.1:{port}/stream.m3u8", f"FMT={fmt}"]
    cmd = [ENGINE / "run-with-timeout.sh", "60", ENGINE / "fexdarwin-run", "--cwd", "/opt/game"]
    for var in guest:
        cmd.extend(["--env", var])
    cmd.extend(["/bin/sh", "-c", "wineserver -p0; wine probe.exe; rc=$?; wineserver -w; exit $rc"])
    result = subprocess.run(cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    plugin = "/usr/lib/x86_64-linux-gnu/gstreamer-1.0"
    log = result.stdout
    if (result.returncode or f'plugin "{plugin}/libgstlibav.so" loaded' not in log
            or "EOS: 2832 samples, 6 seeks" not in log or "video meta uses" in log):
        raise SystemExit(f"{fmt}: failed (rc={result.returncode})\n{log[-2000:]}")
    print(f"{fmt}: 2832 samples, 6 seeks, EOS", flush=True)


def run(root, args):
    game, hls, sockets = root / "game", root / "hls", root / "run"
    for path in [game, hls, sockets, root / "home/prefix"]:
        path.mkdir(mode=0o700, parents=True)
    subprocess.run([ZIG, "cc", "-target", "x86_64-windows-gnu", "-O2", "-isystem",
                    Path(ZIG).resolve().parent / "lib/libc/include/any-windows-any",
                    "-nostdlib", "-Wl,--entry,mainCRTStartup", HERE / "probe.c", "-lkernel32",
                    "-lole32", "-luser32", "-lmfplat", "-lmfreadwrite", "-o", game / "probe.exe"],
                   check=True)
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i",
                    "testsrc2=size=852x480:rate=24", "-frames:v", "2400", "-c:v", "libx264",
                    "-threads", "2", "-preset", "ultrafast", "-g", "48", "-bf", "2", "-crf", "29",
                    "-f", "hls", "-hls_time", "2", "-hls_list_size", "0", hls / "stream.m3u8"],
                   check=True)
    handler = functools.partial(QuietHandler, directory=hls)
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        wsd = subprocess.Popen([ENGINE / "wsd", "--dir", sockets, "--headless"],
                               env=dict(os.environ, WSD_HEADLESS="1"), stderr=subprocess.DEVNULL)
        try:
            for _ in range(100):
                if wsd.poll() is not None:
                    raise SystemExit(f"Headless wsd exited ({wsd.returncode})")
                if (sockets / "wsd.sock").is_socket():
                    break
                time.sleep(0.05)
            else:
                raise SystemExit("Headless wsd did not start")
            for _ in range(args.repeat):
                for fmt in ["NV12", "I420"]:
                    probe(root, server.server_port, fmt)
        finally:
            wsd.terminate()
            server.shutdown()
            wsd.wait(timeout=5)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repeat", type=int, default=1)
    args = parser.parse_args()
    if not ZIG or args.repeat < 1:
        parser.error("Zig and a positive repetition count are required")
    with tempfile.TemporaryDirectory(dir="/tmp", prefix="hls-") as tmp:
        run(Path(tmp), args)
