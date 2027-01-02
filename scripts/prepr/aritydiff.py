"""Compare call arguments and result use between two kuna builds or targets.

    python -m scripts.prepr.aritydiff BASE_KUNA HEAD_KUNA BINARY ... [-v]
        [--base-target ID] [--head-target ID] [--prototype 'void quiet(void)']

See docs/prepr.md for the evidence and failure policy.
"""
import argparse
import collections
import io
import json
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path
from typing import Optional, TextIO, Union

from scripts.prepr import batch, callsites, corpus, jvm_calls
from scripts.prepr.callsites import Call, Prototype
from scripts.prepr.matching import Diagnostics, location_pairs


def calls(code: str) -> list[tuple[str, int]]:
    """The printed calls in order, including indirect calls as (*)."""
    _, _, sites = callsites.parse({"code": code})
    return [(c.name, c.count) for c in sites]


@dataclass
class Change:
    function: str
    callee: str
    before: int
    after: int
    site: str
    evidence: str
    verdict: str

    @property
    def blocking(self) -> bool:
        return self.verdict == "contradiction" or (self.verdict == "review" and self.after < self.before)


@dataclass
class BinaryReport:
    binary: str
    functions: int = 0
    changed: int = 0
    calls_before: int = 0
    calls_after: int = 0
    evaluated: int = 0
    base_target: str = "auto"
    head_target: str = "auto"
    gained: list = field(default_factory=list)
    lost: list = field(default_factory=list)
    returns: list = field(default_factory=list)
    unmatched: list = field(default_factory=list)
    violations: list = field(default_factory=list)
    vanished: list = field(default_factory=list)
    errored: list = field(default_factory=list)
    base_errors: list = field(default_factory=list)
    head_errors: list = field(default_factory=list)
    failures: dict = field(default_factory=dict)

    @property
    def blocking(self) -> bool:
        return bool(self.failures or self.vanished or self.errored or self.violations
                    or self.calls_after < self.calls_before
                    or any(c.blocking for group in (self.gained, self.lost, self.returns) for c in group))

    def summary(self) -> dict:
        return {"blocking": self.blocking, "untested": not self.evaluated,
                "unmatched_before": self.calls_before - self.evaluated,
                "unmatched_after": self.calls_after - self.evaluated}


class FailedRun(RuntimeError):
    """A failed CLI run may still include errors for individual functions."""
    def __init__(self, message, records):
        super().__init__(message)
        self.records = records


FunctionIndex = dict[Union[str, jvm_calls.Method], dict]


def _native(row):
    for key in ("tokens", "line_mappings"):
        if row.get(key) is not None and not isinstance(row[key], list):
            raise ValueError(f"invalid {key} list")
    for line in row.get("line_mappings") or []:
        if (not isinstance(line, dict) or not isinstance(line.get("line_number"), int)
                or not isinstance(line.get("addresses"), list)
                or not all(isinstance(a, int) for a in line["addresses"])):
            raise ValueError("invalid line mapping")
    item = {key: row[key] for key in ("address_hex", "name", "code", "error") if key in row}
    if row.get("tokens") or row.get("line_mappings"):
        # Release the token array before analyzing the body.
        addresses = callsites.call_addresses(row.pop("tokens", None) or [])
        item["parsed"] = callsites.parse(row, addresses)
    return item


def functions(output: Union[str, TextIO]) -> FunctionIndex:
    """Index native entries and JVM methods without keeping the full document."""
    stream = io.StringIO(output) if isinstance(output, str) else output
    result: FunctionIndex = {}
    methods, metadata = [], {}
    for row in batch.functions(stream, metadata):
        for key in ("code", "name"):
            if row.get(key) is not None and not isinstance(row[key], str):
                raise ValueError(f"invalid function {key}")
        address = row.get("address_hex")
        if address is None:
            if ((row.get("path") is not None and not isinstance(row["path"], str))
                    or (row.get("line") is not None and not isinstance(row["line"], int))):
                raise ValueError("invalid JVM source location")
            methods.append(jvm_calls.record(row))
        elif not isinstance(address, str) or not address or address in result:
            raise ValueError("invalid or duplicate function address")
        else:
            result[address] = _native(row)
    language = metadata.get("language", "c-language")
    if language != "c-language" and (result or not methods and language not in ("java", "kotlin")):
        raise ValueError(f"expected C output, got {language}")
    if methods:
        result.update(jvm_calls.index(methods))
    if metadata.get("error"):
        raise FailedRun(str(metadata["error"]), result)
    return result


def _label(key):
    return key if isinstance(key, str) else f"{key[0]}.{key[1]} {key[2]}"


def _sites(key, row):
    if not isinstance(key, str):
        # JVM source calls have no C return-use or instruction evidence.
        return [Call(name, count, False, ()) for name, count in row["calls"]]
    return (row.get("parsed") or callsites.parse(row))[2]


def _evidence(name, declared, base, head):
    if name in declared:
        p = declared[name]
        return p, "declared " + p.describe()
    if name not in base and name not in head:
        return None, "unknown"
    if base.get(name) is None or base.get(name) != head.get(name):
        return None, "ambiguous or changed definition"
    p = base[name]
    return p, "inferred " + p.describe()


def _verdict(valid_before: bool, valid_after: bool) -> str:
    if not valid_after:
        return "contradiction"
    if not valid_before:
        return "correction"
    return "review"


def _compare_call(report, label, site, old, new, signature, evidence):
    def change(before, after, verdict):
        return Change(label, old.name, before, after, site, evidence, verdict)

    if old.count != new.count:
        verdict = "review"
        if signature:
            verdict = _verdict(signature.accepts(old.count), signature.accepts(new.count))
        changes = report.lost if new.count < old.count else report.gained
        changes.append(change(old.count, new.count, verdict))
    if old.used != new.used:
        verdict = "review"
        if signature and signature.void:
            verdict = _verdict(not old.used, not new.used)
        report.returns.append(change(old.used, new.used, verdict))


def _pairs(old: list[Call], new: list[Call]):
    """A C line can include several instructions. Require a one-to-one match."""
    if len(old) == len(new) == 1 and (not old[0].addresses or not new[0].addresses):
        yield "#1", 0, 0
        return
    for addresses, i, j in location_pairs(old, new):
        yield "/".join(map(hex, addresses)), i, j


def _unmatched(report, label, name, old, new, pairs, signature, evidence):
    # Without a reliable pairing, compare the number of violations, not their order.
    left = sorted(set(range(len(old))) - {i for _, i, _ in pairs})
    right = sorted(set(range(len(new))) - {j for _, _, j in pairs})
    if signature:
        checks = [("arity", lambda c: not signature.accepts(c.count))]
        if signature.void:
            checks.append(("void result used", lambda c: c.used))
        for reason, invalid in checks:
            before = sum(invalid(old[i]) for i in left)
            after = sum(invalid(new[j]) for j in right)
            if after > before:
                report.violations.append(f"{label}: {name} {evidence}, {reason} violations {before} -> {after}")
    # Preserve the old by-order loss check. Guesses cannot clear a loss.
    if len(left) == len(right):
        for i, j in zip(left, right):
            _compare_call(report, label, f"#{i + 1}", old[i], new[j], None, "ambiguous order")
    return left, right


def _index(functions):
    definitions, callers = {}, {}
    for address, f in functions.items():
        if isinstance(address, str):
            name, signature, sites = f.get("parsed") or callsites.parse(f)
            if name:
                definitions[name] = signature if name not in definitions else None
        else:
            sites = _sites(address, f)
        callers[address] = sites
    return definitions, callers


def _by_callee(sites):
    groups = collections.defaultdict(list)
    for call in sites:
        groups[call.name].append(call)
    return groups


def compare(binary: str, before: FunctionIndex, after: FunctionIndex,
            prototypes: Optional[dict[str, Prototype]] = None) -> BinaryReport:
    report = BinaryReport(binary, functions=len(before))
    diagnostics = Diagnostics()
    base, left_calls = _index(before)
    head, right_calls = _index(after)
    for key in dict.fromkeys([*before, *after]):
        address = _label(key)
        native = isinstance(key, str)
        old, new = before.get(key, {}), after.get(key, {})
        if old.get("error"):
            report.base_errors.append(f"{address}: {old['error']}")
        if new.get("error"):
            report.head_errors.append(f"{address}: {new['error']}")
            if not old.get("error"):
                report.errored.append(report.head_errors[-1])
        if not new:
            report.vanished.append(address)
        changed = not new or old.get("code") != new.get("code") or old.get("calls") != new.get("calls")
        label = f"{(old or new).get('name')} @ {address}" if native else address
        left, right = _by_callee(left_calls.get(key, ())), _by_callee(right_calls.get(key, ()))
        remaining = {}
        for name in dict.fromkeys([*left, *right]):
            a, b = left.get(name, []), right.get(name, [])
            report.calls_before += len(a)
            report.calls_after += len(b)
            signature, evidence = (None, "JVM source")
            if native:
                signature, evidence = _evidence(name, prototypes or {}, base, head)
            pairs = list(_pairs(a, b))
            report.evaluated += len(pairs)
            for site, i, j in pairs:
                if (a[i].count, a[i].used) != (b[j].count, b[j].used):
                    changed = True
                _compare_call(report, label, site, a[i], b[j], signature, evidence)
            if len(a) != len(pairs) or len(b) != len(pairs):
                remaining[name] = _unmatched(report, label, name, a, b, pairs, signature, evidence)
        if remaining:
            failure = None
            if not old or not new:
                failure = "missing_caller"
            elif old.get("error") or new.get("error"):
                failure = "caller_failed"
            head_label = f"{new.get('name')} @ {address}" if native else address
            diagnostics.caller(label, head_label, native, left, right, remaining, failure)
        if old and changed:
            report.changed += 1
    report.unmatched = list(diagnostics.groups.values())
    return report


def _diagnostic(stream: TextIO, limit: int) -> str:
    """Drain stderr concurrently with stdout and retain only the first message."""
    message = ""
    while chunk := stream.read(65536):
        if not message:
            chunk = chunk.lstrip()
        if len(message) < limit:
            message += chunk[:limit - len(message)]
    return message.rstrip()


def _read(command):
    with ThreadPoolExecutor(max_workers=1) as reader, \
            subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                             text=True, encoding="utf-8", errors="replace") as proc:
        # The JVM diagnostic identifies the input type after the binary path.
        diagnostic = reader.submit(_diagnostic, proc.stderr, len(command[2]) + 400)
        records, problem = {}, ""
        try:
            records = functions(proc.stdout)
        except FailedRun as exc:
            records, problem = exc.records, str(exc)
        except (ValueError, RecursionError) as exc:
            problem = f"invalid JSON: {exc}"
            # Drain the pipe so we still get the child's real exit status.
            while proc.stdout.read(65536):
                pass
        status = proc.wait()
        message = diagnostic.result()
    return status, message, records, problem


def decompile(kuna: str, binary: Path, options: list[str], max_fn_seconds: int,
              tokens: bool = True) -> FunctionIndex:
    command = [kuna, "decompile-all", str(binary), "--json"]
    settings = ["--max-fn-seconds", str(max_fn_seconds), *options]
    flags = ["--language", "c"]
    if tokens:
        flags.append("--tokens")
    status, message, records, problem = _read(command + flags + settings)
    if status and tokens and message.startswith("error: unknown option --tokens"):
        status, message, records, problem = _read(command + flags[:-1] + settings)
    if status and message.startswith("error: --language c:") and "is a JVM input" in message:
        # JVM dispatch rejects the C renderer and native token option.
        status, message, records, problem = _read(command + settings)
    if status or problem:
        reason = (message or problem or f"exit {status}") if status else problem
        raise FailedRun(f"{kuna} decompile-all {binary} failed: {reason}", records)
    return records


def _run(args, binary, prototypes):
    runs, failures = {}, {}
    for side, kuna, target in (("base", args.base, args.base_target), ("head", args.head, args.head_target)):
        options = ["--target", target] if target else []
        if side == "head":
            for name, value in args.option:
                options.extend(["--option", name, value])
        try:
            runs[side] = decompile(kuna, binary, options, args.max_fn_seconds, tokens=not args.line_only)
        except FailedRun as exc:
            runs[side] = exc.records
            failures[side] = str(exc)
        except (RuntimeError, OSError, ValueError) as exc:
            failures[side] = str(exc)
    # A missing run must not turn every function on the other side into a deletion.
    if failures:
        report = BinaryReport(binary.name, functions=len(runs.get("base", {})), failures=failures)
        diagnostics = Diagnostics()
        for side, records in runs.items():
            errors = [f"{_label(addr)}: {f['error']}" for addr, f in records.items() if f.get("error")]
            count = 0
            for key, row in records.items():
                occurrences = collections.Counter()
                for call in _sites(key, row):
                    diagnostics.add(side, "run_failed", _label(key), occurrences[call.name], call)
                    occurrences[call.name] += 1
                    count += 1
            if side == "base":
                report.calls_before, report.base_errors = count, errors
            else:
                report.calls_after, report.head_errors = count, errors
        report.unmatched = list(diagnostics.groups.values())
    else:
        report = compare(binary.name, runs["base"], runs["head"], prototypes)
    report.base_target = args.base_target or "auto"
    report.head_target = args.head_target or "auto"
    return report


def _print(r, verbose):
    summary = r.summary()
    print(f"{r.binary} [{r.base_target} -> {r.head_target}] {r.functions} functions, {r.changed} changed, "
          f"calls {r.calls_before}->{r.calls_after}, {r.evaluated} evaluated, "
          f"unmatched {summary['unmatched_before']}->{summary['unmatched_after']}, "
          f"{len(r.gained)} gained, {len(r.lost)} lost, {len(r.returns)} return uses changed, "
          f"errors {len(r.base_errors)}->{len(r.head_errors)}"
          f"{' UNTESTED' if not r.evaluated else ''}{' FAIL' if r.blocking else ''}")
    for side, message in r.failures.items():
        print(f"    {side} failed: {message}")
        for error in r.base_errors if side == "base" else r.head_errors:
            print(f"    {side} errored: {error}")
    for item in r.violations:
        print(f"    contradiction: {item}")
    for item in r.vanished:
        print(f"    vanished: {item}")
    for item in r.errored:
        print(f"    errored: {item}")
    if verbose:
        for group in r.unmatched:
            print(f"    unmatched: {group.reason} {group.callee} {group.before} -> {group.after}")
            for side, examples in (("base", group.base_examples), ("head", group.head_examples)):
                for ex in examples:
                    site = "/".join(ex["addresses"]) or "no address"
                    hint = f", other target {ex['other_callee']}" if "other_callee" in ex else ""
                    print(f"        {side} {ex['function']} #{ex['occurrence']} ({site}{hint})")
        for kind, changes in (("lost", r.lost), ("gained", r.gained), ("return use", r.returns)):
            for c in changes:
                print(f"    {kind} {c.function}: {c.callee} {c.site} {c.before} -> {c.after} "
                      f"({c.evidence}, {c.verdict})")


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("base", help="the kuna binary built from the base commit")
    parser.add_argument("head", help="the kuna binary built from the change")
    parser.add_argument("binaries", nargs="*", type=Path, help="extra binaries to compare")
    parser.add_argument("--corpus", action="append", default=[],
                        help=f"a corpus to include: {', '.join(sorted(corpus.CORPORA))} (pinned), or local "
                             "(the binaries listed in $KUNA_PREPR_LOCAL)")
    parser.add_argument("--option", nargs=2, action="append", default=[], metavar=("NAME", "VALUE"),
                        help="an option for the head build only")
    parser.add_argument("--base-target", help="override the base --target")
    parser.add_argument("--head-target", help="override the head --target")
    parser.add_argument("--prototype", action="append", default=[], metavar="DECL",
                        help="known C prototype for comparison only, e.g. 'void quiet(void)'")
    parser.add_argument("--line-only", action="store_true", help="use line mappings without requesting call tokens")
    parser.add_argument("--max-fn-seconds", type=int, default=30)
    parser.add_argument("--verbose", "-v", action="store_true", help="list every changed call")
    parser.add_argument("--json", action="store_true", help="print the reports as JSON")
    args = parser.parse_intermixed_args(argv)
    binaries = [path for name in args.corpus for path in corpus.resolve(name)] + args.binaries
    if not binaries:
        parser.error("no binaries: name a --corpus or pass binaries")
    prototypes = {}
    for declaration in args.prototype:
        name, signature = callsites.prototype(declaration)
        if signature is None or signature.count is None or name in prototypes:
            parser.error(f"invalid or duplicate prototype: {declaration}")
        prototypes[name] = signature
    reports = [_run(args, binary, prototypes) for binary in binaries]
    if args.json:
        print(json.dumps([vars(r) | r.summary() for r in reports], default=vars, indent=2))
    else:
        for r in reports:
            _print(r, args.verbose)
    blocking = [r.binary for r in reports if r.blocking]
    if blocking:
        print(f"FAIL: review call changes or decompilation failures in {', '.join(blocking)}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
