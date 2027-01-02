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

use crate::class::{NetSwitch, SwitchState};
use crate::icons;
use crate::model::{AppState, FreezeStatus, PowerConfirmAction, SettingsTab, UpdateJobSummary};
use crate::theme::SettingsPalette;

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
                FreezeStatus::ThawedByTeacher => Badge::new("Bakımda").variant(BadgeVariant::Neutral).build(k),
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
                            .on_press(move |st: &mut AppState| st.ask_for_pc(PowerConfirmAction::Thaw, id_off.clone()))
                            .build(k)
                            .key(format!("frz-off-{}", pc.id)),
                    );
                } else {
                    actions = actions.child(
                        Button::new("Dondur")
                            .variant(ButtonVariant::Neutral)
                            .control_size(ControlSize::Small)
                            .on_press(move |st: &mut AppState| st.ask_for_pc(PowerConfirmAction::Freeze, id_on.clone()))
                            .build(k)
                            .key(format!("frz-on-{}", pc.id)),
                    );
                }
                actions = actions.child(
                    Button::new("O: Temizle")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| st.ask_for_pc(PowerConfirmAction::ClearFolder, id_clr.clone()))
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
                            text(pc.pc_name().to_owned())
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
                .child(kpi("Donuk", frozen, c.text_base))
                .child(kpi("İzinsiz Kapatıldı", alarms, if alarms > 0 { c.danger.fg } else { c.text_base }))
                .child(kpi("Öğretmen Çözdü", thawed, c.text_base))
                .child(kpi("Dondurma Yok (Pro)", pro, c.text_muted)),
        )
        .child(el().h(12.0))
        .child(settings_group_title("Bilgisayarlar", k))
        .child(list_card)
        .child(
            text("Ödev klasörünün (O:) boyutu yalnız kurulum sırasında belirlenir.")
                .font(k.ty.small)
                .color(c.text_faint)
                .wrap(),
        )
}

fn restrictions_view(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let sites_on = s.class_switch_state(NetSwitch::Sites) == SwitchState::Blocked;
    let left_open = s.sites_left_open();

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

    let mut block_card = omp_card(sp).child(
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
                        text("Listedeki siteler tüm sınıfta açılmasın")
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
                    .label("Site engeli")
                    .on_toggle(AppState::toggle_global_sites)
                    .build(k)
                    .key("sw-sites"),
            ),
    );
    if !left_open.is_empty() {
        const SHOWN: usize = 4;
        let mut names = left_open.iter().take(SHOWN).copied().collect::<Vec<_>>().join(", ");
        if left_open.len() > SHOWN {
            names.push_str(&format!(" ve {} bilgisayar daha", left_open.len() - SHOWN));
        }
        block_card = block_card.child(settings_row_divider(sp)).child(settings_row(
            format!("Engel şu bilgisayarlarda açık değil: {names}"),
            "Kapalı bilgisayara engel, açıldığında uygulanır.",
            Button::new("Hepsinde aç")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(|st: &mut AppState| st.set_switch(NetSwitch::Sites, true, None))
                .build(k)
                .key("btn-sites-all"),
            k,
        ));
    }

    col()
        .w_full()
        .gap(10.0)
        .child(settings_group_title("Site engeli", k))
        .child(block_card)
        .child(el().h(12.0))
        .child(settings_group_title(
            &format!("Engelli siteler ({})", s.blocked_sites.len()),
            k,
        ))
        .child(sites_card)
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
    let bg = if active { sp.nav_active_bg } else { Color::TRANSPARENT };
    let item = nav_row(format!("st-tab-{tab:?}"), "tab", tab.title(), ic, fg, k)
        .on_press(move |st: &mut AppState| st.settings_tab = tab)
        .child(el().grow(1.0))
        .children(badge.map(|(words, variant)| Badge::new(words).variant(variant).build(k)));
    k.surface_state(item, rune_kit_core::State::Rest, bg, c.hover, c.pressed, true)
}

fn nav_row(key: String, role: &'static str, label: &'static str, ic: &'static rune::Icon, fg: Color, k: &Kit) -> El {
    row()
        .key(key)
        .role(role)
        .label(label)
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .w_full()
        .h(24.0)
        .px(6.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .child(icon(ic, 16.0).color(fg))
        .child(text(label).font(k.ty.ui_medium).color(fg))
}

fn omp_card(sp: SettingsPalette) -> El {
    col()
        .w_full()
        .radius(8.0)
        .fill(sp.settings_card)
        .border(1.0, sp.divider)
}

fn settings_row_divider(sp: SettingsPalette) -> El {
    row().w_full().px(16.0).a11y_hidden().child(el().grow(1.0).h(1.0).fill(sp.card_border))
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

pub(crate) fn seg_btn(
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
        SettingsTab::General => "genel görünüm tema koyu açık sistem yayın fps 30 60 unicast multicast akıcılık bağlantı kilit mcp",
        SettingsTab::Enroll => "kayıt kaldırma istemci kod pin pc",
        SettingsTab::Security => "güvenlik ca sertifika parmak izi anahtar",
        SettingsTab::Mcp => "mcp ai ajan yapay zeka port adres token şifre auth exec komut ssh",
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
        .on_press(move |st: &mut AppState| st.set_theme(target))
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
        .child(theme_seg_btn("Sistem", None, s.prefs.dark, sp, k))
        .child(theme_seg_btn("Açık", Some(false), s.prefs.dark, sp, k))
        .child(theme_seg_btn("Koyu", Some(true), s.prefs.dark, sp, k));

    let lab_name = row()
        .gap(8.0)
        .center_y()
        .child(
            TextInput::new(&s.lab_edit)
                .text_style(k.ty.small)
                .label("Laboratuvar adı")
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.lab_edit)
                .build(k)
                .w(170.0)
                .key("inp-lab-name"),
        )
        .child(
            Button::new("Kaydet")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(AppState::save_lab_name)
                .build(k)
                .key("btn-lab-name"),
        );
    col()
        .w_full()
        .gap(10.0)
        .child(settings_group_title("Laboratuvar", k))
        .child(omp_card(sp).child(settings_row(
            "Laboratuvarın adı",
            "Öğrenci bilgisayarı kaydederken görünür. Kayıtlı bilgisayarlar bağlı kalır.",
            lab_name,
            k,
        )))
        .child(el().h(12.0))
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
        .child(el().h(12.0))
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
        .child(el().h(12.0))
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
                                    text("Bağlantı kopunca kilidi ve sesi aç (60 sn)")
                                        .font(k.ty.small_medium)
                                        .color(c.text_base),
                                )
                                .child(
                                    text("Bağlantı 60 sn kesilirse öğrenci bilgisayarı kilitli ya da sessiz kalmaz.")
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
                ),
        )
}

fn enroll_code_card(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    col()
        .w_full()
        .radius(8.0)
        .fill(sp.settings_card)
        .border(1.0, if s.enroll_open { sp.accent } else { sp.divider })
        .child(settings_row(
            "Kayıt kodu",
            format!("Öğrenci bilgisayarında ELab-Setup.exe dosyasını açın, “Öğrenci Bilgisayarı”nı seçip bu kodu yazın. Laboratuvar adı boş kalabilir ya da “{}” yazılır. 5 yanlış denemede kod yenilenir.", s.lab_name),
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
                                .font(rune::TextStyle::new(22.0, 600.0))
                                .color(if s.enroll_open { sp.accent } else { c.text_faint }),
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
        )
}

fn settings_enroll_tab(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let mut pc_chips = row().w_full().gap(6.0).flex_wrap();
    if s.pcs.is_empty() {
        pc_chips = pc_chips.child(text("Henüz kayıtlı öğrenci bilgisayarı yok.").font(k.ty.small).color(c.text_faint));
    }
    for pc in &s.pcs {
        let id = pc.id.clone();
        pc_chips = pc_chips.child(
            Button::new(pc.pc_name().to_owned())
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Small)
                .on_press(move |st: &mut AppState| st.issue_uninstall_code(id.clone()))
                .build(k)
                .key(format!("uninstall-code-{}", pc.id)),
        );
    }
    // Stays until its ten minutes are over: it has to be typed at the student PC.
    let issued = s.uninstall_code.as_ref().and_then(|(id, code, until)| {
        let left = until.checked_duration_since(std::time::Instant::now())?;
        Some((id.clone(), code.clone(), left.as_secs().div_ceil(60)))
    });

    let enroll_card = if s.lab_unnamed() {
        omp_card(sp).child(settings_row(
            "Önce laboratuvara ad verin",
            "Kayıt kodu, adı kaydedince burada görünür.",
            crate::tools::new_lab_name(true, s, k).w(280.0),
            k,
        ))
    } else {
        enroll_code_card(s, sp, k)
    };

    col()
        .w_full()
        .gap(10.0)
        .child(settings_group_title("Yeni bilgisayar ekle", k))
        .child(enroll_card)
        .child(el().h(12.0))
        .child(settings_group_title("Bilgisayardan kaldır", k))
        .child(
            omp_card(sp)
                .child(
                    col()
                        .w_full()
                        .px(16.0)
                        .py(12.0)
                        .gap(10.0)
                        .child(
                            text("ELab'ı kaldıracağınız bilgisayara tıklayın. Kod 10 dakika ve yalnız o bilgisayarda geçerlidir.")
                                .font(k.ty.small)
                                .color(c.text_muted)
                                .wrap(),
                        )
                        .child(pc_chips),
                )
                .children(issued.map(|(id, code, minutes)| {
                    row()
                        .key("uninstall-code")
                        .w_full()
                        .px(16.0)
                        .py(12.0)
                        .gap(12.0)
                        .center_y()
                        .fill(sp.row_active_bg)
                        .child(icon(&icons::KEY, 15.0).color(sp.accent))
                        .child(text(format!("{} kaldırma kodu", s.pc_name_of(&id))).font(k.ty.small_medium).color(c.text_base))
                        .child(text(code).font(rune::TextStyle::new(18.0, 600.0)).color(sp.accent))
                        .child(el().grow(1.0))
                        .child(text(format!("{minutes} dk geçerli")).font(k.ty.small).color(c.text_muted))
                })),
        )
}

fn settings_security_tab(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    col()
        .w_full()
        .gap(10.0)
        .child(settings_group_title("Acil durum paneli", k))
        .child(
            omp_card(sp)
                .child(settings_row(
                    "Öğretmen kurtarma parolası",
                    "Bağlantı yokken öğrenci bilgisayarında Ctrl+Shift+F7 ile açılan panelin parolası. En az 10 karakter; parolanın kendisi saklanmaz.",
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
    out.push_str(" · Eski ya da test sürümündeki PC'ler bağlandığında yeniden başlatılmadan bu sürüme geçer.");
    out
}

/// The channel offers a stable release with a lower number than the running test release.
fn goes_back(u: &elab_update::ipc::UpdaterStatus, running: &str) -> bool {
    u.ready_version.as_deref().is_some_and(|v| elab_update::is_older(v, running))
}

/// What the updater has, under the running version; `None` while its button already says it.
fn update_state_text(u: &elab_update::ipc::UpdaterStatus, running: &str) -> Option<String> {
    use elab_update::ipc::UpdaterState as S;
    match u.state {
        S::Idle => match &u.available {
            Some(r) => Some(format!("{} kullanılabilir", r.version)),
            None => (u.last_check_unix > 0).then(|| "Bu kanalda yeni sürüm yok.".to_owned()),
        },
        S::Ready => {
            let version = u.ready_version.as_deref().unwrap_or("Yeni sürüm");
            let failed = if u.last_error.is_empty() { "" } else { " (son denetim başarısız)" };
            Some(if goes_back(u, running) {
                format!("Kararlı sürüm {version} hazır; kurulunca Test sürümünden çıkılır{failed}")
            } else {
                format!("{version} kuruluma hazır{failed}")
            })
        }
        S::Error => Some(format!("Hata: {}", u.last_error)),
        S::Checking | S::Downloading | S::Installing => None,
    }
}

/// Ayarlar → Güncelleme ve yedek: installed/latest version, release notes, update button, channel.
fn version_card(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    use elab_update::github::Channel;
    use elab_update::ipc::UpdaterState as S;
    let c = &k.c;

    let running = env!("CARGO_PKG_VERSION");
    let status_sub = match (&s.updater, &s.updater_error) {
        (Some(u), None) => update_state_text(u, running),
        _ => None,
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
            S::Ready => Button::new(if goes_back(u, running) { "Kararlı sürüme geç" } else { "Yeniden başlat ve güncelle" })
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
            text(format!("ELab {running}"))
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

    card = card.child(settings_row_divider(sp)).child(settings_row(
        "Sürüm notları",
        "Kurulu sürümde eklenenler, düzeltilenler ve çıkarılanlar.",
        Button::new("Göster")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .on_press(AppState::open_release_notes)
            .build(k)
            .key("btn-release-notes"),
        k,
    ));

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
                    .child(match elab_update::changelog::parse_notes(&r.notes) {
                        Some(notes) => crate::release_notes::notes_list(&notes, k).pt(4.0),
                        None => text(if r.notes.trim().is_empty() { "Sürüm notu yok.".to_owned() } else { r.notes.clone() })
                            .font(k.ty.small)
                            .color(c.text_muted)
                            .wrap(),
                    }),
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
            "Yeni özellikler önce Test'te çıkar. Kararlı'ya istediğiniz zaman dönebilirsiniz.",
            chan_seg,
            k,
        ));
    }

    card
}

/// Running or finished update of the student PCs: problems first, finished PCs in one line.
fn client_update_card(job: &UpdateJobSummary, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let (done, failed, total) = (job.done_count(), job.failed_count(), job.hosts.len());
    let finished = job.is_finished();
    let title = match (finished, failed) {
        (false, _) => format!("v{} sürümüne güncelleniyor", job.version),
        (true, 0) => format!("Tüm PC'ler v{} sürümünde", job.version),
        (true, n) => format!("{n} PC güncellenemedi"),
    };
    let size_mb = format!("{:.1}", job.package_kb as f64 / 1024.0).replace('.', ",");
    let mut header = row()
        .w_full()
        .px(16.0)
        .py(12.0)
        .gap(8.0)
        .center_y()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(title).font(k.ty.small_medium).color(c.text_base))
                .child(
                    text(format!("{done}/{total} PC güncel · paket {size_mb} MB"))
                        .font(k.ty.small)
                        .color(c.text_muted),
                ),
        );
    if finished && failed > 0 {
        header = header.child(
            Button::new("Yeniden dene")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Small)
                .on_press(AppState::start_client_update)
                .build(k)
                .key("btn-retry-update"),
        );
    }
    header = header.child(
        Button::new(if finished { "Kapat" } else { "İptal et" })
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Small)
            .on_press(AppState::cancel_update_job)
            .build(k)
            .key("btn-cancel-update"),
    );
    let mut card = omp_card(sp).child(header);
    // With one PC its own line already says everything.
    if !finished && total > 1 {
        card = card.child(
            row().w_full().px(16.0).pb(12.0).child(Progress::new(Some(job.progress_ratio())).build(k).w_full()),
        );
    }

    let rank = |st: HostUpdateStatus| match st {
        HostUpdateStatus::Hata | HostUpdateStatus::GeriAlindi => 0,
        HostUpdateStatus::Ulasilamadi => 1,
        HostUpdateStatus::Gonderildi => 2,
        HostUpdateStatus::Bekliyor => 3,
        HostUpdateStatus::Guncel => 4,
    };
    let mut open: Vec<_> = job.hosts.iter().filter(|h| h.status != HostUpdateStatus::Guncel).collect();
    open.sort_by_key(|h| rank(h.status));
    for item in &open {
        let (ic, color) = match rank(item.status) {
            0 => (&icons::CLEAR, c.danger.fg),
            1 => (&icons::POWER, c.warning.fg),
            2 => (&icons::REFRESH, sp.accent),
            _ => (&icons::MONITOR, c.text_faint),
        };
        let text_color = if rank(item.status) < 2 { color } else { c.text_muted };
        let mut line = row()
            .key(format!("upd-{}", item.host_id))
            .w_full()
            .px(16.0)
            .py(10.0)
            .gap(10.0)
            .center_y()
            .child(icon(ic, 14.0).color(color))
            .child(text(item.host_id.clone()).font(k.ty.small_medium).color(c.text_base))
            .child(text(item.status_text()).font(k.ty.small).color(text_color).wrap().grow(1.0).min_w(0.0));
        if let Some(p) = item.sending_percent {
            line = line.child(Progress::new(Some(f32::from(p) / 100.0)).build(k).w(140.0));
        }
        card = card.child(settings_row_divider(sp)).child(line);
    }
    if done > 0 && !open.is_empty() {
        let names: Vec<&str> =
            job.hosts.iter().filter(|h| h.status == HostUpdateStatus::Guncel).map(|h| h.host_id.as_str()).collect();
        card = card.child(settings_row_divider(sp)).child(
            row()
                .w_full()
                .px(16.0)
                .py(10.0)
                .gap(10.0)
                .center_y()
                .child(icon(&icons::CHECK_ALL, 14.0).color(c.text_faint))
                .child(
                    text(format!("Güncel: {}", names.join(", ")))
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                ),
        );
    }
    if open.iter().any(|h| h.status == HostUpdateStatus::Gonderildi) {
        card = card.child(settings_row_divider(sp)).child(
            row().w_full().px(16.0).py(10.0).child(
                text(format!(
                    "{} dakika içinde yeni sürümle bağlanmayan PC sorunlu olarak gösterilir.",
                    elab_server_core::update_job::UPDATE_ROLLBACK_DETECT_SECS / 60
                ))
                .font(k.ty.small)
                .color(c.text_faint)
                .wrap(),
            ),
        );
    }
    card
}

fn settings_mcp_tab(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let url = format!("http://{}:{}/mcp", s.mcp_bind, s.mcp_port);
    let is_public = s.mcp_bind.trim() == "0.0.0.0" || s.mcp_bind.trim() == "::";

    let mut card = col()
        .w_full()
        .gap(10.0)
        .child(settings_group_title("MCP Sunucusu (AI Ajan)", k))
        .child(
            omp_card(sp)
                .child(settings_row(
                    "HTTP MCP sunucusu",
                    format!("Durum: {} · Uç nokta: {url}", s.mcp_status),
                    Switch::new(s.mcp_enabled)
                        .label(if s.mcp_enabled { "Açık" } else { "Kapalı" })
                        .on_toggle(AppState::toggle_mcp_enabled)
                        .build(k)
                        .key("sw-mcp-enabled"),
                    k,
                ))
                .child(settings_row_divider(sp))
                .child(settings_row(
                    "Dinleme adresi",
                    "Varsayılan 127.0.0.1 (yalnız bu bilgisayar). Ağdan erişim için LAN IP yazın.",
                    TextInput::new(&s.mcp_bind_edit)
                        .text_style(k.ty.small)
                        .placeholder("127.0.0.1")
                        .label("MCP adresi")
                        .width(None)
                        .on_edit(|st: &mut AppState| &mut st.mcp_bind_edit)
                        .build(k)
                        .w(160.0)
                        .key("inp-mcp-bind"),
                    k,
                ))
                .child(settings_row_divider(sp))
                .child(settings_row(
                    "Port",
                    "AI ajanın bağlanacağı TCP portu (varsayılan 7081).",
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(
                            TextInput::new(&s.mcp_port_edit)
                                .text_style(k.ty.small)
                                .placeholder("7081")
                                .label("MCP portu")
                                .width(None)
                                .on_edit(|st: &mut AppState| &mut st.mcp_port_edit)
                                .build(k)
                                .w(90.0)
                                .key("inp-mcp-port"),
                        )
                        .child(
                            Button::new("Kaydet")
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Small)
                                .on_press(AppState::save_mcp_settings)
                                .build(k)
                                .key("btn-mcp-save"),
                        ),
                    k,
                )),
        );

    if is_public {
        card = card.child(
            Callout::new()
                .variant(CalloutVariant::Neutral)
                .title("Genel ağ dinleme uyarısı")
                .description("0.0.0.0 tüm ağ arayüzlerinden bağlantı kabul eder. Güçlü bir şifre/token kullanın ve yalnız güvenilir ağda açın.")
                .build(k)
                .w_full(),
        );
    }

    card = card
        .child(el().h(12.0))
        .child(settings_group_title("Kimlik Doğrulama (Token / Şifre)", k))
        .child(
            omp_card(sp)
                .child(settings_row(
                    "Bearer Token / Şifre",
                    "AI ajan Authorization: Bearer <token> başlığıyla bağlanır.",
                    el().w(0.0),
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
                        .child(if s.mcp_token_visible {
                            TextInput::new(&s.mcp_token_edit)
                                .text_style(k.ty.small)
                                .placeholder("Yeni şifre/token (en az 16 karakter)")
                                .label("MCP token")
                                .width(None)
                                .on_edit(|st: &mut AppState| &mut st.mcp_token_edit)
                                .build(k)
                                .grow(1.0)
                                .min_w(0.0)
                                .key("inp-mcp-token")
                        } else {
                            el()
                                .grow(1.0)
                                .h(32.0)
                                .px(10.0)
                                .center_y()
                                .radius(6.0)
                                .fill(c.bg_base)
                                .border(1.0, sp.card_border)
                                .child(
                                    text(if s.mcp_token.is_empty() { "—".to_owned() } else { "•".repeat(24) })
                                        .font(k.ty.mono)
                                        .color(c.text_muted),
                                )
                                .key("inp-mcp-token-masked")
                        })
                        .child(
                            Button::new(if s.mcp_token_visible { "Gizle" } else { "Göster" })
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Small)
                                .on_press(|st: &mut AppState| st.mcp_token_visible = !st.mcp_token_visible)
                                .build(k)
                                .key("btn-mcp-tok-vis"),
                        )
                        .child(
                            Button::new("Kopyala")
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Small)
                                .on_press(|st: &mut AppState| {
                                    let tok = st.mcp_token.clone();
                                    if !tok.is_empty() {
                                        crate::remote_viewer::copy_text_to_clipboard(&tok);
                                        st.status_banner = Some("MCP token panoya kopyalandı.".into());
                                    }
                                })
                                .build(k)
                                .key("btn-mcp-tok-copy"),
                        )
                        .child(
                            Button::new("Yenile")
                                .variant(ButtonVariant::Neutral)
                                .control_size(ControlSize::Small)
                                .on_press(AppState::regenerate_mcp_token)
                                .build(k)
                                .key("btn-mcp-tok-regen"),
                        ),
                ),
        )
        .child(el().h(12.0))
        .child(settings_group_title("İzinler", k))
        .child(
            omp_card(sp)
                .child(settings_row(
                    "Komut çalıştırma (exec)",
                    "Öğrenci PC'de mTLS üzerinden sabit argümanlı komut çalıştırır. Açıkken öğretmen onayı istemeden doğrudan çalışır.",
                    Switch::new(s.mcp_exec_enabled)
                        .label(if s.mcp_exec_enabled { "Açık" } else { "Kapalı" })
                        .on_toggle(AppState::toggle_mcp_exec_enabled)
                        .build(k)
                        .key("sw-mcp-exec"),
                    k,
                )),
        );
    card
}

fn settings_maintenance_tab(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let update_card = if let Some(job) = &s.update_job {
        client_update_card(job, sp, k)
    } else {
        omp_card(sp).child(settings_row(
            "Otomatik güncelleme",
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
        .child(settings_group_title("Bu bilgisayar", k))
        .child(version_card(s, sp, k).key("version-card"))
        .child(el().h(12.0))
        .child(settings_group_title("Öğrenci PC'leri", k))
        .child(update_card.key("update-job-card"))
        .child(el().h(12.0))
        .child(settings_group_title("Yedek", k))
        .child(
            omp_card(sp)
                .child(settings_row(
                    "Parolalı yedek",
                    "Kayıtlı bilgisayarları, oda düzenini ve engelli siteleri saklar. Bu bilgisayar değişirse öğrenci bilgisayarlarını yeniden kaydetmeniz gerekmez.",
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

/// Who did it, for the teacher.
fn actor_label(actor: &str) -> String {
    match actor {
        "app" => "Öğretmen".into(),
        "alarm" => "Uyarı".into(),
        "mcp" => "Yapay zekâ".into(),
        "system" => "Sistem".into(),
        other => other.strip_prefix("admin:").unwrap_or(other).to_owned(),
    }
}

fn settings_audit_tab(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let recent = s.audit.recent(50);
    let mut card = omp_card(sp);
    if recent.is_empty() {
        card = card.child(
            row().w_full().px(16.0).py(14.0).child(text("Henüz kayıt yok.").font(k.ty.small).color(c.text_faint)),
        );
    }
    for (i, e) in recent.iter().rev().enumerate() {
        if i > 0 {
            card = card.child(settings_row_divider(sp));
        }
        let names: Vec<String> = e.targets.iter().take(3).map(|t| s.pc_name_of(t)).collect();
        let who = match e.targets.as_slice() {
            [] => String::new(),
            [all] if all == "all" => "tüm sınıf".into(),
            many if many.len() > 3 => format!("{} +{}", names.join(", "), many.len() - 3),
            _ => names.join(", "),
        };
        let result = if e.result == "ok" { "tamam".to_owned() } else { e.result.clone() };
        card = card.child(
            row()
                .w_full()
                .px(16.0)
                .py(9.0)
                .gap(12.0)
                .center_y()
                .child(text(crate::details::when(&e.timestamp)).font(k.ty.small).color(c.text_faint).w(78.0))
                .child(text(actor_label(&e.actor)).font(k.ty.small).color(c.text_muted).w(76.0).truncate())
                .child(
                    text(crate::class::action_label(&e.action).to_owned())
                        .font(k.ty.small_medium)
                        .color(c.text_base)
                        .w(150.0)
                        .truncate(),
                )
                .child(text(who).font(k.ty.small).color(c.text_muted).truncate().grow(1.0).min_w(0.0))
                .child(text(result).font(k.ty.small).color(c.text_faint).truncate().max_w(200.0)),
        );
    }

    col()
        .w_full()
        .gap(10.0)
        .child(card)
}

/// Widths of the settings: menu, space beside it, content. They stand in the middle of the panel.
const SETTINGS_NAV_W: f32 = 190.0;
const SETTINGS_GAP: f32 = 34.0;
const SETTINGS_BODY_W: f32 = 677.0;
/// Free space above the settings, and the least beside them.
const SETTINGS_TOP: f32 = 40.0;
const SETTINGS_PAD: f32 = 24.0;

pub(crate) fn settings_view(s: &AppState, page_w: f32, dark: bool, k: &Kit) -> El {
    let c = &k.c;
    let sp = SettingsPalette::for_mode(dark);
    let enroll_badge = s.enroll_open.then_some(("Açık", BadgeVariant::Accent));
    let alarm_badge = (!s.alarm_ids().is_empty()).then_some(("Alarm", BadgeVariant::Danger));
    let mcp_badge = s.mcp_enabled.then_some(("Açık", BadgeVariant::Accent));
    type NavSpec<'a> = (SettingsTab, &'static rune::Icon, Option<(&'a str, BadgeVariant)>);
    let groups: [&[NavSpec<'_>]; 3] = [
        &[(SettingsTab::General, &icons::SETTINGS, None), (SettingsTab::Enroll, &icons::MONITOR, enroll_badge)],
        &[
            (SettingsTab::Freeze, &icons::SNOW, alarm_badge),
            (SettingsTab::Restrictions, &icons::SITES, None),
            (SettingsTab::Security, &icons::KEY, None),
        ],
        &[
            (SettingsTab::Mcp, &icons::MCP, mcp_badge),
            (SettingsTab::Maintenance, &icons::REFRESH, None),
            (SettingsTab::Audit, &icons::LIST, None),
        ],
    ];
    let mut items = col().w_full().gap(11.0);
    for group in groups {
        let found: Vec<El> = group
            .iter()
            .filter(|(tab, ..)| settings_tab_matches(*tab, &s.settings_search.text))
            .map(|&(tab, ic, badge)| settings_nav_item(s, tab, ic, badge, sp, k))
            .collect();
        if !found.is_empty() {
            items = items.child(col().w_full().gap(1.0).children(found));
        }
    }

    let back = nav_row("btn-close-settings".into(), "button", "Uygulamaya dön", &icons::BACK, c.text_muted, k)
        .help("Ekranlara dön (Esc)")
        .on_press(AppState::close_settings);
    let back = k.surface_state(back, rune_kit_core::State::Rest, Color::TRANSPARENT, c.hover, c.pressed, true);
    let search = row()
        .w_full()
        .h(24.0)
        .px(6.0)
        .center_y()
        .child(icon(&icons::SEARCH, 16.0).color(c.text_faint))
        .child(
            TextInput::new(&s.settings_search)
                .text_style(k.ty.ui)
                .label("Ayarlarda ara")
                .placeholder("Ara")
                .plain()
                .width(None)
                .on_edit(|st: &mut AppState| &mut st.settings_search)
                .build(k)
                .grow(1.0)
                .key("settings-search"),
        );
    let nav = col()
        .key("settings-nav")
        .w(SETTINGS_NAV_W)
        .h_full()
        .min_h(0.0)
        .pt(SETTINGS_TOP)
        .pb(16.0)
        .child(back)
        .child(el().h(30.0))
        .child(search)
        .child(el().h(10.0))
        .child(col().w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(items))
        .child(
            text(concat!("ELab ", env!("CARGO_PKG_VERSION"))).font(k.ty.small).color(c.text_faint).pl(6.0).pt(8.0),
        );

    let content = match s.settings_tab {
        SettingsTab::Freeze => freeze_view(s, sp, k),
        SettingsTab::Restrictions => restrictions_view(s, sp, k),
        SettingsTab::General => settings_general_tab(s, sp, k),
        SettingsTab::Enroll => settings_enroll_tab(s, sp, k),
        SettingsTab::Security => settings_security_tab(s, sp, k),
        SettingsTab::Mcp => settings_mcp_tab(s, sp, k),
        SettingsTab::Maintenance => settings_maintenance_tab(s, sp, k),
        SettingsTab::Audit => settings_audit_tab(s, sp, k),
    };
    let body_w = (page_w - SETTINGS_NAV_W - SETTINGS_GAP - 2.0 * SETTINGS_PAD).min(SETTINGS_BODY_W);
    let beside = ((page_w - SETTINGS_NAV_W - SETTINGS_GAP - body_w) / 2.0).max(SETTINGS_PAD).floor();
    let body = col()
        .w(body_w)
        .pt(SETTINGS_TOP)
        .pb(40.0)
        .child(text(s.settings_tab.title()).font(rune::TextStyle::new(14.0, 600.0)).color(c.text_base))
        .child(text(s.settings_tab.about()).font(k.ty.ui).color(c.text_muted).wrap().pt(4.0))
        .child(el().h(24.0))
        .child(content);

    row()
        .key("settings-page")
        .w_full()
        .h_full()
        .min_h(0.0)
        .pl(beside)
        .gap(SETTINGS_GAP)
        .child(nav)
        // As wide as the panel lets it be: the wheel also works beside the content.
        .child(
            col()
                .key(format!("settings-pane-{:?}", s.settings_tab))
                .grow(1.0)
                .min_w(0.0)
                .h_full()
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(body),
        )
}

#[cfg(test)]
mod tests {
    use elab_update::ipc::{UpdaterState, UpdaterStatus};

    use super::*;

    #[test]
    fn update_text_tells_the_way_back_from_an_update() {
        let ready = UpdaterStatus {
            state: UpdaterState::Ready,
            ready_version: Some("0.2.1".into()),
            ..Default::default()
        };
        assert!(!goes_back(&ready, "0.2.0") && goes_back(&ready, "0.3.0-beta.1"));
        assert_eq!(update_state_text(&ready, "0.2.0").unwrap(), "0.2.1 kuruluma hazır");
        assert!(update_state_text(&ready, "0.3.0-beta.1").unwrap().starts_with("Kararlı sürüm 0.2.1 hazır"));
        let mut idle = UpdaterStatus::default();
        assert_eq!(update_state_text(&idle, "0.2.0"), None, "nothing was looked up yet");
        idle.last_check_unix = 1;
        assert_eq!(update_state_text(&idle, "0.2.0").unwrap(), "Bu kanalda yeni sürüm yok.");
    }
}
