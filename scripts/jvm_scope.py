#!/usr/bin/env python3
"""Decide whether the JVM tests run: only when a change touches the Java section.

The JVM tests are `make test-jvm`, the JVM crates and `kuna-cli`'s `jvm_cli` module in
`make rust-test`, the JVM crates in `make lint`, the `tests/cli` cases whose target is
in the Java section, and CI's `docs/options-jvm.md` check. Prints 1 (run them) or 0.

  jvm_scope.py                    working tree and untracked files against the merge
                                  base with origin/main
  jvm_scope.py --base A --head B  the change from commit A to commit B
  jvm_scope.py --github           the change of the GitHub Actions event: a pull
                                  request or a push; any other event runs them
  jvm_scope.py --jvm 1|0          the Makefile's JVM= knob: forces the answer

A change that cannot be read answers 1, so an unknown change runs the tests.
"""
from __future__ import annotations

import argparse
import fnmatch
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

# Glob patterns over repository paths; `*` also matches `/`.
JAVA_SECTION = (
    "decompiler/managed/*",                          # kuna-jvm, kuna-dex, kuna-managed
    "decompiler/crates/kuna-cli/src/managed.rs",     # the CLI's engine dispatch
    "decompiler/crates/kuna-cli/src/managed/*",      # the CLI's managed-engine commands
    "decompiler/crates/kuna-cli/tests/jvm_cli.rs",
    "tests/cli/jvm-*",
    "docs/options-jvm.md",
    "decompiler/Cargo.toml",                         # dependency changes reach the JVM crates
    "decompiler/Cargo.lock",
    "scripts/jvm_scope.py",
)


def in_java_section(path: str) -> bool:
    return any(fnmatch.fnmatchcase(path, pattern) for pattern in JAVA_SECTION)


def _git(*args: str, root: Path = ROOT) -> list[str]:
    out = subprocess.run(["git", *args], cwd=root, check=True, capture_output=True, text=True)
    return [line for line in out.stdout.splitlines() if line]


def github_range(root: Path = ROOT) -> tuple[str, str] | None:
    """The commits a pull_request or push event changes; None for any other event."""
    event = os.environ.get("GITHUB_EVENT_NAME", "")
    if event not in ("pull_request", "push"):
        return None
    with open(os.environ["GITHUB_EVENT_PATH"]) as fh:
        payload = json.load(fh)
    if event == "push":
        return payload["before"], "HEAD"
    # The checkout is the PR merged into its base; the merge base also covers the PR head.
    return _git("merge-base", payload["pull_request"]["base"]["sha"], "HEAD", root=root)[0], "HEAD"


def changed(base: str | None, head: str | None, upstream: str, root: Path = ROOT) -> list[str]:
    """Paths in the Java section that differ; `--no-renames` keeps both sides of a move."""
    if head:
        return _git("diff", "--name-only", "--no-renames", base, head, "--", *JAVA_SECTION,
                    root=root)
    base = base or _git("merge-base", "HEAD", upstream, root=root)[0]
    return (_git("diff", "--name-only", "--no-renames", base, "--", *JAVA_SECTION, root=root)
            + _git("ls-files", "--others", "--exclude-standard", "--", *JAVA_SECTION, root=root))


def decide(knob: str, base: str | None, head: str | None, upstream: str,
           root: Path = ROOT, github: bool = False) -> tuple[bool, str]:
    if knob in ("0", "1"):
        return knob == "1", "JVM=%s" % knob
    try:
        if github:
            commits = github_range(root)
            if commits is None:
                return True, "a %s run tests everything" % (os.environ.get("GITHUB_EVENT_NAME")
                                                           or "non-GitHub")
            base, head = commits
        if head and not base:
            return True, "no base commit"
        hits = sorted({p for p in changed(base, head, upstream, root) if in_java_section(p)})
    except (OSError, ValueError, LookupError, TypeError, subprocess.CalledProcessError) as exc:
        detail = (getattr(exc, "stderr", None) or repr(exc)).strip().splitlines() or ["?"]
        return True, "cannot read the change: %s" % detail[-1]
    if not hits:
        return False, "no change in the Java section; JVM=1 runs them"
    more = " and %d more" % (len(hits) - 1) if len(hits) > 1 else ""
    return True, "%s%s changed" % (hits[0], more)


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--jvm", default="auto", help="1 or 0 force the answer; anything else decides")
    ap.add_argument("--base", help="commit to compare from (default: merge base with --upstream)")
    ap.add_argument("--head", help="commit to compare to (default: the working tree)")
    ap.add_argument("--upstream", default="origin/main")
    ap.add_argument("--github", action="store_true", help="read the commits from the CI event")
    args = ap.parse_args(argv)
    run, why = decide(args.jvm.strip(), args.base, args.head, args.upstream, github=args.github)
    print("JVM tests: %s (%s)" % ("run" if run else "skip", why), file=sys.stderr)
    print(1 if run else 0)
    return 0


if __name__ == "__main__":
    sys.exit(main())
