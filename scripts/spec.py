"""Read the chapter ownership map used by the observatory and validate docs/spec."""

import argparse
from collections import defaultdict
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
DECOMP_SRC = Path("decompiler/crates/kuna-decomp/src")
SRC_ROOTS = (
    DECOMP_SRC,
    Path("decompiler/crates/kuna-analysis/src"),
    Path("decompiler/managed/kuna-jvm/src"),
)
ANCHORS = re.compile(r"```yaml\nAnchors:\n(.*?)```", re.S)
INLINE_PATH = re.compile(r"\bdecompiler/(?:crates|managed)/[A-Za-z0-9_./-]+")


def chapters(root):
    for path in sorted((root / "docs/spec").glob("*.md")):
        if path.name == "README.md":
            continue
        text = path.read_text(encoding="utf-8")
        anchors = [Path(line.strip()[2:].strip())
                   for block in ANCHORS.findall(text) for line in block.splitlines()
                   if line.strip().startswith("- ")]
        yield path.relative_to(root).as_posix(), text, anchors


def folder_owners(root, documents):
    """Collect all chapters owning each source folder, including overlapping anchors."""
    owners = defaultdict(set)
    for chapter, _, anchors in documents:
        for anchor in anchors:
            if not (root / anchor).is_dir():
                continue
            for src in SRC_ROOTS:
                if anchor == src:
                    for child in (root / src).iterdir():
                        if child.is_dir():
                            owners[src / child.name].add(chapter)
                elif anchor.is_relative_to(src):
                    folder = anchor.relative_to(src).parts[0]
                    owners[src / folder].add(chapter)
    return owners


def decompiler_chapters(root):
    """Map phase and infrastructure folders to their spec chapter for the atlas."""
    owners = folder_owners(root, chapters(root))
    return {path.name: min(names) for path, names in owners.items() if path.parent == DECOMP_SRC}


def option_names(path, table):
    """`option` names of the `[[table]]` rows in `path`, or in every `*.toml` of a directory."""
    files = sorted(path.glob("*.toml")) if path.is_dir() else [path]
    text = "\n".join(f.read_text(encoding="utf-8") for f in files)
    active = False
    for line in text.splitlines():
        if line.strip().startswith("[["):
            active = line.strip() == f"[[{table}]]"
        elif active and line.startswith('option = "'):
            yield line.split('"')[1]


def failures(root, strict=False):
    documents = list(chapters(root))
    for chapter, text, anchors in documents:
        if not anchors:
            yield f"{chapter}: no Anchors block"
        for anchor in anchors:
            if not (root / anchor).exists():
                yield f"{chapter}: anchor does not exist: {anchor}"
        for path in sorted({p.rstrip(".,)") for p in INLINE_PATH.findall(text)}):
            if not (root / path).exists():
                yield f"{chapter}: mentioned path does not exist: {path}"

    owners = folder_owners(root, documents)
    for src in SRC_ROOTS:
        for child in sorted((root / src).iterdir()):
            if child.is_dir():
                folder = src / child.name
                names = owners[folder]
                if not names:
                    yield f"uncovered folder: {folder} (no chapter owns it)"
                elif len(names) > 1:
                    yield f"multiply-owned folder: {folder} -> {sorted(names)}"

    if strict:
        prose = " ".join(text for _, text, _ in documents)
        for table, path, prefix in (
            ("settable", "decompiler/crates/kuna-decomp/phases.d", ""),
            ("option", "decompiler/managed/kuna-jvm/options.toml", "JVM "),
        ):
            for name in option_names(root / path, table):
                if name not in prose:
                    yield f"{prefix}option not mentioned anywhere in docs/spec/: {name}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--strict", action="store_true", help="also check catalog option mentions")
    args = parser.parse_args()
    errors = list(failures(ROOT, args.strict))
    if errors:
        print(f"check-spec: {len(errors)} failure(s)")
        for error in errors:
            print(f"  {error}")
        return 1
    print(f"check-spec OK ({'strict' if args.strict else 'lenient'} mode)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
