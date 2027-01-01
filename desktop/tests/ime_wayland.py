"""Check IME caret placement on Wayland. Keep the test window focused until it closes."""
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile


# Move by whole double-width characters while disabled, then toggle in place.
# No preedit or further cursor movement should be needed to place candidates.
SHELL = r'''
import os, time
time.sleep(.7)
os.write(1, "\033[2J\033[5;1H一二三四五六\033[5;11H".encode())
for column in (9, 7, 5, 3, 3):
    time.sleep(.15)
    os.write(1, b"\033]1337;SetUserVar=ime_enabled=MA==\007\033[5;%dH" % column)
    time.sleep(.15)
    os.write(1, b"\033]1337;SetUserVar=ime_enabled=MQ==\007")
time.sleep(.25)
'''


def trace(pico):
    with tempfile.TemporaryDirectory(prefix="pico-ime-") as root:
        env = os.environ.copy()
        for key in ("HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"):
            env[key] = str(Path(root) / key)
            Path(env[key]).mkdir()
        config = Path(env["XDG_CONFIG_HOME"]) / "pico"
        config.mkdir()
        (config / "config.toml").write_text("local_persistence = false\n")
        shell = Path(root) / "probe"
        shell.write_text(f"#!{sys.executable}\n{SHELL}")
        shell.chmod(0o700)
        env.update(SHELL=str(shell), WAYLAND_DEBUG="client")
        return subprocess.run(
            [pico, "--new-instance"], cwd=root, env=env, stderr=subprocess.PIPE,
            timeout=10, check=True,
        ).stderr.decode(errors="replace")


def check(log):
    # Focus transitions also produce disable/enable pairs. Only compare
    # application requests from one uninterrupted text-input focus interval.
    calls = re.findall(
        r"zwp_text_input_v3[#@]\d+\.(enter|leave|enable|disable|set_cursor_rectangle|commit)\(([^)]*)\)",
        log,
    )
    positions = []
    disabled = enabling = False
    for name, args in calls:
        if name == "enter":
            positions.clear()
            disabled = enabling = False
        elif name == "leave" and len(positions) == 5:
            break
        elif name == "disable":
            disabled = True
        elif name == "enable" and disabled:
            disabled, enabling = False, True
        elif name == "set_cursor_rectangle":
            assert not disabled, "sent caret while disabled"
            if enabling:
                positions.append(tuple(map(int, args.split(","))))
                enabling = False
        elif name == "commit":
            assert not enabling, "re-enabled without restoring the caret in the same commit"
    assert len(positions) == 5, f"expected five activations, keep the window focused: {positions}"
    for previous, current in zip(positions[:3], positions[1:4]):
        distance = previous[0] - current[0]
        assert previous[1:] == current[1:] and abs(distance - 2 * current[2]) <= 2, positions
    assert positions[-1] == positions[-2], positions
    print("Wayland IME caret positions", positions)


if __name__ == "__main__":
    check(trace(Path(sys.argv[1]).resolve()))
