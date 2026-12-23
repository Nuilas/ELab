// SPDX-License-Identifier: GPL-3.0-or-later
//! Library modules of `elab-client`. All modules except `win` enforce `#![forbid(unsafe_code)]`.

pub mod files;
pub mod freeze;
pub mod h264_dec;
pub mod net;
pub mod os_exec;
pub mod receive;
pub mod remote;
pub mod restrict;
pub mod state;
pub mod update_flow;
pub mod win;

/// Exponential reconnect delay in seconds: 1, 2, 4, 5, 5...
/// Keeps reconnect fast when the teacher console starts with negligible LAN/CPU load.
pub fn reconnect_backoff_secs(attempt: u32) -> u64 {
    (1u64 << attempt.min(3)).min(5)
}
