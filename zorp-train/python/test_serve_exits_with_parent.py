import os
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))


def test_a_served_model_exits_when_zorp_does(tmp_path):
    # Zorp quitting never runs its kill-on-drop, so the server watches for
    # itself: a parent shell starts it and is killed, and the server follows.
    pid_file = tmp_path / "pid"
    script = os.path.join(HERE, "mlx_serve.py")
    parent = subprocess.Popen(
        ["sh", "-c", f'"{sys.executable}" "{script}" --checkpoint "{tmp_path}" --port 0 '
         f'>/dev/null 2>&1 & echo $! > "{pid_file}"; sleep 60']
    )
    for _ in range(50):
        if pid_file.exists() and pid_file.read_text().strip():
            break
        time.sleep(0.1)
    child = int(pid_file.read_text())
    time.sleep(1)
    os.kill(child, 0)
    parent.kill()
    parent.wait()
    for _ in range(50):
        try:
            os.kill(child, 0)
        except ProcessLookupError:
            return
        time.sleep(0.2)
    os.kill(child, 9)
    raise AssertionError("the served model outlived the app that started it")
