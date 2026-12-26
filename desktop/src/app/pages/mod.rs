//! The six console pages and their navigation groups.

use gpui_kit::component::IconName;

pub mod help;
pub mod logs;
pub mod models;
pub mod overview;
pub mod requests;
pub mod settings;

pub use help::HelpPage;
pub use logs::LogsPage;
pub use models::ModelsPage;
pub use overview::OverviewPage;
pub use requests::RequestsPage;
pub use settings::SettingsPage;

#[cfg(test)]
fn isolated_services(root: &std::path::Path) -> std::sync::Arc<super::services::Services> {
    use crate::account::LoadOutcome;
    use crate::config::DesktopConfig;
    use crate::gateway::{GatewayState, GatewayStatus, InstancePaths};
    use std::sync::{Arc, Mutex};

    let paths = InstancePaths::under(root);
    let status = GatewayStatus {
        state: GatewayState::Stopped,
        port: 7999,
        base_url: paths.base_url(7999),
        supervision_log: paths.supervision_log.clone(),
    };
    Arc::new(super::services::Services::new(
        paths,
        None,
        DesktopConfig::default(),
        LoadOutcome::Missing,
        Arc::new(Mutex::new(status)),
        Arc::new(Mutex::new(None)),
    ))
}

/// The two sidebar groups: observe the gateway, then configure it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavGroup {
    Observe,
    Configure,
}

impl NavGroup {
    pub const ALL: [NavGroup; 2] = [NavGroup::Observe, NavGroup::Configure];
}

/// The six console pages in sidebar order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Page {
    #[default]
    Overview,
    Requests,
    Logs,
    Models,
    Settings,
    Help,
}

impl Page {
    pub const ALL: [Page; 6] = [
        Page::Overview,
        Page::Requests,
        Page::Logs,
        Page::Models,
        Page::Settings,
        Page::Help,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Page::Overview => "总览",
            Page::Requests => "请求诊断",
            Page::Logs => "运行日志",
            Page::Models => "模型目录",
            Page::Settings => "设置",
            Page::Help => "帮助",
        }
    }

    pub fn group(self) -> NavGroup {
        match self {
            Page::Overview | Page::Requests | Page::Logs | Page::Models => NavGroup::Observe,
            Page::Settings | Page::Help => NavGroup::Configure,
        }
    }

    pub fn index(self) -> usize {
        match self {
            Page::Overview => 0,
            Page::Requests => 1,
            Page::Logs => 2,
            Page::Models => 3,
            Page::Settings => 4,
            Page::Help => 5,
        }
    }

    /// The stable key used by element ids and the navigation tests.
    pub fn key(self) -> &'static str {
        match self {
            Page::Overview => "overview",
            Page::Requests => "requests",
            Page::Logs => "logs",
            Page::Models => "models",
            Page::Settings => "settings",
            Page::Help => "help",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Page::Overview => IconName::LayoutDashboard,
            Page::Requests => IconName::ChartPie,
            Page::Logs => IconName::SquareTerminal,
            Page::Models => IconName::Bot,
            Page::Settings => IconName::Settings,
            Page::Help => IconName::Info,
        }
    }
}
