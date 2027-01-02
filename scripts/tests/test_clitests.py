import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest import mock

from scripts.repipe import clitests


def _doc(*args):
    return {"schema": "re-probe/1", "kind": "cli", "timeout_s": 10,
            "cmd": ["{{KUNA}}", "decompile", *args],
            "expect": {"exit_code": {"eq": 0}}}


class ParallelCases(unittest.TestCase):
    def test_only_read_only_cases(self):
        def eligible(doc):
            return clitests._parallel(("case", doc, None))

        self.assertTrue(eligible(_doc("{{BIN}}", "main", "--json")))
        for flag in ("-o", "--output", "--jobs", "--jobs=2", "--jobs-chunk",
                     "--max-fn-seconds", "--future-option"):
            self.assertFalse(eligible(_doc(flag)), flag)
        for key in ("wall_ms", "max_rss_kb"):
            self.assertFalse(eligible(dict(_doc(), expect={key: {"lt": 5}})))
        self.assertFalse(eligible(dict(_doc(), kind="timing")))
        self.assertFalse(eligible(dict(_doc(), env={"WRITE": "shared"})))
        self.assertFalse(eligible(dict(_doc(), cmd=["{{KUNA}}", "unpack"])))
        self.assertFalse(eligible(None))

    @unittest.skipUnless(os.name == "posix", "uses a temporary executable script")
    def test_order_repeats_failures_and_serial_barriers(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            exe = root / "kuna"
            exe.write_text('#!/bin/sh\necho "$2 $3" >> "$TEST_CLI_LOG"\n[ "$2" != fail ]\n')
            exe.chmod(0o755)
            paths = []
            names = ["first", "fail", "exclusive", "last"]
            for name in names:
                path = root / (name + ".json")
                extra = ["--jobs", "2"] if name == "exclusive" else []
                path.write_text(json.dumps(_doc(name, "{{TMP}}", *extra)))
                paths.append(str(path))
            log = root / "events"
            with mock.patch.dict(os.environ, REPIPE_KUNA=str(exe), TEST_CLI_LOG=str(log)):
                serial = list(clitests._rows(paths, 2, 1))
                log.unlink()
                parallel = list(clitests._rows(paths, 2, 2))
            self.assertEqual(serial, parallel)
            self.assertEqual([r["name"] for r in parallel], names)
            self.assertEqual([r["ok"] for r in parallel], [True, False, True, True])
            events = [line.split(" ", 1) for line in log.read_text().splitlines()]
            self.assertEqual([name for name, _ in events[4:]], ["exclusive"] * 2 + ["last"] * 2)
            self.assertEqual(len({path for _, path in events}), len(names))
            for name in names:
                dirs = [path for event, path in events if name == event]
                self.assertEqual(len(dirs), 2)
                self.assertEqual(dirs[0], dirs[1])
                self.assertFalse(Path(dirs[0]).exists())
