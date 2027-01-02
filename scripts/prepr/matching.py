"""Match instruction locations and summarize the calls left outside evaluated pairs."""

import collections
from dataclasses import dataclass, field

from scripts.prepr.callsites import Call

_LIMIT = 3


@dataclass
class Group:
    reason: str
    callee: str
    before: int = 0
    after: int = 0
    base_examples: list = field(default_factory=list)
    head_examples: list = field(default_factory=list)


def _anchors(group: list[Call]) -> dict[int, set[int]]:
    """Prefer a unique call token to imprecise line locations."""
    tokens, lines = collections.defaultdict(set), collections.defaultdict(set)
    for index, call in enumerate(group):
        for address in call.addresses:
            (tokens if call.exact else lines)[address].add(index)
    return lines | tokens


def location_pairs(old: list[Call], new: list[Call], *, hint=False):
    """Pair only unique, compatible instruction locations on both sides."""
    left, right = _anchors(old), _anchors(new)
    shared = collections.defaultdict(list)
    contested_old, contested_new = set(), set()
    for address, before in left.items():
        after = right.get(address)
        if not after:
            continue
        if len(before) == len(after) == 1:
            i, = before
            j, = after
            shared[i, j].append(address)
        elif hint:
            # Veto a hint only for the owners left after token precedence.
            contested_old.update(before)
            contested_new.update(after)
    a = collections.Counter(i for i, _ in shared)
    b = collections.Counter(j for _, j in shared)
    for (i, j), addresses in shared.items():
        if i in contested_old or j in contested_new:
            continue
        # Without call tokens, two different multi-instruction lines
        # may share only the instruction producing an argument.
        if a[i] == b[j] == 1 and (len(old[i].addresses) == 1 or len(new[j].addresses) == 1
                                  or old[i].addresses == new[j].addresses):
            yield addresses, i, j


def _hints(left, right, remaining):
    """Explain a possible rename or indirect transfer. Never use it for a verdict."""
    def flatten(groups, side):
        calls, unpaired = [], set()
        for name, sites in groups.items():
            if name in remaining:
                unpaired.update(len(calls) + i for i in remaining[name][side])
            calls.extend(sites)
        return calls, unpaired

    old, a = flatten(left, 0)
    new, b = flatten(right, 1)
    hints = {}
    if a and b:
        # Check uniqueness across every call in the function, including
        # matched calls that may already own an instruction on the same line.
        for shared, i, j in location_pairs(old, new, hint=True):
            x, y = old[i], new[j]
            if i not in a or j not in b or x.name == y.name:
                continue
            reason = "changed_target"
            if x.name == "(*)":
                reason = "indirect_to_named"
            elif y.name == "(*)":
                reason = "named_to_indirect"
            hints["base", x] = reason, y.name, shared
            hints["head", y] = reason, x.name, shared
    return hints


def _reason(call, native, indices, opposite, locations, other):
    if not opposite:
        return "missing_occurrence" if call.name in other else "missing_callee"
    if native and not call.addresses:
        return "missing_address"
    if native and locations.isdisjoint(call.addresses):
        return "no_shared_address" if locations else "missing_address"
    if len(indices) > 1 or len(opposite) > 1:
        return "ambiguous_repeat"
    return "ambiguous_location"


class Diagnostics:
    """One group per reason and callee in an image, with examples for both targets."""
    def __init__(self):
        self.groups = {}

    def add(self, side, reason, label, index, call, other=None, shared=()):
        key = reason, call.name
        if key not in self.groups:
            self.groups[key] = Group(*key)
        group = self.groups[key]
        if side == "base":
            group.before += 1
            examples = group.base_examples
        else:
            group.after += 1
            examples = group.head_examples
        if len(examples) < _LIMIT:
            example = dict(function=label, occurrence=index + 1, arguments=call.count,
                           addresses=[hex(a) for a in (shared or call.addresses)[:_LIMIT]])
            if other:
                example["other_callee"] = other
            examples.append(example)

    def caller(self, base_label, head_label, native, left, right, remaining, failure):
        hints = _hints(left, right, remaining) if native and not failure else {}
        for name, (a, b) in remaining.items():
            sides = (("base", base_label, left, right, a, b),
                     ("head", head_label, right, left, b, a))
            for side, label, calls, other, indices, opposite in sides:
                locations = {addr for j in opposite for addr in other[name][j].addresses}
                for i in indices:
                    call = calls[name][i]
                    reason, hint, shared = hints.get((side, call), (failure, None, ()))
                    if not reason:
                        reason = _reason(call, native, indices, opposite, locations, other)
                    self.add(side, reason, label, i, call, hint, shared)
