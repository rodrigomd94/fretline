"""Linux desktop/Pi comparison: sample the release binary and its ffplay children."""
import argparse
import os
from pathlib import Path
import subprocess
import tempfile
import time


def sample(pid):
    # /proc/PID/stat fields 14+15: own CPU ticks; field 24: resident pages.
    try:
        fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
        return int(fields[11]) + int(fields[12]), int(fields[21])
    except (FileNotFoundError, ProcessLookupError):
        return 0, 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("song")
    parser.add_argument("start", type=float)
    parser.add_argument("end", type=float)
    args = parser.parse_args()
    binary = Path(__file__).resolve().parent / "target/release/fretline"
    command = [binary, "preview", args.song, "--loop", str(args.start), str(args.end), "1"]
    with tempfile.TemporaryFile() as frames:
        started = time.monotonic()
        with subprocess.Popen(command, stdout=frames, env={**os.environ, "SDL_AUDIODRIVER": "dummy"}) as p:
            child_list = Path(f"/proc/{p.pid}/task/{p.pid}/children")
            peaks = [0, 0]
            ticks = {}
            while p.poll() is None:
                try:
                    children = child_list.read_text().split()
                except (FileNotFoundError, ProcessLookupError):
                    children = []
                for pid in [p.pid, *map(int, children)]:
                    cpu, rss = sample(pid)
                    ticks[pid] = max(ticks.get(pid, 0), cpu)
                    group = int(pid != p.pid)
                    peaks[group] = max(peaks[group], rss)
                time.sleep(0.025)
            if p.returncode:
                raise SystemExit(p.returncode)
        elapsed = time.monotonic() - started
        frames.seek(0)
        count = sum(b"\x1b[HFRETLINE" in line for line in frames)
    print(f"{elapsed:.2f}s wall, {count} frames emitted; dummy audio, no terminal painting")
    own = ticks.pop(p.pid, 0)
    for label, tick, rss in zip(("Fretline", "ffplay"), (own, sum(ticks.values())), peaks):
        percent = 100 * tick / os.sysconf("SC_CLK_TCK") / elapsed
        mib = rss * os.sysconf("SC_PAGE_SIZE") / (1024**2)
        print(f"{label}: ~{percent:.1f}% of one core, {mib:.1f} MiB sampled peak RSS")


if __name__ == "__main__":
    main()
