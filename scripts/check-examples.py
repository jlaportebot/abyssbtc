#!/usr/bin/env python3
"""Runs every curl and Python example shown on /docs against a running demo server.

  abyss --demo --static-dir frontend/dist --listen 127.0.0.1:8787
  python3 scripts/check-examples.py --base http://127.0.0.1:8787

frontend/tests/docs.py runs the four Python examples in CI. This script adds what needs the real
server: every route's curl and the shell examples. The demo chain's block hashes are not hashes of
its headers, so the Python proof example cannot pass here; docs.py runs it on a real block.
Exit status 1 when an example fails.
"""
import argparse
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import urllib.request
from pathlib import Path

from playwright.sync_api import sync_playwright

WAIT_MS = 90000
RUN_S = 90
STREAM_S = 8
OK_STATUS = ("200", "202")
PY_ARGS = {
    "api-script-history": ["$ADDRESS"],
    "api-script-balances": ["addresses.txt", "2026-09-30"],
    "api-script-proof": ["$TXID"],
    "api-script-follow": [],
}
FOLLOW = "api-script-follow"
NEEDS_REAL_HASHES = "api-script-proof"
CODES = "els => els.map(e => [e.id, [...e.querySelectorAll('pre code')].map(c => c.textContent)])"


def get(base, path):
    with urllib.request.urlopen(base + path, timeout=30) as answer:
        return json.load(answer)


def samples(base):
    """Real identifiers of the server, as the shell variables the examples use."""
    height = get(base, "/api/tip")["height"] - 20
    txid = get(base, f"/api/block/{height}/txs?per_page=3")["txs"][1]["txid"]
    outputs = get(base, f"/api/tx/{txid}")["outputs"]
    address = next(o["address"] for o in outputs if o.get("address"))
    slug = get(base, "/api/pools")["pools"][0]["slug"]
    return {"ADDRESS": address, "TXID": txid, "HEIGHT": str(height), "ID": str(height),
            "Q": str(height), "SLUG": slug, "N": "0"}


def examples(base):
    """(route examples, script examples) as rendered on the page."""
    with sync_playwright() as p:
        browser = p.chromium.launch(args=["--no-sandbox"])
        page = browser.new_page()
        page.goto(base + "/docs?tab=api")
        page.wait_for_selector("#doc-api[data-ready]", timeout=WAIT_MS)
        routes = page.eval_on_selector_all("#doc-api .route", CODES)
        tasks = page.eval_on_selector_all("#doc-api .doc-sec[id^='api-script']", CODES)
        browser.close()
    return routes, tasks


def run(command, workdir, env, seconds):
    """(exit code or None when still running after `seconds`, output)."""
    process = subprocess.Popen(["bash", "-c", command], cwd=workdir, env=env, start_new_session=True,
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    try:
        output, _ = process.communicate(timeout=seconds)
        return process.returncode, output.decode(errors="replace")
    except subprocess.TimeoutExpired:
        os.killpg(process.pid, signal.SIGTERM)
        output, _ = process.communicate()
        return None, output.decode(errors="replace")


def check_route(command, workdir, env):
    """An error line, or None when the server answered the command."""
    stream = " -N " in command
    # -D - shows the headers, so that a stream with no event yet still proves it was accepted.
    command = command.replace("curl ", 'curl -D - -w "\\nHTTP=%{http_code}\\n" ', 1)
    code, output = run(command, workdir, env, STREAM_S if stream else RUN_S)
    if stream and code is None:
        return None if "200 OK" in output else f"no stream: {output[-200:]}"
    status = re.findall(r"HTTP=(\d+)", output)
    return None if status and status[-1] in OK_STATUS else f"{code} {output[-200:]}"


def check_task(task, shell, python, workdir, env):
    """Error lines of one script task's two examples."""
    follow = task == FOLLOW
    shell = shell.replace("curl ", "curl -f ")
    Path(workdir, f"{task}.py").write_text(python, encoding="utf-8")
    args = " ".join(f'"{a}"' for a in PY_ARGS[task])
    runs = [("shell", "set -e\n" + shell)]
    if task != NEEDS_REAL_HASHES:
        runs.append(("python", f"python3 -u {task}.py {args}"))
    errors = []
    for name, command in runs:
        code, output = run(command, workdir, env, STREAM_S if follow else RUN_S)
        ok = code is None and "reconnecting" not in output if follow else code == 0
        print(f"{'ok  ' if ok else 'FAIL'} {task} {name}")
        if not ok:
            errors.append(f"{task} {name}: exit {code}: {output[-400:]}")
    return errors


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", default="http://127.0.0.1:8787")
    base = parser.parse_args().base.rstrip("/")
    env = {**os.environ, **samples(base)}
    routes, tasks = examples(base)
    with tempfile.TemporaryDirectory() as workdir:
        Path(workdir, "addresses.txt").write_text(env["ADDRESS"] + "\n", encoding="utf-8")
        errors = [f"{rid}: {e}" for rid, codes in routes if (e := check_route(codes[0], workdir, env))]
        print(f"{len(routes) - len(errors)} of {len(routes)} route examples answered")
        for task, (shell, python) in tasks:
            # A directory each: curl -OJ refuses to overwrite the file of an earlier example.
            own = Path(workdir, task)
            own.mkdir()
            Path(own, "addresses.txt").write_text(env["ADDRESS"] + "\n", encoding="utf-8")
            errors += check_task(task, shell, python, own, env)
    for error in errors:
        print(error)
    sys.exit(1 if errors or len(tasks) != len(PY_ARGS) else 0)


if __name__ == "__main__":
    main()
