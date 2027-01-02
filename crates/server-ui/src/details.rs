// SPDX-License-Identifier: GPL-3.0-or-later
//! What is known about one PC, for the small window "Bilgiler".

#![forbid(unsafe_code)]

use rune::{Color, El, col, row, text};

use crate::model::{AppState, FreezeStatus, PcEntry, PcStatus, PowerConfirmAction, SettingsTab};
use crate::monitor::{freeze_text, version_text};
use crate::shell::{Tone, text_btn};
use crate::theme::AppTheme;

/// Time of day of an audit entry; the day too when it is not today.
pub(crate) fn when(timestamp: &str) -> String {
    use chrono::{DateTime, Local};
    let Ok(at) = DateTime::parse_from_rfc3339(timestamp) else { return String::new() };
    let at = at.with_timezone(&Local);
    let today = at.date_naive() == Local::now().date_naive();
    at.format(if today { "%H:%M" } else { "%d.%m %H:%M" }).to_string()
}

fn fact(name: &str, value: String, color: Color, theme: &AppTheme) -> El {
    let k = &theme.kit;
    row()
        .w_full()
        .gap(10.0)
        .items_start()
        .child(text(name.to_owned()).font(k.ty.small).color(k.c.text_muted).w(88.0))
        .child(text(value).font(k.ty.small).color(color).wrap().grow(1.0).min_w(0.0))
}

/// What is wrong with the PC in full, and what can be done about it.
fn problem(s: &AppState, pc: &PcEntry, theme: &AppTheme) -> Option<El> {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let why = s.problem_of(pc)?;
    let id = pc.id.clone();
    let fix = if pc.freeze == FreezeStatus::TamperedAlarm {
        text_btn("pc-refreeze", "Yeniden dondur…", Tone::Danger, theme, move |st| {
            st.close_tool();
            st.ask_for_pc(PowerConfirmAction::Freeze, id.clone());
        })
    } else if pc.last_result.as_ref().is_some_and(|r| !r.ok) {
        text_btn("pc-problem-seen", "Gördüm", Tone::Normal, theme, move |st| st.mark_result_seen(&id))
    } else {
        text_btn("pc-problem-update", "Güncellemeyi aç", Tone::Normal, theme, |st| {
            st.close_tool();
            st.open_settings_tab(SettingsTab::Maintenance);
        })
    };
    Some(
        col()
            .key("pc-problem")
            .role("alert")
            .w_full()
            .padding(10.0)
            .gap(8.0)
            .radius(k.radius.md)
            .fill(c.danger.bg)
            .border(1.0, c.danger.border)
            .child(text(why).font(k.ty.small_medium).color(c.text_base).wrap())
            .children(pc.alarm_note.as_ref().map(|n| text(n.clone()).font(k.ty.small).color(c.text_muted).wrap()))
            .child(row().child(fix)),
    )
}

pub(crate) fn info(s: &AppState, id: &str, theme: &AppTheme) -> El {
    let c = &theme.kit.c;
    let Some(pc) = s.pcs.iter().find(|p| p.id == id) else { return col() };
    let status = match pc.status {
        PcStatus::Online => "Açık".to_owned(),
        PcStatus::Locked => "Ekranı kilitli".to_owned(),
        PcStatus::Offline => pc.last_seen().map_or_else(|| "Kapalı".into(), |t| format!("Kapalı, son görülme {t}")),
    };
    let (version, old) = version_text(pc);
    let mut blocked = Vec::new();
    for (on, name) in [(pc.wan_blocked, "internet"), (pc.usb_blocked, "USB bellek"), (pc.sites_blocked, "site listesi")] {
        if on {
            blocked.push(name);
        }
    }
    let or_dash = |t: &str| if t.trim().is_empty() { "—".to_owned() } else { t.to_owned() };
    let mut facts = col().w_full().gap(8.0);
    if !pc.student.is_empty() {
        facts = facts.child(fact("Öğrenci", pc.student.clone(), c.text_base, theme));
    }
    if pc.is_on() {
        facts = facts.child(fact("Şu anda", or_dash(&pc.fg_app), c.text_base, theme));
    }
    facts = facts
        .child(fact("Bilgisayar adı", or_dash(&pc.hostname), c.text_base, theme))
        .child(fact("Hesap", or_dash(&pc.account), c.text_base, theme))
        .child(fact(
            "Dondurma",
            freeze_text(pc.freeze).into(),
            if pc.freeze == FreezeStatus::TamperedAlarm { c.danger.fg } else { c.text_base },
            theme,
        ))
        .child(fact("Engelli", if blocked.is_empty() { "yok".into() } else { blocked.join(", ") }, c.text_base, theme))
        .child(fact("Windows", or_dash(&pc.os_label), c.text_base, theme))
        .child(fact(
            "ELab",
            if old { format!("{version} (öğretmende {})", env!("CARGO_PKG_VERSION")) } else { version },
            if old { c.warning.fg } else { c.text_base },
            theme,
        ));
    if pc.folder_mb > 0 {
        facts = facts.child(fact("Ödev klasörü", format!("{} MB", pc.folder_mb), c.text_base, theme));
    }
    col().w_full().gap(14.0).children(problem(s, pc, theme)).child(
        col().w_full().gap(8.0).child(fact("Durum", status, c.text_base, theme)).child(facts),
    )
}
