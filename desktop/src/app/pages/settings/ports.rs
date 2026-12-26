//! 编辑端口和启动冲突使用同一个检查结果。只有明确提交才触发网关切换。
use super::*;

pub(super) struct Inspection {
    binding: GatewayInstanceBinding,
    target: u16,
    result: Option<PortState>,
    _read: gpui_kit::Task<()>,
}

impl SettingsPage {
    pub(crate) fn open_gateway_settings(&mut self, cx: &mut Context<Self>) {
        self.navigation.active = Some(navigation::Category::Gateway);
        self.navigation.reset_content_scroll();
        self.port_check = None;
        cx.notify();
    }

    pub(crate) fn leave_port_check(&mut self) {
        self.port_check = None;
    }

    pub(super) fn port_waiting(&self) -> bool {
        self.port_cancel
            .as_ref()
            .is_some_and(|f| !f.load(Ordering::Acquire))
            && matches!(
                *self.port_progress.lock().unwrap_or_else(|e| e.into_inner()),
                Some(PortSwitchProgress::Waiting { .. })
            )
    }

    pub(super) fn cancel_waiting_port(&mut self, cx: &mut Context<Self>) {
        let Some(flag) = &self.port_cancel else {
            return;
        };
        // 和后台切换进度共用一把锁。进入 Switching 之后不再接受取消。
        let slot = self.port_progress.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*slot, Some(PortSwitchProgress::Waiting { .. })) {
            flag.store(true, Ordering::Release);
            cx.notify();
        }
    }

    pub(super) fn port_blocked(&self) -> bool {
        let Ok(port) = config::validate_port(&self.port_input) else {
            return true;
        };
        port == self.services.port.load(Ordering::SeqCst)
            || gateway::desktop_port_reserved(port)
            || self
                .port_check
                .as_ref()
                .and_then(|c| c.result.as_ref())
                // A click while the background label is pending goes through the same
                // synchronous bind check and supervisor preflight as every other click.
                .is_some_and(|r| !matches!(r, PortState::Free))
    }

    pub(crate) fn port_hint(
        &mut self,
        recover: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let binding = self.services.gateway_instance_binding();
        let current = binding.port;
        if self.switching_port {
            return None;
        }
        let target = if recover {
            if !matches!(self.services.gateway_status().state, GatewayState::PortInUse{port,..} if port==current)
            {
                return None;
            }
            current
        } else {
            config::validate_port(&self.port_input).ok()?
        };
        if self
            .port_check
            .as_ref()
            .is_none_or(|c| c.binding != binding || c.target != target)
        {
            let probe = self.sources.port_probe.clone();
            let confirmed = self.services.gateway_instance_running();
            // 更换目标会丢弃并取消旧任务。回调再核对实例代次和目标，避免使用迟到的候选。
            let read = cx.spawn(async move |this, cx| {
                let result = cx
                    .background_spawn(async move {
                        port_audit::check_port(target, current, confirmed, &*probe)
                    })
                    .await;
                let _ = this.update(cx, |page, cx| {
                    if page.services.gateway_instance_binding() != binding {
                        return;
                    }
                    if let Some(check) = page
                        .port_check
                        .as_mut()
                        .filter(|c| c.binding == binding && c.target == target)
                    {
                        check.result = Some(result);
                        cx.notify();
                    }
                });
            });
            self.port_check = Some(Inspection {
                binding,
                target,
                result: None,
                _read: read,
            });
        }
        let check = self.port_check.as_ref()?;
        let state = check.result.as_ref();
        let message =
            state.map_or_else(|| format!("正在检查端口 {target}…"), |s| s.message(target));
        let color = match state {
            Some(PortState::Owned | PortState::Free) => cx.theme().muted_foreground,
            Some(_) => cx.theme().danger,
            None => cx.theme().muted_foreground,
        };
        let mut row = h_flex()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .when(recover, |r| r.bg(cx.theme().danger.opacity(0.07)))
            .child(
                div()
                    .id("settings-port-check")
                    .test_support()
                    .aria_label(message.clone())
                    .text_sm()
                    .text_color(color)
                    .child(message),
            );
        if let Some(PortState::Occupied {
            owner: Some(owner), ..
        }) = state
        {
            row = row.child(info_button(
                "settings-port-pid",
                "查看占用程序的 PID",
                format!("{} · PID {}", owner.process, owner.pid),
            ));
        }
        if let Some(port) = state.and_then(PortState::candidate) {
            let label = if recover {
                format!("改用 {port} 并启动")
            } else {
                format!("使用 {port}")
            };
            let select=Button::new("settings-port-recommend").compact().label(label).on_click(
                cx.listener(move |page,_,window,cx| {
                    let valid=page.port_check.as_ref().is_some_and(|c| {
                        c.target==target && c.binding==binding
                            && c.result.as_ref().and_then(PortState::candidate)==Some(port)
                    });
                    if page.switching_port || !valid || page.services.gateway_instance_binding()!=binding {
                        return;
                    }
                    let status=page.services.gateway_status();
                    if recover && !matches!(status.state, GatewayState::PortInUse {port:p,..} if p==current){
                        return;
                    }
                    page.port_status=None;
                    page.reflect_port(port,window,cx);
                    if recover {
                        page.begin_port_switch(window,cx);
                        cx.emit(SettingsEvent::OpenGateway);
                    }
                    cx.notify();
                })
            );
            row = row.child(if recover {
                select.primary()
            } else {
                select.secondary()
            });
        }
        if recover {
            row = row.child(
                Button::new("overview-port-settings")
                    .compact()
                    .label("前往设置")
                    .on_click(cx.listener(move |page, _, window, cx| {
                        page.reflect_port(page.services.port.load(Ordering::SeqCst), window, cx);
                        cx.emit(SettingsEvent::OpenGateway);
                    }))
                    .ghost(),
            );
        } else if matches!(
            state,
            Some(PortState::Occupied { .. } | PortState::Unavailable(_))
        ) {
            row = row.child(
                icon_button("settings-port-recheck", IconName::RefreshCw, "重新检查端口").on_click(
                    cx.listener(|page, _, _, cx| {
                        page.port_check = None;
                        cx.notify();
                    }),
                ),
            );
        }
        Some(row.into_any_element())
    }
}
