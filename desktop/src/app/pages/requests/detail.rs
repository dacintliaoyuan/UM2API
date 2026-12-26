//! 先展示请求结果和下一步。排查时再展开协议字段、错误码及重试记录。
use super::*;
use gpui_kit::component::tooltip::Tooltip;

fn field_row(label: &'static str, cx: &App) -> Div {
    h_flex().w_full().items_start().gap_2().text_sm().child(
        div()
            .w(gpui_kit::rems(5.))
            .flex_shrink_0()
            .text_color(cx.theme().muted_foreground)
            .child(label),
    )
}

fn field(label: &'static str, value: impl Into<String>, cx: &App) -> Div {
    field_row(label, cx).child(
        div()
            .flex_1()
            .min_w_0()
            .font_family(cx.theme().mono_font_family.clone())
            .child(value.into()),
    )
}

fn section(title: &'static str, cx: &App) -> Div {
    v_flex()
        .w_full()
        .border_t_1()
        .border_color(cx.theme().border)
        .pt_3()
        .gap_1()
        .child(div().text_sm().font_semibold().pb_1().child(title))
}

fn outcome(detail: &DetailState, cx: &App) -> Div {
    let row = &detail.read.row;
    let tone = result_tone(&row.result);
    let guidance = row
        .error_code
        .as_deref()
        .and_then(|code| crate::ledger_query::request_failure(&code.to_ascii_lowercase()));
    let title = guidance
        .as_ref()
        .map(|failure| failure.title)
        .or(row.error_message.as_deref())
        .or_else(|| row.detail.lines().next().filter(|_| row.result != "成功"))
        .filter(|text| !text.is_empty() && *text != row.result);
    let mut summary = h_flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .flex_wrap()
        .gap_2()
        .child(
            div()
                .rounded_md()
                .px_2()
                .py_0p5()
                .text_sm()
                .font_semibold()
                .bg(theme::heat_tint(tone, cx.theme()))
                .text_color(theme::tone_color(tone, cx.theme()))
                .child(row.result.clone()),
        );
    if let Some(title) = title {
        summary = summary.child(
            div()
                .id("request-outcome")
                .test_support()
                .aria_label(title.to_owned())
                .min_w_0()
                .font_semibold()
                .child(title.to_owned()),
        );
    }
    v_flex()
        .w_full()
        .gap_1()
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(summary)
                .child(detail.diagnostic.clone()),
        )
        .when_some(guidance.and_then(|failure| failure.next_step), |s, tip| {
            s.child(
                div()
                    .id("request-next-step")
                    .test_support()
                    .aria_label(tip)
                    .text_sm()
                    .child(tip),
            )
        })
}

fn request_info(detail: &DetailState, cx: &App) -> impl IntoElement {
    let row = &detail.read.row;
    let id = row.request_id.clone().unwrap_or_else(|| "不可用".into());
    let mono = cx.theme().mono_font_family.clone();
    let id_row = field_row("请求 ID", cx)
        .id("requests-drawer-request-id")
        .test_support()
        .items_center()
        .child(
            div()
                .id("request-id-value")
                .test_support()
                .aria_label(id.clone())
                .min_w_0()
                .text_xs()
                .font_family(mono.clone())
                .truncate()
                .child(id.clone())
                .tooltip(move |w, cx| Tooltip::new(id.clone()).build(w, cx)),
        )
        .children(detail.copy.clone());
    let duration = match row.duration_ms {
        Some(ms) if ms >= 60_000 => {
            let seconds = ms.saturating_add(500) / 1000;
            let minutes = seconds / 60;
            let seconds = seconds % 60;
            let friendly = if seconds == 0 {
                format!("{minutes} 分钟")
            } else {
                format!("{minutes} 分 {seconds} 秒")
            };
            field_row("总耗时", cx).child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .flex_wrap()
                    .items_center()
                    .gap_x_2()
                    .font_family(mono)
                    .child(div().whitespace_nowrap().child(format!("约 {friendly}")))
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(row.duration.clone()),
                    ),
            )
        }
        _ => field("总耗时", &row.duration, cx),
    };
    v_flex()
        .w_full()
        .gap_1()
        .child(
            duration
                .id("request-duration")
                .test_support()
                .aria_label(format!("总耗时 {}", row.duration)),
        )
        .child(field("模型", row.model.clone(), cx))
        .child(field("时间", row.at.clone(), cx))
        .child(field(
            "请求类型",
            format!("{} · {}", row.source, row.delivery()),
            cx,
        ))
        .child(id_row)
}

fn timeline(row: &RequestRow, cx: &App) -> impl IntoElement {
    let events = row.timeline_entries();
    let mut name = format!("{} · 请求时间线", row.delivery());
    let mut body = section("请求时间线", cx);
    for (at, stage) in events {
        name.push_str(&format!("\n{at} {stage}"));
        body = body.child(field(stage, at, cx));
    }
    body.id("requests-drawer-metrics")
        .test_support()
        .aria_label(name)
}

fn technical(row: &RequestRow, cx: &App) -> Div {
    let mut body = v_flex().w_full().gap_1().child(field(
        "HTTP 状态",
        row.http_status
            .as_deref()
            .unwrap_or("不可用（连接在响应前结束或没有记录）"),
        cx,
    ));
    if let Some(code) = &row.error_code {
        body = body.child(
            field("错误码", code, cx)
                .id("request-error-code")
                .test_support()
                .aria_label(code.clone()),
        );
    }
    if let Some(message) = &row.error_message {
        body = body.child(field("错误信息", message, cx));
    }
    if row.timeline.is_empty() {
        body = body.child(field("时间线", "未记录各阶段的时间", cx));
    }
    let retry = match &row.retries {
        None => "缺少请求 ID，无法关联重试".into(),
        Some(steps) if steps.is_empty() => "没有记录到重试".into(),
        Some(steps) => format!("{} 次", steps.len()),
    };
    body = body.child(
        field("重试", &retry, cx)
            .id("request-retries")
            .test_support()
            .aria_label(retry),
    );
    for step in row.retries.iter().flatten() {
        body = body.child(field("重试记录", format!("{}  {}", step.at, step.note), cx));
    }
    body
}

pub(super) fn content(detail: &DetailState, cx: &mut Context<RequestsPage>) -> AnyElement {
    let row = &detail.read.row;
    let mut tools = h_flex().items_center().flex_wrap().gap_2();
    if let Some(id) = row
        .request_id
        .clone()
        .filter(|id| request_id_is_linkable(Some(id)))
    {
        tools = tools.child(
            Button::new("request-related-logs")
                .compact()
                .secondary()
                .label("查看关联日志")
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(crate::app::evidence::Target::History(id.clone()));
                })),
        );
    }
    let first = row
        .first_token_note
        .as_ref()
        .map(|note| format!("不可用（{note}）"))
        .unwrap_or_else(|| row.first_token.clone());
    let open = detail.technical_open;
    let toggle = Button::new("request-technical-toggle")
        .compact()
        .ghost()
        .icon(if open {
            IconName::ChevronDown
        } else {
            IconName::ChevronRight
        })
        .label(if open {
            "收起技术详情"
        } else {
            "展开技术详情"
        })
        .on_click(cx.listener(|page, _, _, cx| {
            if let Some(detail) = page.detail.as_mut() {
                detail.technical_open = !detail.technical_open;
                cx.notify();
            }
        }));
    v_flex()
        .w_full()
        .min_w_0()
        .gap_3()
        .child(outcome(detail, cx))
        .child(request_info(detail, cx))
        .child(tools.child(toggle))
        .when(open, |s| s.child(technical(row, cx)))
        .when(!row.timeline.is_empty(), |s| s.child(timeline(row, cx)))
        .when(open || row.result == "成功", |s| {
            s.child(
                section("性能", cx)
                    .child(field("首字耗时", first, cx))
                    .child(field("输出速度", row.speed.display(" Token/秒", ""), cx))
                    .child(field("统计口径", &row.speed_basis, cx)),
            )
            .child(
                section("Token 用量", cx)
                    .child(field("输入", row.input.display("", ""), cx))
                    .child(field("输出", row.output.display("", ""), cx))
                    .child(field(
                        "缓存读取",
                        row.cache_read.display("", "（含在输入中）"),
                        cx,
                    ))
                    .child(field(
                        "思考",
                        row.reasoning.display("", "（含在输出中）"),
                        cx,
                    )),
            )
        })
        .into_any_element()
}
