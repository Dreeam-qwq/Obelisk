#!/usr/bin/env python3
"""Build and exercise only the synthetic prototype in a fresh private APFS clone."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

SOURCE = Path(__file__).resolve().parents[1] / "camera-bridge"
MODULES = Path("linux/wine/lib/wine/x86_64-unix")
STOCK = {
    "avicap32.so": "a5fb3c9cbe8a4e68f25883cba3455d0cc1bcebb19445ff8200c28e18eec0c438",
    "qcap.so": "3120c6586b49671fd1141bb93bae3d9b7ff5e1bce5ae088f868da8b16a6a2a9b",
}


def hashes(root):
    return {name: hashlib.sha256((root / MODULES / name).read_bytes()).hexdigest()
            for name in STOCK}


def prepare(release):
    if not (SOURCE / "probe.c").is_file():
        sys.exit("The optional DirectShow matrix requires the local camera-bridge prototype; see README.md")
    if release != release.resolve(strict=True) or hashes(release) != STOCK:
        sys.exit("Expected the unmodified Voile release, not a symlink or a patched Wine")
    meta = json.loads((release / "runtime.json").read_text())
    if (meta["version"], meta["voile-wine"]) != (
        "v26.3.0-27", "293c3c70c0667be26d31fa5a00762bdca0ddf36c"
    ):
        sys.exit("Wrong Wine ABI")
    lab = Path(tempfile.mkdtemp(prefix="camera-", dir="/private/tmp"))
    print("Private lab:", lab, flush=True)
    library = lab / "Library"
    runtime = library / "Voile/current"
    runtime.parent.mkdir(parents=True)
    subprocess.run(["/bin/cp", "-cR", release, runtime], check=True)
    for path in (runtime / "linux" / name for name in
                 ("wine", "engine/wsd", "engine/fexdarwin-run", "root", "guest")):
        if path.resolve(strict=True) != path:
            sys.exit("Unexpected runtime symlink")
    if hashes(runtime) != STOCK:
        sys.exit("Clone verification failed")
    for name in STOCK:
        f = runtime / MODULES / name
        if f.resolve() != f or f.samefile(release / MODULES / name):
            sys.exit("Not a private copy")
    src = lab / "prototype"
    src.mkdir()
    for name in (".gitignore", "README.md", "camera.c", "probe.c", "host.py"):
        shutil.copyfile(SOURCE / name, src / name)
    # Never execute the prototype installer, launcher or fixed-path shell files.
    for name in ("build.sh", "probe.sh"):
        s = (SOURCE / name).read_text().replace(
            '$HOME/Library/Application Support/com.zagrios.obelisk',
            '${OBELISK_LIBRARY_DIRECTORY:?}')
        if "com.zagrios.obelisk" in s or "OBELISK_LIBRARY_DIRECTORY" not in s:
            sys.exit("Unexpected prototype paths")
        (src / name).write_text(s.replace("z=.build/ziglang/zig", 'z="${ZIG:?}"')
                              .replace(".build/ziglang/lib/", '"$(dirname "$z")"/lib/'))
    return lab


def run(lab):
    src = lab / "prototype"
    build = src / ".build"
    build.mkdir()
    endpoint = build / "home/.vc"
    env = dict(HOME=str(lab), OBELISK_LIBRARY_DIRECTORY=str(lab / "Library"),
               PATH="/usr/bin:/bin", ZIG=str(Path(os.environ["ZIG"]).resolve(strict=True)),
               ZIG_GLOBAL_CACHE_DIR=str(lab / "zig-cache"))
    def shell(name):
        return subprocess.run(["/bin/bash", name], cwd=src, env=env, timeout=90)
    shell("build.sh").check_returncode()
    if shell("probe.sh").returncode != 3:
        sys.exit("Expected no DirectShow camera before host startup")
    with subprocess.Popen([sys.executable, "-I", "host.py"], cwd=src, env=env) as host:
        try:
            for _ in range(100):
                if endpoint.is_socket():
                    break
                if host.poll() is not None:
                    sys.exit("Synthetic host exited")
                time.sleep(.05)
            else:
                sys.exit("Synthetic socket not ready")
            shell("probe.sh").check_returncode()
        finally:
            host.terminate()
    if endpoint.exists() or hashes(lab / "Library/Voile/current") != STOCK:
        sys.exit("Cleanup or isolation failure")
    print("PASS: endpoint removed and private base remains stock")


if __name__ == "__main__":
    if len(sys.argv) != 2 or not os.environ.get("ZIG"):
        sys.exit("Set ZIG and pass the absolute path of an unmodified v26.3.0-27 release")
    os.umask(0o077)
    release = Path(sys.argv[1])
    run(prepare(release))
    if hashes(release) != STOCK:
        sys.exit("Source changed")

