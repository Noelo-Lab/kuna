"""Run the promoted regression probes in tests/cli/ as a gate.

Every need the loop closes leaves its acceptance probe here (`verify --promote`). Without
something that RUNS them they are inert: the loop would keep depositing evidence that a gap
was closed while nothing checked it stayed closed, which is precisely the rot the
`regressed` status exists to catch -- except a regression would then be found a round later
by a tester rather than a minute later by CI.

A probe only lands here if its target is `in-repo`, so this runs with no dataset and is safe
in CI. `make test-cli` is the entry point.
"""
from __future__ import annotations

import argparse
from concurrent.futures import ProcessPoolExecutor
from itertools import groupby, repeat
import json
import multiprocessing
import os
import sys

from . import config, probe, verify
from .. import jvm_scope


def cases(directory=None):
    d = directory or config.cli_tests_dir()
    if not os.path.isdir(str(d)):
        return []
    return [os.path.join(str(d), f) for f in sorted(os.listdir(str(d))) if f.endswith(".json")]


def is_jvm_case(path):
    """A case whose target is in the Java section runs only with the JVM tests."""
    try:
        with open(path) as fh:
            rel = (json.load(fh).get("target") or {}).get("in_repo_path")
    except (OSError, ValueError):
        return False
    return bool(rel) and jvm_scope.in_java_section(rel)


def _read(path):
    name = os.path.basename(path)[:-5]
    try:
        with open(path) as fh:
            return name, json.load(fh), None
    except (OSError, ValueError) as exc:
        return name, None, "unreadable: %s" % exc


def run_one(path, reps=None):
    """(name, ok, verdict_or_error). A probe here asserts the FIXED behaviour, so ok == passed."""
    return _run(_read(path), reps)


def _run(case, reps):
    name, doc, error = case
    if error:
        return name, False, {"error": error}

    # Refuse rather than skip: a dataset-backed probe here would pass on a developer's box
    # and fail in CI, which is worse than not having the test. The predicate is the one
    # `verify --promote` admitted the probe under, so the two can never disagree -- a probe
    # that needs no binary at all (`kuna decompile --help`) is runnable anywhere.
    ok, why = verify.vendorable(doc)
    if not ok:
        return name, False, {"error": "%s -- this corpus must run without the dataset" % why}
    rel = (doc.get("target") or {}).get("in_repo_path")
    ctx = {"work": str(config.repo_root())}
    if rel:
        ctx["bin"] = os.path.join(str(config.repo_root()), rel)
    if reps:
        doc = dict(doc)
        doc["repeat"] = max(int(doc.get("repeat") or 1), int(reps))
    try:
        v = probe.check(doc, ctx)
    except Exception as exc:
        return name, False, {"error": "%s: %s" % (type(exc).__name__, exc)}
    return name, bool(v.get("passed")) and not v.get("flaky"), v


# Unknown commands and flags, especially output paths or nested workers, stay serial.
_READ_ONLY = {"decompile", "decompile-all", "functions", "xrefs", "disassemble",
              "strings", "read"}
_FLAGS = frozenset("""
    --addr --assert --assert-strict --base --bytes --count --define-function --encoding
    --filter --follow --from --functions --help --isa --json --kind --language
    --min-length --min-size --mode --name --no-vars --omit --option --raw-image
    --section --sleighpath --summary --target --to --types
""".split())


def _parallel(case):
    _, doc, _ = case
    if not isinstance(doc, dict) or doc.get("kind") != "cli":
        return False
    expect, cmd = doc.get("expect"), doc.get("cmd")
    return (isinstance(expect, dict) and not {"wall_ms", "max_rss_kb"}.intersection(expect)
            and doc.get("env") in (None, {}, {"SLEIGHHOME": "{{SPECS}}"})
            and isinstance(cmd, list) and len(cmd) >= 2 and all(isinstance(s, str) for s in cmd)
            and cmd[0] == "{{KUNA}}" and cmd[1] in _READ_ONLY
            and all(s in _FLAGS for s in cmd[2:] if s.startswith("-")))


def _row(case, reps):
    name, ok, v = _run(case, reps)
    return {"name": name, "ok": ok, "error": v.get("error"), "flaky": v.get("flaky"),
            "clauses": [c for c in (v.get("clauses") or []) if not c.get("ok")]}


def _rows(paths, reps, jobs):
    inputs = map(_read, paths)
    # Ambient debugging flags can direct otherwise read-only probes to a shared file.
    shared = any(key.startswith("KUNA_") and any(part in key for part in
                 ("DUMP", "_LOG", "_WRITE", "REPLAY_DIR")) for key in os.environ)
    if jobs == 1 or len(paths) == 1 or shared:
        for case in inputs:
            yield _row(case, reps)
        return
    # Process main threads keep probe's SIGALRM regex timeout. Drain each ordered
    # group before a serial case, and send a whole probe (including repeats) at once.
    with ProcessPoolExecutor(max_workers=jobs, mp_context=multiprocessing.get_context("spawn")) as pool:
        for parallel, group in groupby(inputs, _parallel):
            if parallel:
                yield from pool.map(_row, group, repeat(reps))
            else:
                for case in group:
                    yield _row(case, reps)


def main(argv=None):
    ap = argparse.ArgumentParser(prog="python -m scripts.repipe.clitests")
    ap.add_argument("--dir", default=None)
    ap.add_argument("--reps", type=int, default=None)
    ap.add_argument("--jobs", type=int, choices=range(1, 9), default=min(2, os.cpu_count() or 1),
                    help="workers for read-only CLI cases (default up to 2, 1 for serial)")
    ap.add_argument("--json", action="store_true")
    ap.add_argument("--name", action="append", default=[])
    ap.add_argument("--skip-jvm", action="store_true",
                    help="leave out the cases whose target is in the Java section")
    args = ap.parse_args(argv)

    paths = cases(args.dir)
    if args.name:
        paths = [p for p in paths if os.path.basename(p)[:-5] in args.name]
    if args.skip_jvm:
        kept = [p for p in paths if not is_jvm_case(p)]
        if len(kept) < len(paths) and not args.json:
            print("tests/cli: skipped %d JVM cases" % (len(paths) - len(kept)))
        paths = kept
    if not paths:
        # An empty corpus is a legitimate state (nothing promoted yet) and must not fail.
        print("tests/cli: no cases")
        return 0

    rows, failed = [], 0
    for v in _rows(paths, args.reps, args.jobs):
        name, ok = v["name"], v["ok"]
        rows.append(v)
        if not ok:
            failed += 1
        if not args.json:
            print("  %-6s %s%s" % ("ok" if ok else "FAIL", name,
                                   "" if ok else "  <- %s" % (v.get("error") or "clause failed")))
            if not ok:
                for c in rows[-1]["clauses"][:4]:
                    print("         %s expected %s actual %s"
                          % (c.get("clause"), c.get("expected"), c.get("actual")))

    if args.json:
        print(json.dumps({"total": len(rows), "failed": failed, "cases": rows}, indent=2,
                         default=str))
    else:
        print("tests/cli: %d/%d passed" % (len(rows) - failed, len(rows)))
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
