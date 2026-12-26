//! 仅保存在本机的窗口几何信息，不随设置导入导出。
use super::ConsoleApp;
use gpui_kit::{point, px, size, App, Bounds, Context, Pixels, Window, WindowBounds};
use std::path::Path;

type Rect = Bounds<Pixels>;

#[derive(Debug, PartialEq, Clone, Copy, serde::Serialize, serde::Deserialize)]
struct Layout {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    maximized: bool,
    rail: f32,
}

const FILE: &str = "window-layout.json";
fn read(root: &Path) -> Option<Layout> {
    serde_json::from_slice(&std::fs::read(root.join(FILE)).ok()?).ok()
}
pub(super) fn rail(root: &Path) -> f32 {
    read(root)
        .map(|v| v.rail)
        .filter(|v| (140.0..=400.0).contains(v))
        .unwrap_or(super::theme::SIDEBAR_EXPANDED_WIDTH)
}

impl Layout {
    fn overlaps(&self, area: Rect) -> bool {
        self.left + self.width > f32::from(area.left())
            && self.left < f32::from(area.right())
            && self.top + self.height > f32::from(area.top())
            && self.top < f32::from(area.bottom())
    }
    fn visible(&self, areas: &[Rect]) -> bool {
        self.width >= 540. && self.height >= 420. && areas.iter().any(|a| self.overlaps(*a))
    }
    fn restore(&self, areas: &[Rect], primary: Rect) -> WindowBounds {
        let area = areas
            .iter()
            .copied()
            .filter(|a| self.overlaps(*a))
            .max_by(|a, b| {
                let shared = |a: &Rect| {
                    (f32::from(a.right()).min(self.left + self.width)
                        - f32::from(a.left()).max(self.left))
                        * (f32::from(a.bottom()).min(self.top + self.height)
                            - f32::from(a.top()).max(self.top))
                };
                shared(a).total_cmp(&shared(b))
            });
        let screen = area.unwrap_or(primary);
        let w = px(self.width.max(540.)).min(screen.size.width);
        let h = px(self.height.max(420.)).min(screen.size.height);
        let origin = if area.is_some() {
            point(
                px(self.left).max(screen.left()).min(screen.right() - w),
                px(self.top).max(screen.top()).min(screen.bottom() - h),
            )
        } else {
            point(
                screen.left() + (screen.size.width - w) / 2.,
                screen.top() + (screen.size.height - h) / 2.,
            )
        };
        let bounds = Bounds::new(origin, size(w, h));
        if self.maximized {
            WindowBounds::Maximized(bounds)
        } else {
            WindowBounds::Windowed(bounds)
        }
    }
}

pub fn initial_bounds(root: &Path, cx: &App) -> WindowBounds {
    let screens = cx
        .displays()
        .iter()
        .map(|s| s.visible_bounds())
        .collect::<Vec<_>>();
    if let Some(primary) = cx.primary_display() {
        let area = primary.visible_bounds();
        let layout = read(root).unwrap_or(Layout {
            left: f32::MIN,
            top: f32::MIN,
            width: 1060.,
            height: 720.,
            maximized: false,
            rail: super::theme::SIDEBAR_EXPANDED_WIDTH,
        });
        layout.restore(&screens, area)
    } else {
        WindowBounds::Windowed(Bounds::centered(None, size(px(1060.), px(720.)), cx))
    }
}

impl ConsoleApp {
    pub(super) fn remember_layout(&mut self, window: &Window, cx: &mut Context<Self>) {
        // Coalesce drag and resize events. A close request flushes synchronously.
        let bounds = window.window_bounds();
        self.pending_layout = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(300))
                .await;
            let _ = this.update(cx, |app, cx| app.write_layout(bounds, cx));
        }));
    }
    pub(super) fn write_layout(&self, window: WindowBounds, cx: &App) {
        if matches!(window, WindowBounds::Fullscreen(_)) {
            return;
        }
        let b = window.get_bounds();
        let layout = Layout {
            left: b.left().into(),
            top: b.top().into(),
            width: b.size.width.into(),
            height: b.size.height.into(),
            maximized: matches!(window, WindowBounds::Maximized(_)),
            rail: self.rail_width,
        };
        if !layout.visible(
            &cx.displays()
                .iter()
                .map(|s| s.visible_bounds())
                .collect::<Vec<_>>(),
        ) {
            return;
        }
        let root = &self.services.paths.app_data;
        if read(root) == Some(layout) {
            return;
        }
        let tmp = root.join(format!(".layout-{}.tmp", std::process::id()));
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(root)?;
            std::fs::write(&tmp, serde_json::to_vec(&layout)?)?;
            std::fs::rename(&tmp, root.join(FILE))
        };
        if let Err(e) = write() {
            eprintln!("保存窗口位置失败，{e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn screen(left: f32) -> Rect {
        Bounds::new(point(px(left), px(0.)), size(px(1280.), px(760.)))
    }
    #[test]
    fn unplugged_monitor_and_smaller_work_area_keep_controls_visible() {
        let mut state = Layout {
            left: -1150.,
            top: 126.,
            width: 1080.,
            height: 720.,
            maximized: true,
            rail: 205.,
        };
        let area = screen(0.);
        let restored = state.restore(&[area, screen(-1280.)], area);
        assert!(matches!(restored, WindowBounds::Maximized(_)));
        assert_eq!(restored.get_bounds().left(), px(-1150.));
        assert_eq!(restored.get_bounds().bottom(), px(760.));
        state.height = 920.;
        let fallback = state.restore(&[area], area).get_bounds();
        assert!(fallback.left() >= area.left() && fallback.right() <= area.right());
        assert_eq!(fallback.size.height, area.size.height);
        state.left = -32000.;
        assert!(!state.visible(&[area]));
    }
}
