// SPDX-License-Identifier: GPL-3.0-or-later
//! Minimal vector icon set for ELab Rune UI.

#![forbid(unsafe_code)]

use rune::Icon;

pub static MONITOR: Icon = Icon {
    name: "lk-monitor",
    view: 16.0,
    body: r#"<rect x="2" y="2.5" width="12" height="8.5" rx="1.5" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M5.5 13.5H10.5M8 11V13.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/>"#,
};

pub static SNOW: Icon = Icon {
    name: "lk-snow",
    view: 16.0,
    body: r#"<path d="M8 2V14M2 8H14M3.8 3.8L12.2 12.2M12.2 3.8L3.8 12.2" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/>"#,
};

pub static FOLDER: Icon = Icon {
    name: "lk-folder",
    view: 16.0,
    body: r#"<path d="M2 4.5C2 3.7 2.7 3 3.5 3H6.2L7.5 4.5H12.5C13.3 4.5 14 5.2 14 6V11.5C14 12.3 13.3 13 12.5 13H3.5C2.7 13 2 12.3 2 11.5V4.5Z" stroke="currentColor" stroke-width="1.25" stroke-linejoin="round" fill="none"/>"#,
};

pub static PLUS: Icon = Icon {
    name: "lk-plus",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M8 5.5V10.5M5.5 8H10.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/>"#,
};

pub static SETTINGS: Icon = Icon {
    name: "lk-settings",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="2.2" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M6.8 2.1H9.2L9.5 3.6C9.9 3.7 10.3 3.9 10.6 4.1L11.9 3.3L13.5 4.9L12.7 6.2C12.9 6.5 13.1 6.9 13.2 7.3L14.7 7.6V10L13.2 10.3C13.1 10.7 12.9 11.1 12.7 11.4L13.5 12.7L11.9 14.3L10.6 13.5C10.3 13.7 9.9 13.9 9.5 14L9.2 15.5H6.8L6.5 14C6.1 13.9 5.7 13.7 5.4 13.5L4.1 14.3L2.5 12.7L3.3 11.4C3.1 11.1 2.9 10.7 2.8 10.3L1.3 10V7.6L2.8 7.3C2.9 6.9 3.1 6.5 3.3 6.2L2.5 4.9L4.1 3.3L5.4 4.1C5.7 3.9 6.1 3.7 6.5 3.6L6.8 2.1Z" stroke="currentColor" stroke-width="1.15" stroke-linejoin="round" fill="none"/>"#,
};

pub static LOCK: Icon = Icon {
    name: "lk-lock",
    view: 16.0,
    body: r#"<rect x="3.5" y="7.2" width="9" height="6.3" rx="1.3" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M5.5 7.2V5.2C5.5 3.8 6.6 2.7 8 2.7C9.4 2.7 10.5 3.8 10.5 5.2V7.2" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" fill="none"/>"#,
};

pub static UNLOCK: Icon = Icon {
    name: "lk-unlock",
    view: 16.0,
    body: r#"<rect x="3.5" y="7.2" width="9" height="6.3" rx="1.3" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M5.5 7.2V5.2C5.5 3.8 6.6 2.7 8 2.7C9.1 2.7 10 3.3 10.3 4.3" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" fill="none"/>"#,
};

pub static MESSAGE: Icon = Icon {
    name: "lk-message",
    view: 16.0,
    body: r#"<path d="M3 3.5H13C13.6 3.5 14 3.9 14 4.5V10.5C14 11.1 13.6 11.5 13 11.5H6L3 13.8V4.5C3 3.9 3.4 3.5 3 3.5Z" stroke="currentColor" stroke-width="1.25" stroke-linejoin="round" fill="none"/>"#,
};

pub static POWER: Icon = Icon {
    name: "lk-power",
    view: 16.0,
    body: r#"<path d="M8 2.5V7.5M5 4.2C3.6 5.2 2.8 6.8 2.8 8.6C2.8 11.5 5.1 13.8 8 13.8C10.9 13.8 13.2 11.5 13.2 8.6C13.2 6.8 12.4 5.2 11 4.2" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" fill="none"/>"#,
};

pub static BOLT: Icon = Icon {
    name: "lk-bolt",
    view: 16.0,
    body: r#"<path d="M9 2L3.5 9H8L7 14L12.5 7H8L9 2Z" stroke="currentColor" stroke-width="1.25" stroke-linejoin="round" fill="none"/>"#,
};

pub static CAST: Icon = Icon {
    name: "lk-cast",
    view: 16.0,
    body: r#"<path d="M2 5V4C2 3.2 2.7 2.5 3.5 2.5H12.5C13.3 2.5 14 3.2 14 4V11.5C14 12.3 13.3 13 12.5 13H10" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" fill="none"/><path d="M2 10.5C3.4 10.5 4.5 11.6 4.5 13M2 7.8C4.9 7.8 7.2 10.1 7.2 13" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" fill="none"/><circle cx="2.3" cy="12.7" r="0.8" fill="currentColor"/>"#,
};

pub static WINDOW: Icon = Icon {
    name: "lk-window",
    view: 16.0,
    body: r#"<rect x="2" y="3" width="12" height="10" rx="1.5" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M2 6H14M4 4.5H4.1M5.8 4.5H5.9" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/>"#,
};

pub static USB: Icon = Icon {
    name: "lk-usb",
    view: 16.0,
    body: r#"<path d="M8 13.5V3M8 3L6.2 4.8M8 3L9.8 4.8M8 9.5L4.8 7.5V5.8M8 8L11.2 6.5V5.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="8" cy="13.2" r="1.2" fill="currentColor"/><circle cx="4.8" cy="5.2" r="1" fill="currentColor"/><rect x="10.2" y="4.2" width="2" height="2" fill="currentColor"/>"#,
};

pub static KEY: Icon = Icon {
    name: "lk-key",
    view: 16.0,
    body: r#"<circle cx="5.5" cy="8" r="2.8" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M8.3 8H13.8M11.5 8V10.2M13.5 8V9.8" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" fill="none"/>"#,
};

pub static REFRESH: Icon = Icon {
    name: "lk-refresh",
    view: 16.0,
    body: r#"<path d="M12.8 8A4.8 4.8 0 1 1 11.4 4.6" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" fill="none"/><path d="M11.5 2.5V5H9" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static CHECK_ALL: Icon = Icon {
    name: "lk-check-all",
    view: 16.0,
    body: r#"<rect x="2.5" y="2.5" width="11" height="11" rx="2" stroke="currentColor" stroke-width="1.25" fill="none"/><path d="M5.2 8.2L7.2 10.2L10.8 5.8" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static CLEAR: Icon = Icon {
    name: "lk-clear",
    view: 16.0,
    body: r#"<path d="M4.5 4.5L11.5 11.5M11.5 4.5L4.5 11.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round"/>"#,
};

pub static FILE: Icon = Icon {
    name: "lk-file",
    view: 16.0,
    body: r#"<path d="M4 2.5H9L12 5.5V13.5H4V2.5ZM9 2.5V5.5H12" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static DRIVE: Icon = Icon {
    name: "lk-drive",
    view: 16.0,
    body: r#"<rect x="2" y="5" width="12" height="6.5" rx="1.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M11 8.5H11.1M4.5 8.5H8" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static BACK: Icon = Icon {
    name: "lk-back",
    view: 16.0,
    body: r#"<path d="M13 8H3.5M7 4.5L3.5 8L7 11.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static FORWARD: Icon = Icon {
    name: "lk-forward",
    view: 16.0,
    body: r#"<path d="M3 8H12.5M9 4.5L12.5 8L9 11.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static UP: Icon = Icon {
    name: "lk-up",
    view: 16.0,
    body: r#"<path d="M8 13V3.5M4.5 7L8 3.5L11.5 7" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static CHEVRON_DOWN: Icon = Icon {
    name: "lk-chevron-down",
    view: 16.0,
    body: r#"<path d="M4.5 6.5L8 10L11.5 6.5" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static SOUND: Icon = Icon {
    name: "lk-sound",
    view: 16.0,
    body: r#"<path d="M2.5 6.2H4.8L8 3.5V12.5L4.8 9.8H2.5V6.2Z" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M10.3 6C11.4 7.1 11.4 8.9 10.3 10M12.2 4.2C14.3 6.3 14.3 9.7 12.2 11.8" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static MUTE: Icon = Icon {
    name: "lk-mute",
    view: 16.0,
    body: r#"<path d="M2.5 6.2H4.8L8 3.5V12.5L4.8 9.8H2.5V6.2Z" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M10.5 6.3L13.9 9.7M13.9 6.3L10.5 9.7" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static CLOCK: Icon = Icon {
    name: "lk-clock",
    view: 16.0,
    body: r#"<path d="M8 4.8V8L10.2 9.6" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="8" cy="8" r="5.8" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static GLOBE: Icon = Icon {
    name: "lk-globe",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.8" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M2.2 8H13.8M8 2.2C10 4 10.6 6 10.6 8C10.6 10 10 12 8 13.8C6 12 5.4 10 5.4 8C5.4 6 6 4 8 2.2Z" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static OPEN: Icon = Icon {
    name: "lk-open",
    view: 16.0,
    body: r#"<path d="M9.2 2.8H13.2V6.8M13 3L7.6 8.4M6.6 3.4H4C3.2 3.4 2.6 4 2.6 4.8V12C2.6 12.8 3.2 13.4 4 13.4H11.2C12 13.4 12.6 12.8 12.6 12V9.4" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static GROUP: Icon = Icon {
    name: "lk-group",
    view: 16.0,
    body: r#"<circle cx="6" cy="5.6" r="2.4" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M1.8 13C1.8 10.7 3.6 9.6 6 9.6C8.4 9.6 10.2 10.7 10.2 13M10.6 3.5C11.9 3.7 12.6 4.6 12.6 5.7C12.6 6.7 12 7.5 11 7.8M12 9.9C13.4 10.3 14.2 11.3 14.2 13" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static GRID: Icon = Icon {
    name: "lk-grid",
    view: 16.0,
    body: r#"<rect x="2.4" y="2.4" width="4.8" height="4.8" rx="1" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><rect x="8.8" y="2.4" width="4.8" height="4.8" rx="1" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><rect x="2.4" y="8.8" width="4.8" height="4.8" rx="1" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><rect x="8.8" y="8.8" width="4.8" height="4.8" rx="1" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ROOM: Icon = Icon {
    name: "lk-room",
    view: 16.0,
    body: r#"<path d="M2.4 13.6V2.4H13.6V13.6H2.4ZM6 2.4H10" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><rect x="4.4" y="6" width="2.6" height="1.8" rx="0.4" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><rect x="9" y="6" width="2.6" height="1.8" rx="0.4" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><rect x="4.4" y="10" width="2.6" height="1.8" rx="0.4" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><rect x="9" y="10" width="2.6" height="1.8" rx="0.4" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static LIST: Icon = Icon {
    name: "lk-list",
    view: 16.0,
    body: r#"<path d="M5.6 4H13.4M5.6 8H13.4M5.6 12H13.4M2.6 4H2.7M2.6 8H2.7M2.6 12H2.7" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static PANEL: Icon = Icon {
    name: "lk-panel",
    view: 16.0,
    body: r#"<rect x="2.2" y="3" width="11.6" height="10" rx="1.4" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M10 3V13" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static SEARCH: Icon = Icon {
    name: "lk-search",
    view: 16.0,
    body: r#"<circle cx="7" cy="7" r="4.4" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M10.3 10.3L13.4 13.4" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static DICE: Icon = Icon {
    name: "lk-dice",
    view: 16.0,
    body: r#"<rect x="2.6" y="2.6" width="10.8" height="10.8" rx="2.2" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="5.6" cy="5.6" r="0.95" fill="currentColor"/><circle cx="10.4" cy="5.6" r="0.95" fill="currentColor"/><circle cx="8" cy="8" r="0.95" fill="currentColor"/><circle cx="5.6" cy="10.4" r="0.95" fill="currentColor"/><circle cx="10.4" cy="10.4" r="0.95" fill="currentColor"/>"#,
};

pub static CAMERA: Icon = Icon {
    name: "lk-camera",
    view: 16.0,
    body: r#"<path d="M2.2 5.6C2.2 4.9 2.8 4.3 3.5 4.3H5L6 2.9H10L11 4.3H12.5C13.2 4.3 13.8 4.9 13.8 5.6V11.5C13.8 12.2 13.2 12.8 12.5 12.8H3.5C2.8 12.8 2.2 12.2 2.2 11.5V5.6Z" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="8" cy="8.4" r="2.3" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static PENCIL: Icon = Icon {
    name: "lk-pencil",
    view: 16.0,
    body: r#"<path d="M10.7 2.9L13.1 5.3L5.6 12.8L2.7 13.3L3.2 10.4L10.7 2.9ZM9.2 4.4L11.6 6.8" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static TRASH: Icon = Icon {
    name: "lk-trash",
    view: 16.0,
    body: r#"<path d="M3 4.5H13M6.3 4.3V2.8H9.7V4.3M4.2 4.7L4.8 13.2H11.2L11.8 4.7M6.7 7V10.7M9.3 7V10.7" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static KEYBOARD: Icon = Icon {
    name: "lk-keyboard",
    view: 16.0,
    body: r#"<rect x="1.8" y="4" width="12.4" height="8" rx="1.3" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M4.3 6.6H4.4M6.8 6.6H6.9M9.2 6.6H9.3M11.7 6.6H11.8M5 9.5H11" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static PAUSE: Icon = Icon {
    name: "lk-pause",
    view: 16.0,
    body: r#"<path d="M5.6 3.6V12.4M10.4 3.6V12.4" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static EYE: Icon = Icon {
    name: "lk-eye",
    view: 16.0,
    body: r#"<path d="M1.8 8C3.2 5.2 5.4 3.8 8 3.8C10.6 3.8 12.8 5.2 14.2 8C12.8 10.8 10.6 12.2 8 12.2C5.4 12.2 3.2 10.8 1.8 8Z" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="8" cy="8" r="2" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static POINTER: Icon = Icon {
    name: "lk-pointer",
    view: 16.0,
    body: r#"<path d="M3.4 2.8L12.8 6.9L8.8 8.4L7.2 12.6L3.4 2.8ZM9 8.7L12.4 12.2" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static RESET: Icon = Icon {
    name: "lk-reset",
    view: 16.0,
    body: r#"<path d="M3 8A5 5 0 1 0 4.7 4.3M2.8 2.6V5.2H5.4" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static WARNING: Icon = Icon {
    name: "lk-warning",
    view: 16.0,
    body: r#"<path d="M8 2.6L14.2 13.2H1.8L8 2.6ZM8 6.6V9.6M8 11.4H8.01" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static CHECK: Icon = Icon {
    name: "lk-check",
    view: 16.0,
    body: r#"<path d="M3.2 8.6L6.4 11.6L12.8 4.8" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static MINUS: Icon = Icon {
    name: "lk-minus",
    view: 16.0,
    body: r#"<path d="M3.8 8H12.2" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static ADD: Icon = Icon {
    name: "lk-add",
    view: 16.0,
    body: r#"<path d="M8 3.8V12.2M3.8 8H12.2" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

pub static SITES: Icon = Icon {
    name: "lk-sites",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.8" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/><path d="M4 12L12 4" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
