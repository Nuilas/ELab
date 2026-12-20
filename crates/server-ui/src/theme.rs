// SPDX-License-Identifier: GPL-3.0-or-later
//! Centralized theme tokens and divider helpers for ELab (`server-ui`).
//!
//! Keeps the outer Win32 DWM window frame (`DWMWA_BORDER_COLOR`) and every internal section
//! divider / surface border synchronized from a single source of truth.

#![forbid(unsafe_code)]

use rune::{ChromeInsets, Color, El, el, row, text};
use rune_kit_core::Kit;

/// Height in points of ELab's custom Rune-rendered Windows title bar.
pub const TITLEBAR_HEIGHT: f32 = 34.0;

/// Win32 `COLORREF` (`0x00BBGGRR`) constants for the dark window caption and outer frame.
#[cfg(windows)]
pub const DARK_WINDOW_CAPTION_COLORREF: u32 = 0x001A_1A1A; // #1A1A1A
#[cfg(windows)]
pub const DARK_WINDOW_BORDER_COLORREF: u32 = 0x0027_2727; // #272727
#[cfg(windows)]
pub const DARK_WINDOW_TEXT_COLORREF: u32 = 0x00F2_F2F2; // #F2F2F2

/// Fallback Win32 `COLORREF` (`0x00BBGGRR`) constants for the light window caption and outer frame.
#[cfg(windows)]
pub const LIGHT_WINDOW_CAPTION_COLORREF: u32 = 0x00FF_FFFF; // #FFFFFF
#[cfg(windows)]
pub const LIGHT_WINDOW_BORDER_COLORREF: u32 = 0x00D4_D4D8; // #D8D4D4-ish neutral light gray
#[cfg(windows)]
pub const LIGHT_WINDOW_TEXT_COLORREF: u32 = 0x0018_181B; // #1B1818-ish dark neutral text

/// Synchronized Win32 DWM title bar / frame palette derived from the active [`AppTheme`].
#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowFrameColors {
    pub dark: bool,
    pub caption: u32,
    pub border: u32,
    pub text: u32,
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

/// Semantic color tokens used across ELab's chrome and sections.
#[derive(Clone, Copy, Debug)]
pub struct ThemeColors {
    pub window_bg: Color,
    pub divider: Color,
}

/// OMP-inspired two-pane settings modal palette (dark Abyss + clean light counterpart).
#[derive(Clone, Copy, Debug)]
pub struct SettingsPalette {
    pub sidebar_bg: Color,
    pub content_bg: Color,
    pub card_bg: Color,
    pub card_border: Color,
    pub divider: Color,
    pub nav_active_bg: Color,
    pub nav_active_border: Color,
    pub seg_bg: Color,
    pub seg_active_bg: Color,
    pub seg_border: Color,
    pub accent: Color,
    pub badge_fg: Color,
}

impl SettingsPalette {
    pub fn for_mode(dark: bool) -> Self {
        if dark {
            Self {
                sidebar_bg: Color::srgb_u8(0x20, 0x20, 0x20),
                content_bg: Color::srgb_u8(0x1A, 0x1A, 0x1A),
                card_bg: Color::srgb_u8(0x20, 0x20, 0x20),
                card_border: Color::srgb_u8(0x2C, 0x2C, 0x2C),
                divider: Color::srgb_u8(0x27, 0x27, 0x27),
                nav_active_bg: Color::srgb_u8(0x31, 0x31, 0x31),
                nav_active_border: Color::srgb_u8(0x3D, 0x3D, 0x3D),
                seg_bg: Color::srgb_u8(0x28, 0x28, 0x28),
                seg_active_bg: Color::srgb_u8(0x31, 0x31, 0x31),
                seg_border: Color::srgb_u8(0x3D, 0x3D, 0x3D),
                accent: Color::srgb_u8(0x2A, 0x7F, 0xD4),
                badge_fg: Color::srgb_u8(0xFF, 0xFF, 0xFF),
            }
        } else {
            Self {
                sidebar_bg: Color::srgb_u8(0xF4, 0xF5, 0xF7).alpha(0.95),
                content_bg: Color::srgb_u8(0xFF, 0xFF, 0xFF).alpha(0.96),
                card_bg: Color::srgb_u8(0xF9, 0xFA, 0xFB),
                card_border: Color::srgb_u8(0xE5, 0xE7, 0xEB),
                divider: Color::srgb_u8(0xEC, 0xEE, 0xF1),
                nav_active_bg: Color::srgb_u8(0xFF, 0xFF, 0xFF),
                nav_active_border: Color::srgb_u8(0xD8, 0xDC, 0xE2),
                seg_bg: Color::srgb_u8(0xEC, 0xEE, 0xF2),
                seg_active_bg: Color::srgb_u8(0xFF, 0xFF, 0xFF),
                seg_border: Color::srgb_u8(0xD8, 0xDC, 0xE2),
                accent: Color::srgb_u8(0x08, 0x91, 0xB2),
                badge_fg: Color::srgb_u8(0xFF, 0xFF, 0xFF),
            }
        }
    }
}

impl ThemeColors {
    pub fn dark() -> Self {
        Self {
            // Neutral charcoal canvas matching the reference dark palette.
            window_bg: Color::srgb_u8(0x1A, 0x1A, 0x1A),
            // Matches `DARK_WINDOW_BORDER_COLORREF` (#272727) so outer frame and inner lines align.
            divider: Color::srgb_u8(0x27, 0x27, 0x27),
        }
    }

    pub fn light(kit: &Kit) -> Self {
        Self {
            window_bg: kit.c.bg_base,
            divider: kit.c.border_base,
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
        let mut kit = Kit::neutral(dark);
        let colors = if dark { ThemeColors::dark() } else { ThemeColors::light(&kit) };
        if dark {
            kit.c.bg_base = colors.window_bg;
            kit.c.layer_01 = Color::srgb_u8(0x20, 0x20, 0x20);
            kit.c.layer_02 = Color::srgb_u8(0x28, 0x28, 0x28);
            kit.c.layer_03 = Color::srgb_u8(0x31, 0x31, 0x31);
            kit.c.layer_04 = Color::srgb_u8(0x3C, 0x3C, 0x3C);
            kit.c.hover = Color::srgb_u8(0x2B, 0x2B, 0x2B);
            kit.c.pressed = Color::srgb_u8(0x35, 0x35, 0x35);
            kit.c.border_weak = colors.divider;
            kit.c.border_muted = Color::srgb_u8(0x31, 0x31, 0x31);
            kit.c.border_base = Color::srgb_u8(0x3A, 0x3A, 0x3A);
        } else {
            // Ensure unchecked Switch tracks remain clearly visible on light cards.
            kit.c.layer_04 = Color::srgb_u8(0xB8, 0xB8, 0xC0);
        }
        Self { dark, colors, kit }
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
            let caption = if modal_open {
                color_to_colorref(composite(self.colors.window_bg), DARK_WINDOW_CAPTION_COLORREF)
            } else {
                DARK_WINDOW_CAPTION_COLORREF
            };
            let border = if modal_open {
                color_to_colorref(composite(self.colors.divider), DARK_WINDOW_BORDER_COLORREF)
            } else {
                DARK_WINDOW_BORDER_COLORREF
            };
            let text = if modal_open {
                color_to_colorref(composite(self.kit.c.text_base), DARK_WINDOW_TEXT_COLORREF)
            } else {
                DARK_WINDOW_TEXT_COLORREF
            };
            WindowFrameColors { dark: true, caption, border, text }
        } else {
            WindowFrameColors {
                dark: false,
                caption: color_to_colorref(composite(self.colors.window_bg), LIGHT_WINDOW_CAPTION_COLORREF),
                border: color_to_colorref(composite(self.colors.divider), LIGHT_WINDOW_BORDER_COLORREF),
                text: color_to_colorref(composite(self.kit.c.text_base), LIGHT_WINDOW_TEXT_COLORREF),
            }
        }
    }

    /// Custom in-window title bar rendered by Rune so background, divider, and modal scrim
    /// animate on the exact same GPU frame as the rest of the application.
    pub fn build_title_bar(
        &self,
        title: &str,
        version: &str,
        chrome: ChromeInsets,
        action: Option<El>,
    ) -> El {
        let bar_h = if chrome.height > 0.0 { chrome.height } else { TITLEBAR_HEIGHT };
        let pl = if chrome.leading > 0.0 { chrome.leading + 8.0 } else { 14.0 };
        let pr = chrome.trailing.max(12.0);
        row()
            .key("title-bar")
            .w_full()
            .h(bar_h)
            .pl(pl)
            .pr(pr)
            .gap(8.0)
            .center_y()
            .fill(self.colors.window_bg)
            .window_drag()
            .child(
                text(title.to_owned())
                    .font(self.kit.ty.small_medium)
                    .color(self.kit.c.text_base)
                    .truncate(),
            )
            .child(
                text(format!("v{version}"))
                    .font(self.kit.ty.small)
                    .color(self.kit.c.text_faint),
            )
            .child(el().grow(1.0))
            .children(action)
    }

    /// 1 px horizontal section separator using the exact window border tone.
    pub fn h_divider(&self, key: &'static str) -> El {
        el().key(key)
            .w_full()
            .h(1.0)
            .fill(self.colors.divider)
            .a11y_hidden()
    }

    /// 1 px vertical separator for toolbars and footer groups.
    pub fn v_divider(&self, height: f32, margin_x: f32) -> El {
        el().w(1.0)
            .h(height)
            .mx(margin_x)
            .fill(self.colors.divider)
            .a11y_hidden()
    }
}
