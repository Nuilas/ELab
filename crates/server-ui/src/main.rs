// SPDX-License-Identifier: GPL-3.0-or-later
//! ELab Sunucu — Tam Rune Pro Arayüzü (Aşama 1a–4 tüm ekranlar).
//! Geliştirme PC'sinde yalnız `cargo test` (headless `rune::Runtime`) çalıştırılır.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![deny(unsafe_code)]

mod bridge;
#[allow(unsafe_code)]
mod capture;
mod file_manager;
#[allow(unsafe_code)]
mod h264_enc;
mod icons;
mod model;
mod release_notes;
#[allow(unsafe_code)]
mod remote_viewer;
mod self_update;
#[allow(unsafe_code)]
mod source_capture;
mod theme;
mod views;

use model::{
    AppState, FilterKind, FreezeStatus, MarqueeDrag, MonitorLayout, PcEntry, PcStatus,
    PowerConfirmAction, SettingsTab,
};
use rune::{AppSpec, Color, Cx, Drag, El, KeyEvent, Phase, ScrollSpec, Spring, Tx, col, el, icon, oklch, row, text};
use rune_kit_core::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Dialog, Divider, Kit, Slider,
    TextInput, root,
};
use source_capture::SourceKind;
use theme::AppTheme;
use views::{
    section_label, settings_view, update_status_badge,
};

fn top_menu_divider(theme: &AppTheme) -> El {
    theme.v_divider(18.0, 4.0)
}

#[derive(Clone, Copy)]
enum RibbonTone {
    Normal,
    Active,
    Danger,
    DangerOnPress,
}

fn ribbon_btn(
    key: &'static str,
    label: &str,
    ic: &'static rune::Icon,
    tone: RibbonTone,
    on_press: impl Fn(&mut AppState) + 'static,
    k: &Kit,
) -> El {
    let c = &k.c;
    let (bg, border, fg, hover, pressed) = match tone {
        RibbonTone::Normal => (Color::TRANSPARENT, Color::TRANSPARENT, c.text_base, c.hover, c.pressed),
        RibbonTone::Active => (c.layer_02, c.border_focus, c.text_accent, c.hover, c.pressed),
        RibbonTone::Danger => (c.danger.bg, c.danger.border, c.danger.fg, c.hover, c.pressed),
        RibbonTone::DangerOnPress => (
            Color::TRANSPARENT,
            Color::TRANSPARENT,
            c.text_base,
            c.hover,
            oklch(0.56, 0.22, 25.0).alpha(0.55),
        ),
    };
    let btn = col()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .min_w(58.0)
        .h(44.0)
        .px(9.0)
        .gap(3.0)
        .center()
        .radius(k.radius.sm)
        .border(if border.a > 0.0 { 1.0 } else { 0.0 }, border)
        .on_press(on_press)
        .child(icon(ic, 16.0).color(fg))
        .child(text(label.to_owned()).font(k.ty.small).color(fg));
    k.surface_state(btn, rune_kit_core::State::Rest, bg, hover, pressed, true)
}

fn rects_intersect(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}

fn handle_marquee_drag(s: &mut AppState, d: &mut Drag, tx: &mut Tx) {
    if matches!(d.phase, Phase::Up) {
        if let Some(m) = s.marquee.take() {
            if d.cancelled() {
                s.selected_ids = m.base_selection;
                if !s.selected_ids.contains(&s.selected_id) {
                    s.selected_id = s.selected_ids.iter().next().cloned().unwrap_or_default();
                }
            }
            tx.instant();
        }
        return;
    }
    if s.settings_open
        || s.files_modal_open
        || s.message_modal_open
        || s.pending_power_confirm.is_some()
        || s.source_picker_visible()
        || s.release_notes.is_some()
    {
        s.marquee = None;
        return;
    }
    match d.phase {
        Phase::Down => {
            let pt = d.window_point();
            let mods = d.press_mods();
            s.marquee = Some(MarqueeDrag {
                start: pt,
                current: pt,
                active: false,
                additive: mods.ctrl || mods.shift || mods.cmd,
                base_selection: s.selected_ids.clone(),
            });
        }
        Phase::Move => {
            let pt = d.window_point();
            let moved = d.dx.hypot(d.dy) >= 6.0;
            let (active, additive, base, sel_rect) = {
                let Some(m) = s.marquee.as_mut() else {
                    return;
                };
                if moved {
                    m.active = true;
                }
                m.current = pt;
                (m.active, m.additive, m.base_selection.clone(), m.rect())
            };
            if !active {
                return;
            }
            tx.instant();
            if additive {
                s.selected_ids = base;
            } else {
                s.selected_ids.clear();
                s.selected_id.clear();
            }
            let prefix = match s.monitor_layout {
                MonitorLayout::Grid => "pc-",
                MonitorLayout::List => "row-",
            };
            let visible_ids: Vec<String> = s
                .filtered_indices()
                .into_iter()
                .map(|i| s.pcs[i].id.clone())
                .collect();
            for id in visible_ids {
                let key = format!("{prefix}{id}");
                tx.read_layout(key, move |st: &mut AppState, rect, _| {
                    if let Some(r) = rect
                        && rects_intersect(sel_rect, r)
                    {
                        st.selected_ids.insert(id.clone());
                        st.selected_id = id;
                    }
                });
            }
        }
        Phase::Up => {}
    }
}

fn select_box(id: &str, checked: bool, k: &Kit) -> El {
    let c = &k.c;
    let toggle_id = id.to_owned();
    let mut b = row()
        .key(format!("sel-{id}"))
        .role("checkbox")
        .label(format!("{id} seç"))
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .size(18.0, 18.0)
        .radius(4.0)
        .center()
        .fill(if checked { oklch(0.54, 0.16, 250.0) } else { c.bg_base })
        .border(1.5, if checked { oklch(0.54, 0.16, 250.0) } else { c.border_base })
        .on_press(move |st: &mut AppState| st.toggle_select_pc(toggle_id.clone()));
    if checked {
        b = b.child(text("✓").font(k.ty.small_medium).color(Color::WHITE));
    }
    b
}

fn build_ribbon_bar(s: &AppState, theme: &AppTheme) -> El {
    let k = &theme.kit;
    let c = &k.c;
    let sel_pc = s.selected_pc();
    let sel_count = s.selected_count();
    let all_sel = s.all_filtered_selected();
    let mut sel_any_online = false;
    let mut sel_any_locked = false;
    for p in &s.pcs {
        let in_target = if !s.selected_ids.is_empty() {
            s.selected_ids.contains(&p.id)
        } else {
            p.id == s.selected_id
        };
        if in_target {
            if p.status == PcStatus::Online {
                sel_any_online = true;
            } else if p.status == PcStatus::Locked {
                sel_any_locked = true;
            }
            if sel_any_online && sel_any_locked {
                break;
            }
        }
    }
    let sel_will_unlock = !sel_any_online && sel_any_locked;
    let bcast_active = s.broadcast_active;
    let wan_blocked = !s.pcs.is_empty() && s.pcs.iter().all(|p| p.wan_blocked);
    let usb_blocked = !s.pcs.is_empty() && s.pcs.iter().all(|p| p.usb_blocked);

    let mut summary = row().key("selected-pc-summary").gap(2.0).center_y();
    if sel_count == 1
        && let Some(res) = sel_pc.and_then(|pc| pc.last_result.as_ref())
        && !res.ok
    {
        summary = summary.child(
            Badge::new(format!("Hata ({}): {}", res.action, res.message))
                .variant(BadgeVariant::Danger)
                .build(k)
                .key("selected-pc-error"),
        );
    }
    if !all_sel {
        summary = summary.child(ribbon_btn(
            "act-select-all",
            "Tümü Seç",
            &icons::CHECK_ALL,
            RibbonTone::Normal,
            AppState::select_all_filtered,
            k,
        ));
    }
    if sel_count > 0 {
        summary = summary.child(ribbon_btn(
            "act-select-none",
            "Temizle",
            &icons::CLEAR,
            RibbonTone::Normal,
            AppState::clear_selection,
            k,
        ));
    }

    row()
        .key("ribbon-bar")
        .role("toolbar")
        .label("Sınıf Araçları")
        .w_full()
        .h(52.0)
        .px(14.0)
        .gap(2.0)
        .center_y()
        .fill(c.bg_base)
        .child(ribbon_btn(
            "act-lock",
            if sel_will_unlock { "Kilidi Aç" } else { "Kilitle" },
            if sel_will_unlock { &icons::UNLOCK } else { &icons::LOCK },
            if sel_will_unlock { RibbonTone::Active } else { RibbonTone::Normal },
            AppState::toggle_lock_selected,
            k,
        ))
        .child(ribbon_btn(
            "act-broadcast",
            if bcast_active { "Durdur" } else { "Yayın" },
            &icons::CAST,
            if bcast_active { RibbonTone::Danger } else { RibbonTone::Normal },
            |_: &mut AppState| {},
            k,
        ).on_press(|st: &mut AppState, tx: &mut Tx| {
            if st.broadcast_active {
                st.toggle_broadcast();
                return;
            }
            tx.read_layout("act-broadcast", |st: &mut AppState, rect, _| {
                let [x, y, _, h] = rect.unwrap_or([80.0, 40.0, 0.0, 44.0]);
                st.open_broadcast_menu([x, y + h + 4.0]);
            });
        }))
        .child(ribbon_btn(
            "act-msg-modal",
            "Mesaj",
            &icons::MESSAGE,
            if s.message_modal_open { RibbonTone::Active } else { RibbonTone::Normal },
            AppState::open_message_modal,
            k,
        ))
        .child(theme.v_divider(26.0, 6.0))
        .child(ribbon_btn(
            "act-wake",
            "Aç (WoL)",
            &icons::BOLT,
            RibbonTone::Normal,
            |st: &mut AppState| st.request_power_confirm(PowerConfirmAction::Wake),
            k,
        ))
        .child(ribbon_btn(
            "act-reboot",
            "Yeniden",
            &icons::REFRESH,
            RibbonTone::Normal,
            |st: &mut AppState| st.request_power_confirm(PowerConfirmAction::Reboot),
            k,
        ))
        .child(ribbon_btn(
            "act-shutdown",
            "Kapat",
            &icons::POWER,
            RibbonTone::DangerOnPress,
            |st: &mut AppState| st.request_power_confirm(PowerConfirmAction::Shutdown),
            k,
        ))
        .child(theme.v_divider(26.0, 6.0))
        .child(ribbon_btn(
            "act-files",
            "Dosyalar",
            &icons::FOLDER,
            if s.files_modal_open { RibbonTone::Active } else { RibbonTone::Normal },
            AppState::toggle_files_modal,
            k,
        ))
        .child(el().grow(1.0))
        .child(summary)
        .child(theme.v_divider(26.0, 6.0))
        .child(
            row()
                .gap(2.0)
                .center_y()
                .child(ribbon_btn(
                    "act-wan",
                    if wan_blocked { "İnternet Kapalı" } else { "İnternet Açık" },
                    &icons::SHIELD,
                    if wan_blocked { RibbonTone::Danger } else { RibbonTone::Normal },
                    AppState::toggle_global_wan,
                    k,
                ))
                .child(ribbon_btn(
                    "act-usb",
                    if usb_blocked { "USB Kapalı" } else { "USB Açık" },
                    &icons::USB,
                    if usb_blocked { RibbonTone::Danger } else { RibbonTone::Normal },
                    AppState::toggle_global_usb,
                    k,
                )),
        )
}

fn pc_card(
    pc: &PcEntry,
    selected: bool,
    remote: Option<&model::RemoteSessionSummary>,
    card_w: f32,
    k: &Kit,
) -> El {
    let c = &k.c;
    let id = pc.id.clone();
    let dbl_id = pc.id.clone();
    let ctx_id = pc.id.clone();
    let is_alarm = pc.freeze == FreezeStatus::TamperedAlarm;
    let thumb_h = (card_w * (9.0 / 16.0)).round().max(68.0);
    let border_col = if is_alarm {
        c.danger.border
    } else if selected {
        c.border_focus
    } else {
        c.border_weak
    };

    let thumb = match pc.status {
        PcStatus::Locked => col()
            .w_full()
            .h(thumb_h)
            .center()
            .gap(4.0)
            .fill(oklch(0.18, 0.02, 255.0))
            .child(icon(&icons::LOCK, 22.0).color(Color::WHITE))
            .child(text("Kilitli").font(k.ty.small).color(oklch(0.80, 0.01, 255.0))),
        PcStatus::Offline => col()
            .w_full()
            .h(thumb_h)
            .center()
            .gap(4.0)
            .fill(oklch(0.24, 0.01, 255.0))
            .child(icon(&icons::POWER, 18.0).color(oklch(0.72, 0.01, 255.0)))
            .child(text("Kapalı").font(k.ty.small).color(oklch(0.72, 0.01, 255.0))),
        PcStatus::Online => {
            if let Some(img) = &pc.thumb {
                el().w_full().h(thumb_h).pixels(img.pixels())
            } else {
                col()
                    .w_full()
                    .h(thumb_h)
                    .padding(10.0)
                    .fill(oklch(0.32, 0.05, 235.0))
                    .child(
                        col()
                            .w_full()
                            .h_full()
                            .radius(4.0)
                            .fill(c.layer_01)
                            .border(1.0, c.border_weak)
                            .child(el().w_full().h(12.0).fill(oklch(0.55, 0.14, 235.0)))
                            .child(
                                col()
                                    .padding(8.0)
                                    .gap(4.0)
                                    .child(el().w(78.0).h(4.0).radius(2.0).fill(c.border_base))
                                    .child(el().w(50.0).h(4.0).radius(2.0).fill(c.border_weak)),
                            ),
                    )
            }
        }
    };

    // Tek öncelikli durum rozeti (kart başına en fazla 1 rozet)
    let primary_badge = if let Some(r) = remote {
        if r.stalled {
            Badge::new("Donmuş ⚠").variant(BadgeVariant::Danger).build(k)
        } else if r.control {
            Badge::new("Kontrol").variant(BadgeVariant::Danger).build(k)
        } else {
            Badge::new("İzleniyor").variant(BadgeVariant::Warning).build(k)
        }
    } else if pc.last_result.as_ref().is_some_and(|res| !res.ok) {
        Badge::new("Hata").variant(BadgeVariant::Danger).build(k)
    } else if let Some(u) = pc.update_status {
        let (lbl, var) = update_status_badge(u);
        Badge::new(lbl).variant(var).build(k)
    } else {
        match pc.freeze {
            FreezeStatus::Frozen => Badge::new("Donuk").variant(BadgeVariant::Subtle).build(k),
            FreezeStatus::TamperedAlarm => Badge::new("Alarm").variant(BadgeVariant::Danger).build(k),
            FreezeStatus::ThawedByTeacher => Badge::new("Çözük").variant(BadgeVariant::Neutral).build(k),
            FreezeStatus::UwfDisabled => Badge::new("UWF kapalı").variant(BadgeVariant::Neutral).build(k),
            FreezeStatus::UnsupportedPro => Badge::new("Pro").variant(BadgeVariant::Subtle).build(k),
        }
    };

    let status_dot_col = match pc.status {
        PcStatus::Online => c.success.fg,
        PcStatus::Locked => c.text_accent,
        PcStatus::Offline => c.text_faint,
    };

    let sub_line = if let Some(note) = &pc.alarm_note {
        text(note.clone()).font(k.ty.small_medium).color(c.danger.fg).truncate()
    } else if pc.status == PcStatus::Offline {
        text("Çevrimdışı").font(k.ty.small).color(c.text_faint).truncate()
    } else {
        text(pc.fg_app.clone()).font(k.ty.small).color(c.text_muted).truncate()
    };

    let body = col()
        .w_full()
        .px(10.0)
        .py(8.0)
        .gap(4.0)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .center_y()
                .child(select_box(&pc.id, selected, k))
                .child(el().size(7.0, 7.0).radius(4.0).fill(status_dot_col))
                .child(text(pc.id.clone()).font(k.ty.small_medium).color(c.text_base).truncate().grow(1.0).min_w(0.0))
                .child(primary_badge),
        )
        .child(sub_line.w_full());

    let card_motion = Spring::new(0.10, 0.0);
    col()
        .key(format!("pc-{}", pc.id))
        .w(card_w)
        .radius(k.radius.md)
        .clip_rounded(k.radius.md)
        .fill(if selected { c.layer_02 } else { c.layer_01 })
        .border(if selected || is_alarm { 2.0 } else { 1.0 }, border_col)
        .motion(card_motion)
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .label(format!("{} {}", pc.id, pc.account))
        .on_press(move |st: &mut AppState| st.focus_or_select_pc(id.clone()))
        .on_double_press(move |st: &mut AppState| {
            st.selected_id = dbl_id.clone();
            st.start_remote_for(&dbl_id, true);
        })
        .on_secondary_press(move |st: &mut AppState, p, _| {
            st.open_context_menu(ctx_id.clone(), [p.x, p.y]);
        })
        .on_drag(handle_marquee_drag)
        .child(thumb)
        .child(body)
}

fn filter_chip(s: &AppState, kind: FilterKind, label: &str, count: usize, k: &Kit) -> El {
    Button::new(format!("{label} ({count})"))
        .variant(if s.filter == kind { ButtonVariant::Contrast } else { ButtonVariant::Ghost })
        .control_size(ControlSize::Small)
        .on_press(move |st: &mut AppState| st.filter = kind)
        .build(k)
        .key(format!("filter-{kind:?}"))
}

const GRID_MIN_COLS: usize = 3;
const GRID_MAX_COLS: usize = 8;

fn monitor_view(s: &AppState, card_w: f32, k: &Kit) -> El {
    let c = &k.c;
    let indices = s.filtered_indices();
    match s.monitor_layout {
        MonitorLayout::Grid => {
            let mut grid = row().w_full().gap(12.0).flex_wrap();
            for idx in indices {
                let pc = &s.pcs[idx];
                let remote = s.remote_session_for(&pc.id);
                grid = grid.child(pc_card(pc, s.is_selected(&pc.id), remote, card_w, k));
            }
            grid
        }
        MonitorLayout::List => {
            let server_ver = env!("CARGO_PKG_VERSION");
            let header = row()
                .w_full()
                .px(12.0)
                .py(6.0)
                .gap(12.0)
                .center_y()
                .child(el().w(20.0))
                .child(el().w(180.0).child(section_label("BİLGİSAYAR", k)))
                .child(el().w(150.0).child(section_label("SÜRÜM", k)))
                .child(el().grow(1.0).min_w(0.0).child(section_label("ÖN PLAN", k)))
                .child(el().w(190.0).child(section_label("SİSTEM", k)))
                .child(el().w(78.0).child(section_label("RAM", k)));
            let mut tbl = col().w_full().max_w(1120.0).gap(2.0).child(header);
            for (row_i, idx) in indices.into_iter().enumerate() {
                let pc = &s.pcs[idx];
                let id = pc.id.clone();
                let dbl_id = pc.id.clone();
                let ctx_id = pc.id.clone();
                let sel = s.is_selected(&pc.id);
                let base_bg = if sel {
                    c.layer_02
                } else if row_i % 2 == 0 {
                    c.layer_01
                } else {
                    c.bg_base
                };
                let (ver_label, ver_color) = if pc.app_version.is_empty() {
                    ("—".to_owned(), c.text_faint)
                } else if pc.app_version == server_ver {
                    (format!("v{}", pc.app_version), c.success.fg)
                } else {
                    (format!("v{} (farklı)", pc.app_version), c.warning.fg)
                };
                tbl = tbl.child(
                    row()
                        .key(format!("row-{}", pc.id))
                        .w_full()
                        .px(12.0)
                        .py(8.0)
                        .gap(12.0)
                        .center_y()
                        .radius(k.radius.sm)
                        .fill(base_bg)
                        .hover_fill(c.layer_02)
                        .border(1.0, if sel { c.border_focus } else { c.border_weak })
                        .cursor(rune::Cursor::Pointer)
                        .on_press(move |st: &mut AppState| st.focus_or_select_pc(id.clone()))
                        .on_double_press(move |st: &mut AppState| {
                            st.selected_id = dbl_id.clone();
                            st.start_remote_for(&dbl_id, true);
                        })
                        .on_secondary_press(move |st: &mut AppState, p, _| {
                            st.open_context_menu(ctx_id.clone(), [p.x, p.y]);
                        })
                        .on_drag(handle_marquee_drag)
                        .child(el().w(20.0).child(select_box(&pc.id, sel, k)))
                        .child(el().w(180.0).child(text(pc.id.clone()).font(k.ty.small_medium).color(c.text_base).w_full().truncate()))
                        .child(el().w(150.0).child(text(ver_label).font(k.ty.small).color(ver_color).w_full().truncate()))
                        .child(el().grow(1.0).min_w(0.0).child(text(pc.fg_app.clone()).font(k.ty.small).color(c.text_base).w_full().truncate()))
                        .child(el().w(190.0).child(text(pc.os_label.clone()).font(k.ty.small).color(c.text_faint).w_full().truncate()))
                        .child(el().w(78.0).child(text(pc.ram_label.clone()).font(k.ty.small).color(c.text_faint))),
                );
            }
            tbl
        }
    }
}

fn compact_banner(
    key: impl Into<String>,
    bg: Color,
    border: Color,
    fg: Color,
    msg: impl Into<String>,
    action: Option<El>,
    k: &Kit,
) -> El {
    let key_str = key.into();
    let dismiss_key = key_str.clone();
    let close_btn = row()
        .key(format!("close-{key_str}"))
        .role("button")
        .label("Bildirimi kapat")
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .size(18.0, 18.0)
        .mt(-1.0)
        .mr(-3.0)
        .radius(4.0)
        .center()
        .hover_fill(k.c.hover)
        .on_press(move |st: &mut AppState| st.dismiss_banner(&dismiss_key))
        .child(icon(k.glyph.close, 12.0).color(fg));

    let mut card = col()
        .key(key_str)
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(8.0)
        .radius(k.radius.md)
        .fill(bg)
        .border(1.0, border)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_start()
                .child(text(msg.into()).font(k.ty.small_medium).color(fg).wrap().grow(1.0).min_w(0.0))
                .child(close_btn),
        );
    if let Some(act) = action {
        card = card.child(row().w_full().justify_end().child(act));
    }
    k.elevate(card, &k.elevation.overlay)
}

fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let dark = s.dark_override.unwrap_or_else(|| cx.system_dark());
    let theme = AppTheme::build(dark);
    let k = &theme.kit;
    let c = &k.c;
    let modal_open = s.settings_open
        || s.files_modal_open
        || s.message_modal_open
        || s.pending_power_confirm.is_some()
        || s.source_picker_visible()
        || s.release_notes.is_some();
    cx.caption_color(if modal_open {
        rune_kit_core::over(c.scrim, c.text_base)
    } else {
        c.text_base
    });
    #[cfg(windows)]
    remote_viewer::set_main_window_theme(theme.window_frame_colors(modal_open));
    let alarms = s.alarm_ids();

    let mut banners = col().w_full().gap(8.0);
    let mut has_banners = false;

    if !alarms.is_empty() && !s.is_banner_dismissed("alarm-banner") {
        has_banners = true;
        let fix_btn = Button::new("Hepsini yeniden dondur")
            .variant(ButtonVariant::Contrast)
            .control_size(ControlSize::Small)
            .on_press(AppState::refreeze_all_alarms)
            .build(k)
            .key("act-refreeze-all");
        banners = banners.child(
            compact_banner(
                "alarm-banner",
                c.danger.bg,
                c.danger.border,
                c.danger.fg,
                format!("{} PC'de dondurma izinsiz kapatıldı: {}", alarms.len(), alarms.join(", ")),
                Some(fix_btn),
                k,
            )
            .role("alert"),
        );
    }

    if let Some(mcp_desc) = &s.mcp_pending_approval
        && !s.is_banner_dismissed("mcp-banner")
    {
        has_banners = true;
        let approve_btn = Button::new("Onayla")
            .variant(ButtonVariant::Contrast)
            .control_size(ControlSize::Small)
            .on_press(|st: &mut AppState| st.decide_mcp_approval(true))
            .build(k)
            .key("mcp-approve");
        let deny_btn = Button::new("Reddet")
            .variant(ButtonVariant::Danger)
            .control_size(ControlSize::Small)
            .on_press(|st: &mut AppState| st.decide_mcp_approval(false))
            .build(k)
            .key("mcp-deny");
        banners = banners.child(compact_banner(
            "mcp-banner",
            c.warning.bg,
            c.warning.border,
            c.warning.fg,
            format!("MCP Onay Bekliyor (60 sn): {mcp_desc}"),
            Some(row().gap(6.0).child(approve_btn).child(deny_btn)),
            k,
        ));
    }

    if s.broadcast_active && !s.is_banner_dismissed("broadcast-banner") {
        has_banners = true;
        let stop_btn = Button::new("Yayını durdur")
            .variant(ButtonVariant::Danger)
            .control_size(ControlSize::Small)
            .on_press(AppState::toggle_broadcast)
            .build(k)
            .key("act-stop-broadcast");
        let own_source = s.broadcast_source_label.as_deref().unwrap_or("Ekranınız");
        let bcast_msg = if s.broadcast_frozen {
            "Yayın donduruldu: öğrenciler sabit kareyi görüyor · Devam etmek için Ctrl+Shift+F8".to_owned()
        } else if let Some(src) = &s.broadcast_source_host {
            format!("{src} ekranı diğer bilgisayarlara yayınlanıyor · 7445/udp, AES-256-GCM")
        } else if s.broadcast_targets.is_empty() {
            format!("{own_source} tüm sınıfa yayınlanıyor · Çok noktaya yayın (7445/udp, AES-256-GCM)")
        } else {
            format!(
                "{own_source} seçili {} PC'ye yayınlanıyor ({}) · 7445/udp, AES-256-GCM",
                s.broadcast_targets.len(),
                s.broadcast_targets.join(", ")
            )
        };
        banners = banners.child(compact_banner(
            "broadcast-banner",
            c.info.bg,
            c.info.border,
            c.info.fg,
            bcast_msg,
            Some(stop_btn),
            k,
        ));
    }

    for rs in &s.remote_sessions {
        if s.broadcast_active && s.broadcast_source_host.as_deref() == Some(rs.host_id.as_str()) {
            continue;
        }
        let bkey = format!("remote-banner-{}", rs.host_id);
        if s.is_banner_dismissed(&bkey) {
            continue;
        }
        has_banners = true;
        let hid_stop = rs.host_id.clone();
        let stop_btn = Button::new("Durdur")
            .variant(ButtonVariant::Danger)
            .control_size(ControlSize::Small)
            .on_press(move |st: &mut AppState| st.stop_remote_for(&hid_stop))
            .build(k)
            .key(format!("remote-stop-{}", rs.host_id));
        let (bg, bd, fg, title) = if rs.stalled {
            (
                c.warning.bg,
                c.warning.border,
                c.warning.fg,
                format!("{} — Görüntü donmuş (>10 sn — UAC veya güvenli masaüstü?)", rs.host_id),
            )
        } else if rs.control {
            (
                c.danger.bg,
                c.danger.border,
                c.danger.fg,
                format!("{} — Uzaktan kontrol etkin (fare/klavye bağlı)", rs.host_id),
            )
        } else {
            (
                c.info.bg,
                c.info.border,
                c.info.fg,
                format!("{} — Canlı izleme etkin", rs.host_id),
            )
        };
        banners = banners.child(compact_banner(
            format!("remote-banner-{}", rs.host_id),
            bg,
            bd,
            fg,
            title,
            Some(stop_btn),
            k,
        ));
    }

    if let Some(job) = &s.update_job
        && !s.is_banner_dismissed("update-banner")
    {
        has_banners = true;
        let finished = job.is_finished();
        let cancel_btn = Button::new(if finished { "Kapat" } else { "İptal et" })
            .variant(if finished { ButtonVariant::Neutral } else { ButtonVariant::Danger })
            .control_size(ControlSize::Small)
            .on_press(AppState::cancel_update_job)
            .build(k)
            .key("act-cancel-update");
        let (bg, bd, fg) = if job.failed_count() > 0 {
            (c.warning.bg, c.warning.border, c.warning.fg)
        } else {
            (c.info.bg, c.info.border, c.info.fg)
        };
        banners = banners.child(compact_banner(
            "update-banner",
            bg,
            bd,
            fg,
            format!(
                "Öğrenci PC'leri v{} {}: {}/{} güncel{}",
                job.version,
                if finished { "güncellemesi bitti" } else { "sürümüne güncelleniyor" },
                job.done_count(),
                job.hosts.len(),
                match job.failed_count() {
                    0 => String::new(),
                    n => format!(", {n} sorunlu"),
                }
            ),
            Some(cancel_btn),
            k,
        ));
    }

    if let Some(msg) = &s.status_banner {
        has_banners = true;
        banners = banners.child(compact_banner(
            "status-banner",
            c.info.bg,
            c.info.border,
            c.info.fg,
            msg.clone(),
            None,
            k,
        ));
    }

    let cols = s.grid_cols.clamp(GRID_MIN_COLS, GRID_MAX_COLS);
    let win_w = cx.window_width();
    let avail_w = (win_w - 34.0).max(360.0);
    let card_w = ((avail_w - 12.0 * (cols.saturating_sub(1) as f32)) / (cols as f32))
        .floor()
        .max(120.0);

    let active_page = monitor_view(s, card_w, k);

    let rss_mb = s.server_rss_mb;
    let online_cnt = s.pcs.iter().filter(|p| p.status != PcStatus::Offline).count();
    let locked_cnt = s.pcs.iter().filter(|p| p.status == PcStatus::Locked).count();
    let offline_cnt = s.pcs.iter().filter(|p| p.status == PcStatus::Offline).count();
    let settings_gear = {
        let active = s.settings_open;
        let bg = if active { c.layer_02 } else { Color::TRANSPARENT };
        let fg = if active { c.text_accent } else { c.text_muted };
        let btn = row()
            .key("nav-Settings")
            .role("button")
            .label("Ayarlar".to_owned())
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .size(26.0, 26.0)
            .center()
            .radius(k.radius.sm)
            .on_press(AppState::toggle_settings)
            .child(icon(&icons::SETTINGS, 15.0).color(fg));
        k.surface_state(btn, rune_kit_core::State::Rest, bg, c.hover, c.pressed, true)
    };
    let footer = row()
        .w_full()
        .h(38.0)
        .px(14.0)
        .gap(8.0)
        .center_y()
        .fill(c.bg_base)
        .child(settings_gear)
        .child(top_menu_divider(&theme));
    let footer = footer
        .child(filter_chip(s, FilterKind::All, "Tümü", s.pcs.len(), k))
        .child(filter_chip(s, FilterKind::Online, "Çevrimiçi", online_cnt, k))
        .child(filter_chip(s, FilterKind::Locked, "Kilitli", locked_cnt, k))
        .child(filter_chip(s, FilterKind::Offline, "Kapalı", offline_cnt, k))
        .child(filter_chip(s, FilterKind::Alarm, "Alarm", alarms.len(), k))
        .child(el().grow(1.0))
        .child(
            Button::new("Izgara")
                .variant(if s.monitor_layout == MonitorLayout::Grid { ButtonVariant::Contrast } else { ButtonVariant::Ghost })
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| st.monitor_layout = MonitorLayout::Grid)
                .build(k)
                .key("mode-grid"),
        )
        .child(
            Button::new("Liste")
                .variant(if s.monitor_layout == MonitorLayout::List { ButtonVariant::Contrast } else { ButtonVariant::Ghost })
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| st.monitor_layout = MonitorLayout::List)
                .build(k)
                .key("mode-list"),
        )
        .child(top_menu_divider(&theme))
        .child(text(format!("Bellek: {rss_mb} MB")).font(k.ty.small).color(c.text_faint));

    let page_stack = col().w_full().padding(16.0).gap(12.0).child(active_page);

    let page_scroll = col()
        .key("page-Monitor")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .on_drag(handle_marquee_drag)
        .child(page_stack);

    let show_size_bar = s.monitor_layout == MonitorLayout::Grid;
    let mut main_body = col().w_full().h_full().child(page_scroll);
    if show_size_bar {
        let size_bar = row()
            .key("grid-size-bar")
            .w_full()
            .h(32.0)
            .px(14.0)
            .gap(10.0)
            .center_y()
            .fill(c.bg_base)
            .child(el().grow(1.0))
            .child(text("Kart boyutu").font(k.ty.small).color(c.text_muted))
            .child(
                Slider::new("card-size-slider", (GRID_MAX_COLS - cols) as f32)
                    .range(0.0..=((GRID_MAX_COLS - GRID_MIN_COLS) as f32))
                    .step(1.0)
                    .keyboard_step(1.0)
                    .control_size(ControlSize::Small)
                    .width(140.0)
                    .label("Kart boyutu")
                    .hide_label()
                    .value_text(format!("{cols} sütun"))
                    .on_change(|st: &mut AppState, val, _| {
                        let zoom = val.round().clamp(0.0, (GRID_MAX_COLS - GRID_MIN_COLS) as f32) as usize;
                        let next_cols = GRID_MAX_COLS - zoom;
                        if st.grid_cols != next_cols {
                            st.grid_cols = next_cols;
                        }
                    })
                    .build(k)
                    .on_wheel(|st: &mut AppState, ev: rune::WheelEvent, _| {
                        let dir = if let Some(ticks) = ev.ticks {
                            ticks
                        } else if ev.dy.abs() >= ev.dx.abs() {
                            ev.dy
                        } else {
                            ev.dx
                        };
                        if dir.abs() < 0.01 {
                            return false;
                        }
                        if dir > 0.0 {
                            st.grid_cols = st.grid_cols.saturating_sub(1).max(GRID_MIN_COLS);
                        } else {
                            st.grid_cols = (st.grid_cols + 1).min(GRID_MAX_COLS);
                        }
                        true
                    }),
            )
            .child(
                row()
                    .w(58.0)
                    .justify_end()
                    .child(
                        text(format!("{cols} sütun"))
                            .font(k.ty.mono)
                            .color(c.text_faint),
                    ),
            );
        main_body = main_body
            .child(theme.h_divider("div-size-bar"))
            .child(size_bar);
    }
    let main_body = main_body
        .child(theme.h_divider("div-bot"))
        .child(footer.key("footer"));

    // Downloaded + verified release waiting: the only place it is announced (plan.md §8.1).
    let restart_btn = s.ready_update_version().map(|ver| {
        let label = if s.restart_pending {
            format!("ELab {ver} kuruluyor…")
        } else {
            format!("↻ ELab {ver} hazır — Yeniden başlat")
        };
        Button::new(label)
            .variant(ButtonVariant::Contrast)
            .control_size(ControlSize::Small)
            .on_press(AppState::restart_for_update)
            .build(k)
            .key("btn-restart-update")
    });
    let title_bar = theme.build_title_bar(
        "ELab — BT Lab 1",
        env!("CARGO_PKG_VERSION"),
        cx.chrome_insets(),
        restart_btn,
    );

    let app_shell = col()
        .key("app-shell")
        .w_full()
        .h_full()
        .fill(c.bg_base)
        .child(title_bar)
        .child(theme.h_divider("div-title-bar"))
        .child(build_ribbon_bar(s, &theme))
        .child(theme.h_divider("div-ribbon"))
        .child(main_body.grow(1.0).min_h(0.0));

    let mut overlays = Vec::new();
    if has_banners {
        let toast_bottom = if show_size_bar { 82.0 } else { 50.0 };
        overlays.push(
            banners
                .key("toast-stack")
                .w(360.0)
                .pin(None, None, Some(16.0), Some(toast_bottom)),
        );
    }
    if let Some(m) = &s.marquee
        && m.active
    {
        let [rx, ry, rw, rh] = m.rect();
        if rw > 1.0 && rh > 1.0 {
            let accent = oklch(0.60, 0.16, 250.0);
            overlays.push(
                el().key("marquee-box")
                    .absolute(rx, ry)
                    .size(rw, rh)
                    .radius(3.0)
                    .fill(accent.alpha(0.18))
                    .border(1.5, accent)
                    .a11y_hidden(),
            );
        }
    }
    let msg_body = if s.message_modal_open {
        let sel_btn_lbl = if s.selected_count() > 1 {
            format!("Seçililere gönder ({} PC)", s.selected_count())
        } else if s.selected_id.trim().is_empty() {
            "Seçiliye gönder (PC seçilmedi)".into()
        } else {
            format!("Seçiliye gönder ({})", s.selected_id)
        };
        col()
            .w_full()
            .gap(12.0)
            .child(
                TextInput::new(&s.message_edit)
                    .text_style(k.ty.small)
                    .label("Öğrenciye mesaj")
                    .placeholder("ör. Sınav 5 dk sonra bitiyor")
                    .width(None)
                    .clear_button()
                    .on_edit(|st: &mut AppState| &mut st.message_edit)
                    .build(k)
                    .key("inp-quick-msg"),
            )
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .child(
                        Button::new(sel_btn_lbl)
                            .icon(&icons::MESSAGE)
                            .variant(ButtonVariant::Contrast)
                            .control_size(ControlSize::Small)
                            .on_press(|st: &mut AppState| {
                                st.send_message(false);
                                st.close_message_modal();
                            })
                            .build(k)
                            .grow(1.0)
                            .key("btn-msg-selected"),
                    )
                    .child(
                        Button::new("Tüm sınıfa gönder")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(|st: &mut AppState| {
                                st.send_message(true);
                                st.close_message_modal();
                            })
                            .build(k)
                            .grow(1.0)
                            .key("btn-msg-all"),
                    ),
            )
    } else {
        el()
    };
    Dialog::new("message-modal", "Hızlı Mesaj (30 sn)")
        .description("Öğrenci ekranında 30 saniye boyunca görünecek kısa duyuru mesajı gönderin.")
        .open(s.message_modal_open)
        .width(460.0)
        .fit()
        .body_padded(true)
        .close_label("Kapat")
        .focus_return("act-msg-modal")
        .on_close(AppState::close_message_modal)
        .child(msg_body)
        .build(k, &mut overlays);

    let (pwr_title, pwr_desc, pwr_confirm_lbl, pwr_variant, pwr_focus_ret) =
        if let Some(pending) = &s.pending_power_confirm {
            let preview = if pending.targets.len() <= 5 {
                pending.targets.join(", ")
            } else {
                format!("{} +{} daha", pending.targets[..5].join(", "), pending.targets.len() - 5)
            };
            let target_phrase = if pending.targets.len() == 1 {
                format!("{} bilgisayarı", pending.targets[0])
            } else {
                format!("{} bilgisayar ({preview})", pending.targets.len())
            };
            match pending.action {
                PowerConfirmAction::Wake => (
                    "Bilgisayarları Aç (WoL)",
                    format!("{target_phrase} Wake-on-LAN ile açılacak. Emin misiniz?"),
                    "Evet, Aç",
                    ButtonVariant::Contrast,
                    "act-wake",
                ),
                PowerConfirmAction::Reboot => (
                    "Yeniden Başlatmayı Onayla",
                    format!("{target_phrase} yeniden başlatılacak. Kaydedilmemiş çalışmalar kaybolabilir. Emin misiniz?"),
                    "Evet, Yeniden Başlat",
                    ButtonVariant::Contrast,
                    "act-reboot",
                ),
                PowerConfirmAction::Shutdown => (
                    "Kapatmayı Onayla",
                    format!("{target_phrase} kapatılacak. Kaydedilmemiş çalışmalar kaybolabilir. Emin misiniz?"),
                    "Evet, Kapat",
                    ButtonVariant::Danger,
                    "act-shutdown",
                ),
            }
        } else {
            ("", String::new(), "Onayla", ButtonVariant::Contrast, "act-shutdown")
        };
    let pwr_body = if s.pending_power_confirm.is_some() {
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(
                Button::new("İptal")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(AppState::cancel_power_confirm)
                    .build(k)
                    .key("btn-power-cancel"),
            )
            .child(
                Button::new(pwr_confirm_lbl)
                    .variant(pwr_variant)
                    .control_size(ControlSize::Small)
                    .on_press(AppState::execute_power_confirm)
                    .build(k)
                    .key("btn-power-confirm"),
            )
    } else {
        el()
    };
    Dialog::new("power-confirm-modal", pwr_title)
        .description(pwr_desc)
        .open(s.pending_power_confirm.is_some())
        .width(440.0)
        .fit()
        .body_padded(true)
        .close_label("İptal")
        .focus_return(pwr_focus_ret)
        .on_close(AppState::cancel_power_confirm)
        .child(pwr_body)
        .build(k, &mut overlays);

    if s.files_modal_open {
        let panel = k.elevate(
            file_manager::files_view(s, dark, k).token_motion(k.motion.overlay),
            &k.elevation.overlay,
        );
        rune_kit_core::headless::Dialog::new("files-modal")
            .open(true)
            .modal(true)
            .role("dialog")
            .click_outside(true)
            .label("Dosyalar")
            .focus_return("act-files")
            .on_close(AppState::close_files_modal)
            .scrim(el().fill(k.c.scrim).token_motion(k.motion.overlay))
            .layer_box(col().padding(24.0).center())
            .content(panel)
            .build(&mut overlays);
    }

    if s.settings_open {
        let panel = k.elevate(
            settings_view(s, dark, k).token_motion(k.motion.overlay),
            &k.elevation.overlay,
        );
        rune_kit_core::headless::Dialog::new("settings-modal")
            .open(true)
            .modal(true)
            .role("dialog")
            .click_outside(true)
            .label("Ayarlar")
            .focus_return("nav-Settings")
            .on_close(AppState::close_settings)
            .scrim(el().fill(k.c.scrim).token_motion(k.motion.overlay))
            .layer_box(col().padding(24.0).center())
            .content(panel)
            .build(&mut overlays);
    }

    source_picker_dialog(s, k, &mut overlays);
    release_notes::dialog(s, k, &mut overlays);

    if let Some(pos) = s.broadcast_menu {
        let (backdrop, menu) = broadcast_menu(pos, cx.window_width(), cx.window_height(), k);
        overlays.push(backdrop);
        overlays.push(menu);
    }

    if let Some((ctx_host, [mx, my])) = &s.context_menu {
        let menu_w = 220.0;
        let menu_h = 84.0;
        let win_w = cx.window_width();
        let win_h = cx.window_height();
        let left = mx.clamp(8.0, (win_w - menu_w - 8.0).max(8.0));
        let top = my.clamp(8.0, (win_h - menu_h - 8.0).max(8.0));
        let is_src = s.broadcast_active && s.broadcast_source_host.as_deref() == Some(ctx_host.as_str());
        let bcast_host = ctx_host.clone();
        let item_label = if is_src { "Yayını durdur" } else { "Bu öğrenciyi yayınla" };
        let item_fg = if is_src { c.danger.fg } else { c.text_base };

        let backdrop = el()
            .key("ctx-menu-backdrop")
            .absolute(0.0, 0.0)
            .size(win_w, win_h)
            .on_press(AppState::close_context_menu)
            .on_secondary_press(|st: &mut AppState, _, _| st.close_context_menu())
            .a11y_hidden();

        let menu_item = row()
            .key("ctx-broadcast-student")
            .role("menuitem")
            .label(item_label.to_owned())
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .w_full()
            .h(32.0)
            .px(10.0)
            .gap(8.0)
            .center_y()
            .radius(k.radius.sm)
            .hover_fill(c.hover)
            .on_press(move |st: &mut AppState| st.broadcast_student_host(bcast_host.clone()))
            .child(icon(&icons::MONITOR, 14.0).color(item_fg))
            .child(text(item_label).font(k.ty.small_medium).color(item_fg));

        let menu_bg = c.bg_base.alpha(1.0);
        let menu = col()
            .key("pc-context-menu")
            .role("menu")
            .absolute(left, top)
            .w(menu_w)
            .padding(6.0)
            .gap(4.0)
            .radius(k.radius.md)
            .fill(menu_bg)
            .border(1.0, c.border_base)
            .child(
                row()
                    .w_full()
                    .px(10.0)
                    .py(4.0)
                    .child(text(ctx_host.clone()).font(k.ty.small).color(c.text_faint).truncate()),
            )
            .child(Divider::horizontal().build(k))
            .child(menu_item);

        overlays.push(backdrop);
        overlays.push(k.elevate(menu, &k.elevation.overlay));
    }

    root(app_shell, overlays)
}

/// Three-option menu under the ribbon's "Yayın" button.
fn broadcast_menu([x, y]: [f32; 2], win_w: f32, win_h: f32, k: &Kit) -> (El, El) {
    let c = &k.c;
    let menu_w = 270.0;
    let menu_h = 156.0;
    let backdrop = el()
        .key("broadcast-menu-backdrop")
        .absolute(0.0, 0.0)
        .size(win_w, win_h)
        .on_press(AppState::close_broadcast_menu)
        .on_secondary_press(|st: &mut AppState, _, _| st.close_broadcast_menu())
        .a11y_hidden();
    let item = |key: &'static str, ic: &'static rune::Icon, title: &'static str, desc: &'static str| {
        row()
            .key(key)
            .role("menuitem")
            .label(title.to_owned())
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .w_full()
            .h(46.0)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(k.radius.sm)
            .hover_fill(c.hover)
            .child(icon(ic, 16.0).color(c.text_base))
            .child(
                col()
                    .gap(1.0)
                    .child(text(title).font(k.ty.small_medium).color(c.text_base))
                    .child(text(desc).font(k.ty.small).color(c.text_muted)),
            )
    };
    let menu = col()
        .key("broadcast-menu")
        .role("menu")
        .absolute(
            x.clamp(8.0, (win_w - menu_w - 8.0).max(8.0)),
            y.clamp(8.0, (win_h - menu_h - 8.0).max(8.0)),
        )
        .w(menu_w)
        .padding(6.0)
        .gap(2.0)
        .radius(k.radius.md)
        .fill(c.bg_base.alpha(1.0))
        .border(1.0, c.border_base)
        .child(
            item("bcast-primary", &icons::CAST, "Yayınla", "Ana ekranı hemen paylaşır")
                .on_press(AppState::broadcast_primary),
        )
        .child(
            item("bcast-window", &icons::WINDOW, "Uygulamayı göster", "Yalnız seçilen pencere görünür")
                .on_press(|st: &mut AppState| st.open_source_picker(SourceKind::Window)),
        )
        .child(
            item("bcast-monitor", &icons::MONITOR, "Ekranı göster", "Birden çok ekran varsa sorar")
                .on_press(|st: &mut AppState| st.open_source_picker(SourceKind::Monitor)),
        );
    (backdrop, k.elevate(menu, &k.elevation.overlay))
}

fn source_card(index: usize, item: &model::SourceChoice, kind: SourceKind, k: &Kit) -> El {
    let c = &k.c;
    let target = item.target.clone();
    let label = match kind {
        SourceKind::Monitor => item.title.clone(),
        SourceKind::Window => format!("\"{}\" penceresi", item.title),
    };
    let ic = match kind {
        SourceKind::Monitor => &icons::MONITOR,
        SourceKind::Window => &icons::WINDOW,
    };
    let preview = match &item.preview {
        Some(px) => el().w_full().h(SOURCE_THUMB_H).pixels_fit(px, rune::SurfaceFit::Fit),
        None => col()
            .w_full()
            .h(SOURCE_THUMB_H)
            .center()
            .gap(4.0)
            .child(icon(ic, 22.0).color(c.text_faint))
            .child(text("Önizleme yok").font(k.ty.small).color(c.text_faint)),
    };
    col()
        .key(format!("source-{index}"))
        .role("button")
        .label(item.title.clone())
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .w(SOURCE_CARD_W)
        .padding(8.0)
        .gap(6.0)
        .radius(k.radius.md)
        .border(1.0, c.border_base)
        .hover_fill(c.hover)
        .on_press(move |st: &mut AppState| st.broadcast_source(target.clone(), label.clone()))
        .child(preview.radius(4.0).fill(c.layer_02))
        .child(text(item.title.clone()).font(k.ty.small_medium).color(c.text_base).truncate().w_full())
        .child(text(item.subtitle.clone()).font(k.ty.small).color(c.text_muted).truncate().w_full())
}

const SOURCE_CARD_W: f32 = 226.0;
const SOURCE_THUMB_H: f32 = 118.0;

fn source_picker_dialog(s: &AppState, k: &Kit, overlays: &mut Vec<El>) {
    let kind = s.source_picker.as_ref().map_or(SourceKind::Monitor, |p| p.kind);
    let (title, desc) = match kind {
        SourceKind::Monitor => ("Hangi ekran gösterilsin?", "Seçtiğiniz ekran öğrencilere hemen yayınlanır."),
        SourceKind::Window => (
            "Hangi uygulama gösterilsin?",
            "Öğrenciler yalnız seçtiğiniz pencereyi görür; pencere kapanırsa yayın durur.",
        ),
    };
    let note = |msg: &'static str| {
        col()
            .w_full()
            .h(140.0)
            .center()
            .child(text(msg).font(k.ty.small_medium).color(k.c.text_muted))
    };
    let body = match &s.source_picker {
        None => el(),
        Some(p) if p.loading => note("Açık pencereler alınıyor…"),
        Some(p) if p.items.is_empty() => note("Gösterilebilecek açık pencere yok."),
        Some(p) => {
            let mut grid = row().w_full().gap(10.0).flex_wrap();
            for (i, item) in p.items.iter().enumerate() {
                grid = grid.child(source_card(i, item, kind, k));
            }
            let rows = p.items.len().div_ceil(3) as f32;
            col()
                .w_full()
                .h((rows * 188.0).min(430.0))
                .scroll(ScrollSpec { stick_bottom: false })
                .child(grid)
        }
    };
    Dialog::new("source-picker", title)
        .description(desc)
        .open(s.source_picker_visible())
        .width(760.0)
        .fit()
        .body_padded(true)
        .close_label("İptal")
        .focus_return("act-broadcast")
        .on_close(AppState::close_source_picker)
        .child(body)
        .build(k, overlays);
}

fn on_key(s: &mut AppState, ev: &KeyEvent, _: &mut Tx) -> bool {
    if s.broadcast_menu.is_some() && ev.key == rune::Key::Escape {
        s.close_broadcast_menu();
        return true;
    }
    if ev.is_command(',') {
        s.toggle_settings();
        return true;
    }
    false
}

const IBM_PLEX_MONO_TTF: &[u8] = include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf");

/// Prevents running two `ELab.exe` instances (e.g. installed + local `target/release`) that would
/// fight over `7443/tcp` and leave clients attached to the stale instance.
#[cfg(windows)]
#[allow(unsafe_code)]
mod single_instance {
    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};
    use windows::core::w;

    pub struct SingleInstanceGuard(HANDLE);

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    pub fn acquire() -> Option<SingleInstanceGuard> {
        unsafe {
            let handle = match CreateMutexW(None, false, w!("Local\\ELabServerSingleInstance")) {
                Ok(h) => h,
                Err(_) => return None,
            };
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                MessageBoxW(
                    None,
                    w!("ELab zaten çalışıyor. Sistem tepsisindeki ELab simgesini kullanın."),
                    w!("ELab"),
                    MB_OK | MB_ICONINFORMATION,
                );
                return None;
            }
            Some(SingleInstanceGuard(handle))
        }
    }
}

/// Debug builds started with `ELAB_DEMO=1` show a made-up class and never open a port, a file of
/// the real server or the tray: this is how the window is looked at on a developer PC.
fn is_demo() -> bool {
    cfg!(debug_assertions) && std::env::var_os("ELAB_DEMO").is_some()
}

fn main() {
    let demo = is_demo();
    #[cfg(windows)]
    let _single_instance = if demo {
        None
    } else {
        match single_instance::acquire() {
            Some(g) => Some(g),
            None => return,
        }
    };

    rune::text::add_static_font(IBM_PLEX_MONO_TTF);
    rune::text::set_language(Some("tr"));

    #[cfg(debug_assertions)]
    let initial: fn() -> AppState = if demo { AppState::sample_lab } else { AppState::live_initial };
    #[cfg(not(debug_assertions))]
    let initial: fn() -> AppState = AppState::live_initial;

    let app = rune::App::new(AppSpec {
        families: ("Inter", "IBM Plex Mono"),
        on_key: Some(on_key),
        scenes: &[
            ("freeze", |s: &mut AppState| s.open_settings_tab(SettingsTab::Freeze)),
            ("restrictions", |s: &mut AppState| s.open_settings_tab(SettingsTab::Restrictions)),
            ("files", |s: &mut AppState| s.open_files_modal()),
            ("enroll", |s: &mut AppState| s.open_settings_tab(SettingsTab::Enroll)),
            ("settings", |s: &mut AppState| s.settings_open = true),
        ],
        ..AppSpec::new("ELab — BT Lab 1", (1280.0, 760.0), initial, view)
    })
    .titlebar(rune::Titlebar::new(theme::TITLEBAR_HEIGHT));
    if demo {
        app.run();
        return;
    }
    let app = app
        .global_shortcut("ctrl+shift+f8", |s: &mut AppState, _| s.toggle_broadcast_freeze())
        .keep_running();

    let handle = app.handle();
    remote_viewer::install_main_window_icon_watcher();
    let live_bridge = bridge::start_live_backend(handle.clone());
    let bridge_for_ui = live_bridge.clone();
    handle.update(move |s, _| s.bridge = Some(bridge_for_ui));
    let _tray = bridge::spawn_system_tray(handle, live_bridge);

    app.run();
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Runtime};

    fn headless_rt() -> Runtime<AppState> {
        let env = Env { system_dark: true, scale: 1.0 };
        let mut rt = Runtime::new(AppState::sample_lab(), view, (1280.0, 760.0), env);
        rt.frame(0.0);
        rt
    }

    fn click(rt: &mut Runtime<AppState>, key: &str) {
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("element not found: {key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    }

    #[test]
    fn renders_shell_with_alarm_mcp_and_15_pcs() {
        let rt = headless_rt();
        assert!(rt.find("title-bar").is_some());
        assert!(rt.find("ribbon-bar").is_some());
        assert!(rt.find("selected-pc-summary").is_some());
        assert!(rt.find("settings-modal-dialog").is_none());
        assert!(rt.find("alarm-banner").is_some());
        assert!(rt.find("mcp-banner").is_some());
        assert!(rt.find("pc-PC-01").is_some());
        assert!(rt.find("pc-PC-04").is_some());
    }

    #[test]
    fn lock_and_broadcast_controls_update_state() {
        let mut rt = headless_rt();
        click(&mut rt, "act-lock");
        assert_eq!(rt.state.selected_pc().unwrap().status, PcStatus::Locked);
        open_broadcast_menu(&mut rt);
        assert!(!rt.state.broadcast_active);
        click(&mut rt, "bcast-primary");
        assert!(rt.state.broadcast_active);
        assert!(rt.state.broadcast_menu.is_none());
        assert!(rt.find("broadcast-banner").is_some());
        click(&mut rt, "act-stop-broadcast");
        assert!(!rt.state.broadcast_active);
    }

    fn open_broadcast_menu(rt: &mut Runtime<AppState>) {
        click(rt, "act-broadcast");
        rt.frame(2.0 / 60.0);
        for key in ["bcast-primary", "bcast-window", "bcast-monitor"] {
            assert!(rt.find(key).is_some(), "{key}");
        }
    }

    fn monitor_choice(n: usize) -> model::SourceChoice {
        model::SourceChoice {
            target: source_capture::CaptureTarget::Monitor { device: format!("DISPLAY{n}") },
            title: format!("Ekran {n}"),
            subtitle: "1920×1080".into(),
            preview: None,
        }
    }

    fn picker(kind: SourceKind) -> Option<model::SourcePicker> {
        Some(model::SourcePicker { kind, loading: true, items: Vec::new() })
    }

    #[test]
    fn ribbon_button_stops_without_menu_while_broadcasting() {
        let mut rt = headless_rt();
        open_broadcast_menu(&mut rt);
        click(&mut rt, "bcast-primary");
        click(&mut rt, "act-broadcast");
        rt.frame(2.0 / 60.0);
        assert!(!rt.state.broadcast_active);
        assert!(rt.state.broadcast_menu.is_none());
    }

    #[test]
    fn new_broadcast_always_starts_live() {
        let mut state = AppState::sample_lab();
        state.broadcast_primary();
        state.broadcast_frozen = true;
        state.toggle_broadcast();
        assert!(!state.broadcast_frozen);
        state.broadcast_frozen = true;
        state.broadcast_primary();
        assert!(state.broadcast_active && !state.broadcast_frozen);
    }

    #[test]
    fn single_monitor_starts_without_asking_and_two_open_the_picker() {
        let mut rt = headless_rt();
        rt.state.source_picker = picker(SourceKind::Monitor);
        rt.state.sources_loaded(SourceKind::Monitor, vec![monitor_choice(1)]);
        assert!(rt.state.source_picker.is_none());
        assert!(rt.state.broadcast_active);
        rt.state.toggle_broadcast();

        rt.state.source_picker = picker(SourceKind::Monitor);
        assert!(!rt.state.source_picker_visible());
        rt.state.sources_loaded(SourceKind::Monitor, vec![monitor_choice(1), monitor_choice(2)]);
        assert!(!rt.state.broadcast_active);
        rt.invalidate();
        rt.frame(1.0);
        rt.frame(2.0);
        click(&mut rt, "source-1");
        assert!(rt.state.broadcast_active);
        assert_eq!(rt.state.broadcast_source_label.as_deref(), Some("Ekran 2"));
        assert!(rt.state.source_picker.is_none());
    }

    #[test]
    fn cancelled_picker_ignores_late_source_list() {
        let mut state = AppState::sample_lab();
        state.sources_loaded(SourceKind::Monitor, vec![monitor_choice(1)]);
        assert!(!state.broadcast_active);
    }

    #[test]
    fn mcp_approval_refreezes_and_clears_banners() {
        let mut rt = headless_rt();
        click(&mut rt, "mcp-approve");
        assert!(rt.state.mcp_pending_approval.is_none());
        assert!(rt.state.alarm_ids().is_empty());
        assert!(rt.find("alarm-banner").is_none());
    }

    #[test]
    fn restrictions_files_enroll_and_settings_modal_work_headlessly() {
        let mut rt = headless_rt();
        click(&mut rt, "act-files");
        assert!(rt.state.files_modal_open);
        assert!(rt.find("files-modal-dialog").is_some());
        // Settles the opening animation first: the targets are too small to hit while they move.
        rt.click("fm-pc-PC-02");
        assert!(!rt.state.files_targets().contains(&"PC-02".to_owned()));
        assert!(rt.find("fm-place-Belgeler").is_some());
        rt.state.files.local.path = r"D:\Ders".into();
        rt.state.files.local.entries = [("Sınav", true), ("a.txt", false)]
            .map(|(name, is_dir)| elab_proto::messages::FxEntry { name: name.into(), is_dir, size: 1, modified: 0 })
            .into();
        rt.click("fm-tick-l-a.txt");
        assert_eq!(rt.state.files.basket.len(), 1);
        rt.click("fm-tick-all-l");
        assert_eq!(rt.state.files.basket.len(), 2);
        rt.click("fm-basket-clear");
        assert!(rt.state.files.basket.is_empty());
        rt.click("fm-dir-other");
        assert!(rt.find("fm-class-dir").is_some());
        rt.click("fm-dir-Belgeler");
        assert!(rt.find("fm-class-dir").is_none(), "a picked folder is not shown twice");
        rt.click("fm-mode-Collect");
        assert!(rt.find("fm-places").is_none(), "nothing to pick on the teacher PC while collecting");
        rt.click("fm-by-student");
        assert!(rt.state.files.by_student_folder);
        rt.click("fm-out-dir-pick");
        assert!(rt.file_dialog().is_some_and(|(kind, _)| kind == rune::FileDialogKind::Folder));
        rt.resolve_file_dialog(Some(r"D:\Sınav".into())).unwrap();
        rt.frame(3.0);
        assert_eq!(rt.state.files.out_dir.as_deref(), Some(r"D:\Sınav"));
        rt.click("fm-out-dir-pick");
        rt.resolve_file_dialog(Some(r"C:\Windows\Temp".into())).unwrap();
        rt.frame(4.0);
        assert_eq!(rt.state.files.out_dir.as_deref(), Some(r"D:\Sınav"), "a refused folder keeps the old one");
        assert!(rt.state.files.notice.as_ref().is_some_and(|(ok, _)| !ok));
        rt.click("fm-out-dir-default");
        assert!(rt.state.files.out_dir.is_none());
        click(&mut rt, "btn-close-files");
        assert!(!rt.state.files_modal_open);

        // Ayarlar alt çubuktan ana ekranı değiştirmeden sekmeli modal olarak açılır;
        // Kısıtlamalar ilk açılışta aktif sekmedir.
        click(&mut rt, "nav-Settings");
        assert!(rt.state.settings_open);
        assert_eq!(rt.state.settings_tab, SettingsTab::Restrictions);
        assert!(rt.find("settings-modal-dialog").is_some());
        let before = rt.state.blocked_sites.len();
        click(&mut rt, "del-site-0");
        assert_eq!(rt.state.blocked_sites.len(), before - 1);

        click(&mut rt, "st-tab-General");
        assert_eq!(rt.state.settings_tab, SettingsTab::General);
        click(&mut rt, "sw-mcp-shot");
        assert!(rt.state.mcp_screenshot_enabled);

        // Kayıt & Kaldırma sekmesi Ayarlar modalı içinde çalışır
        click(&mut rt, "st-tab-Enroll");
        assert_eq!(rt.state.settings_tab, SettingsTab::Enroll);
        click(&mut rt, "btn-toggle-enroll");
        assert!(!rt.state.enroll_open);

        click(&mut rt, "btn-close-settings");
        assert!(!rt.state.settings_open);
        assert!(rt.find("settings-modal-dialog").is_none());
    }

    #[test]
    fn update_card_shows_progress_problems_and_retry() {
        use elab_update::HostUpdateStatus as U;
        let host = |id: &str, status, sending_percent, message: &str| model::UpdateHostItem {
            host_id: id.into(),
            status,
            message: message.into(),
            woken_by_wol: false,
            sending_percent,
            minutes: 2,
        };
        let sending = host("PC-01", U::Gonderildi, Some(42), "");
        assert_eq!(sending.status_text(), "Paket gönderiliyor · %42");
        assert_eq!(host("PC-01", U::Gonderildi, None, "").status_text(), "Kuruluyor · 2 dk");
        let failed = host("PC-03", U::Hata, None, "disk dolu");
        assert_eq!(failed.status_text(), "Güncellenemedi: disk dolu");

        let mut state = AppState::sample_lab();
        state.settings_open = true;
        state.settings_tab = SettingsTab::Maintenance;
        state.update_job = Some(model::UpdateJobSummary {
            version: "0.2.0".into(),
            package_kb: 4952,
            hosts: vec![sending, host("PC-02", U::Guncel, None, ""), failed],
        });
        let env = Env { system_dark: true, scale: 1.0 };
        let mut rt = Runtime::new(state, view, (1280.0, 760.0), env);
        rt.frame(0.0);
        assert!(rt.find("upd-PC-01").is_some());
        assert!(rt.find("upd-PC-02").is_none(), "finished PCs share one line");
        assert!(rt.find("btn-retry-update").is_none(), "no retry while a PC is still updating");

        rt.state.update_job.as_mut().unwrap().hosts.remove(0);
        rt.invalidate();
        rt.frame(1.0);
        assert!(rt.find("btn-retry-update").is_some());
        rt.click("btn-cancel-update");
        assert!(rt.state.update_job.is_none());
    }

    fn release(version: &str, entry: &str) -> elab_update::changelog::Release {
        let text = format!("## [{version}] - 2026-12-23\n### Eklendi\n- {entry}\n### Çıkarıldı\n- Eski ekran.");
        elab_update::changelog::parse(&text).unwrap().releases.remove(0)
    }

    #[test]
    fn release_notes_open_after_an_update_and_close_for_good() {
        let mut rt = headless_rt();
        rt.state.show_release_notes_after_update(Vec::new());
        assert!(rt.state.release_notes.is_none(), "nothing new");

        let skipped = vec![release("0.2.0", "Yeni pencere."), release("0.1.9", "Yeni düğme.")];
        rt.state.show_release_notes_after_update(skipped);
        rt.invalidate();
        rt.frame(1.0);
        assert!(rt.find("release-notes-dialog").is_some());
        click(&mut rt, "btn-release-notes-ok");
        assert!(rt.state.release_notes.is_none());
        assert!(!rt.state.settings_open);
    }

    #[test]
    fn long_release_notes_scroll_and_keep_the_button_in_the_window() {
        let mut rt = headless_rt();
        let many: Vec<_> = (1..60).rev().map(|n| release(&format!("0.1.{n}"), "Yeni bir özellik.")).collect();
        rt.state.show_release_notes_after_update(many);
        rt.invalidate();
        rt.frame(1.0);
        rt.frame(2.0);
        let (_, y) = rt.find("btn-release-notes-ok").unwrap();
        assert!(y < 760.0, "{y}");
        click(&mut rt, "btn-release-notes-ok");
        assert!(rt.state.release_notes.is_none());
    }

    #[test]
    fn release_notes_button_returns_to_settings() {
        let mut rt = headless_rt();
        rt.state.open_settings_tab(SettingsTab::Maintenance);
        rt.invalidate();
        rt.frame(1.0);
        rt.state.open_release_notes();
        rt.invalidate();
        rt.frame(2.0);
        assert!(!rt.state.settings_open);
        assert!(rt.find("release-notes-dialog").is_some());
        rt.state.close_release_notes();
        assert!(rt.state.settings_open);
    }

    #[test]
    fn ribbon_surfaces_last_client_command_error() {
        let mut state = AppState::sample_lab();
        // Hata rozeti yalnız tekli seçimde görünür; sample_lab tüm çevrimiçi PC'leri seçer.
        state.select_only_pc("PC-01".into());
        state.pcs[0].last_result = Some(elab_server_core::hub::LastCommandResult {
            request_id: "req-err-1".into(),
            action: "freeze_setup".into(),
            ok: false,
            message: "UWF etkinleştirilemedi".into(),
            at_unix: 1_700_000_123,
        });
        let env = Env { system_dark: true, scale: 1.0 };
        let mut rt = Runtime::new(state, view, (1280.0, 760.0), env);
        rt.frame(0.0);
        assert!(rt.find("selected-pc-error").is_some());
    }

    #[test]
    fn remote_control_controls_and_stalled_banner_render_cleanly() {
        let mut rt = headless_rt();
        rt.state.select_only_pc("PC-01".into());
        // Handler dışı durum değişikliği görünümü ancak invalidate() ile yeniden kurar.
        rt.invalidate();
        rt.frame(0.0);
        // Removed toolbar button must stay absent; double-click launches Control directly.
        assert!(rt.find("act-remote-control").is_none());

        rt.state.start_remote_for("PC-01", true);
        rt.invalidate();
        rt.frame(0.0);
        assert_eq!(rt.state.remote_sessions.len(), 1);
        assert!(rt.state.remote_sessions[0].control);
        assert!(rt.find("remote-banner-PC-01").is_some());
        assert!(rt.find("remote-toggle-PC-01").is_none());

        // Stalled state keeps banner visible with Stop button
        rt.state.remote_sessions[0].stalled = true;
        rt.invalidate();
        rt.frame(0.0);
        assert!(rt.find("remote-banner-PC-01").is_some());

        // Stop removes session and banner
        click(&mut rt, "remote-stop-PC-01");
        assert!(rt.state.remote_sessions.is_empty());
        assert!(rt.find("remote-banner-PC-01").is_none());
    }

    #[test]
    fn multi_select_locks_and_broadcasts_only_chosen_pcs() {
        let mut rt = headless_rt();
        // İlk açılışta Çevrimiçi sekmesi ve tüm çevrimiçi PC'ler (14) seçili gelir
        assert_eq!(rt.state.filter, FilterKind::Online);
        assert_eq!(rt.state.selected_count(), 14);
        assert!(!rt.state.is_selected("PC-09"));

        // Karta tıklamak diğer seçimleri silmez
        click(&mut rt, "pc-PC-01");
        assert_eq!(rt.state.selected_count(), 14);
        assert_eq!(rt.state.selected_id, "PC-01");

        // Liste görünümünde satıra tıklamak da diğer seçimleri silmez
        click(&mut rt, "mode-list");
        click(&mut rt, "row-PC-02");
        assert_eq!(rt.state.selected_count(), 14);
        assert_eq!(rt.state.selected_id, "PC-02");
        click(&mut rt, "mode-grid");

        // Temizle sonrası yalnız PC-01 ve PC-04 seç
        click(&mut rt, "act-select-none");
        assert_eq!(rt.state.selected_count(), 0);
        click(&mut rt, "sel-PC-01");
        click(&mut rt, "sel-PC-04");
        assert_eq!(rt.state.selected_count(), 2);
        assert!(rt.state.is_selected("PC-01"));
        assert!(rt.state.is_selected("PC-04"));

        // Kilitle seçili her iki PC'yi de kilitler, PC-02 açık kalır
        click(&mut rt, "act-lock");
        assert_eq!(rt.state.pcs[0].status, PcStatus::Locked);
        assert_eq!(rt.state.pcs[3].status, PcStatus::Locked);
        assert_eq!(rt.state.pcs[1].status, PcStatus::Online);

        // Ekran paylaşımı yalnız seçili 2 PC'yi hedefler
        open_broadcast_menu(&mut rt);
        click(&mut rt, "bcast-primary");
        assert!(rt.state.broadcast_active);
        assert_eq!(rt.state.broadcast_targets, vec!["PC-01".to_owned(), "PC-04".to_owned()]);

        // Temizle tüm seçimi sıfırlar, Tümü Seç filtredeki tüm çevrimiçi PC'leri seçer
        click(&mut rt, "act-select-none");
        assert_eq!(rt.state.selected_count(), 0);
        click(&mut rt, "act-select-all");
        assert_eq!(rt.state.selected_count(), 14);
    }

    #[test]
    fn marquee_drag_selects_intersecting_pcs() {
        let mut rt = headless_rt();
        let (x1, y1) = rt.find("pc-PC-01").expect("pc-PC-01");
        let (x2, y2) = rt.find("pc-PC-02").expect("pc-PC-02");
        rt.pointer_down(x1 - 20.0, y1 - 20.0);
        rt.pointer_move(x2 + 20.0, y2 + 20.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("marquee-box").is_some());
        rt.pointer_up(x2 + 20.0, y2 + 20.0);
        rt.frame(1.0 / 60.0);
        assert!(rt.find("marquee-box").is_none());
        assert!(rt.state.is_selected("PC-01"));
        assert!(rt.state.is_selected("PC-02"));
        assert!(!rt.state.is_selected("PC-04"));
    }

    #[test]
    fn power_actions_require_confirmation_modal() {
        let mut rt = headless_rt();
        // Kapat -> önce onay modalı açılır, iptal edilince komut çalışmaz
        click(&mut rt, "act-shutdown");
        assert!(rt.state.pending_power_confirm.is_some());
        assert!(rt.find("power-confirm-modal-dialog").is_some());
        let audit_before = rt.state.audit.recent(50).len();
        click(&mut rt, "btn-power-cancel");
        assert!(rt.state.pending_power_confirm.is_none());
        assert_eq!(rt.state.audit.recent(50).len(), audit_before);

        // Yeniden başlat -> onaylanınca çalışır ve modal kapanır
        click(&mut rt, "act-reboot");
        assert!(rt.state.pending_power_confirm.is_some());
        click(&mut rt, "btn-power-confirm");
        assert!(rt.state.pending_power_confirm.is_none());
        assert_eq!(rt.state.audit.recent(50).len(), audit_before + 1);

        // Kapalı PC-09 seçilip Aç (WoL) -> onaylanınca açılır
        rt.state.select_only_pc("PC-09".into());
        rt.frame(0.0);
        click(&mut rt, "act-wake");
        assert!(rt.state.pending_power_confirm.is_some());
        click(&mut rt, "btn-power-confirm");
        assert!(rt.state.pending_power_confirm.is_none());
        assert_eq!(rt.state.pcs[8].status, PcStatus::Online);
    }
}
