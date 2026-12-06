"""Shared, file-backed pipeline state: the worker inventory + opportunity claims.

Workers run as independent processes (headless agent sessions in worktrees) and the
driver loop is a separate process again, so live state lives in flock-guarded JSON under
``.kuna-pipeline/`` (gitignored), not in memory. This is the single place ``status.py``
reads to answer "how many workers are running and what is each doing", and the place the
driver reads to avoid two workers claiming the same angr testcase.

CLI (called by the driver shell and by workers to heartbeat):
    python -m scripts.pipeline.state register --worker ID --slug S --branch B --opportunity O
    python -m scripts.pipeline.state update   --worker ID --phase analyze [--status running] [--pr URL]
    python -m scripts.pipeline.state claim     --worker ID --opportunity O      # exit 0 claimed / 1 taken
    python -m scripts.pipeline.state done      --worker ID --opportunity O --pr URL
    python -m scripts.pipeline.state remove    --worker ID
    python -m scripts.pipeline.state list [--json] [--proposals]
    python -m scripts.pipeline.state reap [--stale-seconds 1800]   # free a dead worker's claim

Large-feature proposal flow (requirement #5: confirm big features before implementing):
    python -m scripts.pipeline.state proposal       --worker ID --opportunity O --pr URL --branch B
    python -m scripts.pipeline.state approve        --opportunity O [--by NAME]   # user said go
    python -m scripts.pipeline.state claim-approved --worker ID --opportunity O   # exit 0 (prints branch) / 1
"""
from __future__ import annotations

import argparse
import contextlib
import errno
import json
import os
import sys
import time

try:
    import fcntl
except ImportError:      # Windows has no fcntl; _locked and _pid_alive branch on that
    fcntl = None

from . import config
from ..atomic import atomic_text_writer

# Ordered worker phases (for display + progress sense).
# Feature workers use: analyze, design, code, build, test, docs, commit, pr.
# "proposal" = a large feature paused on a draft PR awaiting the user's go/no-go.
PHASES = ["queued", "setup", "analyze", "design", "code", "build",
          "test", "docs", "commit", "pr", "proposal", "done", "failed"]


def _state_dir():
    d = config.state_dir()
    os.makedirs(d, exist_ok=True)
    return d


def _inventory_path():
    return os.path.join(_state_dir(), "inventory.json")


def _lock_path():
    return os.path.join(_state_dir(), ".lock")


@contextlib.contextmanager
def _locked():
    """Exclusive lock around a read-modify-write of the inventory."""
    lp = _lock_path()
    fh = open(lp, "w")
    try:
        _lock(fh)
        yield
    finally:
        _unlock(fh)
        fh.close()


def _lock(fh):
    if fcntl is not None:
        fcntl.flock(fh, fcntl.LOCK_EX)
        return
    import msvcrt
    # A byte-range lock on the first byte stands in for flock. The blocking form gives
    # up after ten seconds, so poll the non-blocking one until the holder lets go.
    while True:
        try:
            msvcrt.locking(fh.fileno(), msvcrt.LK_NBLCK, 1)
            return
        except OSError as exc:
            if exc.errno not in (errno.EACCES, errno.EDEADLK):
                raise
            time.sleep(0.01)


def _unlock(fh):
    if fcntl is not None:
        fcntl.flock(fh, fcntl.LOCK_UN)
        return
    import msvcrt
    msvcrt.locking(fh.fileno(), msvcrt.LK_UNLCK, 1)


def _empty():
    # proposals: opp_id -> {worker, slug, branch, pr_url, ts} (large feature awaiting go/no-go)
    # approved:  opp_id -> {branch, pr_url, approved_by, ts}   (user said go; ready to implement)
    # slots:  pool -> {"cap": N, "held": {slot_id: {"pid", "pid_source", "since", "kind"}}}
    # leases: resource -> {"holder", "ts", "ttl", "pid", "pid_source"}
    # Both are used by the RE-friction loop (docs/re-pipeline.md); the angr fleet ignores
    # them and its inventory is unaffected.
    return {"workers": {}, "claims": {}, "done": {}, "proposals": {}, "approved": {},
            "slots": {}, "leases": {}}


class StateError(RuntimeError):
    """The inventory could not be read or has invalid container types."""


def _load():
    p = _inventory_path()
    try:
        with open(p) as fh:
            data = json.load(fh)
    except FileNotFoundError:
        return _empty()
    except (json.JSONDecodeError, UnicodeError, OSError) as exc:
        raise StateError(f"cannot read inventory {p}: {exc}") from exc
    if not isinstance(data, dict):
        raise StateError(f"invalid inventory {p}: expected an object")
    for k, v in _empty().items():
        if not isinstance(data.setdefault(k, v), dict):
            raise StateError(f"invalid inventory {p}: {k} must be an object")
    return data


def _save(data):
    p = _inventory_path()
    with atomic_text_writer(p) as fh:
        json.dump(data, fh, indent=2)


# --- worker inventory -------------------------------------------------------

def register(worker, slug, branch, opportunity, pid=None):
    """Record a worker. ``pid`` MUST be the long-lived driver's pid, not this process's.

    Recording ``os.getpid()`` here is a trap: this runs as an ephemeral
    ``python -m scripts.pipeline.state register`` invocation that exits immediately, so the
    stored pid is dead a moment later and :func:`reap` would then fail every LIVE worker and
    release its claim. ``worker.sh`` passes ``--pid $$``; with no usable pid the worker is
    marked ``pid_source: none`` and reap() falls back to a long staleness timeout instead of
    a liveness check.
    """
    now = time.time()
    with _locked():
        data = _load()
        data["workers"][worker] = {
            "worker": worker, "slug": slug, "branch": branch,
            "opportunity": opportunity, "phase": "setup", "status": "running",
            "pr_url": None, "pid": pid, "pid_source": "caller" if pid else "none",
            "started_at": now, "updated_at": now,
        }
        _save(data)


def update(worker, *, phase=None, status=None, pr_url=None, note=None):
    with _locked():
        data = _load()
        w = data["workers"].get(worker)
        if w is None:
            w = {"worker": worker, "started_at": time.time()}
            data["workers"][worker] = w
        if phase is not None:
            w["phase"] = phase
        if status is not None:
            w["status"] = status
        if pr_url is not None:
            w["pr_url"] = pr_url
        if note is not None:
            w["note"] = note
        w["updated_at"] = time.time()
        _save(data)


def remove(worker):
    with _locked():
        data = _load()
        data["workers"].pop(worker, None)
        _save(data)


# --- opportunity claims (dedup across concurrent workers) -------------------

def claim(worker, opportunity):
    """Atomically claim an opportunity. Returns True if claimed, False if already taken."""
    now = time.time()
    with _locked():
        data = _load()
        if opportunity in data["done"]:
            return False
        held = data["claims"].get(opportunity)
        if held and held.get("worker") != worker:
            return False
        data["claims"][opportunity] = {"worker": worker, "ts": now}
        _save(data)
        return True


def release(opportunity):
    with _locked():
        data = _load()
        data["claims"].pop(opportunity, None)
        _save(data)


def mark_done(worker, opportunity, pr_url=None):
    now = time.time()
    with _locked():
        data = _load()
        data["done"][opportunity] = {"worker": worker, "pr_url": pr_url, "ts": now}
        data["claims"].pop(opportunity, None)
        w = data["workers"].get(worker)
        if w:
            w["phase"] = "done"
            w["status"] = "done"
            w["pr_url"] = pr_url
            w["updated_at"] = now
        _save(data)


# --- large-feature proposal flow (requirement #5) ---------------------------

def mark_proposal(worker, opportunity, pr_url, branch, slug=None):
    """A large feature opened a draft PR and stopped. Park it for human go/no-go.

    The opportunity leaves ``claims`` and enters ``proposals`` so it is neither re-picked as a
    fresh gap nor counted as done. The worker is left as phase/status ``proposal``.
    """
    now = time.time()
    with _locked():
        data = _load()
        data["claims"].pop(opportunity, None)
        data["proposals"][opportunity] = {
            "worker": worker, "slug": slug, "branch": branch,
            "pr_url": pr_url, "ts": now,
        }
        w = data["workers"].get(worker)
        if w:
            w["phase"] = "proposal"
            w["status"] = "proposal"
            w["pr_url"] = pr_url
            w["updated_at"] = now
        _save(data)


def approve_proposal(opportunity, *, approved_by="user"):
    """User approved a parked proposal: move it proposals -> approved (ready to implement)."""
    now = time.time()
    with _locked():
        data = _load()
        prop = data["proposals"].pop(opportunity, None)
        if prop is None:
            return False
        data["approved"][opportunity] = {
            "branch": prop.get("branch"), "pr_url": prop.get("pr_url"),
            "slug": prop.get("slug"), "approved_by": approved_by, "ts": now,
        }
        _save(data)
        return True


def claim_approved(worker, opportunity):
    """Atomically claim an approved proposal for an implementation worker.

    Returns the proposal's branch (to resume) on success, or None if it isn't approved or is
    already claimed by another worker.
    """
    now = time.time()
    with _locked():
        data = _load()
        appr = data["approved"].get(opportunity)
        if appr is None:
            return None
        held = data["claims"].get(opportunity)
        if held and held.get("worker") != worker:
            return None
        data["claims"][opportunity] = {"worker": worker, "ts": now}
        _save(data)
        return appr.get("branch")


# --- reap (a dead worker must not hold its claim forever) -------------------
#
# Nothing ever cleared `claims` when a worker died, so a killed or timed-out worker blocked
# its opportunity permanently: `select` skips anything in `claims`, so the backlog quietly
# shrank by one every time a worker was lost.

# How stale a worker with no trustworthy pid must be before reap() will fail it. Longer than
# any single feature run, because with no liveness signal staleness is all we have and a
# heartbeat gap is not proof of death.
UNTRUSTED_STALE_SECONDS = int(os.environ.get("KUNA_PIPELINE_UNTRUSTED_STALE", "14400"))


def windows_process_alive(pid):
    """Whether ``pid`` names a running process on Windows: True, False, or None when
    the host will not say.

    Windows has no null signal. ``os.kill(pid, 0)`` there calls TerminateProcess, so the
    POSIX liveness probe would kill the very process it asks about.
    """
    import ctypes
    from ctypes import wintypes
    if not 0 < pid < 2 ** 32:
        return False
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.OpenProcess.argtypes = (wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
    kernel32.GetExitCodeProcess.argtypes = (wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD))
    kernel32.CloseHandle.argtypes = (wintypes.HANDLE,)
    handle = kernel32.OpenProcess(0x1000, False, pid)   # PROCESS_QUERY_LIMITED_INFORMATION
    if not handle:
        error = ctypes.get_last_error()
        if error == 87:      # ERROR_INVALID_PARAMETER: no process has this id
            return False
        if error == 5:       # ERROR_ACCESS_DENIED: it exists, under another account
            return True
        return None
    try:
        code = wintypes.DWORD()
        if not kernel32.GetExitCodeProcess(handle, ctypes.byref(code)):
            return None
        return code.value == 259     # STILL_ACTIVE
    finally:
        kernel32.CloseHandle(handle)


def _pid_alive(pid):
    if not pid:
        return False
    if os.name == "nt":
        try:
            return windows_process_alive(int(pid)) is not False
        except ValueError:
            return False
    try:
        os.kill(int(pid), 0)
    except (ProcessLookupError, ValueError):
        return False
    except PermissionError:
        return True
    return True


def reap(stale_seconds=1800):
    """Fail every running worker whose pid is provably gone, and release what it held.

    Liveness is only consulted when the caller vouched for the pid (``pid_source ==
    "caller"``). A worker whose pid came from an ephemeral CLI process -- or from an
    inventory written before that field existed -- is judged by staleness alone, because
    reaping on a bogus "pid is gone" would fail LIVE workers and hand their claims away.
    """
    now = time.time()
    reaped = {"workers": [], "slots": [], "leases": []}
    with _locked():
        data = _load()
        for wid, w in list(data["workers"].items()):
            if w.get("status") != "running":
                continue
            if now - w.get("updated_at", now) <= stale_seconds:
                continue
            if w.get("pid_source") == "caller" and w.get("pid"):
                if _pid_alive(w.get("pid")):
                    continue
            elif now - w.get("updated_at", now) <= max(stale_seconds, UNTRUSTED_STALE_SECONDS):
                continue
            w["status"] = "failed"
            w["note"] = "reaped (pid %s gone, stale %ds)" % (
                w.get("pid"), int(now - w.get("updated_at", now)))
            w["updated_at"] = now
            for oid, held in list(data["claims"].items()):
                if held.get("worker") == wid:
                    data["claims"].pop(oid, None)
            reaped["workers"].append(wid)
        for pool, p in data.get("slots", {}).items():
            for sid, held in list(p.get("held", {}).items()):
                if held.get("pid_source") != "caller" or not held.get("pid"):
                    continue
                if not _pid_alive(held.get("pid")):
                    p["held"].pop(sid, None)
                    reaped.setdefault("slots", []).append("%s/%s" % (pool, sid))
        for res, lease in list(data.get("leases", {}).items()):
            if _lease_dead(lease, now):
                data["leases"].pop(res, None)
                reaped.setdefault("leases", []).append(res)
        _save(data)
    return reaped


# --- agent slots (an honest cap on concurrent LLM processes) ----------------
#
# A bash `active_count()` over child pids cannot see agents spawned by a different process
# (the captain tick exits; its agents outlive it), so the cap lives in the inventory instead.

def slot_cap(pool, cap):
    with _locked():
        data = _load()
        data["slots"].setdefault(pool, {"cap": 0, "held": {}})["cap"] = int(cap)
        _save(data)


def slot_acquire(pool, slot_id, pid=None, kind=None):
    """Take a slot in ``pool``. True if held, False if the pool is full."""
    with _locked():
        data = _load()
        p = data["slots"].setdefault(pool, {"cap": 0, "held": {}})
        if slot_id in p["held"]:
            return True
        if len(p["held"]) >= p.get("cap", 0):
            return False
        p["held"][slot_id] = {"pid": pid, "pid_source": "caller" if pid else "none",
                              "since": time.time(), "kind": kind or pool}
        _save(data)
        return True


def slot_release(pool, slot_id):
    with _locked():
        data = _load()
        p = data["slots"].get(pool)
        if p:
            p["held"].pop(slot_id, None)
            _save(data)


# --- resource leases (collision avoidance between concurrent builders) ------
#
# Resource names are declared, not discovered: "merge", "counter:catalog", "file:phases.toml",
# "crate:kuna-cli", "cluster:<id>". Because every option-adding feature needs the whole
# counter set, "at most one option-adding builder at a time" falls out of the algebra.

DEFAULT_LEASE_TTL = 10800  # seconds; > the default builder timeout


def lease_acquire(resource, worker, ttl=DEFAULT_LEASE_TTL, pid=None):
    """Take ``resource``. True if held by us, False if someone else has it.

    An expired lease, or one whose vouched-for holder pid is dead, is stolen -- a crashed
    holder must not wedge the queue forever. A lease with no trustworthy pid expires on its
    TTL alone: treating "no pid" as "dead" would free every lease the instant it was taken
    and silently void the whole guarantee.
    """
    now = time.time()
    with _locked():
        data = _load()
        cur = data["leases"].get(resource)
        if cur and cur.get("holder") != worker and not _lease_dead(cur, now):
            return False
        data["leases"][resource] = {"holder": worker, "ts": now, "ttl": int(ttl),
                                    "pid": pid, "pid_source": "caller" if pid else "none"}
        _save(data)
        return True


def lease_release(resource, worker=None):
    with _locked():
        data = _load()
        cur = data["leases"].get(resource)
        if cur is not None and (worker is None or cur.get("holder") == worker):
            data["leases"].pop(resource, None)
            _save(data)


def _lease_dead(lease, now):
    if now - lease.get("ts", 0) > lease.get("ttl", DEFAULT_LEASE_TTL):
        return True
    if lease.get("pid_source") != "caller" or not lease.get("pid"):
        return False
    return not _pid_alive(lease.get("pid"))


def snapshot():
    with _locked():
        return _load()


def claimed_or_done():
    data = snapshot()
    return set(data["claims"].keys()) | set(data["done"].keys())


def taken():
    """Everything a fresh-gap selector must skip: claimed, done, proposed, or approved.

    Proposed/approved opportunities are driven by the orchestrator (human-in-the-loop), never
    auto-picked as a fresh gap, so they belong in the skip set.
    """
    data = snapshot()
    return (set(data["claims"]) | set(data["done"])
            | set(data["proposals"]) | set(data["approved"]))


def main(argv=None):
    p = argparse.ArgumentParser(prog="python -m scripts.pipeline.state")
    sub = p.add_subparsers(dest="cmd", required=True)

    sp = sub.add_parser("register")
    sp.add_argument("--worker", required=True)
    sp.add_argument("--slug", required=True)
    sp.add_argument("--branch", required=True)
    sp.add_argument("--opportunity", required=True)
    sp.add_argument("--pid", type=int, default=None,
                    help="the DRIVER's pid ($$), not this process's -- see register()")

    sp = sub.add_parser("update")
    sp.add_argument("--worker", required=True)
    sp.add_argument("--phase", default=None)
    sp.add_argument("--status", default=None)
    sp.add_argument("--pr", default=None)
    sp.add_argument("--note", default=None)

    sp = sub.add_parser("claim")
    sp.add_argument("--worker", required=True)
    sp.add_argument("--opportunity", required=True)

    sp = sub.add_parser("done")
    sp.add_argument("--worker", required=True)
    sp.add_argument("--opportunity", required=True)
    sp.add_argument("--pr", default=None)

    sp = sub.add_parser("remove")
    sp.add_argument("--worker", required=True)

    sp = sub.add_parser("proposal")
    sp.add_argument("--worker", required=True)
    sp.add_argument("--opportunity", required=True)
    sp.add_argument("--pr", required=True)
    sp.add_argument("--branch", required=True)
    sp.add_argument("--slug", default=None)

    sp = sub.add_parser("approve")
    sp.add_argument("--opportunity", required=True)
    sp.add_argument("--by", default="user")

    sp = sub.add_parser("claim-approved")
    sp.add_argument("--worker", required=True)
    sp.add_argument("--opportunity", required=True)

    sp = sub.add_parser("slot-acquire")
    sp.add_argument("--pool", required=True)
    sp.add_argument("--id", required=True)
    sp.add_argument("--pid", type=int, default=None)
    sp.add_argument("--kind", default=None)

    sp = sub.add_parser("slot-release")
    sp.add_argument("--pool", required=True)
    sp.add_argument("--id", required=True)

    sp = sub.add_parser("slot-cap")
    sp.add_argument("--pool", required=True)
    sp.add_argument("--cap", type=int, required=True)

    sp = sub.add_parser("lease-acquire")
    sp.add_argument("--resource", required=True)
    sp.add_argument("--worker", required=True)
    sp.add_argument("--ttl", type=int, default=DEFAULT_LEASE_TTL)
    sp.add_argument("--pid", type=int, default=None)

    sp = sub.add_parser("lease-release")
    sp.add_argument("--resource", required=True)
    sp.add_argument("--worker", default=None)

    sp = sub.add_parser("reap")
    sp.add_argument("--stale-seconds", type=int, default=1800)
    sp.add_argument("--json", action="store_true")

    sp = sub.add_parser("list")
    sp.add_argument("--json", action="store_true")
    sp.add_argument("--proposals", action="store_true",
                    help="show only parked proposals + approved (ready-to-implement)")

    args = p.parse_args(argv)

    if args.cmd == "register":
        register(args.worker, args.slug, args.branch, args.opportunity, pid=args.pid)
    elif args.cmd == "update":
        update(args.worker, phase=args.phase, status=args.status,
               pr_url=args.pr, note=args.note)
    elif args.cmd == "claim":
        ok = claim(args.worker, args.opportunity)
        return 0 if ok else 1
    elif args.cmd == "done":
        mark_done(args.worker, args.opportunity, args.pr)
    elif args.cmd == "remove":
        remove(args.worker)
    elif args.cmd == "proposal":
        mark_proposal(args.worker, args.opportunity, args.pr, args.branch, slug=args.slug)
    elif args.cmd == "approve":
        ok = approve_proposal(args.opportunity, approved_by=args.by)
        if not ok:
            print("no parked proposal for %r" % args.opportunity, file=sys.stderr)
        return 0 if ok else 1
    elif args.cmd == "claim-approved":
        branch = claim_approved(args.worker, args.opportunity)
        if branch is None:
            return 1
        print(branch)
        return 0
    elif args.cmd == "slot-acquire":
        return 0 if slot_acquire(args.pool, args.id, args.pid, args.kind) else 1
    elif args.cmd == "slot-release":
        slot_release(args.pool, args.id)
    elif args.cmd == "slot-cap":
        slot_cap(args.pool, args.cap)
    elif args.cmd == "lease-acquire":
        return 0 if lease_acquire(args.resource, args.worker, args.ttl, args.pid) else 1
    elif args.cmd == "lease-release":
        lease_release(args.resource, args.worker)
    elif args.cmd == "reap":
        out = reap(args.stale_seconds)
        if args.json:
            print(json.dumps(out))
        else:
            for wid in out["workers"]:
                print("reaped worker %s" % wid)
    elif args.cmd == "list":
        data = snapshot()
        if args.json:
            print(json.dumps(data, indent=2))
        elif args.proposals:
            for oid, p_ in data["proposals"].items():
                print("proposal  %-40s [%s]  %s" % (oid[:40], p_.get("branch"), p_.get("pr_url")))
            for oid, a_ in data["approved"].items():
                print("approved  %-40s [%s]  %s" % (oid[:40], a_.get("branch"), a_.get("pr_url")))
        else:
            for w in data["workers"].values():
                print("%-16s %-10s %-8s %s" % (
                    w.get("worker"), w.get("phase"), w.get("status"), w.get("slug")))
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except StateError as exc:
        print(f"error: {exc}", file=sys.stderr)
        sys.exit(2)
