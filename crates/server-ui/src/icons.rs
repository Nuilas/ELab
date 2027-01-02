// SPDX-License-Identifier: GPL-3.0-or-later
//! Icons of the window: those of the opencode theme, and our own in the same line weight for what
//! it has none of.

#![forbid(unsafe_code)]

use rune::Icon;
pub use rune_theme_opencode::icons::{
    ARROW_LEFT as BACK, ARROW_RIGHT as FORWARD, ARROW_UP as UP, BULLET_LIST as LIST, CHECK, CHEVRON_DOWN,
    CLOSE as CLEAR, COMMENT as MESSAGE, EYE, FOLDER, GLOBE, GRID_PLUS as GRID, LOCK, MAGNIFYING_GLASS as SEARCH, MCP,
    MENU, MINUS, MONITOR, OUTLINE_ARROW_UP_RIGHT as OPEN, OUTLINE_DOTS as DOTS, OUTLINE_EXPAND as EXPAND, PENCIL_LINE as PENCIL, PLUS,
    RESET as REFRESH, SETTINGS_GEAR as SETTINGS, SHARE as CAST, SHIELD as SITES, SIDEBAR, STOP, TRASH, WARNING,
};

pub static SNOW: Icon = Icon {
    name: "lk-snow",
    view: 16.0,
    body: r#"<path d="M8 2V14M2 8H14M3.8 3.8L12.2 12.2M12.2 3.8L3.8 12.2" stroke="currentColor" stroke-width="1" stroke-linecap="round"/>"#,
};

pub static UNLOCK: Icon = Icon {
    name: "lk-unlock",
    view: 16.0,
    body: r#"<rect x="3.5" y="7.2" width="9" height="6.3" rx="1.3" stroke="currentColor" stroke-width="1" fill="none"/><path d="M5.5 7.2V5.2C5.5 3.8 6.6 2.7 8 2.7C9.1 2.7 10 3.3 10.3 4.3" stroke="currentColor" stroke-width="1" stroke-linecap="round" fill="none"/>"#,
};

pub static POWER: Icon = Icon {
    name: "lk-power",
    view: 16.0,
    body: r#"<path d="M8 2.5V7.5M5 4.2C3.6 5.2 2.8 6.8 2.8 8.6C2.8 11.5 5.1 13.8 8 13.8C10.9 13.8 13.2 11.5 13.2 8.6C13.2 6.8 12.4 5.2 11 4.2" stroke="currentColor" stroke-width="1" stroke-linecap="round" fill="none"/>"#,
};

pub static BOLT: Icon = Icon {
    name: "lk-bolt",
    view: 16.0,
    body: r#"<path d="M9 2L3.5 9H8L7 14L12.5 7H8L9 2Z" stroke="currentColor" stroke-width="1" stroke-linejoin="round" fill="none"/>"#,
};

pub static WINDOW: Icon = Icon {
    name: "lk-window",
    view: 16.0,
    body: r#"<rect x="2" y="3" width="12" height="10" rx="1.5" stroke="currentColor" stroke-width="1" fill="none"/><path d="M2 6H14M4 4.5H4.1M5.8 4.5H5.9" stroke="currentColor" stroke-width="1" stroke-linecap="round"/>"#,
};

pub static USB: Icon = Icon {
    name: "lk-usb",
    view: 16.0,
    body: r#"<path d="M8 13.5V3M8 3L6.2 4.8M8 3L9.8 4.8M8 9.5L4.8 7.5V5.8M8 8L11.2 6.5V5.5" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="8" cy="13.2" r="1.2" fill="currentColor"/><circle cx="4.8" cy="5.2" r="1" fill="currentColor"/><rect x="10.2" y="4.2" width="2" height="2" fill="currentColor"/>"#,
};

pub static KEY: Icon = Icon {
    name: "lk-key",
    view: 16.0,
    body: r#"<circle cx="5.5" cy="8" r="2.8" stroke="currentColor" stroke-width="1" fill="none"/><path d="M8.3 8H13.8M11.5 8V10.2M13.5 8V9.8" stroke="currentColor" stroke-width="1" stroke-linecap="round" fill="none"/>"#,
};

pub static CHECK_ALL: Icon = Icon {
    name: "lk-check-all",
    view: 16.0,
    body: r#"<rect x="2.5" y="2.5" width="11" height="11" rx="2" stroke="currentColor" stroke-width="1" fill="none"/><path d="M5.2 8.2L7.2 10.2L10.8 5.8" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static FILE: Icon = Icon {
    name: "lk-file",
    view: 16.0,
    body: r#"<path d="M4 2.5H9L12 5.5V13.5H4V2.5ZM9 2.5V5.5H12" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static DRIVE: Icon = Icon {
    name: "lk-drive",
    view: 16.0,
    body: r#"<rect x="2" y="5" width="12" height="6.5" rx="1.5" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M11 8.5H11.1M4.5 8.5H8" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static SOUND: Icon = Icon {
    name: "lk-sound",
    view: 16.0,
    body: r#"<path d="M2.5 6.2H4.8L8 3.5V12.5L4.8 9.8H2.5V6.2Z" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M10.3 6C11.4 7.1 11.4 8.9 10.3 10M12.2 4.2C14.3 6.3 14.3 9.7 12.2 11.8" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static MUTE: Icon = Icon {
    name: "lk-mute",
    view: 16.0,
    body: r#"<path d="M2.5 6.2H4.8L8 3.5V12.5L4.8 9.8H2.5V6.2Z" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M10.5 6.3L13.9 9.7M13.9 6.3L10.5 9.7" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ROOM: Icon = Icon {
    name: "lk-room",
    view: 16.0,
    body: r#"<path d="M2.4 13.6V2.4H13.6V13.6H2.4ZM6 2.4H10" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/><rect x="4.4" y="6" width="2.6" height="1.8" rx="0.4" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/><rect x="9" y="6" width="2.6" height="1.8" rx="0.4" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/><rect x="4.4" y="10" width="2.6" height="1.8" rx="0.4" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/><rect x="9" y="10" width="2.6" height="1.8" rx="0.4" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static CAMERA: Icon = Icon {
    name: "lk-camera",
    view: 16.0,
    body: r#"<path d="M2.2 5.6C2.2 4.9 2.8 4.3 3.5 4.3H5L6 2.9H10L11 4.3H12.5C13.2 4.3 13.8 4.9 13.8 5.6V11.5C13.8 12.2 13.2 12.8 12.5 12.8H3.5C2.8 12.8 2.2 12.2 2.2 11.5V5.6Z" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="8" cy="8.4" r="2.3" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static KEYBOARD: Icon = Icon {
    name: "lk-keyboard",
    view: 16.0,
    body: r#"<rect x="1.8" y="4" width="12.4" height="8" rx="1.3" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M4.3 6.6H4.4M6.8 6.6H6.9M9.2 6.6H9.3M11.7 6.6H11.8M5 9.5H11" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static PAUSE: Icon = Icon {
    name: "lk-pause",
    view: 16.0,
    body: r#"<path d="M5.6 3.6V12.4M10.4 3.6V12.4" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static POINTER: Icon = Icon {
    name: "lk-pointer",
    view: 16.0,
    body: r#"<path d="M3.4 2.8L12.8 6.9L8.8 8.4L7.2 12.6L3.4 2.8ZM9 8.7L12.4 12.2" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
