//! Apply preferences to fresh theme tokens. Repeated changes never mix in
//! a tint that was computed for the preceding palette.
use super::{hex, palette, system_accent_color};
use crate::config::{AccentMode, DesktopConfig, Material};
use gpui_kit::component::Theme;
use gpui_kit::{App, Hsla, Window};

#[derive(Clone, Copy)]
struct Applied {
    material: Material,
}
impl gpui_kit::Global for Applied {}

pub(crate) fn is_acrylic(cx: &App) -> bool {
    cx.try_global::<Applied>()
        .is_some_and(|v| v.material == Material::Acrylic)
}

pub(crate) fn panel_surface(cx: &App) -> Hsla {
    let theme = Theme::global(cx);
    if is_acrylic(cx) {
        theme
            .secondary
            .opacity(if theme.is_dark() { 0.82 } else { 0.84 })
    } else {
        theme.secondary
    }
}

pub(crate) fn panel_border(cx: &App) -> Hsla {
    let theme = Theme::global(cx);
    if is_acrylic(cx) {
        if theme.is_dark() {
            super::hex_rgba(0xffffff, 0.14)
        } else {
            super::hex_rgba(0x0f172a, 0.14)
        }
    } else {
        theme.border
    }
}

pub(super) fn apply(config: &DesktopConfig, window: &mut Window, cx: &mut App) {
    let s = &config.settings;
    let custom = match s.accent {
        AccentMode::System => system_accent_color(),
        AccentMode::Unified => s.look.accent_rgb.map(hex),
    };
    Theme::update(cx, |theme| palette(theme, config, custom));
    let dark = Theme::global(cx).is_dark();
    let material = s.look.material;
    let effective = if set_material(window, material, dark) {
        material
    } else {
        Material::Solid
    };
    cx.set_global(Applied {
        material: effective,
    });
}

pub(super) fn effective(config: &DesktopConfig, cx: &App) -> Material {
    cx.try_global::<Applied>()
        .map(|v| v.material)
        .filter(|&v| v == config.settings.look.material)
        .unwrap_or(Material::Solid)
}

pub(crate) fn material_description(config: &DesktopConfig, cx: &App) -> &'static str {
    let requested = config.settings.look.material;
    if effective(config, cx) != requested {
        return "系统未启用所选材质，当前使用纯色。";
    }
    match requested {
        Material::Mica => "云母轻透桌面色彩。",
        Material::MicaAlt => "云母 Alt 的层次更深。",
        Material::Acrylic => "亚克力模糊窗口背后内容，卡片同步呈现轻磨砂玻璃层次。",
        Material::Solid => "纯色背景不透出窗口后的内容。",
    }
}

#[cfg(windows)]
fn set_material(window: &Window, material: Material, dark: bool) -> bool {
    use gpui_kit::WindowBackgroundAppearance;
    use windows::Win32::Graphics::Dwm::{
        DwmGetWindowAttribute, DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_NONE,
        DWMSBT_TABBEDWINDOW, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
    };
    let Some(hwnd) = crate::instance::native_handle(window) else {
        return false;
    };
    let dark_flag: i32 = i32::from(dark);
    unsafe {
        if let Err(error) = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            std::ptr::from_ref(&dark_flag).cast(),
            std::mem::size_of_val(&dark_flag) as u32,
        ) {
            eprintln!("[um-desktop] DWMWA_USE_IMMERSIVE_DARK_MODE 失败：{error}");
        }
    }
    let (value, renderer) = match material {
        Material::Mica => (DWMSBT_MAINWINDOW, WindowBackgroundAppearance::MicaBackdrop),
        Material::MicaAlt => (
            DWMSBT_TABBEDWINDOW,
            WindowBackgroundAppearance::MicaAltBackdrop,
        ),
        Material::Acrylic => (DWMSBT_TRANSIENTWINDOW, WindowBackgroundAppearance::Blurred),
        Material::Solid => (DWMSBT_NONE, WindowBackgroundAppearance::Opaque),
    };
    // Keep GPUI's compositor in sync even when the window started opaque.
    // Its setter cannot tell us whether Windows accepted the requested backdrop.
    window.set_background_appearance(renderer);
    let mut actual = DWMSBT_NONE;
    let size = std::mem::size_of_val(&value) as u32;
    // SAFETY: the native handle belongs to this live window. Both pointers
    // refer to a DWM_SYSTEMBACKDROP_TYPE for the duration of the call.
    let dwm_result = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            std::ptr::from_ref(&value).cast(),
            size,
        )
        .and_then(|()| {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                std::ptr::from_mut(&mut actual).cast(),
                size,
            )
        })
    };
    let confirmed = match dwm_result {
        Ok(()) if actual == value => true,
        Ok(()) => {
            eprintln!(
                "[um-desktop] DWMWA_SYSTEMBACKDROP_TYPE 未生效（请求 {material:?}），已降级为纯色"
            );
            false
        }
        Err(error) => {
            eprintln!(
                "[um-desktop] DWMWA_SYSTEMBACKDROP_TYPE 失败（请求 {material:?}）：{error}，已降级为纯色"
            );
            false
        }
    };
    if !confirmed {
        window.set_background_appearance(WindowBackgroundAppearance::Opaque);
    }
    confirmed
}
#[cfg(not(windows))]
fn set_material(_window: &Window, _material: Material, _dark: bool) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn confirmed_materials_have_distinct_surfaces_and_acrylic_frosted_cards(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            let mut cfg = DesktopConfig::default();
            let mut alphas = Vec::new();
            for material in [
                Material::Solid,
                Material::Mica,
                Material::MicaAlt,
                Material::Acrylic,
            ] {
                cfg.settings.look.material = material;
                cx.set_global(Applied { material });
                let surface = super::super::shell_surface(&cfg, cx);
                if material == Material::Acrylic {
                    assert!(panel_surface(cx).a < 1. && panel_surface(cx).a >= 0.8);
                } else {
                    assert_eq!(panel_surface(cx).a, 1.);
                }
                assert!(surface.a > 0. && surface.a <= 1.);
                assert!(
                    !alphas.contains(&surface.a),
                    "{material:?} 没有改变材质遮罩"
                );
                alphas.push(surface.a);
            }
            cfg.settings.look.material = Material::Solid;
            cx.set_global(Applied {
                material: Material::Solid,
            });
            assert_eq!(super::super::shell_surface(&cfg, cx).a, 1.);
            assert_eq!(panel_surface(cx).a, 1.);
        });
    }

    #[gpui_kit::test]
    fn a_requested_material_needs_confirmation_before_the_shell_loses_opacity(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            let mut cfg = DesktopConfig::default();
            for material in [Material::Mica, Material::MicaAlt, Material::Acrylic] {
                cfg.settings.look.material = material;
                assert_eq!(effective(&cfg, cx), Material::Solid);
                assert!(material_description(&cfg, cx).contains("当前使用纯色"));
                assert_eq!(super::super::shell_surface(&cfg, cx).a, 1.);
            }
            cx.set_global(Applied {
                material: Material::Acrylic,
            });
            assert_eq!(effective(&cfg, cx), Material::Acrylic);
            cfg.settings.look.material = Material::Solid;
            assert_eq!(effective(&cfg, cx), Material::Solid);
            assert_eq!(super::super::shell_surface(&cfg, cx).a, 1.);
        });
    }
}
