// SPDX-License-Identifier: GPL-3.0-or-later
//! Centralized theme tokens and divider helpers for ELab (`server-ui`).
//!
//! Keeps the outer Win32 DWM window frame (`DWMWA_BORDER_COLOR`) and every internal section
//! divider / surface border synchronized from a single source of truth.

#![forbid(unsafe_code)]

use rune::{Color, El, el};
use rune_kit_core::Kit;

/// Height in points of the bar at the top, which is also the Windows title bar.
pub const TITLEBAR_HEIGHT: f32 = 36.0;

/// Win32 `COLORREF` (`0x00BBGGRR`) constants for the outer window frame border.
#[cfg(windows)]
pub const DARK_WINDOW_BORDER_COLORREF: u32 = 0x002A_2A2A;
#[cfg(windows)]
pub const LIGHT_WINDOW_BORDER_COLORREF: u32 = 0x00D4_D4D8; // #D8D4D4-ish neutral light gray

/// Synchronized Win32 DWM frame palette derived from the active [`AppTheme`].
#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowFrameColors {
    pub dark: bool,
    pub border: u32,
}

#[cfg(windows)]
fn color_to_colorref(c: Color, fallback: u32) -> u32 {
    let hex = c.hex();
    let Some(h) = hex.strip_prefix('#') else {
        return fallback;
    };
    if h.len() < 6 {
        return fallback;
    }
    let (Ok(r), Ok(g), Ok(b)) = (
        u8::from_str_radix(&h[0..2], 16),
        u8::from_str_radix(&h[2..4], 16),
        u8::from_str_radix(&h[4..6], 16),
    ) else {
        return fallback;
    };
    u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16)
}

/// Colours of ELab's own surfaces, beside those of the kit. All of them are opaque: windows and
/// menus lie over live student screens.
#[derive(Clone, Copy, Debug)]
pub struct ThemeColors {
    /// The bar at the top, the side menu and the bar at the bottom.
    pub canvas: Color,
    /// The main panel and the windows.
    pub window_bg: Color,
    pub divider: Color,
    pub card: Color,
    pub card_border: Color,
    /// What is chosen or switched on.
    pub accent: Color,
    pub accent_soft: Color,
    pub on_accent: Color,
}

/// Colours of the settings and of the file page.
#[derive(Clone, Copy, Debug)]
pub struct SettingsPalette {
    pub sidebar_bg: Color,
    pub content_bg: Color,
    pub card_bg: Color,
    /// The cards of the settings, without any other surface around them.
    pub settings_card: Color,
    pub card_border: Color,
    pub divider: Color,
    pub nav_active_bg: Color,
    /// Selected list row (or drop target) lying directly on `content_bg`.
    pub row_active_bg: Color,
    pub seg_bg: Color,
    pub seg_active_bg: Color,
    pub seg_border: Color,
    pub accent: Color,
    pub badge_fg: Color,
}

impl SettingsPalette {
    pub fn for_mode(dark: bool) -> Self {
        let c = ThemeColors::for_mode(dark);
        if dark {
            Self {
                sidebar_bg: hex(0x1C_1C1C),
                content_bg: c.window_bg,
                card_bg: hex(0x1E_1E1E),
                settings_card: hex(0x22_2222),
                card_border: hex(0x2E_2E2E),
                divider: c.divider,
                nav_active_bg: hex(0x2E_2E2E),
                row_active_bg: hex(0x2E_2E2E),
                seg_bg: hex(0x24_2424),
                seg_active_bg: hex(0x3A_3A3A),
                seg_border: hex(0x3A_3A3A),
                accent: c.accent,
                badge_fg: c.on_accent,
            }
        } else {
            Self {
                sidebar_bg: hex(0xFA_FAFA),
                content_bg: c.window_bg,
                card_bg: hex(0xFA_FAFA),
                settings_card: hex(0xFA_FAFA),
                card_border: hex(0xDE_DEDE),
                divider: c.divider,
                nav_active_bg: hex(0xEB_EBEB),
                row_active_bg: c.accent_soft,
                seg_bg: hex(0xF0_F0F0),
                seg_active_bg: hex(0xFF_FFFF),
                seg_border: hex(0xDE_DEDE),
                accent: c.accent,
                badge_fg: c.on_accent,
            }
        }
    }
}

fn hex(rgb: u32) -> Color {
    Color::srgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

impl ThemeColors {
    pub fn for_mode(dark: bool) -> Self {
        if dark {
            Self {
                canvas: hex(0x08_0808),
                window_bg: hex(0x16_1616),
                // Matches `DARK_WINDOW_BORDER_COLORREF` so outer frame and inner lines align.
                divider: hex(0x2A_2A2A),
                card: hex(0x24_2424),
                card_border: hex(0x3A_3A3A),
                accent: hex(0x3B_5CF6),
                accent_soft: hex(0x1B_2347),
                on_accent: hex(0xFF_FFFF),
            }
        } else {
            Self {
                canvas: hex(0xF5_F5F5),
                window_bg: hex(0xFF_FFFF),
                divider: hex(0xE3_E3E3),
                card: hex(0xFF_FFFF),
                card_border: hex(0xDE_DEDE),
                accent: hex(0x3B_5CF6),
                accent_soft: hex(0xE4_EAFE),
                on_accent: hex(0xFF_FFFF),
            }
        }
    }
}

/// Active theme bundle pairing Rune's `Kit` with ELab's semantic tokens.
pub struct AppTheme {
    pub dark: bool,
    pub colors: ThemeColors,
    pub kit: Kit,
}

impl AppTheme {
    pub fn build(dark: bool) -> Self {
        let mut kit = rune_theme_opencode::kit(dark).clone();
        // The kit's small text (11) is hard to read from where a teacher stands.
        kit.ty.small = kit.ty.text_xsmall.lh(16.0);
        kit.ty.small_medium = kit.ty.text_xsmall_medium.lh(16.0);
        Self { dark, colors: ThemeColors::for_mode(dark), kit }
    }

    #[cfg(windows)]
    pub fn window_frame_colors(&self, modal_open: bool) -> WindowFrameColors {
        let composite = |base: Color| {
            if modal_open {
                rune_kit_core::over(self.kit.c.scrim, base)
            } else {
                base
            }
        };
        if self.dark {
            let border = if modal_open {
                color_to_colorref(composite(self.colors.divider), DARK_WINDOW_BORDER_COLORREF)
            } else {
                DARK_WINDOW_BORDER_COLORREF
            };
            WindowFrameColors { dark: true, border }
        } else {
            WindowFrameColors {
                dark: false,
                border: color_to_colorref(composite(self.colors.divider), LIGHT_WINDOW_BORDER_COLORREF),
            }
        }
    }

    /// 1 px horizontal section separator using the exact window border tone.
    pub fn h_divider(&self, key: &'static str) -> El {
        el().key(key)
            .w_full()
            .h(1.0)
            .fill(self.colors.divider)
            .a11y_hidden()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_edges_and_selection_are_visible_in_both_themes() {
        for dark in [true, false] {
            let p = SettingsPalette::for_mode(dark);
            assert!(p.sidebar_bg.a >= 1.0 && p.content_bg.a >= 1.0, "nothing behind shows through (dark: {dark})");
            let contrast = |c: Color| {
                let (a, b) = (c.luminance() + 0.05, p.content_bg.luminance() + 0.05);
                a.max(b) / a.min(b)
            };
            for (name, c) in [("border", p.card_border), ("divider", p.divider), ("selected row", p.row_active_bg)] {
                assert!(contrast(c) > 1.1, "{name} is lost on the background (dark: {dark})");
            }
        }
    }
}
