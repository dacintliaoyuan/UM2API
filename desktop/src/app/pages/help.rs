//! The searchable read-only help page (#175).
//!
//! The catalog is static so the page needs no gateway read. The search box
//! filters titles, keywords and bodies as the operator types; categories keep the
//! guidance browsable when the query is empty. This page never shows the
//! overview address chip.

use std::sync::Arc;

use gpui_kit::base::StyledExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, IconName,
};
use gpui_kit::prelude::*;
use gpui_kit::TestSupportExt as _;
use gpui_kit::{
    div, px, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription, Window,
};

use crate::app::components::{page_header::PageHeader, section_card::SectionCard};
use crate::app::services::Services;

#[cfg(windows)]
const CREDENTIAL_KEYWORDS: &[&str] = &["账号", "密码", "凭据", "清除", "损坏", "DPAPI"];
#[cfg(not(windows))]
const CREDENTIAL_KEYWORDS: &[&str] = &["账号", "密码", "凭据", "清除", "损坏"];

#[cfg(windows)]
const CREDENTIAL_BODY: &str = "从侧栏底部登录或更新 UM 账号。点密码框右侧的眼睛查看密码，切换窗口后会重新遮挡。Windows 上勾选「记住账号和密码」并验证成功后，账号和密码由 Windows 当前用户 DPAPI 保护；也可使用浏览器登录。清除已保存凭据需要二次确认。";
#[cfg(not(windows))]
const CREDENTIAL_BODY: &str = "从侧栏底部登录或更新 UM 账号。点密码框右侧的眼睛查看密码，切换窗口后会重新遮挡。勾选「记住账号和密码」并验证成功后，账号和密码将保存在本机；也可使用浏览器登录。清除已保存凭据需要二次确认。";

#[cfg(windows)]
const UNAVAILABLE_KEYWORDS: &[&str] = &["凭据", "损坏", "不可读", "重新登录", "重新录入", "DPAPI"];
#[cfg(not(windows))]
const UNAVAILABLE_KEYWORDS: &[&str] = &["凭据", "损坏", "不可读", "重新登录", "重新录入"];

#[cfg(windows)]
const UNAVAILABLE_BODY: &str = "已保存的凭据不可用（例如换到另一台电脑、更换 Windows 用户或文件损坏）时，账号卡片显示「凭据不可用」及原因，并提示重新登录。重新录入账号密码并保存即可恢复；清除已保存凭据也需要二次确认。";
#[cfg(not(windows))]
const UNAVAILABLE_BODY: &str = "已保存的凭据损坏或无法读取时，账号卡片会说明原因并提示重新登录。请重新输入账号和密码。清除已保存凭据需要二次确认。";

/// One read-only help entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HelpSection {
    pub title: &'static str,
    pub keywords: &'static [&'static str],
    pub body: &'static str,
}

/// One browsable help category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpCategory {
    pub title: &'static str,
    pub sections: Vec<HelpSection>,
}

/// Real keyboard bindings exposed on the help page (#226).
pub const SHORTCUT_BINDINGS: &[(&str, &str)] = &[
    ("Tab / Shift+Tab", "在控件之间移动焦点"),
    (
        "Enter / Space",
        "激活当前聚焦的按钮、导航项、表头排序或日志行",
    ),
    (
        "← / →",
        "在用量趋势图内移动选点，或聚焦侧栏把手时微调侧栏宽度",
    ),
    ("Alt+←", "返回来源页面"),
    ("Ctrl+F", "搜索当前页或日志标签"),
    ("Ctrl + / - / 0", "放大、缩小或恢复 100% 界面缩放"),
    (
        "Esc",
        "关闭请求详情或登录弹窗、取消图表固定点，或在设置窄窗返回分类列表",
    ),
];

/// Every help entry, grouped for browsing.
pub fn help_catalog() -> Vec<HelpCategory> {
    vec![
        HelpCategory {
            title: "快捷键",
            sections: vec![
                HelpSection {
                    title: "导航",
                    keywords: &[
                        "侧栏",
                        "页面",
                        "Tab",
                        "Shift+Tab",
                        "Enter",
                        "Space",
                        "Alt+←",
                        "Ctrl","Ctrl+F","搜索",
                        "缩放",
                        "Esc",
                        "方向键",
                        "图表",
                    ],
                    body: "Tab / Shift+Tab 移动焦点。Enter / Space 激活聚焦控件。← / → 在用量趋势图内移动选点或微调侧栏宽度。Alt+← 返回来源页。Ctrl+F 搜索当前页。Ctrl + / - / 0 缩放界面。Esc 关闭请求详情或登录弹窗、取消图表固定点或在设置窄窗返回。",
                },
                HelpSection {
                    title: "关闭与恢复窗口",
                    keywords: &["Esc", "托盘", "隐藏", "恢复"],
                    body: "关闭主窗后网关继续运行。点任务栏右下角或上箭头菜单里的程序图标恢复窗口。右键选择「退出并停止网关」可退出。",
                },
            ],
        },
        HelpCategory {
            title: "领域术语",
            sections: vec![
                HelpSection {
                    title: "网关状态与登录状态",
                    keywords: &["网关状态", "登录状态", "认证", "上游", "上游认证状态", "上游可用性", "连通自测"],
                    body: "本机网关状态说明模型 API 进程是否运行。UM 登录状态说明账号是否通过验证。UM 连接状态说明能否访问上游服务。",
                },
                HelpSection {
                    title: "人工接管与 Duo 推送等待",
                    keywords: &["人工接管", "Duo", "按需登录", "可见窗口"],
                    body: "人工接管表示自动流程遇到只能由本人完成的步骤，需要显式打开可见登录窗口。Duo 推送等待是同一轮登录的等待，不是失败，也不会另开一轮。",
                },
                HelpSection {
                    title: "端口占用与自动刷新",
                    keywords: &["端口审计", "自动刷新", "控制台主题"],
                    body: "在「设置 → 本机网关」输入端口后自动检查占用情况。选用推荐值只会填入端口，确认切换后再更新客户端地址。总览可每 5 / 15 / 30 / 60 s 刷新或关闭自动刷新。手动刷新不改变间隔。",
                },
            ],
        },
        HelpCategory {
            title: "维护动作",
            sections: vec![
                HelpSection {
                    title: "启动、停止与重启网关",
                    keywords: &["维护", "启动", "停止", "重启", "核验登录"],
                    body: "总览页的维护菜单提供启动、停止、重启和核验登录。停止与重启等破坏性动作需要二次确认，并会保留失败原因。",
                },
                HelpSection {
                    title: "读取失败与重试",
                    keywords: &["失败", "重试", "原因", "上次结果"],
                    body: "读取失败时页面保留原因并标出仍显示的上次结果，可点重试。合法的空结果与失败分开显示。",
                },
                HelpSection {
                    title: "开机自启",
                    keywords: &["自启", "开机", "启动", "设置"],
                    body: "应用不会自动注册开机自启；需要时可在「设置 → 常规」手动开启「随 Windows 登录自启」。",
                },
            ],
        },
        HelpCategory {
            title: "数据与导出",
            sections: vec![
                HelpSection {
                    title: "导出用量 CSV",
                    keywords: &["导出", "CSV", "用量", "exports"],
                    body: "在设置的「数据与隐私」中点下载图标，选择当前范围的用量 CSV。默认写入实例目录的 exports/usage.csv，可修改导出目录。",
                },
                HelpSection {
                    title: "本实例数据路径",
                    keywords: &["数据路径", "数据根", "配置文件", "日志", "portable.flag", "便携"],
                    body: "安装版的数据根为 %LOCALAPPDATA%\\UM2API；程序同目录存在 portable.flag 时，便携版使用程序同目录的 data/。设置页列出本实例的数据与配置路径。运行日志、用量账本和登录历史都在数据根下，不会写入其他实例，也不会扫描、迁移或删除旧 Chat2API 数据。",
                },
            ],
        },
        HelpCategory {
            title: "UM 登录与 Duo",
            sections: vec![
                HelpSection {
                    title: "录入与更新账号密码",
                    keywords: CREDENTIAL_KEYWORDS,
                    body: CREDENTIAL_BODY,
                },
                HelpSection {
                    title: "按需登录与人工接管",
                    keywords: &["按需登录", "人工接管", "可见登录", "Duo", "账号冲突"],
                    body: "「按需登录」先核验当前凭据，只有被拒绝时才打开可见登录窗口。「人工接管」直接打开可见窗口，不复用旧轮。表单账号与已保存账号不一致时会暂停自动补填，需要确认后再保存。",
                },
                HelpSection {
                    title: "Duo 推送等待",
                    keywords: &["Duo", "推送", "等待", "批准"],
                    body: "UMPASS 认证后 Duo 要求本人批准推送时，控制台显示平静的等待文案「正在完成 Duo 验证」，不使用错误色，也不会把它当作人工接管。",
                },
            ],
        },
        HelpCategory {
            title: "端口切换与常见故障",
            sections: vec![
                HelpSection {
                    title: "切换本机网关端口",
                    keywords: &["端口", "切换", "占用", "排空", "回退"],
                    body: "输入端口后会自动检查占用。点「使用」只填入推荐值。确认切换后，网关会等待正在处理的请求结束。若切换失败，程序会尝试恢复原端口，请按页面显示的实际地址配置客户端。",
                },
                HelpSection {
                    title: "网关未运行或认证未就绪",
                    keywords: &["网关未运行", "连接被拒绝", "认证未就绪", "401", "403"],
                    body: "模型 API 地址可复制，但连接被拒绝表示本机网关未运行；遇到 401 / 403 时，请核对客户端的访问密钥和权限，再查看 UM 登录状态。可在总览点「测试连接」确认服务状态。",
                },
                HelpSection {
                    title: "凭据不可用",
                    keywords: UNAVAILABLE_KEYWORDS,
                    body: UNAVAILABLE_BODY,
                },
            ],
        },
    ]
}

/// Filters the catalog by a case-insensitive keyword query.
///
/// Every whitespace-separated token must appear in the title, one of the
/// keywords or the body. An empty query keeps every section.
pub fn filter_sections<'a>(query: &str, sections: &'a [HelpSection]) -> Vec<&'a HelpSection> {
    let tokens: Vec<String> = query
        .split_whitespace()
        .map(|token| token.to_lowercase())
        .collect();
    sections
        .iter()
        .filter(|section| {
            tokens.iter().all(|token| {
                section.title.to_lowercase().contains(token)
                    || section
                        .keywords
                        .iter()
                        .any(|keyword| keyword.to_lowercase().contains(token))
                    || section.body.to_lowercase().contains(token)
            })
        })
        .collect()
}

/// Every help section, flattened for tests and the search count.
pub fn all_sections() -> Vec<HelpSection> {
    help_catalog()
        .into_iter()
        .flat_map(|category| category.sections)
        .collect()
}

pub struct HelpPage {
    page_scroll: gpui_kit::ScrollHandle,
    services: Arc<Services>,
    query: String,
    expanded: Option<&'static str>,
    search_input: Option<Entity<InputState>>,
    search_open: bool,
    search_subscription: Option<Subscription>,
}

impl HelpPage {
    pub fn new(_cx: &mut Context<Self>, services: Arc<Services>) -> Self {
        Self {
            page_scroll: Default::default(),
            services,
            query: String::new(),
            expanded: None,
            search_input: None,
            search_open: false,
            search_subscription: None,
        }
    }

    pub fn start(&mut self, _cx: &mut Context<Self>) {}

    pub fn refresh_now(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    pub fn services(&self) -> Arc<Services> {
        Arc::clone(&self.services)
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn set_query(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.query == query {
            return;
        }
        self.query = query.to_string();
        self.page_scroll.set_offset(Default::default());
        cx.notify();
    }

    pub(crate) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_search_input(window, cx);
        self.search_open = true;
        if let Some(input) = &self.search_input {
            input.update(cx, |f, cx| f.focus(window, cx));
        }
        cx.notify();
    }

    fn collapse_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = false;
        window.blur(cx);
        cx.notify();
    }

    fn search_header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::app::components::{icon_button, search_input};
        let container = div()
            .px(crate::app::theme::page_margin(cx))
            .pt_4()
            .pb_2()
            .border_b_1()
            .border_color(cx.theme().border.opacity(0.6));
        let header = PageHeader::new("page-help-header", "帮助");
        let Some(input) = self.search_input.clone() else {
            return container.child(header);
        };
        let search = search_input("help-search", "搜索帮助", &input, cx);
        if window.viewport_size().width >= crate::app::theme::metric(cx, 720., 720.) {
            return container.child(
                header.actions(
                    div()
                        .w(crate::app::theme::metric(cx, 280., 244.))
                        .max_w_full()
                        .child(search),
                ),
            );
        }

        let mut actions = h_flex().gap_1().min_w_0();
        if !self.search_open && !self.query.is_empty() {
            let clear = input.clone();
            let query = self.query.clone();
            actions = actions
                .child(
                    div()
                        .id("help-search-condition")
                        .test_support()
                        .aria_label(format!("搜索条件：{query}"))
                        .max_w(px(152.))
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(query.clone())
                        .tooltip(move |w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(query.clone()).build(w, cx)
                        }),
                )
                .child(
                    icon_button("help-clear-condition", IconName::Close, "清空搜索").on_click(
                        cx.listener(move |page, _, window, cx| {
                            clear.update(cx, |field, cx| field.clean(window, cx));
                            page.focus_search(window, cx);
                        }),
                    ),
                );
        }
        let title = if self.search_open {
            "收起搜索"
        } else {
            "搜索帮助"
        };
        let toggle = icon_button("help-search-toggle", IconName::Search, title).on_click(
            cx.listener(|page, _, window, cx| {
                if page.search_open {
                    page.collapse_search(window, cx);
                } else {
                    page.focus_search(window, cx);
                }
            }),
        );
        container
            .child(header.actions(actions.child(toggle)))
            .when(self.search_open, |container| {
                container.child(
                    div()
                        .w_full()
                        .pt_2()
                        .capture_key_down(cx.listener(
                            move |page, event: &gpui_kit::KeyDownEvent, window, cx| {
                                if event.keystroke.key == "escape" && !input.read(cx).is_composing()
                                {
                                    cx.stop_propagation();
                                    page.collapse_search(window, cx);
                                }
                            },
                        ))
                        .child(search),
                )
            })
    }

    fn ensure_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_input.is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索帮助"));
        let subscription =
            cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) && !input.read(cx).is_composing() {
                    let query = input.read(cx).value().to_string();
                    this.set_query(&query, cx);
                }
            });
        self.search_input = Some(input);
        self.search_subscription = Some(subscription);
    }
}

impl Render for HelpPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_search_input(window, cx);
        let query = self.query.clone();
        let muted = cx.theme().muted_foreground;

        let stacked = window.viewport_size().width < crate::app::theme::metric(cx, 540., 540.);
        let mut categories = Vec::new();
        let mono = cx.theme().mono_font_family.clone();
        let border = cx.theme().border;
        let subtle_bg = cx.theme().muted.opacity(0.45);
        for category in help_catalog() {
            let filtered = filter_sections(&query, &category.sections);
            if filtered.is_empty() && !query.trim().is_empty() {
                continue;
            }
            let mut cards = Vec::new();
            for section in filtered {
                if category.title == "快捷键" && section.title == "导航" {
                    let mut table = v_flex()
                        .id("help-shortcuts-table")
                        .test_support()
                        .aria_label("快捷键列表")
                        .w_full()
                        .gap_1()
                        .when(!stacked, |table| {
                            table.child(
                                gpui_kit::component::h_flex()
                                    .w_full()
                                    .gap_3()
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(
                                        div().w(gpui_kit::rems(9.5)).flex_shrink_0().child("按键"),
                                    )
                                    .child(div().flex_1().child("作用")),
                            )
                        });
                    for (index, (keys, action)) in SHORTCUT_BINDINGS.iter().enumerate() {
                        table = table.child(
                            gpui_kit::component::h_flex()
                                .id(format!("help-shortcut-row-{index}"))
                                .test_support()
                                .aria_label(format!("{keys}：{action}"))
                                .w_full()
                                .items_center()
                                .gap_3()
                                .when(stacked, |row| row.flex_col().items_start().gap_1())
                                .px_2()
                                .py_1()
                                .border_t_1()
                                .border_color(border)
                                .child(
                                    gpui_kit::component::h_flex()
                                        .w(gpui_kit::rems(9.5))
                                        .flex_shrink_0()
                                        .child(
                                            div()
                                                .px(px(6.))
                                                .py(px(2.))
                                                .rounded_sm()
                                                .bg(subtle_bg)
                                                .font_family(mono.clone())
                                                .text_xs()
                                                .child(*keys),
                                        ),
                                )
                                .child(
                                    div()
                                        .when(!stacked, |v| v.flex_1())
                                        .when(stacked, |v| v.w_full())
                                        .min_w_0()
                                        .text_sm()
                                        .child(*action),
                                ),
                        );
                    }
                    cards.push(
                        SectionCard::new(format!("help-section-{}", section.title), section.title)
                            .child(table)
                            .into_any_element(),
                    );
                } else {
                    let title = section.title;
                    let searching = !query.trim().is_empty();
                    let expanded = searching || self.expanded == Some(title);
                    let item = v_flex()
                        .w_full()
                        .min_w_0()
                        .id(format!("help-section-{title}"))
                        .test_support()
                        .aria_label(title)
                        .when(searching, |item| {
                            item.child(div().text_sm().font_semibold().px_3().py_2().child(title))
                        })
                        .when(!searching, |item| {
                            item.child(
                                Button::new(format!("help-toggle-{title}"))
                                    .ghost()
                                    .w_full()
                                    .icon(if expanded {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .label(title)
                                    .child(div().flex_1())
                                    .accessibility_label(format!(
                                        "{}{}",
                                        if expanded { "收起" } else { "展开" },
                                        title
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.expanded = (!expanded).then_some(title);
                                        cx.notify();
                                    })),
                            )
                        })
                        .when(expanded, |item| {
                            item.child(
                                div()
                                    .id(format!("help-answer-{title}"))
                                    .test_support()
                                    .aria_label(section.body)
                                    .px_3()
                                    .pb_3()
                                    .text_sm()
                                    .whitespace_normal()
                                    .child(section.body),
                            )
                        });
                    cards.push(item.into_any_element());
                }
            }
            categories.push(
                v_flex()
                    .id(format!("help-category-{}", category.title))
                    .test_support()
                    .aria_label(category.title)
                    .gap_2()
                    .child(div().text_sm().font_semibold().child(category.title))
                    .child(
                        v_flex()
                            .rounded_lg()
                            .bg(crate::app::theme::panel_surface(cx))
                            .children(cards),
                    ),
            );
        }
        let empty = categories.is_empty();

        v_flex()
            .id("page-help")
            .test_support()
            .aria_label("帮助")
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(self.search_header(window, cx))
            .child(
                gpui_kit::component::v_flex()
                    .relative()
                    .w_full()
                    .min_h_0()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .id("page-help-scroll")
                            .test_support()
                            .size_full()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.page_scroll)
                            .p(crate::app::theme::page_margin(cx))
                            .child(
                                v_flex()
                                    .id("help-results")
                                    .test_support()
                                    .gap_3()
                                    .children(categories)
                                    .when(empty, |this| {
                                        this.child(crate::app::components::state_view::empty_state(
                                            "help-empty",
                                            "没有匹配的帮助条目",
                                            crate::app::components::state_view::EmptyKind::NoMatch,
                                            "没有匹配的帮助条目，换个关键词试试。",
                                            None,
                                            cx,
                                        ))
                                    }),
                            ),
                    )
                    .child(crate::app::components::scroll_rail(
                        "page-help-scroll-rail",
                        &self.page_scroll,
                    )),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{base::Root, size, EntityInputHandler as _, TestAppContext, VisualTestContext};

    #[gpui_kit::test]
    fn marked_text_does_not_filter_until_the_ime_commits(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let dir = tempfile::tempdir().unwrap();
        let svc = crate::app::pages::isolated_services(dir.path());
        let page = cx.new(|cx| HelpPage::new(cx, svc));
        let handle = cx.open_window(size(px(540.), px(420.)), |w, cx| {
            Root::new(page.clone(), w, cx)
        });
        let mut win = VisualTestContext::from_window(handle.into(), cx);
        let input = win.update(|w, cx| {
            w.render_frame(cx);
            w.click("help-search-toggle", cx);
            w.render_frame(cx);
            page.read(cx).search_input.clone().unwrap()
        });
        for mark in ["duan", "duankou"] {
            win.update(|w, cx| {
                input.update(cx, |field, cx| {
                    field.replace_and_mark_text_in_range(None, mark, None, w, cx);
                    assert!(field.is_composing());
                })
            });
            win.update(|w, cx| {
                w.render_frame(cx);
                assert_eq!(page.read(cx).query(), "");
                assert!(w.try_find("help-empty").is_none());
            });
        }
        win.update(|w, cx| {
            input.update(cx, |field, cx| {
                field.replace_text_in_range(None, "端口", w, cx)
            })
        });
        win.update(|w, cx| {
            w.render_frame(cx);
            assert_eq!(page.read(cx).query(), "端口");
            assert!(w.try_find("help-answer-端口占用与自动刷新").is_some());
        });
    }
}
