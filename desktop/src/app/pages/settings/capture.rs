//! 只在本次运行中显示网关确认过的采集状态。普通偏好和导出都不读取正文。
use super::*;
use crate::capture::{
    CaptureClient, CaptureStartupState, CaptureStatus, CAPTURE_DURATIONS_MINUTES,
    DEFAULT_CAPTURE_MINUTES,
};

pub(super) struct Panel {
    minutes: u64,
    checking: bool,
    reconciled: bool,
    until: Option<std::time::Instant>,
    busy: bool,
    uncertain: bool,
    message: Option<String>,
    watch: Option<gpui_kit::Task<()>>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            minutes: DEFAULT_CAPTURE_MINUTES,
            checking: false,
            reconciled: false,
            until: None,
            busy: false,
            uncertain: false,
            message: None,
            watch: None,
        }
    }
}

impl Panel {
    fn update(&mut self, status: CaptureStatus) {
        self.uncertain = false;
        self.message = status
            .storage_error
            .map(|_| "有正文未能写入，请检查本实例目录的权限和可用空间。".to_owned());
        self.until = None;
        if status.active {
            match (status.minutes, status.remaining_seconds) {
                (Some(n), Some(s @ 1..=3600))
                    if CAPTURE_DURATIONS_MINUTES.contains(&n) && s <= (n * 60) as i64 =>
                {
                    self.minutes = n;
                    self.until = Some(std::time::Instant::now() + Duration::from_secs(s as u64));
                }
                _ => {
                    self.uncertain = true;
                    self.message = Some("网关没有返回有效的停止时间。".into());
                }
            }
        }
    }

    fn label(&self) -> String {
        self.label_at(std::time::Instant::now())
    }

    fn label_at(&self, now: std::time::Instant) -> String {
        if self.checking {
            return "正在核对上次临时记录是否已停止…".into();
        }
        if self.busy {
            return if self.active() {
                "正在停止记录…"
            } else {
                "正在开启记录…"
            }
            .into();
        }
        if self.uncertain {
            return "正文记录状态未确认，请停止记录并检查网关".into();
        }
        if let Some(until) = self.until {
            if now >= until {
                return "记录时长已到，正在确认是否已停止…".into();
            }
            // 按剩余的完整或不足一秒计数，避免刚开始就跳过第一秒。
            let left = until.duration_since(now);
            let remaining = left.as_secs() + u64::from(left.subsec_nanos() != 0);
            let note = if self.message.is_some() {
                " · 有记录写入失败"
            } else {
                ""
            };
            return format!(
                "正在记录正文 · {} min · 剩余 {:02}:{:02}{note}",
                self.minutes,
                remaining / 60,
                remaining % 60
            );
        }
        "未开启".into()
    }

    fn active(&self) -> bool {
        self.until.is_some() || self.uncertain
    }
}

impl SettingsPage {
    pub(crate) fn reconcile_capture(&mut self, cx: &mut Context<Self>) {
        if self.capture.reconciled || self.capture.busy {
            return;
        }
        let gateway = self
            .services
            .gateway
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state
            .clone();
        self.capture.checking = false;
        match self.services.capture_startup.state() {
            CaptureStartupState::Checking => self.capture.checking = true,
            CaptureStartupState::Unknown { reason } => {
                self.capture.message = Some(reason);
                self.capture.uncertain = true;
            }
            CaptureStartupState::Ready(status) => self.capture.update(status),
            CaptureStartupState::NotRequired => match gateway {
                GatewayState::Running {
                    ownership: gateway::Ownership::Attached,
                } => self.capture.checking = true,
                GatewayState::Starting => return,
                _ => {}
            },
        }
        self.capture.reconciled = !self.capture.checking;
        if self.capture.active() {
            self.watch_capture(cx);
        }
        cx.notify();
    }

    fn toggle_capture(&mut self, cx: &mut Context<Self>) {
        self.reconcile_capture(cx);
        if self.capture.busy || self.capture.checking {
            return;
        }
        let stop = self.capture.active();
        if !stop && !self.services.gateway_running() {
            self.capture.message = Some("请先启动本机网关，再开启临时记录。".into());
            cx.notify();
            return;
        }
        let services = self.services.clone();
        let minutes = self.capture.minutes;
        self.capture.watch = None;
        self.capture.busy = true;
        self.capture.message = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let client =
                        CaptureClient::new(&services.base_url(), services.control_token()?);
                    if stop {
                        client.stop()
                    } else {
                        client.start(minutes)
                    }
                })
                .await;
            let _ = this.update(cx, |page, cx| {
                page.capture.busy = false;
                match result {
                    Ok(status) => {
                        page.capture.update(status);
                        if stop == page.capture.active() {
                            page.capture.message = Some(
                                if stop {
                                    "网关仍在记录，请重试停止。"
                                } else {
                                    "网关未开启记录，请重试。"
                                }
                                .into(),
                            );
                        }
                    }
                    Err(reason) => {
                        page.capture.uncertain = true;
                        page.capture.message = Some(reason);
                    }
                }
                if page.capture.active() {
                    page.watch_capture(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn watch_capture(&mut self, cx: &mut Context<Self>) {
        let services = self.services.clone();
        self.capture.watch = Some(cx.spawn(async move |this, cx| {
            // 每秒刷新可见倒计时。每五秒和到期时向网关核对，避免重启后显示旧状态。
            let mut ticks = 0;
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                ticks += 1;
                let Ok(expired) = this.update(cx, |page, cx| {
                    if !page.services.is_paused() {
                        cx.notify();
                    }
                    page.capture
                        .until
                        .is_some_and(|end| end <= std::time::Instant::now())
                }) else {
                    return;
                };
                if ticks < 5 && !expired {
                    continue;
                }
                ticks = 0;
                let stopped = matches!(
                    services
                        .gateway
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .state,
                    GatewayState::Stopped
                );
                if stopped {
                    let _ = this.update(cx, |page, cx| {
                        page.capture.until = None;
                        page.capture.uncertain = false;
                        page.capture.message = Some("本机网关已停止，临时记录已结束。".into());
                        cx.notify();
                    });
                    return;
                }
                let services = services.clone();
                let status = cx
                    .background_spawn(async move {
                        CaptureClient::new(&services.base_url(), services.control_token()?).state()
                    })
                    .await;
                let Ok(active) = this.update(cx, |page, cx| {
                    match status {
                        Ok(s) => {
                            page.capture.update(s);
                        }
                        Err(reason) => {
                            page.capture.uncertain = true;
                            page.capture.until = None;
                            page.capture.message = Some(reason);
                        }
                    }
                    cx.notify();
                    page.capture.active()
                }) else {
                    return;
                };
                if !active {
                    break;
                }
            }
        }));
    }

    #[cfg(windows)]
    pub(crate) fn capture_tooltip(&self) -> &'static str {
        if self.capture.checking || self.capture.uncertain {
            " · 正文状态未确认"
        } else if self.capture.active() {
            " · 正在记录正文"
        } else {
            ""
        }
    }

    pub(crate) fn capture_banner(page: &Entity<Self>, cx: &App) -> Option<gpui_kit::AnyElement> {
        let state = &page.read(cx).capture;
        if !state.active() && !state.busy && !state.checking {
            return None;
        }
        let label = state.label();
        let weak = page.downgrade();
        Some(
            h_flex()
                .id("capture-banner")
                .test_support()
                .aria_label(label.clone())
                .w_full()
                .flex_shrink_0()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px_4()
                .py_1()
                .bg(cx.theme().warning.opacity(0.14))
                .child(
                    Icon::from(IconName::Eye)
                        .size(px(16.))
                        .text_color(cx.theme().warning),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .font_medium()
                        .child(label),
                )
                .child(
                    Button::new("capture-banner-stop")
                        .compact()
                        .label("停止记录")
                        .disabled(state.busy || state.checking)
                        .on_click(move |_, _, cx| {
                            if let Some(page) = weak.upgrade() {
                                page.update(cx, |p, cx| p.toggle_capture(cx));
                            }
                        })
                        .secondary(),
                )
                .into_any_element(),
        )
    }

    pub(super) fn capture_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let state = &self.capture;
        let label = state.label();
        let mut choices = crate::app::components::segmented::Segmented::new("capture-duration");
        for n in CAPTURE_DURATIONS_MINUTES {
            let button = Button::new(format!("capture-{n}"))
                .compact()
                .label(format!("{n} min"))
                .disabled(state.active() || state.busy || state.checking)
                .on_click(cx.listener(move |page, _, _, cx| {
                    if !page.capture.active() && !page.capture.busy {
                        page.capture.minutes = n;
                        cx.notify();
                    }
                }));
            choices = choices.item(
                format!("capture-{n}-control"),
                format!("{n} min"),
                n == state.minutes,
                button,
            );
        }
        let toggle = Button::new("capture-toggle")
            .compact()
            .label(if state.active() {
                "停止记录"
            } else {
                "开始记录"
            })
            .disabled(state.busy || state.checking)
            .on_click(cx.listener(|p, _, _, cx| p.toggle_capture(cx)))
            .secondary();
        v_flex()
            .gap_2()
            .pb_2()
            .w_full()
            .rounded_lg()
            .bg(crate::app::theme::panel_surface(cx))
            .px_2()
            .pt_2()
            .child(
                h_flex()
                    .id("capture-row")
                    .test_support()
                    .justify_between()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .px_2()
                    .child(setting_label(
                        IconName::Eye,
                        "临时记录正文",
                        "仅保存在本机。请求和回答可能含私人内容，可在请求详情中查看或删除。",
                        cx,
                    ))
                    .child(choices),
            )
            .child(
                h_flex()
                    .gap_2()
                    .px_2()
                    .flex_wrap()
                    .items_center()
                    .child(
                        div()
                            .id("capture-state")
                            .test_support()
                            .aria_label(label.clone())
                            .text_sm()
                            .flex_1()
                            .min_w_0()
                            .text_color(if state.active() {
                                cx.theme().warning
                            } else {
                                cx.theme().muted_foreground
                            })
                            .child(label),
                    )
                    .child(if state.active() {
                        toggle.danger()
                    } else {
                        toggle
                    }),
            )
            .when_some(state.message.clone(), |v, msg| {
                v.child(
                    div()
                        .id("capture-feedback")
                        .test_support()
                        .aria_label(msg.clone())
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(msg),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recording_countdown_waits_for_confirmation_at_expiry() {
        let mut panel = Panel::default();
        let mut status: CaptureStatus = serde_json::from_value(serde_json::json!({
            "active":true,"retention_hours":24,"record_count":0,
            "minutes":15,"remaining_seconds":900
        }))
        .unwrap();
        panel.update(status.clone());
        let end = panel.until.unwrap();
        assert!(panel
            .label_at(end - Duration::from_millis(899_990))
            .contains("15:00"));
        assert!(panel
            .label_at(end - Duration::from_millis(10))
            .contains("00:01"));
        assert!(panel.label_at(end).contains("正在确认"));
        assert!(panel.active());
        status.remaining_seconds = None;
        panel.update(status.clone());
        assert!(panel.active() && panel.label().contains("未确认"));
        status.active = false;
        panel.update(status);
        assert!(!panel.active());
        assert_eq!(panel.label(), "未开启");
    }
}
