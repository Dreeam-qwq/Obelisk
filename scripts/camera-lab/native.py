"""Run the native service with fake BGRA buffers and M1's isolated DirectShow graph."""
from pathlib import Path
import os
import select
import subprocess as sp
import sys

from integration import finish

APP = Path(__file__).resolve().parent / ".build/CameraLab.app/Contents/MacOS/CameraLab"


def launch(lab, name, via_cmd):
    env = dict(HOME=str(lab), PATH="/usr/bin:/bin", OBELISK_LIBRARY_DIRECTORY=str(lab / "Library"))
    script = (lab / name / "run.sh").read_text()
    if via_cmd:
        # cmd.exe launches the probe as a separate Wine client, reparented to launchd.
        assert "wine /opt/game/probe.exe;" in script
        script = script.replace("wine /opt/game/probe.exe;", r"wine cmd.exe /c Z:\\opt\\game\\probe.exe;")
    return sp.Popen(["/bin/bash", "-c", 'read -r CAMERA || exit 1; export CAMERA; exec /bin/bash -c "$1" run.sh',
                     "camera-wrapper", script], cwd=lab / name, stdin=sp.PIPE, env=env, process_group=0)


def test(lab, mode):
    engine = lab / "Library/Voile/current/linux/engine/fexdarwin-run"
    via_cmd = mode == "reparented"
    if via_cmd:
        assert os.getsid(0) == os.getpid()
        mode = "normal"
    game = launch(lab, "m1", via_cmd)
    host = other = None
    try:
        host = sp.Popen([APP, str(game.pid), engine, mode], stdout=sp.PIPE, text=True)
        if mode in ("wrong-birth", "cancel"):
            assert host.wait(timeout=5) == 0
            print("PASS", mode, flush=True)
            return
        endpoint = host.stdout.readline()
        assert endpoint.startswith("/private/tmp/obelisk-camera-")
        if mode == "normal":
            other = launch(lab, "other", via_cmd)
            other.stdin.write(endpoint.encode())
            other.stdin.close()
        game.stdin.write(endpoint.encode())
        game.stdin.close()
        if mode == "crash":
            # End only this test's wrapper. FEX follows its own supervisor PID.
            assert select.select([host.stdout], [], [], 25)[0]
            assert host.stdout.readline() == "streaming\n"
            game.terminate()
        status = game.wait(timeout=50)
        if other:
            assert other.wait(timeout=30) == 3
        assert host.wait(timeout=6) == 0
        result = host.stdout.read().strip()
        assert not Path(endpoint.strip()).exists()
        if mode == "normal":
            assert status == 0 and "starts=10 stops=10" in result
        elif mode in ("busy", "denied", "restricted"):
            assert status == 3 and "starts=0 stops=0" in result
        elif mode == "crash":
            assert "starts=1 stops=1" in result
        else:
            assert status == 4 and "starts=1 stops=1" in result
        print("PASS", "reparented" if via_cmd else mode, result, flush=True)
    finally:
        for process in (other, game, host):
            if process is not None:
                finish(process)


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) < 2:
        sys.exit("Run native.py with the private directory printed by integration.py")
    lab = Path(sys.argv[1]).resolve(strict=True)
    if lab.parent != Path("/private/tmp") or not lab.name.startswith("camera-") or lab.stat().st_uid != os.getuid():
        sys.exit("Expected a private camera lab")
    # Mirror detach_supervisor(): a private session, with sibling games in distinct groups.
    if os.getsid(0) != os.getpid():
        sys.exit(sp.run([sys.executable, "-B", *sys.argv], start_new_session=True).returncode)
    for mode in sys.argv[2:] or ("cancel", "wrong-birth", "normal", "reparented", "denied", "busy", "restricted",
                               "stop", "detach", "unplug", "timeout", "sleep", "quit", "crash"):
        test(lab, mode)
