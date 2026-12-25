#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Guard the desktop UI's visual rules on the GPUI Kit source.

`impeccable detect` only covers web pages, so these source checks are the
mechanical subset of the desktop design rules:

- icons come from `IconName` (Lucide assets), not hand-drawn paths;
- keyboard focus never uses a blue outline;
- numbers and addresses use the theme monospace family;
- every page has a stable id and test support;
- the desktop crate does not depend on Slint.

Exit codes: 0 clean; 1 rule violated.
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
DESKTOP = ROOT / "desktop"
SRC = DESKTOP / "src"
APP = SRC / "app"


def read(path: Path) -> str:
    try:
        return path.read_text(encoding="utf-8")
    except OSError as error:
        raise SystemExit(f"{path.relative_to(ROOT)}: 无法读取（{error}）")


_COMPONENT_BUSINESS_SUBSTRING = re.compile(
    r'\.contains\(\s*"[^"]*(?:失败|错误|异常|超时|拒绝|未运行|未登录|未就绪)[^"]*"\s*\)'
)


def check_component_business_substrings(relative: Path, source: str) -> list[str]:
    """Forbid generic UI components from inferring state via Chinese business substring matching."""
    if relative.parent.name != "components":
        return []
    # Stop before inline unit tests.
    test_mod = re.search(r"(?m)^\s*#\[cfg\(test\)\]", source)
    prod = source[: test_mod.start()] if test_mod else source
    problems: list[str] = []
    for match in _COMPONENT_BUSINESS_SUBSTRING.finditer(prod):
        line = prod.count("\n", 0, match.start()) + 1
        problems.append(
            f"{relative}:{line}: 通用组件禁止用中文业务子串匹配推断状态（{match.group(0)}）；"
            "请从调用方传入结构化枚举（CODING_STANDARDS.md §桌面 UI）"
        )
    return problems


def check_hardcoded_colors(relative: Path, source: str) -> list[str]:
    if relative == Path("src/app/theme.rs"):
        return []
    problems: list[str] = []
    pattern = re.compile(r"\b(?:gpui_kit::)?(?:rgb|rgba|hsla)\s*\(|\bRgba\s*\{")
    for match in pattern.finditer(source):
        line = source.count("\n", 0, match.start()) + 1
        problems.append(
            f"{relative}:{line}: 禁止在 app/theme.rs 外硬编码颜色字面量；请从 cx.theme() 或 app/theme.rs 取色"
        )
    return problems


def _extract_brace_block(source: str, start: int) -> str | None:
    open_brace = source.find("{", start)
    if open_brace == -1:
        return None
    depth = 0
    for idx in range(open_brace, len(source)):
        ch = source[idx]
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return source[open_brace + 1 : idx]
    return None


def check_page_root(relative: Path, source: str, page: str) -> list[str]:
    problems: list[str] = []
    page_id = f'.id("page-{page}")'
    render_match = re.search(r"impl\s+Render\s+for\s+\w+", source)
    if render_match is None:
        problems.append(f"{relative}: 缺少 impl Render 页面实现")
        return problems
    render_block = _extract_brace_block(source, render_match.start())
    if render_block is None:
        problems.append(f"{relative}: 无法解析 impl Render 块")
        return problems
    fn_match = re.search(r"fn\s+render\s*\(", render_block)
    fn_body = _extract_brace_block(render_block, fn_match.start()) if fn_match else render_block
    if fn_body is None or page_id not in fn_body:
        problems.append(f"{relative}: impl Render 根元素缺少稳定 id page-{page}")
        return problems

    id_pos = fn_body.find(page_id)
    stmt_start = fn_body.rfind(";", 0, id_pos)
    stmt_start = 0 if stmt_start == -1 else stmt_start + 1
    stmt_end = fn_body.find(";", id_pos)
    stmt = fn_body[stmt_start:] if stmt_end == -1 else fn_body[stmt_start:stmt_end]
    if ".test_support()" not in stmt:
        problems.append(f"{relative}: 页面根元素 page-{page} 缺少链式 test_support()")

    binding = re.match(r"\s*let\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=", stmt)
    if binding is not None and stmt_end != -1:
        var = binding.group(1)
        tail = fn_body[stmt_end + 1 :].strip()
        # If the page root is assigned to a local variable, it must be returned
        # directly (not wrapped inside another anonymous container via .child(var)).
        if re.search(rf"\.child\s*\(\s*{re.escape(var)}\s*\)", tail):
            problems.append(
                f"{relative}: 页面根元素 page-{page} 不能再包进外层匿名容器；请将 id(\"page-{page}\") 保留在最外层"
            )
    return problems


def _extract_call_args(source: str, open_paren: int) -> list[str] | None:
    if open_paren < 0 or open_paren >= len(source) or source[open_paren] != "(":
        return None
    depth = 0
    args: list[str] = []
    start = open_paren + 1
    for idx in range(open_paren, len(source)):
        ch = source[idx]
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
            if depth == 0:
                args.append(source[start:idx].strip())
                return args
        elif ch == "," and depth == 1:
            args.append(source[start:idx].strip())
            start = idx + 1
    return None


def check_shell_sidebar_surface(app_mod_source: str, shell_source: str | None = None) -> list[str]:
    render_match = re.search(r"impl\s+Render\s+for\s+ConsoleApp\b", app_mod_source)
    if render_match is None:
        return ["src/app/mod.rs: 缺少 impl Render for ConsoleApp"]
    render_block = _extract_brace_block(app_mod_source, render_match.start())
    if render_block is None:
        return ["src/app/mod.rs: 无法解析 ConsoleApp 的 impl Render 块"]

    root_pos = render_block.find('.id("console-root")')
    if root_pos == -1:
        return ["src/app/mod.rs: ConsoleApp 根容器缺少 id(\"console-root\")"]
    first_child = render_block.find(".child(", root_pos)
    root_chain = render_block[root_pos:] if first_child == -1 else render_block[root_pos:first_child]
    bg_match = re.search(r"\.bg\s*\(", root_chain)
    root_args = _extract_call_args(root_chain, bg_match.end() - 1) if bg_match else None
    if not root_args or not root_args[0]:
        return ["src/app/mod.rs: ConsoleApp 根容器缺少 .bg(...) 表面声明"]
    root_surface = re.sub(r"\s+", "", root_args[0])

    title_match = re.search(r"render_title_bar\s*\(", render_block)
    title_args = (
        _extract_call_args(render_block, title_match.end() - 1) if title_match else None
    )
    if not title_args or "transparent_black" not in re.sub(r"\s+", "", title_args[0]):
        return [
            "src/app/mod.rs: render_title_bar 必须传 transparent_black() 透出 console-root 的唯一一层 shell_surface，避免双层 alpha 叠加（#218）"
        ]

    sidebar_match = re.search(r"Sidebar::new\s*\(", render_block)
    sidebar_args = (
        _extract_call_args(render_block, sidebar_match.end() - 1)
        if sidebar_match
        else None
    )
    if not sidebar_args or len(sidebar_args) < 3:
        return ["src/app/mod.rs: 缺少 Sidebar::new(page, collapsed, surface) 调用"]
    sidebar_surface = re.sub(r"\s+", "", sidebar_args[2])

    if "transparent_black" not in sidebar_surface:
        return [
            f"src/app/mod.rs: console-root 已绘制 .bg({root_args[0]})，Sidebar::new 传入 {sidebar_args[2]} 会在半透明材质下双层 alpha 叠加；请传 transparent_black() 与内容区共享同一层 shell_surface（#218）"
        ]

    if re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", root_surface):
        binding = re.search(
            rf"let\s+(?:mut\s+)?{re.escape(root_surface)}\s*=\s*([^;]+);",
            render_block,
        )
        if binding is None or "theme::shell_surface(" not in binding.group(1):
            return [
                f"src/app/mod.rs: 共享表面变量 {root_surface} 必须来自 theme::shell_surface(...)（#218）"
            ]
    elif "theme::shell_surface(" not in root_surface:
        return [
            f"src/app/mod.rs: 共享表面表达式 {root_args[0]} 必须来自 theme::shell_surface(...)（#218）"
        ]

    if shell_source is not None:
        sb_match = re.search(r"impl\s+RenderOnce\s+for\s+Sidebar\b", shell_source)
        sb_block = _extract_brace_block(shell_source, sb_match.start()) if sb_match else None
        if sb_block is None or not re.search(r"\.bg\(\s*self\.surface\s*\)", sb_block):
            return [
                "src/app/shell.rs: Sidebar::render 必须实际使用 .bg(self.surface)，避免内部覆盖成其他表面（#218）"
            ]

    return []


_DESIGN_COLOR_MAP: dict[str, str] = {
    "background": "background",
    "surface": "group_box",
    "foreground": "foreground",
    "muted-foreground": "muted_foreground",
    "primary": "primary",
    "primary-foreground": "primary_foreground",
    "success": "success",
    "warning": "warning",
    "danger": "danger",
    "chart-1": "chart_1",
    "chart-2": "chart_2",
    "chart-3": "chart_3",
    "chart-4": "chart_4",
    "chart-5": "chart_5",
    "sidebar": "sidebar",
    "title-bar": "title_bar",
    "status-bar": "status_bar",
}


def _parse_theme_palette_hex(theme_source: str) -> tuple[dict[str, str], dict[str, str]]:
    consts: dict[str, str] = {}
    for match in re.finditer(
        r"\bconst\s+([A-Z0-9_]+)\s*:\s*u32\s*=\s*0x([0-9a-fA-F]{6})\s*;",
        theme_source,
    ):
        consts[match.group(1)] = f"#{match.group(2).lower()}"

    fn_match = re.search(r"pub\s+fn\s+apply_palette\b", theme_source)
    if fn_match is None:
        return {}, {}
    fn_body = _extract_brace_block(theme_source, fn_match.start()) or ""
    if_dark = re.search(r"\bif\s+dark\b", fn_body)
    if if_dark is None:
        return {}, {}
    dark_open = fn_body.find("{", if_dark.end())
    if dark_open == -1:
        return {}, {}
    dark_block = _extract_brace_block(fn_body, if_dark.end())
    if dark_block is None:
        return {}, {}
    else_pos = fn_body.find("else", dark_open + len(dark_block) + 2)
    light_block = _extract_brace_block(fn_body, else_pos) if else_pos != -1 else None
    if light_block is None:
        return {}, {}

    def extract(block: str) -> dict[str, str]:
        values: dict[str, str] = {}
        for match in re.finditer(
            r"theme\.([a-z0-9_]+)\s*=\s*hex\(\s*(0x[0-9a-fA-F]{6}|[A-Z0-9_]+)\s*\)",
            block,
        ):
            field, raw = match.group(1), match.group(2)
            if raw.startswith("0x"):
                values[field] = f"#{raw[2:].lower()}"
            elif raw in consts:
                values[field] = consts[raw]
        return values

    return extract(light_block), extract(dark_block)


def check_design_sync(design_md: str, sources: dict[Path, str]) -> list[str]:
    problems: list[str] = []
    frontmatter_match = re.match(r"^---\r?\n(.*?)\r?\n---", design_md, re.DOTALL)
    if frontmatter_match is None:
        return ["DESIGN.md: 缺少 frontmatter 区块，无法校验与源码同步（#238）"]
    frontmatter = frontmatter_match.group(1)

    # 1. Color token sync between DESIGN.md and theme.rs.
    # (input.height and button.padding describe upstream gpui-component size tiers
    # rather than local literals, so no local source literal gate applies to them.)
    theme_source = sources.get(Path("src/app/theme.rs"), "")
    light_palette, dark_palette = _parse_theme_palette_hex(theme_source)
    colors_block = re.search(
        r"^colors:\r?\n((?:[ \t]+.*\r?\n?)*)", frontmatter, re.MULTILINE
    )
    if colors_block is None:
        problems.append("DESIGN.md: frontmatter 缺少 colors 区块，无法校验色值同步（#238）")
    else:
        for match in re.finditer(
            r'^[ \t]+([a-z0-9-]+):\s*"(#[0-9a-fA-F]{6})"\s*$',
            colors_block.group(1),
            re.MULTILINE,
        ):
            token, spec_hex = match.group(1), match.group(2).lower()
            is_dark = token.endswith("-dark")
            base_token = token[:-5] if is_dark else token
            field = _DESIGN_COLOR_MAP.get(base_token)
            if field is None:
                continue
            palette = dark_palette if is_dark else light_palette
            actual = palette.get(field)
            if actual is None:
                problems.append(
                    f"DESIGN.md: 颜色 {token} ({spec_hex}) 在 src/app/theme.rs 未找到对应 theme.{field}（#238）"
                )
            elif actual != spec_hex:
                problems.append(
                    f"DESIGN.md: 颜色 {token} 漂移——规范声明 {spec_hex}，但 src/app/theme.rs 为 {actual}（#238）"
                )

    # 2. Prevent fictional typography.lineHeight declarations when source has no
    # `.line_height(<arg>)` style setter (ignoring zero-arg `window.line_height()` getters).
    typo_block = re.search(
        r"^typography:\r?\n((?:[ \t]+.*\r?\n?)*)", frontmatter, re.MULTILINE
    )
    if typo_block and re.search(
        r"^[ \t]+lineHeight\s*:", typo_block.group(1), re.MULTILINE
    ):
        has_line_height = any(
            re.search(r"\.line_height\(\s*[^)\s]", src) for src in sources.values()
        )
        if not has_line_height:
            problems.append(
                "DESIGN.md: typography 声明了 lineHeight，但 desktop/src/app 无任何带参数的 .line_height(...) 样式赋值（#238）"
            )

    # 3. Motion duration sync for all 11 documented shell & component animations.
    motion_section_match = re.search(
        r"^##\s+动效[^\n]*\r?\n(.*?)(?=^##\s+|\Z)",
        design_md,
        re.MULTILINE | re.DOTALL,
    )
    if motion_section_match is None:
        problems.append("DESIGN.md: 缺少「## 动效」章节，无法校验动效时长同步（#238）")
        return problems
    motion_section = motion_section_match.group(1)

    def _ms_int(match: re.Match[str]) -> str:
        return match.group(1)

    def _secs_to_ms(match: re.Match[str]) -> str:
        return str(round(float(match.group(1)) * 1000))

    motion_checks = [
        ("页面切换淡入", Path("src/app/mod.rs"), r"theme::progress\(self\.page_changed,\s*(\d+)\s*,", _ms_int),
        ("侧栏收展", Path("src/app/shell.rs"), r"const\s+RAIL_TRANSITION_MS\s*:\s*u64\s*=\s*(\d+)\s*;", _ms_int),
        ("详情抽屉滑入滑出", Path("src/app/components/drawer.rs"), r"const\s+EXIT_MS\s*:\s*u64\s*=\s*(\d+)\s*;", _ms_int),
        ("登录弹窗淡入并轻微缩放", Path("src/app/login.rs"), r"theme::progress\(Some\(self\.opened\),\s*(\d+)\s*,", _ms_int),
        ("选中短竖条", Path("src/app/shell/indicator.rs"), r"as_secs_f32\(\)\s*/\s*(0\.\d+)", _secs_to_ms),
        ("分段滑块", Path("src/app/components/segmented.rs"), r"theme::progress\([^,]+,\s*(\d+)\s*,", _ms_int),
        ("开关", Path("src/app/components/switch.rs"), r"theme::progress\([^,]+,\s*(\d+)\s*,", _ms_int),
        ("图表强调", Path("src/app/components/usage_chart/trace.rs"), r"theme::progress\([^,]+,\s*(\d+)\s*,", _ms_int),
        ("刷新图标转圈", Path("src/app/components/action/motion.rs"), r"const\s+TURN\s*:\s*Duration\s*=\s*Duration::from_millis\((\d+)\)", _ms_int),
        ("图标悬停微动", Path("src/app/components/action/motion.rs"), r"const\s+NUDGE\s*:\s*Duration\s*=\s*Duration::from_millis\((\d+)\)", _ms_int),
        ("数值变化高亮", Path("src/app/theme.rs"), r"fn\s+highlight\b[\s\S]*?progress\([^,]+,\s*(\d+)\s*,", _ms_int),
    ]
    for label, rel_path, pattern, to_ms in motion_checks:
        src = sources.get(rel_path)
        if src is None:
            problems.append(f"{rel_path}: 缺少动效源文件，无法核对「{label}」时长（#238）")
            continue
        found = re.search(pattern, src)
        if found is None:
            problems.append(f"{rel_path}: 无法提取「{label}」动效时长以核对 DESIGN.md（#238）")
            continue
        ms = to_ms(found)
        if not re.search(rf"{re.escape(label)}[^。；\n]*?{re.escape(ms)}\s*ms", motion_section):
            problems.append(
                f"DESIGN.md: 动效「{label}」时长漂移——源码 {rel_path} 为 {ms}ms，但 DESIGN.md §动效 未登记 {ms}ms（#238）"
            )

    return problems


_CLICKABLE_HOST_RE = re.compile(r"\b(?:div|h_flex|v_flex)\s*\(\s*\)|\brow_shell\s*\(")
_CHILD_CALL_RE = re.compile(r"\.(?:child|children)\s*\(")
_LET_BINDING_RE = re.compile(r"\blet\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*$")


def _strip_rust_comments(source: str) -> str:
    """Replace Rust line/block comments with spaces while preserving newlines
    (and thus line numbers) and leaving string literals intact."""
    out: list[str] = []
    i = 0
    n = len(source)
    while i < n:
        ch = source[i]
        # Raw string literal: r"...", r#"..."#, br#"..."#
        if ch in ("r", "b"):
            k = i + 1 if ch == "r" else (i + 2 if i + 1 < n and source[i + 1] == "r" else -1)
            if k != -1 and (i == 0 or not (source[i - 1].isalnum() or source[i - 1] == "_")):
                hashes = 0
                while k + hashes < n and source[k + hashes] == "#":
                    hashes += 1
                if k + hashes < n and source[k + hashes] == '"':
                    closing = '"' + ("#" * hashes)
                    end = source.find(closing, k + hashes + 1)
                    if end == -1:
                        out.append(source[i:])
                        break
                    end += len(closing)
                    out.append(source[i:end])
                    i = end
                    continue
        if ch == '"':
            j = i + 1
            esc = False
            while j < n:
                c = source[j]
                if esc:
                    esc = False
                elif c == "\\":
                    esc = True
                elif c == '"':
                    j += 1
                    break
                j += 1
            out.append(source[i:j])
            i = j
            continue
        if ch == "/" and i + 1 < n and source[i + 1] == "/":
            j = i + 2
            while j < n and source[j] != "\n":
                j += 1
            out.append(" " * (j - i))
            i = j
            continue
        if ch == "/" and i + 1 < n and source[i + 1] == "*":
            depth = 1
            j = i + 2
            while j < n and depth > 0:
                if source[j] == "/" and j + 1 < n and source[j + 1] == "*":
                    depth += 1
                    out.append("  ")
                    j += 2
                elif source[j] == "*" and j + 1 < n and source[j + 1] == "/":
                    depth -= 1
                    out.append("  ")
                    j += 2
                else:
                    out.append("\n" if source[j] == "\n" else " ")
                    j += 1
            out.insert(len(out) - (j - i - 2), "  ")
            i = j
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def _extract_chain_expr(source: str, start: int) -> tuple[str, int]:
    depth_p = depth_b = depth_k = 0
    in_str = False
    esc = False
    i = start
    while i < len(source):
        ch = source[i]
        if in_str:
            if esc:
                esc = False
            elif ch == "\\":
                esc = True
            elif ch == '"':
                in_str = False
            i += 1
            continue
        if ch == '"':
            in_str = True
        elif ch == "(":
            depth_p += 1
        elif ch == ")":
            if depth_p == 0:
                break
            depth_p -= 1
        elif ch == "{":
            depth_b += 1
        elif ch == "}":
            if depth_b == 0:
                break
            depth_b -= 1
        elif ch == "[":
            depth_k += 1
        elif ch == "]":
            if depth_k == 0:
                break
            depth_k -= 1
        elif depth_p == 0 and depth_b == 0 and depth_k == 0 and ch in ";,":
            break
        i += 1
    return source[start:i], i


def _extract_var_followups(source: str, var_name: str, after_semi: int) -> str:
    """Collect subsequent `<var> = <var>....;` or `<var>....;` chains in the same
    enclosing brace scope so multi-statement host construction cannot bypass a11y checks."""
    # Find the end of the current brace scope.
    depth = 0
    in_str = False
    esc = False
    end = after_semi
    while end < len(source):
        ch = source[end]
        if in_str:
            if esc:
                esc = False
            elif ch == "\\":
                esc = True
            elif ch == '"':
                in_str = False
        elif ch == '"':
            in_str = True
        elif ch == "{":
            depth += 1
        elif ch == "}":
            if depth == 0:
                break
            depth -= 1
        end += 1
    tail = source[after_semi:end]
    # Stop if the variable name is shadowed by a new `let [mut] <var>` binding.
    shadow = re.search(rf"\blet\s+(?:mut\s+)?{re.escape(var_name)}\b", tail)
    if shadow is not None:
        tail = tail[: shadow.start()]
    parts: list[str] = []
    pat = re.compile(rf"\b{re.escape(var_name)}\s*\.")
    for m in pat.finditer(tail):
        expr, _ = _extract_chain_expr(tail, m.start())
        parts.append(expr)
    return "\n".join(parts)


def _strip_child_subtrees(chain: str) -> str:
    """Remove `.child(...)` / `.children(...)` payloads so nested widgets do not
    bleed into the host element's own handler/role inspection."""
    out: list[str] = []
    i = 0
    while i < len(chain):
        match = _CHILD_CALL_RE.match(chain, i)
        if match is None:
            out.append(chain[i])
            i += 1
            continue
        open_paren = match.end() - 1
        depth = 0
        in_str = False
        esc = False
        j = open_paren
        while j < len(chain):
            ch = chain[j]
            if in_str:
                if esc:
                    esc = False
                elif ch == "\\":
                    esc = True
                elif ch == '"':
                    in_str = False
                j += 1
                continue
            if ch == '"':
                in_str = True
            elif ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
                if depth == 0:
                    j += 1
                    break
            j += 1
        out.append(".child()")
        i = j
    return "".join(out)


def check_clickable_accessibility(relative: Path, source: str) -> list[str]:
    """Report raw host elements (`div`/`h_flex`/`v_flex`/`row_shell`) that attach
    `.on_click(` or `.on_mouse_down(` without `.role(` or `.track_focus(` (#216).

    Explicit exemptions:
    - non-interactive dismiss/overlay scrims (`.occlude()` + id containing `dismiss` or `-overlay`);
    - wheel-capture `canvas(...)` elements (not matched as clickable hosts);
    - window-level navigation back button listeners (`MouseButton::Navigate(` without `.on_click(`).
    """
    test_pos = source.find("#[cfg(test)]")
    raw_prod = source[:test_pos] if test_pos != -1 else source
    prod = _strip_rust_comments(raw_prod)

    row_shell_has_identity = False
    rs_match = re.search(r"fn\s+row_shell\b", prod)
    if rs_match is not None:
        rs_block = _extract_brace_block(prod, rs_match.start()) or ""
        row_shell_has_identity = ".role(" in rs_block or ".track_focus(" in rs_block

    findings: list[str] = []
    for match in _CLICKABLE_HOST_RE.finditer(prod):
        chain, chain_end = _extract_chain_expr(prod, match.start())
        # If bound to a local variable (`let [mut] el = div()...;`), also inspect
        # subsequent chains on `el` in the same scope.
        line_start = prod.rfind("\n", 0, match.start()) + 1
        let_match = _LET_BINDING_RE.search(prod[line_start : match.start()])
        if let_match is not None and chain_end < len(prod) and prod[chain_end] == ";":
            followups = _extract_var_followups(prod, let_match.group(1), chain_end + 1)
            if followups:
                chain = chain + "\n" + followups
        surface = _strip_child_subtrees(chain)
        has_click = ".on_click(" in surface
        has_mouse_down = ".on_mouse_down(" in surface
        if not (has_click or has_mouse_down):
            continue

        # Window-level mouse side-button navigation listener
        if has_mouse_down and not has_click and "MouseButton::Navigate(" in surface:
            continue

        if match.group(0).startswith("row_shell"):
            id_match = re.search(r"row_shell\s*\(\s*([^,]+)", surface)
            el_id = id_match.group(1).strip() if id_match else "<row_shell>"
            if row_shell_has_identity:
                continue
        else:
            id_match = re.search(r"\.id\(\s*([^)]+)\)", surface)
            el_id = id_match.group(1).strip() if id_match else "<unnamed>"

        # Non-interactive dismiss / overlay scrims closed via Esc or outside click
        if ".occlude()" in surface and ("dismiss" in el_id or "-overlay" in el_id):
            continue

        if ".role(" in surface or ".track_focus(" in surface:
            continue

        line = prod.count("\n", 0, match.start()) + 1
        findings.append(
            f"{relative}:{line}: 可点击宿主元素（{el_id}）缺少无障碍角色（.role(...)）或焦点句柄（.track_focus(...)）（#216）"
        )
    return findings


def check_metric_terminology(relative: Path, source: str) -> list[str]:
    """Block retired metric labels/units in desktop UI source (#223)."""
    test_pos = source.find("#[cfg(test)]")
    prod = source[:test_pos] if test_pos != -1 else source
    problems: list[str] = []
    for retired, replacement in (
        ("整次速度", "输出速度（整次平均）"),
        ("Token/s", "Token/秒"),
    ):
        for match in re.finditer(re.escape(retired), prod):
            line = prod.count("\n", 0, match.start()) + 1
            problems.append(
                f"{relative}:{line}: 已废弃指标写法「{retired}」，请统一改为「{replacement}」（#223）"
            )
    return problems


def main() -> int:
    problems: list[str] = []

    cargo = read(DESKTOP / "Cargo.toml")
    for dependency in ("slint", "slintplot", "i-slint-backend-testing"):
        if re.search(rf"^\s*{re.escape(dependency)}\s*=", cargo, re.MULTILINE):
            problems.append(f"desktop/Cargo.toml: 仍依赖 {dependency}")
    if not re.search(r"^\s*gpui-kit\s*=", cargo, re.MULTILINE):
        problems.append("desktop/Cargo.toml: 缺少 gpui-kit 依赖")

    all_src = {
        path.relative_to(DESKTOP): read(path)
        for path in sorted(SRC.rglob("*.rs"))
    }
    sources = {
        relative: source
        for relative, source in all_src.items()
        if relative.parts[:2] == ("src", "app")
    }
    if not sources:
        problems.append("desktop/src/app: 没有 GPUI 源文件")

    for relative, source in all_src.items():
        problems.extend(check_metric_terminology(relative, source))

    for relative, source in sources.items():
        if re.search(r"\bslint\b|i_slint", source):
            problems.append(f"{relative}: 不要引用 Slint")
        if re.search(r"PathBuilder|Path::new\(|svg\(\)\.path", source):
            problems.append(f"{relative}: 不要手绘图标 Path；改用 IconName")
        if re.search(r"\bblue\b|#0078d4|0x0078d4|rgb\(0,\s*120,\s*212\)", source):
            problems.append(f"{relative}: 键盘焦点不要用蓝色描边")
        problems.extend(check_hardcoded_colors(relative, source))

    shell = sources.get(Path("src/app/shell.rs"), "")
    if "IconName::" not in shell:
        problems.append("src/app/shell.rs: 侧栏图标必须用 IconName/Lucide")
    if "console-sidebar" not in shell or "nav-" not in shell:
        problems.append("src/app/shell.rs: 侧栏必须有稳定 id")
    if "sidebar-toggle" not in shell:
        problems.append("src/app/shell.rs: 缺少侧栏收起/展开入口")

    pages = sources.get(Path("src/app/pages/mod.rs"), "")
    if "pub enum Page" not in pages or "pub enum NavGroup" not in pages:
        problems.append("src/app/pages/mod.rs: 缺少 Page/NavGroup 定义")

    for relative, source in sources.items():
        if relative.parent.name != "pages" or relative.name == "mod.rs":
            continue
        page = relative.stem
        problems.extend(check_page_root(relative, source, page))
        if ".overflow_y_scroll()" not in source:
            problems.append(f"{relative}: 页面内容必须可滚动")

    mono_use = any(
        "mono_font_family" in source and ".font_family(" in source
        for source in sources.values()
    )
    if not mono_use:
        problems.append("desktop/src/app: 数字/地址必须使用等宽字体")

    if not (DESKTOP / "tests" / "gpui_shell.rs").is_file():
        problems.append("desktop/tests/gpui_shell.rs: 缺少 GPUI 窗口级测试")

    # Tests that build ledger rows read "today"; a wall-clock there crosses
    # midnight and turns a green suite red. A fixed Beijing noon keeps the test
    # deterministic. The settings export runs over Range::All, so its rows may use
    # the current instant.
    for test_name in ("requests_page.rs", "overview_page.rs"):
        test_path = DESKTOP / "tests" / test_name
        if not test_path.is_file():
            continue
        source = read(test_path)
        for match in re.finditer(r"(?:Utc|Local)::now\(\)", source):
            line = source.count("\n", 0, match.start()) + 1
            problems.append(
                f"desktop/tests/{test_name}:{line}: 测试账本行必须用固定时钟，不要用 Utc::now()/Local::now()"
            )

    # The standards file must describe the current UI, not the retired Slint one.
    standards = read(ROOT / "CODING_STANDARDS.md")
    for retired in ("slint", ".slint", "cross-fade", "page-out-timer"):
        if retired in standards:
            problems.append(f"CODING_STANDARDS.md: 仍描述已退役的 Slint 规则（{retired}）")

    # An empty request list must not render a visible footer bar that only
    # occupies layout; the child subtree is skipped instead.
    requests = sources.get(Path("src/app/pages/requests.rs"), "")
    footer = requests.find("requests-pagination")
    if footer != -1 and ".invisible()" in requests[footer:]:
        problems.append("src/app/pages/requests.rs: 空态 footer 不要用 .invisible() 占位")

    # The semantic color map has one source in app/theme.rs.
    tone_functions = sum(
        len(re.findall(r"fn tone_color\(", source)) for source in sources.values()
    )
    if tone_functions > 1:
        problems.append(
            f"desktop/src/app: tone_color 有 {tone_functions} 份；语义色映射只保留 theme.rs 一份"
        )
    if "fn tone_color" not in sources.get(Path("src/app/theme.rs"), ""):
        problems.append("src/app/theme.rs: 缺少 tone_color 语义色映射")

    problems.extend(
        check_shell_sidebar_surface(sources.get(Path("src/app/mod.rs"), ""), shell)
    )

    design_path = ROOT / "DESIGN.md"
    if not design_path.is_file():
        problems.append("DESIGN.md: 缺少设计规范文件，无法校验与源码同步（#238）")
    else:
        problems.extend(check_design_sync(read(design_path), sources))

    for relative, source in sources.items():
        problems.extend(check_clickable_accessibility(relative, source))
        problems.extend(check_component_business_substrings(relative, source))

    if problems:
        print("desktop UI rules violated:", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        print(
            "规则见 CODING_STANDARDS.md §桌面 UI；视觉复核用 GPUI 窗口截图。",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
