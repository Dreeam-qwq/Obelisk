"""Integration test of the Linux Wine camera modules with a native synthetic server."""
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys
import tempfile

import synthetic

HERE = Path(__file__).resolve().parent


def build(lab, source, headers, zig):
    engine = lab / "Library/Voile/current/linux"
    work = lab / "m1"
    work.mkdir()
    (work / "game").mkdir()
    (work / "run").mkdir()
    (work / "home").mkdir()
    sp.run(["/bin/cp", "-cR", engine / "wine", work / "wine"], check=True)
    sp.run(["clang", "-Wall", "-Wextra", "-Werror", "-O2", HERE / "fixture.c",
            "-o", lab / "fixture"], check=True)
    (work / "config.h").write_text("""#define __WINE_CONFIG_H
#define HAVE_UNISTD_H 1
#define HAVE_SYS_TYPES_H 1
#define HAVE_SYS_SOCKET_H 1
#define HAVE_SYS_MMAN_H 1
#define HAVE_PTHREAD_H 1
#define HAVE_STDINT_H 1
#define HAVE_INTTYPES_H 1
""")
    unix = Path("wine/lib/wine/x86_64-unix")
    for module in ("avicap32", "qcap"):
        sp.run([zig, "cc", "-target", "x86_64-linux-gnu.2.36", "-O2", "-shared", "-fPIC",
                "-fshort-wchar", "-fno-strict-aliasing", "-fvisibility=hidden", "-D__WINESRC__",
                "-DWINE_UNIX_LIB", "-D_GNU_SOURCE", "-DHAVE_LINUX_VIDEODEV2_H", "-DHAVE_ASM_TYPES_H",
                "-I", work, "-I", source / "include", "-I", headers, "-Wl,-z,max-page-size=16384",
                source / "dlls" / module / "v4l.c", engine / unix / "ntdll.so",
                "-o", work / unix / (module + ".so")], check=True)
    # Compile the PE-side bounds check too. The running graph uses the stock PE DLL.
    sp.run([zig, "cc", "-target", "x86_64-windows-gnu", "-fshort-wchar", "-D__WINESRC__",
            "-D__WINE_PE_BUILD", "-I", source / "include", "-I", headers, "-c",
            source / "dlls/qcap/vfwcapture.c", "-o", work / "vfwcapture.o"], check=True)
    shutil.copyfile(lab / "prototype/probe.c", work / "probe.c")
    sp.run(["/usr/bin/patch", "-s", "-f", "probe.c", HERE / "pattern.patch"], cwd=work, check=True)
    sp.run([zig, "cc", "-target", "x86_64-windows-gnu", "-O2", "-isystem",
            zig.parent / "lib/libc/include/any-windows-any", "-nostdlib", "-Wl,--entry,mainCRTStartup",
            work / "probe.c", "-lkernel32", "-lole32", "-o", work / "game/probe.exe"], check=True)
    script = (lab / "prototype/probe.sh").read_text().replace(
        'cd "$(dirname "$0")/.build"', 'cd "$(dirname "$0")"').replace(
        'obelisk=$PWD/run"', 'obelisk=$PWD/run${CAMERA:+;/run/obelisk-camera=$CAMERA:ro}"')
    (work / "run.sh").write_text(script)


def launch(lab, directory, endpoint=None):
    env = dict(HOME=str(lab), PATH="/usr/bin:/bin", OBELISK_LIBRARY_DIRECTORY=str(lab / "Library"))
    if endpoint:
        env["CAMERA"] = endpoint
    return sp.Popen(["/bin/bash", "-c", 'read -r line || exit 1; exec /bin/bash run.sh'],
                    stdin=sp.PIPE, cwd=lab / directory, env=env, start_new_session=True)


def finish(proc):
    if proc.poll() is None:
        proc.terminate()
    proc.wait(timeout=5)


def test(lab, mode):
    with tempfile.TemporaryDirectory(dir=lab) as root:
        game = launch(lab, "m1", root)
        host = other = None
        try:
            host = sp.Popen([lab / "fixture", Path(root) / "v1.sock", str(game.pid),
                             lab / "Library/Voile/current/linux/engine/fexdarwin-run", mode],
                            stdout=sp.PIPE, text=True)
            assert host.stdout.readline() == "ready\n"
            if mode == "normal":
                # Deliberately give an unrelated FEX session the same socket mount.
                other = launch(lab, "other", root)
                other.stdin.write(b"go\n")
                other.stdin.close()
            game.communicate(b"go\n", timeout=55)
            if other:
                assert other.wait(timeout=30) == 3
            assert host.wait(timeout=5) == 0
            events = host.stdout.read().splitlines()
            assert not (Path(root) / "v1.sock").exists()
            print(mode, events, "probe exit:", game.returncode, flush=True)
            if mode == "normal":
                assert "denied" in events
                assert [e for e in events if e != "denied"] == ["start", "stop"] * 10
                assert game.returncode == 0
            elif mode in ("mismatch", "busy"):
                assert events == [] and game.returncode == (3 if mode == "mismatch" else 2)
            else:
                assert events == ["start", "stop"] and game.returncode == 4
        finally:
            for proc in (game, other, host):
                if proc is not None:
                    finish(proc)


def suite(lab):
    game = launch(lab, "m1")
    try:
        game.communicate(b"go\n", timeout=90)
        assert game.returncode == 3
    finally:
        finish(game)
    # A separate prefix, Wine, sockets and Darwin session for the second game.
    sp.run(["/bin/cp", "-cR", lab / "m1", lab / "other"], check=True)
    for mode in ("normal", "mismatch", "busy", "bad-size", "short", "stall"):
        test(lab, mode)
    assert synthetic.hashes(lab / "Library/Voile/current") == synthetic.STOCK
    print("PASS: camera v1 synthetic matrix")


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 4:
        sys.exit("Use python3 integration.py RELEASE VOILE_WINE GENERATED_WINDOWS_HEADERS with ZIG set")
    os.umask(0o077)
    release, source, headers = map(Path, sys.argv[1:])
    zig = Path(os.environ["ZIG"]).resolve(strict=True)
    lab = synthetic.prepare(release)
    os.environ["ZIG_GLOBAL_CACHE_DIR"] = str(lab / "zig-cache")
    build(lab, source.resolve(strict=True), headers.resolve(strict=True), zig)
    suite(lab)
    assert synthetic.hashes(release) == synthetic.STOCK

