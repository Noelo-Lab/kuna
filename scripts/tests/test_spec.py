import tempfile
import unittest
from pathlib import Path

from scripts import spec


class SpecTests(unittest.TestCase):
    def test_analysis_crate_is_owned(self):
        owners = spec.folder_owners(spec.ROOT, spec.chapters(spec.ROOT))
        self.assertEqual(owners[Path("decompiler/crates/kuna-analysis/src/loader")],
                         {"docs/spec/01-program-prep.md"})

    def test_every_decomp_folder_has_one_chapter(self):
        chapters = spec.decompiler_chapters(spec.ROOT)
        for entry in (spec.ROOT / "decompiler/crates/kuna-decomp/src").iterdir():
            if entry.is_dir():
                self.assertTrue((spec.ROOT / chapters[entry.name]).is_file())

    def test_overlapping_and_missing_folder_owners(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            for src in spec.SRC_ROOTS:
                (root / src / "folder").mkdir(parents=True)
            path = root / "docs/spec"
            path.mkdir(parents=True)
            for name, anchor in [("one", spec.SRC_ROOTS[0]), ("two", spec.SRC_ROOTS[0] / "folder")]:
                (path / f"{name}.md").write_text(f"```yaml\nAnchors:\n- {anchor.as_posix()}\n```\n")
            errors = list(spec.failures(root))
            self.assertEqual(sum(e.startswith("multiply-owned folder:") for e in errors), 1)
            self.assertEqual(sum(e.startswith("uncovered folder:") for e in errors), 2)


if __name__ == "__main__":
    unittest.main()
