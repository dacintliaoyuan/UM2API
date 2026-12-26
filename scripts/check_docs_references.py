#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""检查项目文档入口、相对链接、源码引用、领域术语与发布版本。"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path
from urllib.parse import unquote

ROOT = Path(__file__).resolve().parents[1]
REQUIRED = (
    "README.md", "README_EN.md", "AGENTS.md", "GLOSSARY.md", "CODING_STANDARDS.md",
    "PRODUCT.md", "DESIGN.md", "docs/README.md", "desktop/README.md", "rust/README.md",
    "packaging/windows/README.md", "docs/rust-contract.md",
)
REFERENCE = re.compile(r"`([^`\s]+\.(?:py|rs|sh|md|ts|js|json|ps1)):(\d+(?:-\d+)?)`")
GLOSSARY_TERM = re.compile(r"^\*\*([^*\r\n]+?)\*\*:\s*$", re.MULTILINE)

LINK = re.compile(r'\[[^\]\n]*\]\(\s*(?:<([^>]+)>|([^\s)]+))(?:\s+"[^"]*")?\s*\)')
FENCE = re.compile(r"^ {0,3}(`{3,}|~{3,})")
INLINE = re.compile(r"(`+).*?\1")


def _markdown_files() -> list[Path]:
    files = list(ROOT.glob("*.md"))
    for folder in ("docs", "assets", "packaging/windows", "desktop/compat"):
        files.extend((ROOT / folder).rglob("*.md"))
    files.extend(ROOT / name for name in ("desktop/README.md", "rust/README.md"))
    return sorted(path for path in files if path.is_file())


def missing_links(path: Path, text: str) -> list[str]:
    """检查行内相对文件链接。跳过外部 URL、页内锚点和代码示例。"""
    problems = []
    fence = ""
    for number, line in enumerate(text.splitlines(), 1):
        if fence:
            if line.strip().startswith(fence) and not line.strip().strip(fence[0]):
                fence = ""
            continue
        opening = FENCE.match(line)
        if opening:
            fence = opening.group(1)
            continue
        for match in LINK.finditer(INLINE.sub("", line)):
            link = match.group(1) or match.group(2)
            if re.match(r"^(?:[a-zA-Z][\w+.-]*:|//)", link):
                continue
            target = unquote(re.split(r"[?#]", link, maxsplit=1)[0])
            if not target:
                continue
            base = ROOT if target.startswith("/") else path.parent
            destination = (base / target.lstrip("/")).resolve()
            if not destination.is_relative_to(ROOT) or not destination.exists():
                problems.append(f"{path.relative_to(ROOT)}:{number}: {link}")
    return problems


def find_duplicate_glossary_terms(path: Path) -> list[str]:
    if not path.is_file():
        return []
    text = path.read_text(encoding="utf-8", errors="replace")
    seen: dict[str, int] = {}
    duplicates: list[str] = []
    for line_no, line in enumerate(text.splitlines(), start=1):
        match = GLOSSARY_TERM.match(line)
        if not match:
            continue
        term = match.group(1).strip()
        key = re.sub(r"\s+", " ", term).casefold()
        if key in seen:
            try:
                label = path.relative_to(ROOT).as_posix()
            except ValueError:
                label = path.name
            duplicates.append(
                f"{label}:{line_no}: duplicate term '{term}' (first at line {seen[key]})"
            )
        else:
            seen[key] = line_no
    return duplicates


def check_desktop_version_sync() -> list[str]:
    """Ensure desktop/Cargo.toml version stays in sync with update_release.rs and README release links."""
    cargo_toml = ROOT / "desktop" / "Cargo.toml"
    if not cargo_toml.is_file():
        return []
    match = re.search(
        r'^version\s*=\s*"([^"]+)"', cargo_toml.read_text(encoding="utf-8"), re.MULTILINE
    )
    if not match:
        return []
    version = match.group(1)
    problems: list[str] = []

    update_test = ROOT / "desktop" / "tests" / "update_release.rs"
    if update_test.is_file():
        text = update_test.read_text(encoding="utf-8", errors="replace")
        found = re.findall(r'UpdateVersion::parse\("([^"]+)"\)', text)
        if found and version not in found:
            problems.append(
                f"desktop/tests/update_release.rs: 期望版本 {found} 与 desktop/Cargo.toml ({version}) 不一致"
            )

    expected_tag = f"v{version}"
    for rel in ("README.md", "README_EN.md", "desktop/README.md"):
        doc = ROOT / rel
        if not doc.is_file():
            continue
        text = doc.read_text(encoding="utf-8", errors="replace")
        tags = sorted(set(re.findall(r"releases/tag/(v\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?)", text)))
        if tags and expected_tag not in tags:
            problems.append(
                f"{rel}: 发行链接版本 {tags} 与 desktop/Cargo.toml ({expected_tag}) 不一致"
            )
    return problems


def main() -> int:
    problems = [name for name in REQUIRED if not (ROOT / name).is_file()]
    matrix = ROOT / "desktop/acceptance/178-matrix.json"
    if matrix.is_file():
        report = json.loads(matrix.read_text(encoding="utf-8"))["report"]
        if not (ROOT / report).is_file():
            problems.append(f"{matrix.relative_to(ROOT)}: report -> {report}")
    for path in _markdown_files():
        relative = path.relative_to(ROOT).as_posix()
        text = path.read_text(encoding="utf-8", errors="replace")
        problems.extend(missing_links(path, text))
        for match in REFERENCE.finditer(text):
            target = match.group(1)
            if (ROOT / target).exists():
                continue
            problems.append(f"{relative}: {match.group(0)}")
    duplicates = find_duplicate_glossary_terms(ROOT / "GLOSSARY.md")
    version_issues = check_desktop_version_sync()
    if problems:
        print("docs cite files that do not exist:", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
    if duplicates:
        print("GLOSSARY.md contains duplicate term definitions:", file=sys.stderr)
        for dup in duplicates:
            print(f"  {dup}", file=sys.stderr)
    if version_issues:
        print("desktop version references are out of sync:", file=sys.stderr)
        for issue in version_issues:
            print(f"  {issue}", file=sys.stderr)
    if problems or duplicates or version_issues:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
