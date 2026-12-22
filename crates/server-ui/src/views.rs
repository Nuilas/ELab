// SPDX-License-Identifier: GPL-3.0-or-later
//! Secondary teacher pages & Settings modal content for ELab (`Freeze`, `Restrictions`,
//! `Files`, `Enroll`, `Settings`). Isolated from `main.rs` shell/monitor logic.

#![forbid(unsafe_code)]

use elab_update::{HostUpdateStatus, embedded_release_pubkey};
use rune::{Color, El, ScrollSpec, col, el, icon, row, text};
use rune_kit_core::{
    Badge, BadgeVariant, Button, ButtonVariant, Callout, CalloutVariant, ControlSize, Kit, Progress,
    Switch, TextInput,
};

use crate::icons;
use crate::model::{AppState, FileSubTab, FreezeStatus, PcStatus, SettingsTab};
use crate::theme::SettingsPalette;

pub(crate) fn section_label(label: &str, k: &Kit) -> El {
    text(label.to_owned()).font(k.ty.small_medium).color(k.c.text_faint)
}

pub(crate) fn freeze_view(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let frozen = s.pcs.iter().filter(|p| p.freeze == FreezeStatus::Frozen).count();
    let alarms = s.alarm_ids().len();
    let thawed = s.pcs.iter().filter(|p| p.freeze == FreezeStatus::ThawedByTeacher).count();
    let pro = s.pcs.iter().filter(|p| p.freeze == FreezeStatus::UnsupportedPro).count();

    let kpi = |label: &str, val: usize, accent: Color| {
        omp_card(sp)
            .grow(1.0)
            .min_w(120.0)
            .px(14.0)
            .py(11.0)
            .gap(2.0)
            .child(text(label.to_owned()).font(k.ty.small).color(c.text_muted))
            .child(text(val.to_string()).font(k.ty.body_medium).color(accent))
    };

    let mut list_card = omp_card(sp);
    if s.pcs.is_empty() {
        list_card = list_card.child(
            row()
                .w_full()
                .px(14.0)
                .py(14.0)
                .child(text("Henüz kayıtlı bilgisayar yok.").font(k.ty.small).color(c.text_faint)),
        );
    } else {
        for (idx, pc) in s.pcs.iter().enumerate() {
            if idx > 0 {
                list_card = list_card.child(settings_row_divider(sp));
            }
            let is_alarm = pc.freeze == FreezeStatus::TamperedAlarm;
            let state_badge = match pc.freeze {
                FreezeStatus::Frozen => Badge::new("Donuk").variant(BadgeVariant::Subtle).build(k),
                FreezeStatus::TamperedAlarm => Badge::new("İzinsiz kapalı").variant(BadgeVariant::Danger).build(k),
                FreezeStatus::ThawedByTeacher => Badge::new("Çözük (öğr.)").variant(BadgeVariant::Neutral).build(k),
                FreezeStatus::UwfDisabled => Badge::new("UWF kapalı").variant(BadgeVariant::Neutral).build(k),
                FreezeStatus::UnsupportedPro => Badge::new("Pro (destek yok)").variant(BadgeVariant::Subtle).build(k),
            };
            let mut actions = row().gap(6.0).center_y();
            // After the UWF feature is switched on the setup must run once more before freezing.
            let needs_setup = pc.freeze == FreezeStatus::UwfDisabled
                || (pc.freeze == FreezeStatus::ThawedByTeacher && pc.freeze_setup_unfinished());
            let extras = if needs_setup { s.freeze_extra_volumes(&pc.id) } else { Default::default() };
            if needs_setup {
                let id_setup = pc.id.clone();
                for (vol, frozen) in &extras {
                    let (id_vol, v) = (pc.id.clone(), vol.clone());
                    actions = actions.child(
                        Switch::new(*frozen)
                            .label(format!("{vol} {}", if *frozen { "donuk" } else { "açık" }))
                            .on_toggle(move |st: &mut AppState| st.toggle_freeze_volume(&id_vol, &v))
                            .build(k)
                            .key(format!("frz-vol-{}-{vol}", pc.id)),
                    );
                }
                actions = actions.child(
                    Button::new(if pc.freeze == FreezeStatus::UwfDisabled { "UWF Kur" } else { "Kurulumu tamamla" })
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| st.freeze_setup_host(id_setup.clone()))
                        .build(k)
                        .key(format!("frz-setup-{}", pc.id)),
                );
            } else if pc.freeze != FreezeStatus::UnsupportedPro {
                let id_on = pc.id.clone();
                let id_off = pc.id.clone();
                let id_clr = pc.id.clone();
                if pc.freeze == FreezeStatus::Frozen {
                    actions = actions.child(
                        Button::new("Çöz")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(move |st: &mut AppState| st.freeze_host(id_off.clone(), false, true))
                            .build(k)
                            .key(format!("frz-off-{}", pc.id)),
                    );
                } else {
                    actions = actions.child(
                        Button::new("Dondur")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(move |st: &mut AppState| st.freeze_host(id_on.clone(), true, true))
                            .build(k)
                            .key(format!("frz-on-{}", pc.id)),
                    );
                }
                actions = actions.child(
                    Button::new("O: Temizle")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| st.folder_clear(id_clr.clone()))
                        .build(k)
                        .key(format!("frz-clr-{}", pc.id)),
                );
            }

            let info = col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(
                    row()
                        .w_full()
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(pc.id.clone())
                                .font(k.ty.small_medium)
                                .color(if is_alarm { c.danger.fg } else { c.text_base })
                                .truncate(),
                        )
                        .child(state_badge),
                )
                .child(
                    text(if extras.is_empty() {
                        format!("{} · {:.1}/8 GB · O: {} MB", pc.os_label, pc.overlay_gb, pc.folder_mb)
                    } else {
                        "Ek birimler de dondurulsun mu? Seçip kurulum düğmesine yeniden basın.".to_owned()
                    })
                    .font(k.ty.small)
                    .color(c.text_muted)
                    .truncate(),
                );

            let item = row()
                .key(format!("frz-row-{}", pc.id))
                .w_full()
                .px(16.0)
                .py(12.0)
                .gap(12.0)
                .center_y()
                .child(info)
                .child(actions);

            list_card = list_card.child(item);
        }
    }

    col()
        .w_full()
        .gap(10.0)
        .child(
            row()
                .w_full()
                .gap(10.0)
                .flex_wrap()
                .child(kpi("Donuk (UWF aktif)", frozen, c.text_base))
                .child(kpi("İzinsiz Kapatıldı", alarms, if alarms > 0 { c.danger.fg } else { c.text_base }))
                .child(kpi("Öğretmen Çözdü", thawed, c.text_base))
                .child(kpi("Dondurma Yok (Pro)", pro, c.text_muted)),
        )
        .child(el().h(6.0))
        .child(settings_group_title("Bilgisayarlar", k))
        .child(list_card)
        .child(
            text("Kurulum sırası: önce hiberfil/VSS/sayfa dosyası temizlenir, sonra LabVeri açılır. O: VHDX yalnız freeze setup sırasında boyutlanır.")
                .font(k.ty.small)
                .color(c.text_faint)
                .wrap(),
        )
}

fn restrictions_view(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let sites_on = !s.pcs.is_empty() && s.pcs.iter().all(|p| p.sites_blocked);

    let mut site_list = col().w_full();
    for (idx, domain) in s.blocked_sites.iter().enumerate() {
        if idx > 0 {
            site_list = site_list.child(settings_row_divider(sp));
        }
        site_list = site_list.child(
            row()
                .w_full()
                .px(16.0)
                .py(10.0)
                .center_y()
                .child(text(domain.clone()).font(k.ty.small).color(c.text_base))
                .child(el().grow(1.0))
                .child(
                    Button::new("Sil")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| st.remove_site(idx))
                        .build(k)
                        .key(format!("del-site-{idx}")),
                ),
        );
    }

    let mut sites_card = omp_card(sp).child(
        row()
            .w_full()
            .px(16.0)
            .py(14.0)
            .gap(8.0)
            .center_y()
            .child(
                TextInput::new(&s.new_site_edit)
                    .text_style(k.ty.small)
                    .label("Yeni engelli alan adı")
                    .placeholder("ör. oyun.com")
                    .width(None)
                    .clear_button()
                    .on_edit(|st: &mut AppState| &mut st.new_site_edit)
                    .build(k)
                    .grow(1.0)
                    .key("inp-new-site"),
            )
            .child(
                Button::new("Ekle")
                    .variant(ButtonVariant::Contrast)
                    .control_size(ControlSize::Small)
                    .on_press(AppState::add_site)
                    .build(k)
                    .key("btn-add-site"),
            ),
    );
    if !s.blocked_sites.is_empty() {
        sites_card = sites_card
            .child(settings_row_divider(sp))
            .child(site_list);
    } else {
        sites_card = sites_card
            .child(settings_row_divider(sp))
            .child(
                row()
                    .w_full()
                    .px(16.0)
                    .py(12.0)
                    .child(text("Henüz engelli site eklenmedi.").font(k.ty.small).color(c.text_faint)),
            );
    }

    col()
        .w_full()
        .gap(10.0)
        .child(settings_group_title("Site Engelleme", k))
        .child(
            omp_card(sp).child(
                row()
                    .w_full()
                    .px(16.0)
                    .py(14.0)
                    .gap(12.0)
                    .center_y()
                    .child(
                        col()
                            .grow(1.0)
                            .gap(2.0)
                            .child(
                                text("Site Engelleme (hosts + UWF CommitFile)")
                                    .font(k.ty.small_medium)
                                    .color(c.text_base),
                            )
                            .child(
                                text("www. eşi otomatik engellenir; başka alt alan adlarını (ör. m.oyun.com) ayrı ekleyin.")
                                    .font(k.ty.small)
                                    .color(c.text_muted),
                            ),
                    )
                    .child(
                        Switch::new(sites_on)
                            .label("Site Engelleme")
                            .on_toggle(AppState::toggle_global_sites)
                            .build(k)
                            .key("sw-sites"),
                    ),
            ),
        )
        .child(el().h(6.0))
        .child(settings_group_title(
            &format!("Engelli Siteler (Sürüm {} · {} site)", s.sites_version, s.blocked_sites.len()),
            k,
        ))
        .child(sites_card)
}

pub(crate) fn files_modal_view(s: &AppState, dark: bool, k: &Kit) -> El {
    let c = &k.c;
    let sp = SettingsPalette::for_mode(dark);

    let online_count = s.pcs.iter().filter(|p| p.status != PcStatus::Offline).count();
    let sel_targets = s.target_ids();
    let sel_online_count = s
        .pcs
        .iter()
        .filter(|p| sel_targets.contains(&p.id) && p.status != PcStatus::Offline)
        .count();

    let dir_presets = [
        (r"Masaüstü\Sınav", "Masaüstü\\Sınav"),
        ("Masaüstü", "Masaüstü"),
        ("Belgeler", "Belgeler"),
        (r"O:\Ödevlerim", "O:\\Ödevlerim"),
    ];

    let nav_item = |t: FileSubTab, label: &str, ic: &'static rune::Icon, badge: Option<(String, BadgeVariant)>| {
        let active = s.file_tab == t;
        let fg = if active { c.text_base } else { c.text_muted };
        let ic_col = if active { sp.accent } else { c.text_muted };
        let bg = if active { sp.nav_active_bg } else { Color::TRANSPARENT };
        let border_col = if active { sp.nav_active_border } else { Color::TRANSPARENT };
        let mut item = row()
            .key(format!("ft-{t:?}"))
            .role("tab")
            .label(label.to_owned())
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .w_full()
            .h(34.0)
            .px(10.0)
            .gap(9.0)
            .center_y()
            .radius(8.0)
            .border(if active { 1.0 } else { 0.0 }, border_col)
            .on_press(move |st: &mut AppState| st.file_tab = t)
            .child(icon(ic, 14.0).color(ic_col))
            .child(
                text(label.to_owned())
                    .font(if active { k.ty.small_medium } else { k.ty.small })
                    .color(fg),
            )
            .child(el().grow(1.0));
        if let Some((lbl, var)) = badge {
            item = item.child(Badge::new(lbl).variant(var).build(k));
        }
        k.surface_state(item, rune_kit_core::State::Rest, bg, c.hover, c.pressed, true)
    };

    let send_badge = (!s.send_file_paths.is_empty())
        .then(|| (s.send_file_paths.len().to_string(), BadgeVariant::Accent));
    let collect_badge = s
        .collect_status
        .as_ref()
        .map(|cs| (cs.saved_count.to_string(), BadgeVariant::Neutral));

    let sidebar = col()
        .w(224.0)
        .h_full()
        .padding(12.0)
        .gap(10.0)
        .fill(sp.sidebar_bg)
        .child(
            row()
                .w_full()
                .px(4.0)
                .pt(2.0)
                .pb(4.0)
                .gap(9.0)
                .center_y()
                .child(
                    row()
                        .size(24.0, 24.0)
                        .center()
                        .radius(6.0)
                        .fill(sp.accent)
                        .child(icon(&icons::FOLDER, 14.0).color(sp.badge_fg)),
                )
                .child(text("Dosyalar").font(k.ty.small_medium).color(c.text_base)),
        )
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(
                    row()
                        .w_full()
                        .px(10.0)
                        .pt(4.0)
                        .pb(4.0)
                        .child(text("İşlemler").font(k.ty.small).color(c.text_faint)),
                )
                .child(nav_item(FileSubTab::Send, "Dosya Gönder", &icons::FOLDER, send_badge))
                .child(nav_item(FileSubTab::Collect, "Dosya Topla", &icons::CHECK_ALL, collect_badge)),
        )
        .child(
            omp_card(sp).child(
                col()
                    .w_full()
                    .px(12.0)
                    .py(10.0)
                    .gap(6.0)
                    .child(text("Hedef Özeti").font(k.ty.small_medium).color(c.text_base))
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .child(text("Seçili çevrimiçi").font(k.ty.small).color(c.text_muted))
                            .child(el().grow(1.0))
                            .child(text(format!("{sel_online_count} PC")).font(k.ty.mono).color(c.text_base)),
                    )
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .child(text("Tüm çevrimiçi").font(k.ty.small).color(c.text_muted))
                            .child(el().grow(1.0))
                            .child(text(format!("{online_count} PC")).font(k.ty.mono).color(c.text_base)),
                    ),
            ),
        )
        .child(el().grow(1.0))
        .child(
            row()
                .w_full()
                .px(6.0)
                .pt(8.0)
                .center_y()
                .child(text("TLS 1.3 mTLS").font(k.ty.small).color(c.text_faint))
                .child(el().grow(1.0))
                .child(text("SHA-256").font(k.ty.mono).color(c.text_faint)),
        );

    let body = match s.file_tab {
        FileSubTab::Send => {
            let mut file_list = col().w_full();
            if s.send_file_paths.is_empty() {
                file_list = file_list.child(
                    row()
                        .w_full()
                        .px(16.0)
                        .py(14.0)
                        .child(
                            text("Henüz dosya seçilmedi. 'Dosya Seç...' butonuna tıklayın veya aşağıdan dosya yolu ekleyin.")
                                .font(k.ty.small)
                                .color(c.text_muted),
                        ),
                );
            } else {
                for (idx, p) in s.send_file_paths.iter().enumerate() {
                    if idx > 0 {
                        file_list = file_list.child(settings_row_divider(sp));
                    }
                    let fname = std::path::Path::new(p)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(p.as_str())
                        .to_owned();
                    file_list = file_list.child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(10.0)
                            .px(16.0)
                            .py(9.0)
                            .child(icon(&icons::FOLDER, 14.0).color(sp.accent))
                            .child(
                                col()
                                    .grow(1.0)
                                    .min_w(0.0)
                                    .gap(1.0)
                                    .child(text(fname).font(k.ty.small_medium).color(c.text_base).truncate())
                                    .child(text(p.clone()).font(k.ty.small).color(c.text_faint).truncate()),
                            )
                            .child(
                                Button::new("Kaldır")
                                    .variant(ButtonVariant::Ghost)
                                    .control_size(ControlSize::Small)
                                    .on_press(move |st: &mut AppState| st.remove_send_file(idx))
                                    .build(k)
                                    .key(format!("rm-send-file-{idx}")),
                            ),
                    );
                }
            }

            let mut preset_row = row().w_full().wrap().gap(6.0);
            for (dir_val, lbl) in dir_presets {
                let active = s.send_target_dir_edit.text.trim().eq_ignore_ascii_case(dir_val);
                let val_owned = dir_val.to_owned();
                preset_row = preset_row.child(
                    Button::new(lbl)
                        .variant(if active { ButtonVariant::Contrast } else { ButtonVariant::Neutral })
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| st.set_send_target_dir(&val_owned))
                        .build(k)
                        .key(format!("send-dir-{lbl}")),
                );
            }

            col()
                .w_full()
                .gap(10.0)
                .child(settings_group_title("1. Gönderilecek Dosyalar", k))
                .child(
                    omp_card(sp)
                        .child(
                            row()
                                .w_full()
                                .px(16.0)
                                .py(12.0)
                                .center_y()
                                .gap(8.0)
                                .child(
                                    Badge::new(format!("{} dosya kuyrukta", s.send_file_paths.len()))
                                        .variant(BadgeVariant::Neutral)
                                        .build(k),
                                )
                                .child(el().grow(1.0))
                                .child(
                                    Button::new("Dosya Seç...")
                                        .icon(&icons::FOLDER)
                                        .variant(ButtonVariant::Contrast)
                                        .control_size(ControlSize::Small)
                                        .on_press(AppState::pick_send_files)
                                        .build(k)
                                        .key("btn-pick-send-files"),
                                )
                                .child(
                                    Button::new("Temizle")
                                        .variant(ButtonVariant::Ghost)
                                        .control_size(ControlSize::Small)
                                        .on_press(AppState::clear_send_files)
                                        .build(k)
                                        .key("btn-clear-send-files"),
                                ),
                        )
                        .child(settings_row_divider(sp))
                        .child(file_list)
                        .child(settings_row_divider(sp))
                        .child(
                            row()
                                .w_full()
                                .px(16.0)
                                .py(12.0)
                                .gap(8.0)
                                .center_y()
                                .child(
                                    TextInput::new(&s.send_path_edit)
                                        .text_style(k.ty.small)
                                        .placeholder("Dosya yolunu yapıştırıp Ekle'ye basın (çoklu için ;)")
                                        .width(None)
                                        .clear_button()
                                        .on_edit(|st: &mut AppState| &mut st.send_path_edit)
                                        .build(k)
                                        .grow(1.0)
                                        .key("inp-send-file-path"),
                                )
                                .child(
                                    Button::new("Ekle")
                                        .variant(ButtonVariant::Neutral)
                                        .control_size(ControlSize::Small)
                                        .on_press(AppState::add_send_file_from_input)
                                        .build(k)
                                        .key("btn-add-send-path"),
                                ),
                        ),
                )
                .child(el().h(6.0))
                .child(settings_group_title("2. Öğrenci Hedef Klasörü", k))
                .child(
                    omp_card(sp).child(
                        col()
                            .w_full()
                            .px(16.0)
                            .py(14.0)
                            .gap(10.0)
                            .child(
                                text("Dosyalar seçtiğiniz klasöre kaydedilir (yoksa otomatik oluşturulur).")
                                    .font(k.ty.small)
                                    .color(c.text_muted),
                            )
                            .child(preset_row)
                            .child(
                                TextInput::new(&s.send_target_dir_edit)
                                    .text_style(k.ty.small)
                                    .label("Hedef klasör")
                                    .placeholder(r"ör. Masaüstü\Sınav veya O:\Ödevlerim")
                                    .width(None)
                                    .clear_button()
                                    .on_edit(|st: &mut AppState| &mut st.send_target_dir_edit)
                                    .build(k)
                                    .key("inp-send-target-dir"),
                            ),
                    ),
                )
                .child(el().h(6.0))
                .child(settings_group_title("3. Dağıtım", k))
                .child(
                    omp_card(sp).child(
                        col()
                            .w_full()
                            .px(16.0)
                            .py(14.0)
                            .gap(10.0)
                            .child(
                                text("Tek dosya ≤ 64 MB · Toplam ≤ 200 MB · SHA-256 doğrulamalı")
                                    .font(k.ty.small)
                                    .color(c.text_faint),
                            )
                            .child(
                                row()
                                    .w_full()
                                    .gap(8.0)
                                    .child(
                                        Button::new(format!("Seçili PC'lere Gönder ({sel_online_count} PC)"))
                                            .icon(&icons::FOLDER)
                                            .variant(ButtonVariant::Contrast)
                                            .control_size(ControlSize::Small)
                                            .on_press(|st: &mut AppState| st.send_files(false))
                                            .build(k)
                                            .grow(1.0)
                                            .key("btn-send-files-selected"),
                                    )
                                    .child(
                                        Button::new(format!("Tüm Çevrimiçi PC'lere Gönder ({online_count} PC)"))
                                            .variant(ButtonVariant::Neutral)
                                            .control_size(ControlSize::Small)
                                            .on_press(|st: &mut AppState| st.send_files(true))
                                            .build(k)
                                            .grow(1.0)
                                            .key("btn-send-files-all"),
                                    ),
                            ),
                    ),
                )
        }
        FileSubTab::Collect => {
            let mut src_presets = row().w_full().wrap().gap(6.0);
            for (dir_val, lbl) in dir_presets {
                let active = s.collect_source_dir_edit.text.trim().eq_ignore_ascii_case(dir_val);
                let val_owned = dir_val.to_owned();
                src_presets = src_presets.child(
                    Button::new(lbl)
                        .variant(if active { ButtonVariant::Contrast } else { ButtonVariant::Neutral })
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| st.set_collect_source_dir(&val_owned))
                        .build(k)
                        .key(format!("collect-src-{lbl}")),
                );
            }

            let mut pat_presets = row().w_full().wrap().gap(6.0);
            for (pat, lbl) in [
                ("*.*", "Tüm dosyalar (*.*)"),
                ("*.docx", "Word (*.docx)"),
                ("*.xlsx", "Excel (*.xlsx)"),
                ("*.pdf", "PDF (*.pdf)"),
                ("*.py", "Python (*.py)"),
            ] {
                let active = s.collect_pattern_edit.text.trim().eq_ignore_ascii_case(pat);
                let pat_owned = pat.to_owned();
                pat_presets = pat_presets.child(
                    Button::new(lbl)
                        .variant(if active { ButtonVariant::Contrast } else { ButtonVariant::Neutral })
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| st.set_collect_pattern(&pat_owned))
                        .build(k)
                        .key(format!("collect-pat-{pat}")),
                );
            }

            let example_path = if s.collect_by_student_folder {
                r"Örnek kayıt: ...\2026-12-18_11-45-00\Ahmet (PC-01)\cevap.docx + _liste.csv"
            } else {
                r"Örnek kayıt: ...\2026-12-18_11-45-00\PC-01\cevap.docx + _liste.csv"
            };

            let mut page = col()
                .w_full()
                .gap(10.0)
                .child(settings_group_title("1. Toplanacak Klasör ve Filtre", k))
                .child(
                    omp_card(sp).child(
                        col()
                            .w_full()
                            .px(16.0)
                            .py(14.0)
                            .gap(10.0)
                            .child(src_presets)
                            .child(
                                row()
                                    .w_full()
                                    .gap(8.0)
                                    .child(
                                        TextInput::new(&s.collect_source_dir_edit)
                                            .text_style(k.ty.small)
                                            .label("Kaynak klasör")
                                            .placeholder(r"ör. Masaüstü\Sınav")
                                            .width(None)
                                            .clear_button()
                                            .on_edit(|st: &mut AppState| &mut st.collect_source_dir_edit)
                                            .build(k)
                                            .grow(2.0)
                                            .key("inp-collect-source-dir"),
                                    )
                                    .child(
                                        TextInput::new(&s.collect_pattern_edit)
                                            .text_style(k.ty.small)
                                            .label("Dosya filtresi")
                                            .placeholder("*.* veya *.docx")
                                            .width(None)
                                            .clear_button()
                                            .on_edit(|st: &mut AppState| &mut st.collect_pattern_edit)
                                            .build(k)
                                            .grow(1.0)
                                            .key("inp-collect-pattern"),
                                    ),
                            )
                            .child(pat_presets),
                    ),
                )
                .child(el().h(6.0))
                .child(settings_group_title("2. Kayıt Klasörü ve Seçenekler", k))
                .child(
                    omp_card(sp)
                        .child(
                            col()
                                .w_full()
                                .px(16.0)
                                .py(14.0)
                                .child(
                                    TextInput::new(&s.collect_out_dir_edit)
                                        .text_style(k.ty.small)
                                        .label("Öğretmen PC'de kayıt klasörü (boş = Belgeler\\ELab-Toplananlar)")
                                        .placeholder(r"Boş bırakılırsa otomatik tarihli klasör açılır")
                                        .width(None)
                                        .clear_button()
                                        .on_edit(|st: &mut AppState| &mut st.collect_out_dir_edit)
                                        .build(k)
                                        .key("inp-collect-out-dir"),
                                ),
                        )
                        .child(settings_row_divider(sp))
                        .child(
                            row()
                                .w_full()
                                .px(16.0)
                                .py(12.0)
                                .center_y()
                                .gap(12.0)
                                .child(
                                    col()
                                        .grow(1.0)
                                        .gap(2.0)
                                        .child(text("Öğrencinin klasör adına göre düzenle").font(k.ty.small_medium).color(c.text_base))
                                        .child(text(example_path).font(k.ty.small).color(c.text_faint)),
                                )
                                .child(
                                    Switch::new(s.collect_by_student_folder)
                                        .label("Klasör adlandırma")
                                        .on_toggle(|st: &mut AppState| st.collect_by_student_folder = !st.collect_by_student_folder)
                                        .build(k)
                                        .key("sw-collect-naming"),
                                ),
                        )
                        .child(settings_row_divider(sp))
                        .child(
                            row()
                                .w_full()
                                .px(16.0)
                                .py(12.0)
                                .center_y()
                                .gap(12.0)
                                .child(
                                    text("Toplamadan önce öğrenciye 30 sn kaydet uyarısı göster")
                                        .font(k.ty.small_medium)
                                        .color(c.text_base)
                                        .grow(1.0),
                                )
                                .child(
                                    Switch::new(s.collect_save_warning)
                                        .label("Kaydet uyarısı")
                                        .on_toggle(|st: &mut AppState| st.collect_save_warning = !st.collect_save_warning)
                                        .build(k)
                                        .key("sw-collect-save-warn"),
                                ),
                        )
                        .child(settings_row_divider(sp))
                        .child(
                            row()
                                .w_full()
                                .px(16.0)
                                .py(12.0)
                                .center_y()
                                .gap(12.0)
                                .child(
                                    text("Toplama tamamlanınca öğrenci ekranını kilitle")
                                        .font(k.ty.small_medium)
                                        .color(c.text_base)
                                        .grow(1.0),
                                )
                                .child(
                                    Switch::new(s.collect_lock_after)
                                        .label("Sonra kilitle")
                                        .on_toggle(|st: &mut AppState| st.collect_lock_after = !st.collect_lock_after)
                                        .build(k)
                                        .key("sw-collect-lock-after"),
                                ),
                        ),
                )
                .child(el().h(6.0))
                .child(settings_group_title("3. Toplama İşlemi", k))
                .child(
                    omp_card(sp).child(
                        col()
                            .w_full()
                            .px(16.0)
                            .py(14.0)
                            .gap(10.0)
                            .child(
                                text("Çalıştırılabilir dosyalar (.exe/.bat/.ps1) otomatik engellenir · _liste.csv üretilir")
                                    .font(k.ty.small)
                                    .color(c.text_faint),
                            )
                            .child(
                                row()
                                    .w_full()
                                    .gap(8.0)
                                    .child(
                                        Button::new(format!("Seçili PC'lerden Topla ({sel_online_count} PC)"))
                                            .icon(&icons::FOLDER)
                                            .variant(ButtonVariant::Contrast)
                                            .control_size(ControlSize::Small)
                                            .on_press(|st: &mut AppState| st.collect_files(false))
                                            .build(k)
                                            .grow(1.0)
                                            .key("btn-collect-files-selected"),
                                    )
                                    .child(
                                        Button::new(format!("Tüm Çevrimiçi PC'lerden Topla ({online_count} PC)"))
                                            .variant(ButtonVariant::Neutral)
                                            .control_size(ControlSize::Small)
                                            .on_press(|st: &mut AppState| st.collect_files(true))
                                            .build(k)
                                            .grow(1.0)
                                            .key("btn-collect-files-all"),
                                    ),
                            ),
                    ),
                );

            if let Some(cs) = &s.collect_status {
                let mut status_body = col()
                    .w_full()
                    .px(16.0)
                    .py(14.0)
                    .gap(6.0)
                    .child(
                        row()
                            .w_full()
                            .center_y()
                            .gap(8.0)
                            .child(text("Son Toplama Durumu").font(k.ty.small_medium).color(c.text_base))
                            .child(
                                Badge::new(format!("{} dosya kaydedildi", cs.saved_count))
                                    .variant(BadgeVariant::Accent)
                                    .build(k),
                            )
                            .child(
                                Badge::new(format!("{} KB", cs.total_bytes.div_ceil(1024)))
                                    .variant(BadgeVariant::Neutral)
                                    .build(k),
                            ),
                    )
                    .child(
                        text(if cs.out_dir.is_empty() {
                            "Kayıt klasörü hazırlanıyor...".to_owned()
                        } else {
                            format!("Kayıt klasörü: {}", cs.out_dir)
                        })
                        .font(k.ty.small)
                        .color(c.text_muted),
                    );
                if cs.failed_count > 0 {
                    status_body = status_body.child(
                        text(format!("{} dosya kaydedilemedi.", cs.failed_count))
                            .font(k.ty.small_medium)
                            .color(c.danger.fg),
                    );
                }
                for item in &cs.recent_items {
                    status_body = status_body.child(
                        text(item.clone()).font(k.ty.small).color(c.text_faint),
                    );
                }
                page = page.child(el().h(6.0)).child(omp_card(sp).child(status_body));
            }
            page
        }
    };

    let close_btn = {
        let b = row()
            .key("btn-close-files")
            .role("button")
            .label("Kapat".to_owned())
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .size(28.0, 28.0)
            .center()
            .radius(6.0)
            .on_press(AppState::close_files_modal)
            .child(icon(&icons::CLEAR, 15.0).color(c.text_muted));
        k.surface_state(b, rune_kit_core::State::Rest, Color::TRANSPARENT, c.hover, c.pressed, true)
    };

    let tab_title = match s.file_tab {
        FileSubTab::Send => "Dosya Gönder",
        FileSubTab::Collect => "Dosya Topla",
    };

    let content_header = row()
        .w_full()
        .h(54.0)
        .px(26.0)
        .center_y()
        .child(text(tab_title).font(k.ty.small_medium).color(c.text_base))
        .child(el().grow(1.0))
        .child(close_btn);

    let right_pane = col()
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(sp.content_bg)
        .child(content_header)
        .child(
            col()
                .key(format!("files-pane-{:?}", s.file_tab))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(col().w_full().px(26.0).pt(4.0).pb(24.0).child(body)),
        );

    row()
        .w_full()
        .max_w(980.0)
        .h(660.0)
        .min_h(0.0)
        .radius(12.0)
        .fill(sp.content_bg)
        .border(1.0, sp.card_border)
        .child(sidebar)
        .child(el().w(1.0).h_full().fill(sp.divider).a11y_hidden())
        .child(right_pane)
}

pub(crate) fn update_status_badge(st: HostUpdateStatus) -> (&'static str, BadgeVariant) {
    match st {
        HostUpdateStatus::Bekliyor => ("Güncelleme bekliyor", BadgeVariant::Neutral),
        HostUpdateStatus::Gonderildi => ("Güncelleniyor", BadgeVariant::Accent),
        HostUpdateStatus::Guncel => ("Güncel", BadgeVariant::Subtle),
        HostUpdateStatus::GeriAlindi => ("Geri alındı", BadgeVariant::Danger),
        HostUpdateStatus::Ulasilamadi => ("Ulaşılamadı", BadgeVariant::Warning),
        HostUpdateStatus::Hata => ("Güncelleme hatası", BadgeVariant::Danger),
    }
}

fn settings_nav_item(
    s: &AppState,
    tab: SettingsTab,
    ic: &'static rune::Icon,
    badge: Option<(&str, BadgeVariant)>,
    sp: SettingsPalette,
    k: &Kit,
) -> El {
    let c = &k.c;
    let active = s.settings_tab == tab;
    let fg = if active { c.text_base } else { c.text_muted };
    let ic_col = if active { sp.accent } else { c.text_muted };
    let bg = if active { sp.nav_active_bg } else { Color::TRANSPARENT };
    let border_col = if active { sp.nav_active_border } else { Color::TRANSPARENT };
    let mut item = row()
        .key(format!("st-tab-{tab:?}"))
        .role("tab")
        .label(tab.title().to_owned())
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .w_full()
        .h(32.0)
        .px(10.0)
        .gap(9.0)
        .center_y()
        .radius(8.0)
        .border(if active { 1.0 } else { 0.0 }, border_col)
        .on_press(move |st: &mut AppState| st.settings_tab = tab)
        .child(icon(ic, 14.0).color(ic_col))
        .child(
            text(tab.title().to_owned())
                .font(if active { k.ty.small_medium } else { k.ty.small })
                .color(fg),
        )
        .child(el().grow(1.0));
    if let Some((lbl, var)) = badge {
        item = item.child(Badge::new(lbl).variant(var).build(k));
    }
    k.surface_state(item, rune_kit_core::State::Rest, bg, c.hover, c.pressed, true)
}

fn omp_card(sp: SettingsPalette) -> El {
    col()
        .w_full()
        .radius(10.0)
        .fill(sp.card_bg)
        .border(1.0, sp.card_border)
}

fn settings_row_divider(sp: SettingsPalette) -> El {
    el().w_full().h(1.0).fill(sp.divider).a11y_hidden()
}

fn settings_group_title(title: &str, k: &Kit) -> El {
    text(title.to_owned())
        .font(k.ty.small_medium)
        .color(k.c.text_base)
}

fn settings_row(title: impl Into<String>, desc: impl Into<String>, trailing: El, k: &Kit) -> El {
    row()
        .w_full()
        .px(16.0)
        .py(12.0)
        .center_y()
        .gap(16.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(title.into()).font(k.ty.small_medium).color(k.c.text_base))
                .child(text(desc.into()).font(k.ty.small).color(k.c.text_muted).wrap()),
        )
        .child(trailing)
}

fn seg_btn(
    key: String,
    label: &'static str,
    active: bool,
    sp: SettingsPalette,
    k: &Kit,
    on_press: impl Fn(&mut AppState) + 'static,
) -> El {
    let bg = if active { sp.seg_active_bg } else { Color::TRANSPARENT };
    let fg = if active { k.c.text_base } else { k.c.text_muted };
    let bd = if active { sp.seg_border } else { Color::TRANSPARENT };
    let btn = row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .h(26.0)
        .px(12.0)
        .center()
        .radius(6.0)
        .border(if active { 1.0 } else { 0.0 }, bd)
        .on_press(on_press)
        .child(text(label).font(if active { k.ty.small_medium } else { k.ty.small }).color(fg));
    k.surface_state(btn, rune_kit_core::State::Rest, bg, k.c.hover, k.c.pressed, true)
}

fn settings_tab_matches(tab: SettingsTab, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let keywords = match tab {
        SettingsTab::Freeze => "dondurma uwf overlay bakım çöz temizle labveri o:",
        SettingsTab::Restrictions => "kısıtlama site engel hosts oyun alan adı uwf",
        SettingsTab::General => "genel görünüm tema koyu açık sistem yayın fps 30 60 unicast multicast akıcılık bağlantı kilit mcp kvkk gizlilik",
        SettingsTab::Enroll => "kayıt kaldırma istemci kod pin pc",
        SettingsTab::Security => "güvenlik ca sertifika parmak izi anahtar",
        SettingsTab::Maintenance => "güncelleme yedek sürüm github kanal test kararlı yeniden başlat backup",
        SettingsTab::Audit => "denetim kayıt log geçmiş olay",
    };
    tab.title().to_lowercase().contains(&q) || keywords.contains(&q)
}

fn theme_seg_btn(
    label: &'static str,
    target: Option<bool>,
    current: Option<bool>,
    sp: SettingsPalette,
    k: &Kit,
) -> El {
    let active = current == target;
    let bg = if active { sp.seg_active_bg } else { Color::TRANSPARENT };
    let fg = if active { k.c.text_base } else { k.c.text_muted };
    let bd = if active { sp.seg_border } else { Color::TRANSPARENT };
    let btn = row()
        .key(format!("theme-seg-{label}"))
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .h(26.0)
        .px(12.0)
        .center()
        .radius(6.0)
        .border(if active { 1.0 } else { 0.0 }, bd)
        .on_press(move |st: &mut AppState| st.dark_override = target)
        .child(text(label).font(if active { k.ty.small_medium } else { k.ty.small }).color(fg));
    k.surface_state(btn, rune_kit_core::State::Rest, bg, k.c.hover, k.c.pressed, true)
}

fn settings_general_tab(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let appearance_seg = row()
        .padding(2.0)
        .gap(2.0)
        .radius(8.0)
        .fill(sp.seg_bg)
        .border(1.0, sp.card_border)
        .child(theme_seg_btn("Sistem", None, s.dark_override, sp, k))
        .child(theme_seg_btn("Açık", Some(false), s.dark_override, sp, k))
        .child(theme_seg_btn("Koyu", Some(true), s.dark_override, sp, k));

    col()
        .w_full()
        .gap(10.0)
        .child(settings_group_title("Tema", k))
        .child(
            omp_card(sp)
                .child(
                    row()
                        .w_full()
                        .px(16.0)
                        .py(14.0)
                        .center_y()
                        .gap(12.0)
                        .child(
                            col()
                                .grow(1.0)
                                .gap(2.0)
                                .child(text("Görünüm").font(k.ty.small_medium).color(c.text_base))
                                .child(
                                    text("Açık, koyu veya sistemi izleyen.")
                                        .font(k.ty.small)
                                        .color(c.text_muted),
                                ),
                        )
                        .child(appearance_seg),
                ),
        )
        .child(el().h(6.0))
        .child(settings_group_title("Yayın Seçenekleri", k))
        .child({
            use elab_server_core::broadcast::BroadcastMode;
            let fps_seg = row()
                .padding(2.0)
                .gap(2.0)
                .radius(8.0)
                .fill(sp.seg_bg)
                .border(1.0, sp.card_border)
                .child(seg_btn(
                    "fps-30".into(),
                    "30 FPS",
                    s.broadcast_fps < 60,
                    sp,
                    k,
                    |st: &mut AppState| {
                        st.broadcast_fps = 30;
                        st.sync_settings_to_bridge();
                    },
                ))
                .child(seg_btn(
                    "fps-60".into(),
                    "60 FPS",
                    s.broadcast_fps >= 60,
                    sp,
                    k,
                    |st: &mut AppState| {
                        st.broadcast_fps = 60;
                        st.sync_settings_to_bridge();
                    },
                ));
            let mode_seg = row()
                .padding(2.0)
                .gap(2.0)
                .radius(8.0)
                .fill(sp.seg_bg)
                .border(1.0, sp.card_border)
                .child(seg_btn(
                    "bmode-auto".into(),
                    "Otomatik",
                    s.broadcast_mode == BroadcastMode::Auto,
                    sp,
                    k,
                    |st: &mut AppState| {
                        st.broadcast_mode = BroadcastMode::Auto;
                        st.sync_settings_to_bridge();
                    },
                ))
                .child(seg_btn(
                    "bmode-mcast".into(),
                    "Multicast",
                    s.broadcast_mode == BroadcastMode::Multicast,
                    sp,
                    k,
                    |st: &mut AppState| {
                        st.broadcast_mode = BroadcastMode::Multicast;
                        st.sync_settings_to_bridge();
                    },
                ))
                .child(seg_btn(
                    "bmode-ucast".into(),
                    "Unicast",
                    s.broadcast_mode == BroadcastMode::Unicast,
                    sp,
                    k,
                    |st: &mut AppState| {
                        st.broadcast_mode = BroadcastMode::Unicast;
                        st.sync_settings_to_bridge();
                    },
                ));
            omp_card(sp)
                .child(settings_row(
                    "Yayın akıcılığı",
                    "60 FPS daha akıcıdır; bir sonraki yayında geçerli olur (10 Mbps tavan).",
                    fps_seg,
                    k,
                ))
                .child(settings_row_divider(sp))
                .child(settings_row(
                    "Yayın yöntemi",
                    "Otomatik: 1–6 PC'de unicast (Wi-Fi/VM uyumlu), 7+ PC'de multicast.",
                    mode_seg,
                    k,
                ))
        })
        .child(el().h(6.0))
        .child(settings_group_title("Bağlantı ve Gizlilik", k))
        .child(
            omp_card(sp)
                .child(
                    row()
                        .w_full()
                        .px(16.0)
                        .py(14.0)
                        .center_y()
                        .gap(12.0)
                        .child(
                            col()
                                .grow(1.0)
                                .gap(2.0)
                                .child(
                                    text("Bağlantı kopunca kilidi aç (60 sn güvenlik ağı)")
                                        .font(k.ty.small_medium)
                                        .color(c.text_base),
                                )
                                .child(
                                    text("Sunucuyla bağlantı 60 sn kesilirse öğrenci ekranı kilitli kalmaz.")
                                        .font(k.ty.small)
                                        .color(c.text_muted),
                                ),
                        )
                        .child(
                            Switch::new(s.unlock_on_disconnect)
                                .label(if s.unlock_on_disconnect { "Açık" } else { "Kapalı" })
                                .on_toggle(|st: &mut AppState| {
                                    st.unlock_on_disconnect = !st.unlock_on_disconnect;
                                    st.sync_settings_to_bridge();
                                })
                                .build(k)
                                .key("sw-unlock-disc"),
                        ),
                )
                .child(settings_row_divider(sp))
                .child(
                    row()
                        .w_full()
                        .px(16.0)
                        .py(14.0)
                        .center_y()
                        .gap(12.0)
                        .child(
                            col()
                                .grow(1.0)
                                .gap(2.0)
                                .child(
                                    text("MCP üzerinden ekran görüntüsüne izin ver (KVKK)")
                                        .font(k.ty.small_medium)
                                        .color(c.text_base),
                                )
                                .child(
                                    text("Varsayılan kapalı: öğrenci ekranı dış yapay zekâ araçlarına aktarılmaz.")
                                        .font(k.ty.small)
                                        .color(c.text_muted),
                                ),
                        )
                        .child(
                            Switch::new(s.mcp_screenshot_enabled)
                                .label(if s.mcp_screenshot_enabled { "Açık" } else { "Kapalı" })
                                .on_toggle(|st: &mut AppState| {
                                    st.mcp_screenshot_enabled = !st.mcp_screenshot_enabled;
                                    st.sync_settings_to_bridge();
                                })
                                .build(k)
                                .key("sw-mcp-shot"),
                        ),
                ),
        )
}

fn settings_enroll_tab(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let mut pc_chips = row().w_full().gap(6.0).flex_wrap();
    if s.pcs.is_empty() {
        pc_chips = pc_chips.child(
            text("Henüz kayıtlı öğrenci PC'si yok.")
                .font(k.ty.small)
                .color(c.text_faint),
        );
    } else {
        for pc in &s.pcs {
            let id = pc.id.clone();
            let active = s.selected_id == pc.id;
            pc_chips = pc_chips.child(
                Button::new(pc.id.clone())
                    .variant(if active { ButtonVariant::Contrast } else { ButtonVariant::Neutral })
                    .control_size(ControlSize::Small)
                    .on_press(move |st: &mut AppState| st.select_only_pc(id.clone()))
                    .build(k)
                    .key(format!("enroll-pick-{}", pc.id)),
            );
        }
    }

    let enroll_card = col()
        .w_full()
        .radius(10.0)
        .fill(sp.card_bg)
        .border(if s.enroll_open { 1.5 } else { 1.0 }, if s.enroll_open { c.border_focus } else { sp.card_border })
        .child(settings_row(
            "Kayıt durumu",
            "Öğrenci PC'de ELab-Setup.exe → Öğrenci bilgisayarı → BT Lab 1 → 6 haneli kodu girin (5 yanlış denemede kod yenilenir).",
            Badge::new(if s.enroll_open { "Açık" } else { "Kapalı" })
                .variant(if s.enroll_open { BadgeVariant::Accent } else { BadgeVariant::Neutral })
                .build(k),
            k,
        ))
        .child(settings_row_divider(sp))
        .child(
            row()
                .w_full()
                .px(16.0)
                .py(12.0)
                .gap(8.0)
                .center_y()
                .child(
                    row()
                        .px(12.0)
                        .py(6.0)
                        .radius(6.0)
                        .fill(c.bg_base)
                        .border(1.0, sp.card_border)
                        .child(
                            text(if s.enroll_open { s.enroll_code.clone() } else { "— — —  — — —".to_owned() })
                                .font(k.ty.mono)
                                .color(if s.enroll_open { c.text_accent } else { c.text_faint }),
                        ),
                )
                .child(el().grow(1.0))
                .child(
                    Button::new("Yeni kod")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(AppState::regenerate_enroll_code)
                        .build(k)
                        .key("btn-regen-code"),
                )
                .child(
                    Button::new(if s.enroll_open { "Kapat" } else { "Kaydı Aç" })
                        .variant(if s.enroll_open { ButtonVariant::Danger } else { ButtonVariant::Contrast })
                        .control_size(ControlSize::Small)
                        .on_press(AppState::toggle_enroll)
                        .build(k)
                        .key("btn-toggle-enroll"),
                ),
        );

    col()
        .w_full()
        .gap(10.0)
        .child(settings_group_title("PC Kayıt Modu (SPAKE2)", k))
        .child(enroll_card)
        .child(el().h(6.0))
        .child(settings_group_title("İstemci Kaldırma Kodu", k))
        .child(
            omp_card(sp)
                .child(settings_row(
                    "Tek kullanımlık kaldırma kodu",
                    "Seçili öğrenci bilgisayarından istemciyi kaldırmak için 10 dakika geçerli çevrimdışı kod üretir.",
                    Badge::new(if s.selected_id.trim().is_empty() {
                        "Seçili PC yok".into()
                    } else {
                        format!("Hedef: {}", s.selected_id)
                    })
                    .variant(BadgeVariant::Accent)
                    .build(k),
                    k,
                ))
                .child(settings_row_divider(sp))
                .child(row().w_full().px(16.0).py(12.0).child(pc_chips))
                .child(settings_row_divider(sp))
                .child(
                    row()
                        .w_full()
                        .px(16.0)
                        .py(12.0)
                        .center_y()
                        .gap(12.0)
                        .child(
                            text("Sırlar REST/MCP'ye açılmaz; istemci kodu çevrimdışı doğrular.")
                                .font(k.ty.small)
                                .color(c.text_faint)
                                .grow(1.0),
                        )
                        .child(
                            Button::new(if s.selected_id.trim().is_empty() {
                                "Önce bir PC seçin".into()
                            } else {
                                format!("{} için kod üret", s.selected_id)
                            })
                            .icon(&icons::KEY)
                            .variant(ButtonVariant::Contrast)
                            .control_size(ControlSize::Small)
                            .on_press(AppState::issue_uninstall_code_selected)
                            .build(k)
                            .key("btn-settings-uninstall-code"),
                        ),
                ),
        )
}

fn settings_security_tab(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    col()
        .w_full()
        .gap(10.0)
        .child(settings_group_title("Acil Durum Paneli (Ctrl+Shift+F7)", k))
        .child(
            omp_card(sp)
                .child(settings_row(
                    "Öğretmen kurtarma parolası",
                    "En az 10 karakter olmalıdır. Düz parola saklanmaz veya ağda gönderilmez; yalnız Argon2id özeti istemcilere dağıtılır.",
                    Badge::new(if s.emergency_configured { "Yapılandırıldı" } else { "Parola ayarlı değil" })
                        .variant(if s.emergency_configured { BadgeVariant::Accent } else { BadgeVariant::Warning })
                        .build(k),
                    k,
                ))
                .child(settings_row_divider(sp))
                .child(
                    row()
                        .w_full()
                        .px(16.0)
                        .py(12.0)
                        .gap(8.0)
                        .center_y()
                        .child(
                            TextInput::new(&s.emergency_pass_edit)
                                .text_style(k.ty.small)
                                .secure()
                                .label("Acil durum parolası")
                                .placeholder("En az 10 karakterli öğretmen parolası")
                                .width(None)
                                .on_edit(|st: &mut AppState| &mut st.emergency_pass_edit)
                                .build(k)
                                .grow(1.0)
                                .key("inp-emergency-pass"),
                        )
                        .child(
                            Button::new("Kaydet ve dağıt")
                                .variant(ButtonVariant::Contrast)
                                .control_size(ControlSize::Small)
                                .on_press(AppState::save_emergency_password)
                                .build(k)
                                .key("btn-save-emergency-pass"),
                        ),
                ),
        )
}

/// "Kurulu 0.2.0: 14 · Eski: PC-03 (0.1.0) · Bilinmiyor: 1".
fn client_version_summary(s: &AppState) -> String {
    let current = env!("CARGO_PKG_VERSION");
    let mut same = 0usize;
    let mut unknown = 0usize;
    let mut old: Vec<String> = Vec::new();
    for pc in &s.pcs {
        if pc.app_version.is_empty() {
            unknown += 1;
        } else if pc.app_version == current {
            same += 1;
        } else {
            old.push(format!("{} ({})", pc.id, pc.app_version));
        }
    }
    if s.pcs.is_empty() {
        return "Henüz kayıtlı öğrenci PC'si yok.".into();
    }
    let mut out = format!("Güncel ({current}): {same}");
    if !old.is_empty() {
        out.push_str(&format!(" · Farklı sürüm: {}", old.join(", ")));
    }
    if unknown > 0 {
        out.push_str(&format!(" · Bilinmiyor: {unknown}"));
    }
    out.push_str(" · Eski sürümdeki PC'ler bağlandığında yeniden başlatılmadan kendiliğinden güncellenir.");
    out
}

/// Ayarlar → Bakım: installed/latest version, release notes, update button, channel.
fn version_card(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    use elab_update::github::Channel;
    use elab_update::ipc::UpdaterState as S;
    let c = &k.c;

    let status_sub: Option<String> = match (&s.updater, &s.updater_error) {
        (_, Some(_)) => None,
        (None, None) => None,
        (Some(u), None) => match u.state {
            S::Idle => u.available.as_ref().map(|r| format!("{} kullanılabilir", r.version)),
            S::Checking => None,
            S::Downloading => None,
            S::Ready => Some(format!(
                "{} kuruluma hazır{}",
                u.ready_version.as_deref().unwrap_or("Yeni sürüm"),
                if u.last_error.is_empty() { "" } else { " (son denetim başarısız)" }
            )),
            S::Installing => None,
            S::Error => Some(format!("Hata: {}", u.last_error)),
        },
    };

    let update_btn = if s.restart_pending
        || s.updater.as_ref().is_some_and(|u| u.state == S::Installing)
    {
        Button::new("Güncelleniyor…")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .on_press(|_: &mut AppState| {})
            .build(k)
            .key("btn-check-updates")
    } else if let Some(u) = &s.updater {
        match u.state {
            S::Checking => Button::new("Kontrol ediliyor…")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(|_: &mut AppState| {})
                .build(k)
                .key("btn-check-updates"),
            // 0 also means "still connecting": show no number until data really arrives.
            S::Downloading => Button::new(match u.download_percent {
                0 => "İndiriliyor…".to_owned(),
                p => format!("İndiriliyor… %{p}"),
            })
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(|_: &mut AppState| {})
                .build(k)
                .key("btn-check-updates"),
            S::Ready => Button::new("Yeniden başlat ve güncelle")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Small)
                .on_press(AppState::restart_for_update)
                .build(k)
                .key("btn-check-updates"),
            S::Idle | S::Error | S::Installing => Button::new("Güncelle")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(AppState::check_updates_now)
                .build(k)
                .key("btn-check-updates"),
        }
    } else {
        Button::new("Güncelle")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .on_press(AppState::check_updates_now)
            .build(k)
            .key("btn-check-updates")
    };

    let mut left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(format!("ELab {}", env!("CARGO_PKG_VERSION")))
                .font(k.ty.small_medium)
                .color(c.text_base),
        );
    if let Some(sub) = status_sub {
        left = left.child(text(sub).font(k.ty.small).color(c.text_muted));
    }

    let mut card = omp_card(sp).child(
        row()
            .w_full()
            .px(16.0)
            .py(12.0)
            .gap(12.0)
            .center_y()
            .child(left)
            .child(update_btn),
    );

    if embedded_release_pubkey().is_err() {
        card = card.child(settings_row_divider(sp)).child(
            row().w_full().px(16.0).py(10.0).child(
                Callout::new()
                    .variant(CalloutVariant::Neutral)
                    .title("Geliştirme derlemesi")
                    .description("Gömülü sürüm anahtarı yok; otomatik güncelleme kapalı (imzasız paket kabul edilmez).")
                    .build(k)
                    .w_full(),
            ),
        );
    }

    if let Some(err) = &s.updater_error {
        card = card.child(settings_row_divider(sp)).child(
            row().w_full().px(16.0).py(10.0).child(
                Callout::new()
                    .variant(CalloutVariant::Neutral)
                    .title("Güncelleme servisine ulaşılamıyor")
                    .description(format!("{err}. Kurulumu onarın veya ELabGuncelleyici servisini başlatın."))
                    .build(k)
                    .w_full(),
            ),
        );
    } else if let Some(u) = &s.updater {
        if let Some(r) = &u.available {
            let title = if r.prerelease { format!("Yenilikler — {} (Test)", r.version) } else { format!("Yenilikler — {}", r.version) };
            card = card.child(settings_row_divider(sp)).child(
                col()
                    .w_full()
                    .px(16.0)
                    .py(12.0)
                    .gap(4.0)
                    .child(text(title).font(k.ty.small_medium).color(c.text_base))
                    .child(
                        text(if r.notes.trim().is_empty() { "Sürüm notu yok.".to_owned() } else { r.notes.clone() })
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .wrap(),
                    ),
            );
        }
        let chan_seg = row()
            .padding(2.0)
            .gap(2.0)
            .radius(8.0)
            .fill(sp.seg_bg)
            .border(1.0, sp.card_border)
            .child(seg_btn(
                "chan-stable".into(),
                "Kararlı",
                u.channel == Channel::Stable,
                sp,
                k,
                |st: &mut AppState| st.set_update_channel(Channel::Stable),
            ))
            .child(seg_btn(
                "chan-beta".into(),
                "Test",
                u.channel == Channel::Beta,
                sp,
                k,
                |st: &mut AppState| st.set_update_channel(Channel::Beta),
            ));
        card = card.child(settings_row_divider(sp)).child(settings_row(
            "Güncelleme kanalı",
            "Test kanalı yalnız deneme laboratuvarı için önerilir.",
            chan_seg,
            k,
        ));
    }

    card
}

fn settings_maintenance_tab(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let update_card = if let Some(job) = &s.update_job {
        let mut host_rows = col().w_full();
        for (idx, item) in job.hosts.iter().enumerate() {
            if idx > 0 {
                host_rows = host_rows.child(settings_row_divider(sp));
            }
            let (lbl, var) = update_status_badge(item.status);
            let mut r = row()
                .w_full()
                .px(16.0)
                .py(10.0)
                .gap(8.0)
                .center_y()
                .child(text(item.host_id.clone()).font(k.ty.small_medium).color(c.text_base))
                .child(Badge::new(lbl).variant(var).build(k));
            if item.woken_by_wol {
                r = r.child(Badge::new("WoL").variant(BadgeVariant::Subtle).build(k));
            }
            if !item.message.is_empty() {
                r = r.child(text(item.message.clone()).font(k.ty.small).color(c.text_muted).truncate());
            }
            host_rows = host_rows.child(r);
        }
        let finished = job.is_finished();
        let failed = job.failed_count();
        let (btn_label, btn_variant) = if finished {
            ("Kapat", ButtonVariant::Neutral)
        } else {
            ("İşi iptal et", ButtonVariant::Danger)
        };
        let border_color = if finished && failed == 0 {
            sp.card_border
        } else if finished {
            c.warning.border
        } else {
            c.border_focus
        };
        let mut header = row()
            .w_full()
            .px(16.0)
            .py(12.0)
            .center_y()
            .gap(8.0)
            .child(
                text(format!(
                    "İstemci Güncellemesi v{} ({} KB) — {}/{} güncel",
                    job.version,
                    job.package_kb,
                    job.done_count(),
                    job.hosts.len()
                ))
                .font(k.ty.small_medium)
                .color(c.text_base),
            );
        if finished {
            let (lbl, var) = if failed > 0 {
                ("Tamamlandı (hata)", BadgeVariant::Warning)
            } else {
                ("Tamamlandı", BadgeVariant::Subtle)
            };
            header = header.child(Badge::new(lbl).variant(var).build(k));
        }
        header = header.child(el().grow(1.0)).child(
            Button::new(btn_label)
                .variant(btn_variant)
                .control_size(ControlSize::Small)
                .on_press(AppState::cancel_update_job)
                .build(k)
                .key("btn-cancel-update"),
        );
        let mut card = col()
            .w_full()
            .radius(10.0)
            .fill(sp.card_bg)
            .border(if finished { 1.0 } else { 1.5 }, border_color)
            .child(header);
        if !finished {
            card = card.child(
                row()
                    .w_full()
                    .px(16.0)
                    .pb(12.0)
                    .child(Progress::new(Some(job.progress_ratio())).build(k).w_full()),
            );
        }
        card.child(settings_row_divider(sp)).child(host_rows)
    } else {
        omp_card(sp).child(settings_row(
            "Otomatik istemci güncelleme",
            client_version_summary(s),
            Button::new("Şimdi güncelle")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(AppState::start_client_update)
                .build(k)
                .key("btn-start-client-update"),
            k,
        ))
    };

    col()
        .w_full()
        .gap(10.0)
        .child(settings_group_title("Sunucu Sürümü", k))
        .child(version_card(s, sp, k).key("version-card"))
        .child(el().h(6.0))
        .child(settings_group_title("Öğrenci PC'leri", k))
        .child(update_card.key("update-job-card"))
        .child(el().h(6.0))
        .child(settings_group_title("Şifreli Sunucu Yedeği (.lkb)", k))
        .child(
            omp_card(sp)
                .child(settings_row(
                    "Argon2id + XChaCha20-Poly1305 yedek",
                    "CA anahtarı, kayıtlı istemciler, kaldırma sırları, oda düzeni ve engelli site listesi en az 12 karakterli parola ile şifrelenir (MCP'ye kapalı).",
                    el().w(0.0),
                    k,
                ))
                .child(settings_row_divider(sp))
                .child(
                    col()
                        .w_full()
                        .px(16.0)
                        .py(12.0)
                        .gap(8.0)
                        .child(
                            TextInput::new(&s.backup_path_edit)
                                .text_style(k.ty.small)
                                .label("Yedek dosya yolu (.lkb)")
                                .placeholder(r"C:\Yedek\BT-Lab-1.lkb")
                                .width(None)
                                .clear_button()
                                .on_edit(|st: &mut AppState| &mut st.backup_path_edit)
                                .build(k)
                                .key("inp-backup-path"),
                        )
                        .child(
                            row()
                                .w_full()
                                .gap(8.0)
                                .center_y()
                                .child(
                                    TextInput::new(&s.backup_pass_edit)
                                        .text_style(k.ty.small)
                                        .secure()
                                        .label("Yedek parolası")
                                        .placeholder("En az 12 karakterli yedek parolası")
                                        .width(None)
                                        .on_edit(|st: &mut AppState| &mut st.backup_pass_edit)
                                        .build(k)
                                        .grow(1.0)
                                        .key("inp-backup-pass"),
                                )
                                .child(
                                    Button::new("Geri yükle")
                                        .variant(ButtonVariant::Neutral)
                                        .control_size(ControlSize::Small)
                                        .on_press(AppState::import_backup)
                                        .build(k)
                                        .key("btn-backup-import"),
                                )
                                .child(
                                    Button::new("Yedek al")
                                        .variant(ButtonVariant::Contrast)
                                        .control_size(ControlSize::Small)
                                        .on_press(AppState::export_backup)
                                        .build(k)
                                        .key("btn-backup-export"),
                                ),
                        ),
                ),
        )
}

fn settings_audit_tab(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let recent = s.audit.recent(20);
    let mut card = omp_card(sp);
    if recent.is_empty() {
        card = card.child(
            row().w_full().px(16.0).py(14.0).child(
                text("Henüz denetim kaydı yok.")
                    .font(k.ty.small)
                    .color(c.text_faint),
            ),
        );
    } else {
        for (i, e) in recent.iter().rev().enumerate() {
            if i > 0 {
                card = card.child(settings_row_divider(sp));
            }
            let targets = if e.targets.is_empty() {
                "—".to_owned()
            } else if e.targets.len() <= 3 {
                e.targets.join(", ")
            } else {
                format!("{} +{}", e.targets[..2].join(", "), e.targets.len() - 2)
            };
            card = card.child(
                row()
                    .w_full()
                    .px(16.0)
                    .py(10.0)
                    .gap(8.0)
                    .center_y()
                    .child(Badge::new(e.actor.clone()).variant(BadgeVariant::Subtle).build(k))
                    .child(text(e.action.clone()).font(k.ty.small_medium).color(c.text_base))
                    .child(text(targets).font(k.ty.small).color(c.text_muted).truncate())
                    .child(el().grow(1.0))
                    .child(text(e.result.clone()).font(k.ty.small).color(c.text_faint)),
            );
        }
    }

    col()
        .w_full()
        .gap(10.0)
        .child(settings_group_title("Denetim Kayıtları (audit.log)", k))
        .child(
            text("Son 20 yönetici ve sistem olayı (en yeni en üstte).")
                .font(k.ty.small)
                .color(c.text_muted),
        )
        .child(card)
}

pub(crate) fn settings_view(s: &AppState, dark: bool, k: &Kit) -> El {
    let c = &k.c;
    let sp = SettingsPalette::for_mode(dark);
    let enroll_badge = s.enroll_open.then_some(("Açık", BadgeVariant::Accent));
    let maint_badge = s
        .update_job
        .as_ref()
        .filter(|j| !j.is_finished())
        .map(|_| ("Aktif", BadgeVariant::Warning));

    let alarm_cnt = s.alarm_ids().len();
    let alarm_badge = (alarm_cnt > 0).then_some(("Alarm", BadgeVariant::Danger));
    type NavSpec<'a> = (SettingsTab, &'static rune::Icon, Option<(&'a str, BadgeVariant)>);
    let app_items: [NavSpec<'_>; 2] = [
        (SettingsTab::General, &icons::SETTINGS, None),
        (SettingsTab::Enroll, &icons::PLUS, enroll_badge),
    ];
    let sys_items: [NavSpec<'_>; 5] = [
        (SettingsTab::Freeze, &icons::SNOW, alarm_badge),
        (SettingsTab::Restrictions, &icons::SHIELD, None),
        (SettingsTab::Security, &icons::KEY, None),
        (SettingsTab::Maintenance, &icons::FOLDER, maint_badge),
        (SettingsTab::Audit, &icons::SHIELD, None),
    ];

    let mut sidebar_nav = col().w_full().gap(2.0);
    let app_visible: Vec<_> = app_items
        .into_iter()
        .filter(|(t, _, _)| settings_tab_matches(*t, &s.settings_search.text))
        .collect();
    if !app_visible.is_empty() {
        sidebar_nav = sidebar_nav.child(
            row()
                .w_full()
                .px(10.0)
                .pt(6.0)
                .pb(4.0)
                .child(text("Uygulama").font(k.ty.small).color(c.text_faint)),
        );
        for (tab, ic, badge) in app_visible {
            sidebar_nav = sidebar_nav.child(settings_nav_item(s, tab, ic, badge, sp, k));
        }
    }

    let sys_visible: Vec<_> = sys_items
        .into_iter()
        .filter(|(t, _, _)| settings_tab_matches(*t, &s.settings_search.text))
        .collect();
    if !sys_visible.is_empty() {
        sidebar_nav = sidebar_nav.child(
            row()
                .w_full()
                .px(10.0)
                .pt(14.0)
                .pb(4.0)
                .child(text("Sistem").font(k.ty.small).color(c.text_faint)),
        );
        for (tab, ic, badge) in sys_visible {
            sidebar_nav = sidebar_nav.child(settings_nav_item(s, tab, ic, badge, sp, k));
        }
    }

    let sidebar = col()
        .w(224.0)
        .h_full()
        .padding(12.0)
        .gap(10.0)
        .fill(sp.sidebar_bg)
        .child(
            row()
                .w_full()
                .px(4.0)
                .pt(2.0)
                .pb(4.0)
                .gap(9.0)
                .center_y()
                .child(
                    row()
                        .size(24.0, 24.0)
                        .center()
                        .radius(6.0)
                        .fill(sp.accent)
                        .child(icon(&icons::SETTINGS, 14.0).color(sp.badge_fg)),
                )
                .child(text("Ayarlar").font(k.ty.small_medium).color(c.text_base)),
        )
        .child(
            TextInput::new(&s.settings_search)
                .text_style(k.ty.small)
                .placeholder("Ayarlarda ara")
                .width(None)
                .clear_button()
                .on_edit(|st: &mut AppState| &mut st.settings_search)
                .build(k)
                .key("settings-search"),
        )
        .child(
            col()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(sidebar_nav),
        )
        .child(
            row()
                .w_full()
                .px(6.0)
                .pt(8.0)
                .center_y()
                .child(
                    text(format!("v{}", env!("CARGO_PKG_VERSION")))
                        .font(k.ty.small)
                        .color(c.text_faint),
                ),
        );

    let close_btn = {
        let b = row()
            .key("btn-close-settings")
            .role("button")
            .label("Kapat".to_owned())
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .size(28.0, 28.0)
            .center()
            .radius(6.0)
            .on_press(AppState::close_settings)
            .child(icon(&icons::CLEAR, 15.0).color(c.text_muted));
        k.surface_state(b, rune_kit_core::State::Rest, Color::TRANSPARENT, c.hover, c.pressed, true)
    };

    let content_header = row()
        .w_full()
        .h(54.0)
        .px(26.0)
        .center_y()
        .child(text(s.settings_tab.title().to_owned()).font(k.ty.small_medium).color(c.text_base))
        .child(el().grow(1.0))
        .child(close_btn);

    let content = match s.settings_tab {
        SettingsTab::Freeze => freeze_view(s, sp, k),
        SettingsTab::Restrictions => restrictions_view(s, sp, k),
        SettingsTab::General => settings_general_tab(s, sp, k),
        SettingsTab::Enroll => settings_enroll_tab(s, sp, k),
        SettingsTab::Security => settings_security_tab(s, sp, k),
        SettingsTab::Maintenance => settings_maintenance_tab(s, sp, k),
        SettingsTab::Audit => settings_audit_tab(s, sp, k),
    };

    let right_pane = col()
        .grow(1.0)
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(sp.content_bg)
        .child(content_header)
        .child(
            col()
                .key(format!("settings-pane-{:?}", s.settings_tab))
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(col().w_full().px(26.0).pt(4.0).pb(24.0).child(content)),
        );

    row()
        .w_full()
        .max_w(980.0)
        .h(660.0)
        .min_h(0.0)
        .radius(12.0)
        .fill(sp.content_bg)
        .border(1.0, sp.card_border)
        .child(sidebar)
        .child(el().w(1.0).h_full().fill(sp.divider).a11y_hidden())
        .child(right_pane)
}
