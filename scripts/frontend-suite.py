#!/usr/bin/env python3
"""Run every frontend test, one line per file. New test files are found, never listed by hand.

  python3 scripts/build-frontend.py && python3 scripts/frontend-suite.py [--port 8787] [--jobs 2] [--shard 1/2] [--only e2e,pools]

Every job has a mock server of its own, and all share one with 300 ms per answer. A file that fails
runs once more on its own at the end and both results are shown: "FAIL then ok" is a test that
depends on the machine's load, to be looked at, and does not fail the run.
"""
import argparse
import os
import queue
import subprocess
import sys
import threading
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LIMIT_S, HEALTHY_S, POLL_S = 900, 60, 0.5
SLOW_MS = 300
TAIL_LINES = 15


def test_files():
    pages = [f for f in (ROOT / "frontend/tests").glob("*.py") if "__main__" in f.read_text()]
    return sorted(pages) + sorted((ROOT / "frontend/mock").glob("test_*.py"))


def chosen(files, only, shard):
    if only:
        names = set(only.split(","))
        unknown = names - {f.stem for f in files}
        if unknown:
            sys.exit(f"no such test: {', '.join(sorted(unknown))}")
        files = [f for f in files if f.stem in names]
    part, parts = (int(n) for n in shard.split("/"))
    return files[part - 1::parts]


class Mocks:
    """The mock servers of a run; their logs go next to the tests' logs."""

    def __init__(self, logs):
        self.logs, self.running = logs, []

    def start(self, port, *extra):
        with open(self.logs / f"mock-{port}.log", "w") as out:
            self.running.append(subprocess.Popen(
                [sys.executable, "scripts/mock-api.py", "--port", str(port), *extra],
                cwd=ROOT, stdout=out, stderr=subprocess.STDOUT))
        end = time.time() + HEALTHY_S
        while time.time() < end and self.running[-1].poll() is None:
            try:
                urllib.request.urlopen(f"http://127.0.0.1:{port}/api/health", timeout=5).read()
                return
            except OSError:
                time.sleep(POLL_S)
        self.stop()
        sys.exit(f"the mock on port {port} did not start: {(self.logs / f'mock-{port}.log').read_text()}")

    def stop(self):
        for process in self.running:
            process.terminate()


def run(file, port, slow, logs):
    """(exit code, seconds, log path) of one test file."""
    text, log = file.read_text(), logs / f"{file.parent.name}-{file.stem}.log"
    command = [sys.executable, str(file)]
    if '"--base"' in text or "marketkit" in text:
        command += ["--base", f"http://127.0.0.1:{port}"]
    if '"--slow"' in text:
        command += ["--slow", f"http://127.0.0.1:{slow}"]
    started = time.time()
    with open(log, "w") as out:
        try:
            code = subprocess.run(command, cwd=ROOT, stdout=out, stderr=subprocess.STDOUT, timeout=LIMIT_S).returncode
        except subprocess.TimeoutExpired:
            code = f"no end after {LIMIT_S} s"
    return code, time.time() - started, log


def first_pass(files, ports, slow, logs):
    """Runs the files side by side, one worker per port; returns those that failed."""
    todo, failed = queue.Queue(), []
    for file in files:
        todo.put(file)

    def work(port):
        while True:
            try:
                file = todo.get_nowait()
            except queue.Empty:
                return
            code, seconds, _ = run(file, port, slow, logs)
            print(f"{'ok  ' if code == 0 else 'FAIL'} {file.parent.name}/{file.stem} {seconds:.0f}s", flush=True)
            if code != 0:
                failed.append(file)

    threads = [threading.Thread(target=work, args=(port,)) for port in ports]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    return failed


def second_pass(files, port, slow, logs):
    """Runs each failed file alone; returns those that fail again."""
    bad = []
    for file in files:
        first = (logs / f"{file.parent.name}-{file.stem}.log").read_text().splitlines()[-TAIL_LINES:]
        code, seconds, log = run(file, port, slow, logs)
        print(f"rerun {file.parent.name}/{file.stem}: {'FAIL then ok' if code == 0 else 'FAILS TWICE'} {seconds:.0f}s")
        print("   first run: " + "\n   ".join(first))
        if code != 0:
            bad.append(file.stem)
            print("   second run: " + "\n   ".join(log.read_text().splitlines()[-TAIL_LINES:]), flush=True)
    return bad


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=8787)
    ap.add_argument("--jobs", type=int, default=2)
    ap.add_argument("--only", default="")
    ap.add_argument("--shard", default="1/1", help="part/parts, both from 1")
    ap.add_argument("--logs", type=Path, default=ROOT / "frontend/test-logs")
    a = ap.parse_args()
    a.logs.mkdir(parents=True, exist_ok=True)
    files, ports, slow = chosen(test_files(), a.only, a.shard), range(a.port, a.port + a.jobs), a.port + a.jobs
    mocks = Mocks(a.logs)
    try:
        for port in ports:
            mocks.start(port)
        mocks.start(slow, "--latency-ms", str(SLOW_MS))
        failed = first_pass(files, ports, slow, a.logs)
        bad = second_pass(failed, a.port, slow, a.logs)
    finally:
        mocks.stop()
    flaky = [f.stem for f in failed if f.stem not in bad]
    print(f"{len(files)} files, failed: {bad or 'none'}, only when run together: {flaky or 'none'}, load {os.getloadavg()[0]:.0f}")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
