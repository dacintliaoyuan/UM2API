# -*- coding: utf-8 -*-
"""回归验证 `scripts/check_desktop_ui.py` 的硬编码颜色与页面根元素护栏。"""

import importlib.util
import re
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
            .child(shell::render_title_bar(gpui_kit::transparent_black(), false, on_close, cx))
            .child(Sidebar::new(self.page, collapsed, gpui_kit::transparent_black()))
    }
}
"""
        good_shell = """
impl RenderOnce for Sidebar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        v_flex().id("console-sidebar").bg(self.surface)
    }
}
"""
        self.assertEqual([], GATE.check_shell_sidebar_surface(good, good_shell))

        overridden_shell = good_shell.replace(".bg(self.surface)", ".bg(cx.theme().sidebar)")
        problems = GATE.check_shell_sidebar_surface(good, overridden_shell)
        self.assertEqual(1, len(problems))
        self.assertIn("self.surface", problems[0])

        double_alpha_sidebar = good.replace(
            "Sidebar::new(self.page, collapsed, gpui_kit::transparent_black())",
            "Sidebar::new(self.page, collapsed, surface)",
        )
        problems = GATE.check_shell_sidebar_surface(double_alpha_sidebar, good_shell)
        self.assertEqual(1, len(problems))
        self.assertIn("双层 alpha 叠加", problems[0])

        non_shell_root = good.replace(
            "let surface = theme::shell_surface(&config, cx);",
            "let surface = cx.theme().sidebar;",
        )
        problems = GATE.check_shell_sidebar_surface(non_shell_root, good_shell)
        self.assertEqual(1, len(problems))
        self.assertIn("theme::shell_surface", problems[0])

    def test_design_sync_catches_color_line_height_and_motion_drift(self):
        design = """---
colors:
  primary: "#005fb8"
  primary-dark: "#2b84ea"
  chart-2: "#7c5cff"
  chart-2-dark: "#9c7cff"
typography:
  body:
    fontSize: "0.875rem"
---
## 动效（设计目标）

页面切换淡入 150ms，侧栏收展 180ms，详情抽屉滑入滑出 200ms，登录弹窗淡入并轻微缩放 160ms。选中短竖条用 250ms 滑到目标。分段滑块 180ms，开关 167ms，图表强调 160ms，刷新图标转圈 620ms，图标悬停微动 220ms，数值变化高亮 250ms。
"""
        theme_rs = """
pub fn apply_palette(cx: &mut App) {
    let dark = Theme::global(cx).is_dark();
    Theme::update(cx, |theme| {
        if dark {
            theme.primary = hex(0x2b84ea);
            theme.chart_2 = hex(0x9c7cff);
        } else {
            theme.primary = hex(LIGHT_PRIMARY);
            theme.chart_2 = hex(0x7c5cff);
        }
    });
}
pub fn highlight() { progress(state.read(cx).1, 250, window, cx) < 1. }
const LIGHT_PRIMARY: u32 = 0x005fb8;
"""
        sources = {
            Path("src/app/theme.rs"): theme_rs,
            Path("src/app/mod.rs"): "let opacity = theme::progress(self.page_changed, 150, window, cx);",
            Path("src/app/shell.rs"): "pub(crate) const RAIL_TRANSITION_MS: u64 = 180;",
            Path("src/app/components/drawer.rs"): "pub(crate) const EXIT_MS: u64 = 200;",
            Path("src/app/login.rs"): "let t = super::theme::progress(Some(self.opened), 160, window, cx);",
            Path("src/app/shell/indicator.rs"): "let t = now.saturating_duration_since(start).as_secs_f32() / 0.250;",
            Path("src/app/components/segmented.rs"): "let t = theme::progress(self.start, 180, window, cx);",
            Path("src/app/components/switch.rs"): "let progress = theme::progress(self.started, 167, window, cx);",
            Path("src/app/components/usage_chart/trace.rs"): "let t = crate::app::theme::progress(state.start, 160, window, cx);",
            Path("src/app/components/action/motion.rs"): "const TURN: Duration = Duration::from_millis(620);\nconst NUDGE: Duration = Duration::from_millis(220);",
            # 无参 getter window.line_height() 不应被当成 .line_height(...) 样式赋值
            Path("src/app/components/usage_chart.rs"): "let dy = event.delta.pixel_delta(window.line_height()).y;",
        }
        self.assertEqual([], GATE.check_design_sync(design, sources))

        # 1. 色值漂移（回归原 #238 chart-2-dark 漂移）
        drifted_color = {
            **sources,
            Path("src/app/theme.rs"): theme_rs.replace("0x9c7cff", "0x8e75c5"),
        }
        problems = GATE.check_design_sync(design, drifted_color)
        self.assertEqual(1, len(problems))
        self.assertIn("chart-2-dark", problems[0])

        # 2. 虚假 lineHeight 声明（即使源码含无参 window.line_height() 也必须拦截）
        drifted_lh = design.replace('fontSize: "0.875rem"', 'fontSize: "0.875rem"\n    lineHeight: "20px"')
        problems = GATE.check_design_sync(drifted_lh, sources)
        self.assertEqual(1, len(problems))
        self.assertIn("lineHeight", problems[0])

        # 3. 动效时长漂移
        drifted_motion = {
            **sources,
            Path("src/app/components/switch.rs"): "let progress = theme::progress(self.started, 200, window, cx);",
        }
        problems = GATE.check_design_sync(design, drifted_motion)
        self.assertEqual(1, len(problems))
        self.assertIn("开关", problems[0])

        # 4. fail-closed：缺少 colors 区块或缺少动效源文件必须报错
        no_colors = re.sub(r"colors:\n(?:  .*\n)+", "", design)
        problems = GATE.check_design_sync(no_colors, sources)
        self.assertTrue(any("colors" in p for p in problems))

        missing_motion_file = {k: v for k, v in sources.items() if k != Path("src/app/components/switch.rs")}
        problems = GATE.check_design_sync(design, missing_motion_file)
        self.assertTrue(any("缺少动效源文件" in p and "开关" in p for p in problems))

    def test_clickable_raw_host_without_role_or_focus_is_reported(self):
        bad_click = """
fn nav() {
    h_flex()
        .id("nav-overview")
        .test_support()
        .aria_label("总览")
        .on_click(move |_, _, _| {})
}
"""
        findings = GATE.check_clickable_accessibility(Path("src/app/shell.rs"), bad_click)
        self.assertEqual(1, len(findings))
        self.assertIn("nav-overview", findings[0])

        bad_mouse_down = """
fn grip() {
    div()
        .id("sidebar-resize")
        .occlude()
        .on_mouse_down(MouseButton::Left, move |_, _, _| {})
}
"""
        findings = GATE.check_clickable_accessibility(Path("src/app/shell/resize.rs"), bad_mouse_down)
        self.assertEqual(1, len(findings))
        self.assertIn("sidebar-resize", findings[0])

        # 补齐 role 或 track_focus 后通过
        good_role = bad_click.replace('.aria_label("总览")', '.role(Role::Button).aria_label("总览")')
        self.assertEqual([], GATE.check_clickable_accessibility(Path("src/app/shell.rs"), good_role))

        good_focus = bad_click.replace('.aria_label("总览")', '.track_focus(&handle).aria_label("总览")')
        self.assertEqual([], GATE.check_clickable_accessibility(Path("src/app/shell.rs"), good_focus))

        # 原生 Button 组件不误报
        native_button = """
fn ok() {
    Button::new("save").label("保存").on_click(move |_, _, _| {})
}
"""
        self.assertEqual([], GATE.check_clickable_accessibility(Path("src/app/pages/settings.rs"), native_button))

        # 非交互关闭遮罩、滚轮捕获 canvas 与鼠标侧键后退监听显式豁免
        exempt = """
fn overlays() {
    let a = div().id("account-dismiss").occlude().on_click(move |_, _, _| {});
    let b = div().id(format!("{}-overlay", self.id)).when(true, |s| s.occlude().on_click(move |_, _, _| {}));
    let c = v_flex().id("console-root").on_mouse_down(MouseButton::Navigate(Back), move |_, _, _| {});
    let d = canvas(|bounds, _, _| bounds, |_, _, _, _| {}).on_mouse_down(MouseButton::Left, |_, _, _| {});
}
"""
        self.assertEqual([], GATE.check_clickable_accessibility(Path("src/app/mod.rs"), exempt))

        # 注释中的逗号/分号不得截断链式分析导致漏检
        comment_bypass = """
fn sneaky() {
    div()
        .id("sneaky-btn")
        // click to open, not toggle; keep going
        .on_click(move |_, _, _| {})
}
"""
        findings = GATE.check_clickable_accessibility(Path("src/app/pages/overview.rs"), comment_bypass)
        self.assertEqual(1, len(findings))
        self.assertIn("sneaky-btn", findings[0])

        # 多语句局部变量赋值绑定 on_click 也不得绕过
        multi_stmt = """
fn split_binding() {
    let mut card = div().id("split-btn");
    card = card.on_click(move |_, _, _| {});
    card
}
"""
        findings = GATE.check_clickable_accessibility(Path("src/app/pages/overview.rs"), multi_stmt)
        self.assertEqual(1, len(findings))
        self.assertIn("split-btn", findings[0])

    def test_deprecated_metric_terms_and_units_are_blocked(self):
        bad_term = 'header("rate", "整次速度", Column::Rate)'
        problems = GATE.check_metric_terminology(Path("src/app/components/model_table.rs"), bad_term)
        self.assertEqual(1, len(problems))
        self.assertIn("整次速度", problems[0])

        bad_unit = 'format!("{:.1} Token/s", v)'
        problems = GATE.check_metric_terminology(Path("src/usage.rs"), bad_unit)
        self.assertEqual(1, len(problems))
        self.assertIn("Token/s", problems[0])

        good = 'format!("输出速度（整次平均） {:.1} Token/秒", v)'
        self.assertEqual([], GATE.check_metric_terminology(Path("src/usage.rs"), good))

    def test_components_cannot_infer_state_from_chinese_business_substrings(self):
        bad = 'fn render_empty(&mut self) { if self.empty_label.contains("失败") {} }'
        findings = GATE.check_component_business_substrings(
            Path("src/app/components/model_table.rs"), bad
        )
        self.assertEqual(1, len(findings))
        self.assertIn("通用组件禁止", findings[0])

        # Pages and inline unit tests are exempt.
        self.assertEqual(
            [],
            GATE.check_component_business_substrings(
                Path("src/app/pages/models.rs"), bad
            ),
        )
        in_test = "fn render_empty() {}\n#[cfg(test)]\nmod tests { fn t() { assert!(s.contains(\"失败\")); } }"
        self.assertEqual(
            [],
            GATE.check_component_business_substrings(
                Path("src/app/components/model_table.rs"), in_test
            ),
        )


if __name__ == "__main__":
    unittest.main()
