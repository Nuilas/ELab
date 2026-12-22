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

pub static SHIELD: Icon = Icon {
    name: "lk-shield",
    view: 16.0,
    body: r#"<path d="M8 2L13 4V7.8C13 11 10.9 13.1 8 14C5.1 13.1 3 11 3 7.8V4L8 2Z" stroke="currentColor" stroke-width="1.25" stroke-linejoin="round" fill="none"/>"#,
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
