# -*- coding: utf-8 -*-
"""回归验证 `scripts/check_desktop_ui.py` 的硬编码颜色与页面根元素护栏。"""

import importlib.util
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def _load_gate():
    spec = importlib.util.spec_from_file_location(
        "check_desktop_ui", ROOT / "scripts" / "check_desktop_ui.py"
    )
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


GATE = _load_gate()


class DesktopUiGateTests(unittest.TestCase):
    def test_hardcoded_colors_blocked_outside_theme_module(self):
        bad = "let x = div().hover(|s| s.bg(gpui_kit::rgb(0x498dcc).opacity(0.4)));"
        problems = GATE.check_hardcoded_colors(Path("src/app/mod.rs"), bad)
        self.assertEqual(1, len(problems))
        self.assertIn("app/theme.rs", problems[0])

        # theme.rs 是唯一允许定义色值字面量的模块
        self.assertEqual(
            [],
            GATE.check_hardcoded_colors(Path("src/app/theme.rs"), bad),
        )

        # 使用主题色不报错
        good = "let x = div().hover(|s| s.bg(cx.theme().primary.opacity(0.4)));"
        self.assertEqual(
            [],
            GATE.check_hardcoded_colors(Path("src/app/mod.rs"), good),
        )

    def test_page_root_cannot_be_wrapped_in_anonymous_container(self):
        wrapped = """
impl Render for LogsPage {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let page = v_flex()
            .id("page-logs")
            .test_support()
            .size_full();
        v_flex().relative().child(page)
    }
}
"""
        problems = GATE.check_page_root(Path("src/app/pages/logs.rs"), wrapped, "logs")
        self.assertEqual(1, len(problems))
        self.assertIn("外层匿名容器", problems[0])

    def test_direct_root_and_mut_root_return_pass(self):
        direct = """
impl Render for LogsPage {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let body = v_flex().id("page-logs-scroll");
        v_flex()
            .id("page-logs")
            .test_support()
            .child(body)
    }
}
"""
        self.assertEqual(
            [],
            GATE.check_page_root(Path("src/app/pages/logs.rs"), direct, "logs"),
        )

        mut_root = """
impl Render for RequestsPage {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = v_flex()
            .id("page-requests")
            .test_support()
            .size_full();
        root = root.child(div());
        root
    }
}
"""
        self.assertEqual(
            [],
            GATE.check_page_root(Path("src/app/pages/requests.rs"), mut_root, "requests"),
        )

    def test_sidebar_and_root_must_share_the_same_shell_surface(self):
        good = """
impl Render for ConsoleApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = theme::shell_surface(&config, cx);
        v_flex()
            .id("console-root")
            .bg(surface)
            .child(Sidebar::new(self.page, collapsed, surface))
    }
}
"""
        self.assertEqual([], GATE.check_shell_sidebar_surface(good))

        transparent_sidebar = good.replace(
            "Sidebar::new(self.page, collapsed, surface)",
            "Sidebar::new(self.page, collapsed, gpui_kit::transparent_black())",
        )
        problems = GATE.check_shell_sidebar_surface(transparent_sidebar)
        self.assertEqual(1, len(problems))
        self.assertIn("Sidebar::new", problems[0])

        different_var = good.replace(
            "let surface = theme::shell_surface(&config, cx);",
            "let surface = theme::shell_surface(&config, cx);\n        let other = cx.theme().sidebar;",
        ).replace(
            "Sidebar::new(self.page, collapsed, surface)",
            "Sidebar::new(self.page, collapsed, other)",
        )
        problems = GATE.check_shell_sidebar_surface(different_var)
        self.assertEqual(1, len(problems))
        self.assertIn("同一个表面值来源", problems[0])


if __name__ == "__main__":
    unittest.main()
