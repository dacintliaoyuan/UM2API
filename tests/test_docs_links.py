"""文档导航和链接检查的边界。"""

import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from scripts import check_docs_references as docs


class DocsLinksTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.path = self.root / "docs" / "README.md"
        self.path.parent.mkdir()
        self.enterContext(patch.object(docs, "ROOT", self.root))

    def test_relative_files_and_images(self):
        (self.root / "a b.md").touch()
        source = '[说明](../a%20b.md#标题) [目录](../docs/) ![图片](missing.png)'
        issues = docs.missing_links(self.path, source)
        self.assertEqual(len(issues), 1)
        self.assertIn("missing.png", issues[0])

    def test_code_fences_external_urls_and_inline_code(self):
        source = """[外部](https://example.org) [锚点](#标题) `[例子](example.md)`
~~~~
~~~
[例子](ignored.md)
~~~~
```text
[例子](ignored.md)
```
[正文](missing.md)"""
        issues = docs.missing_links(self.path, source)
        self.assertEqual(len(issues), 1)
        self.assertIn(":9: missing.md", issues[0])

    def test_matrix_report_must_resolve_from_repository_root(self):
        matrix = self.root / "desktop/acceptance/178-matrix.json"
        matrix.parent.mkdir(parents=True)
        matrix.write_text('{"report": "docs/acceptance.md"}', encoding="utf-8")
        with patch.object(docs, "REQUIRED", ()), patch.object(docs.sys, "stderr"):
            self.assertEqual(docs.main(), 1)
            (self.path.parent / "acceptance.md").touch()
            self.assertEqual(docs.main(), 0)

    def test_missing_required_entries_fail(self):
        with patch.object(docs.sys, "stderr") as output:
            self.assertEqual(docs.main(), 1)
        self.assertIn("docs/README.md", str(output.write.call_args_list))
