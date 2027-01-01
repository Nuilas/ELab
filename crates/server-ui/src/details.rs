// SPDX-License-Identifier: GPL-3.0-or-later
//! Panel beside the cards: the class when nothing is chosen, one PC, or the chosen ones.

#![forbid(unsafe_code)]

use rune::{Color, El, ScrollSpec, col, el, icon, row, text};
use rune_kit_core::{Button, ButtonVariant, ControlSize};

use crate::class::{Tool, action_label};
use crate::icons;
use crate::model::{AppState, FreezeStatus, PcEntry, PcStatus, PowerConfirmAction};
use crate::monitor::{freeze_text, screen, version_text};
use crate::shell::{Tone, icon_btn, text_btn};
use crate::theme::AppTheme;

pub(crate) const PANEL_W: f32 = 314.0;
const PAD: f32 = 16.0;
const INNER_W: f32 = PANEL_W - 14.0 - 2.0 - 2.0 * PAD;

fn heading(words: &str, theme: &AppTheme) -> El {
    text(words.to_owned()).font(theme.kit.ty.small).color(theme.kit.c.text_faint)
}

fn section(title: &str, theme: &AppTheme) -> El {
    col().w_full().gap(8.0).child(heading(title, theme))
}

fn rule(theme: &AppTheme) -> El {
    el().w_full().h(1.0).fill(theme.colors.divider).a11y_hidden()
}

/// Wide button with an icon, two of them side by side.
fn action(
    key: &'static str,
    ic: &'static rune::Icon,
    label: &str,
    active: bool,
    theme: &AppTheme,
    f: impl Fn(&mut AppState) + 'static,
) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let (bg, border, fg) = if active {
        (theme.colors.accent_soft, theme.colors.accent, theme.colors.accent)
    } else {
        (theme.colors.card, theme.colors.card_border, c.text_base)
    };
    let b = row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .w((INNER_W - 8.0) / 2.0)
        .h(34.0)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .border(1.0, border)
        .on_press(move |st: &mut AppState| f(st))
        .child(icon(ic, 14.0).color(if active { fg } else { c.text_muted }))
        .child(text(label.to_owned()).font(k.ty.small).color(fg).truncate().min_w(0.0));
    k.surface_state(b, rune_kit_core::State::Rest, bg, c.hover, c.pressed, true)
}

fn actions(items: Vec<El>) -> El {
    row().w_full().gap(8.0).flex_wrap().children(items)
}

/// Time of day of an audit entry; the day too when it is not today.
pub(crate) fn when(timestamp: &str) -> String {
    use chrono::{DateTime, Local};
    let Ok(at) = DateTime::parse_from_rfc3339(timestamp) else { return String::new() };
    let at = at.with_timezone(&Local);
    let today = at.date_naive() == Local::now().date_naive();
    at.format(if today { "%H:%M" } else { "%d.%m %H:%M" }).to_string()
}

pub(crate) fn panel(s: &AppState, theme: &AppTheme) -> El {
    let body = match (s.only_selected(), s.selected_ids.len()) {
        (Some(pc), _) => one_pc(s, pc, theme),
        (None, 0) => whole_class(s, theme),
        (None, _) => several(s, theme),
    };
    col()
        .key("details-panel")
        .role("complementary")
        .label("Ayrıntılar")
        .w(PANEL_W)
        .h_full()
        .fill(theme.colors.canvas)
        .pr(14.0)
        .pb(14.0)
        .child(
            col()
                .key("details-scroll")
                .w_full()
                .h_full()
                .radius(theme.kit.radius.md)
                .clip_rounded(theme.kit.radius.md)
                .fill(theme.colors.card)
                .border(1.0, theme.colors.card_border)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(body.w_full().padding(PAD).gap(16.0)),
        )
}

// ---- Nothing chosen ----------------------------------------------------------------------------

fn whole_class(s: &AppState, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let on = s.pcs.iter().filter(|p| p.is_on()).count();
    let summary = match s.pcs.len() {
        0 => "Henüz kayıtlı bilgisayar yok".to_owned(),
        n if n == on => format!("{n} bilgisayarın hepsi açık"),
        n => format!("{on} açık, {} kapalı", n - on),
    };
    let name = if s.lab_unnamed() { "Yeni laboratuvar" } else { &s.lab_name };
    let mut page = col().child(
        col()
            .w_full()
            .gap(2.0)
            .child(text(name.to_owned()).font(k.ty.body_medium).color(c.text_base).w_full().truncate())
            .child(text(summary).font(k.ty.small).color(c.text_muted)),
    );

    let problems = s.problems();
    // A freeze that was switched off is already in the strip above the cards, with its button.
    let listed: Vec<_> = problems.iter().filter(|(pc, _)| pc.freeze != crate::model::FreezeStatus::TamperedAlarm).collect();
    if !s.pcs.is_empty() && (problems.is_empty() || !listed.is_empty()) {
        let mut list = section("Dikkat", theme);
        if problems.is_empty() {
            list = list.child(
                row()
                    .key("no-problems")
                    .gap(8.0)
                    .center_y()
                    .child(icon(&icons::CHECK, 14.0).color(c.success.fg))
                    .child(text("Her şey yolunda").font(k.ty.small_medium).color(c.text_base)),
            );
        }
        for (pc, why) in listed.iter().take(5) {
            let id = pc.id.clone();
            list = list.child(
                row()
                    .key(format!("problem-{}", pc.id))
                    .role("button")
                    .label(format!("{}: {why}", pc.name()))
                    .focusable(true)
                    .cursor(rune::Cursor::Pointer)
                    .w_full()
                    .px(10.0)
                    .py(7.0)
                    .gap(10.0)
                    .center_y()
                    .radius(k.radius.md)
                    .fill(c.danger.bg)
                    .border(1.0, c.danger.border)
                    .on_press(move |st: &mut AppState| st.select_only_pc(id.clone()))
                    .child(icon(&icons::WARNING, 14.0).color(c.danger.fg))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(text(pc.name().to_owned()).font(k.ty.small_medium).color(c.text_base).w_full().truncate())
                            .child(text(why.clone()).font(k.ty.small).color(c.text_muted).w_full().truncate()),
                    ),
            );
        }
        if problems.len() > 5 {
            list = list.child(text(format!("ve {} bilgisayar daha", problems.len() - 5)).font(k.ty.small).color(c.text_muted));
        }
        page = page.child(list);
    }

    let mut quick = row().w_full().gap(6.0).flex_wrap();
    for (i, q) in s.prefs.quick.iter().take(8).enumerate() {
        quick = quick.child(
            text_btn(format!("panel-quick-{i}"), q.title.clone(), Tone::Normal, theme, move |st| st.open_quick(i))
                .help(q.target.text().to_owned()),
        );
    }
    quick = quick.child(text_btn("panel-quick-add", "+ Ekle", Tone::Normal, theme, |st| st.open_tool(Tool::Open)));
    page = page.child(section("Tüm sınıfta aç", theme).child(quick)).child(
        section("Ders", theme).child(actions(vec![
            action("panel-random", &icons::DICE, "Rastgele seç", false, theme, AppState::draw_random_pc),
            action("panel-normal", &icons::RESET, "Normale dön", false, theme, AppState::back_to_normal),
        ])),
    );

    let recent = s.audit.recent(6);
    if !recent.is_empty() {
        let mut list = section("Son işlemler", theme);
        for e in recent.iter().rev() {
            let who = match e.targets.as_slice() {
                [] => String::new(),
                [all] if all == "all" => "tüm sınıf".into(),
                [one] => s.name_of(one),
                many => format!("{} bilgisayar", many.len()),
            };
            let at = when(&e.timestamp);
            let at_w = if at.len() > 5 { 78.0 } else { 40.0 };
            list = list.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(text(at).font(k.ty.small).color(c.text_faint).w(at_w))
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .child(text(action_label(&e.action).to_owned()).font(k.ty.small).color(c.text_base).w_full().truncate())
                            .children(
                                (!who.is_empty()).then(|| text(who).font(k.ty.small).color(c.text_muted).w_full().truncate()),
                            ),
                    ),
            );
        }
        page = page.child(list);
    }
    page
}

// ---- Several PCs -------------------------------------------------------------------------------

fn several(s: &AppState, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let on = s.targets_on();
    let mut names = row().w_full().gap(6.0).flex_wrap();
    for id in &s.selected_ids {
        let gone = id.clone();
        names = names.child(
            row()
                .key(format!("chosen-{id}"))
                .role("button")
                .label(format!("{} seçimden çıkar", s.name_of(id)))
                .focusable(true)
                .cursor(rune::Cursor::Pointer)
                .h(26.0)
                .pl(9.0)
                .pr(6.0)
                .gap(5.0)
                .center()
                .radius(13.0)
                .fill(theme.colors.accent_soft)
                .hover_fill(c.hover)
                .on_press(move |st: &mut AppState| st.toggle_select_pc(gone.clone()))
                .child(text(s.name_of(id)).font(k.ty.small).color(c.text_base))
                .child(icon(&icons::CLEAR, 10.0).color(c.text_muted)),
        );
    }
    let power = |a| move |st: &mut AppState| st.request_power_confirm(a);
    col()
        .child(
            col()
                .w_full()
                .gap(2.0)
                .child(text(format!("{} bilgisayar seçili", s.selected_ids.len())).font(k.ty.body_medium).color(c.text_base))
                .child(text(format!("{on} tanesi açık. Komutlar yalnız bunlara gider.")).font(k.ty.small).color(c.text_muted).wrap()),
        )
        .child(actions(vec![
            action("many-lock", &icons::LOCK, "Kilitle", false, theme, |st| st.set_lock(&st.target_ids(), true, None)),
            action("many-unlock", &icons::UNLOCK, "Kilidi aç", false, theme, |st| st.set_lock(&st.target_ids(), false, None)),
            action("many-message", &icons::MESSAGE, "Mesaj", false, theme, |st| st.open_tool(Tool::Message)),
            action("many-files", &icons::FOLDER, "Dosya gönder", false, theme, AppState::open_files_modal),
            action("many-reboot", &icons::REFRESH, "Yeniden başlat", false, theme, power(PowerConfirmAction::Reboot)),
            action("many-shutdown", &icons::POWER, "Kapat", false, theme, power(PowerConfirmAction::Shutdown)),
        ]))
        .child(rule(theme))
        .child(
            section("Seçilenler", theme).child(names).child(
                row()
                    .gap(6.0)
                    .child(text_btn("many-group", "Grup olarak kaydet…", Tone::Normal, theme, |st| st.open_tool(Tool::Group)))
                    .child(text_btn("many-none", "Seçimi kaldır", Tone::Normal, theme, AppState::clear_selection)),
            ),
        )
}

// ---- One PC ------------------------------------------------------------------------------------

fn fact(name: &str, value: String, color: Color, theme: &AppTheme) -> El {
    let k = &theme.kit;
    row()
        .w_full()
        .gap(10.0)
        .items_start()
        .child(text(name.to_owned()).font(k.ty.small).color(k.c.text_muted).w(88.0))
        .child(text(value).font(k.ty.small).color(color).wrap().grow(1.0).min_w(0.0))
}

fn one_pc(s: &AppState, pc: &PcEntry, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let own = || pc.id.clone();
    let (watch, alias) = (own(), own());
    let status = match pc.status {
        PcStatus::Online => "Açık".to_owned(),
        PcStatus::Locked => "Ekranı kilitli".to_owned(),
        PcStatus::Offline => pc.last_seen().map_or_else(|| "Kapalı".into(), |t| format!("Kapalı, son görülme {t}")),
    };
    let sub = if pc.alias.trim().is_empty() { status } else { format!("{} · {status}", pc.id) };

    let mut picture = el()
        .key("pc-picture")
        .w_full()
        .radius(k.radius.md)
        .clip_rounded(k.radius.md)
        .border(1.0, theme.colors.card_border)
        .child(screen(pc, INNER_W, theme));
    if pc.is_on() {
        picture = picture
            .role("button")
            .label("Ekranı izle")
            .help("Büyük pencerede izler")
            .cursor(rune::Cursor::Pointer)
            .on_press(move |st: &mut AppState| st.start_remote_for(&watch, false));
    }
    let mut page = col()
        .child(
            row()
                .w_full()
                .gap(6.0)
                .items_start()
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(text(pc.name().to_owned()).font(k.ty.body_medium).color(c.text_base).w_full().truncate())
                        .child(text(sub).font(k.ty.small).color(c.text_muted).w_full().truncate()),
                )
                .child(icon_btn("pc-alias", &icons::PENCIL, "Ad ver", false, theme, move |st| st.open_tool(Tool::Alias(alias.clone()))))
                .child(icon_btn("act-select-none", &icons::CLEAR, "Seçimi kaldır (Esc)", false, theme, AppState::clear_selection)),
        )
        .child(picture);

    if let Some(why) = s.problem_of(pc) {
        let (seen, refreeze) = (own(), own());
        let fix = if pc.freeze == FreezeStatus::TamperedAlarm {
            text_btn("pc-refreeze", "Yeniden dondur", Tone::Danger, theme, move |st| st.freeze_host(refreeze.clone(), true, false))
        } else if pc.last_result.as_ref().is_some_and(|r| !r.ok) {
            text_btn("pc-problem-seen", "Gördüm", Tone::Normal, theme, move |st| st.mark_result_seen(&seen))
        } else {
            text_btn("pc-problem-update", "Güncellemeyi aç", Tone::Normal, theme, |st| {
                st.open_settings_tab(crate::model::SettingsTab::Maintenance);
            })
        };
        page = page.child(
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
        );
    }

    let power = |a| move |st: &mut AppState| st.request_power_confirm(a);
    if pc.is_on() {
        let [control, look, show, lock, files, shot] = [(); 6].map(|()| own());
        let session = s.remote_session_for(&pc.id);
        let shown = s.broadcast_active && s.broadcast_source_host.as_deref() == Some(pc.id.as_str());
        let locked = pc.status == PcStatus::Locked;
        page = page.child(actions(vec![
            action("pc-control", &icons::POINTER, "Kontrol et", session.is_some_and(|r| r.control), theme, move |st| {
                st.start_remote_for(&control, true);
            }),
            action("pc-watch", &icons::EYE, "İzle", session.is_some_and(|r| !r.control), theme, move |st| {
                st.start_remote_for(&look, false);
            }),
            action(
                "pc-lock",
                if locked { &icons::UNLOCK } else { &icons::LOCK },
                if locked { "Kilidi aç" } else { "Kilitle" },
                locked,
                theme,
                move |st| st.set_lock(std::slice::from_ref(&lock), !locked, None),
            ),
            action("pc-message", &icons::MESSAGE, "Mesaj", false, theme, |st| st.open_tool(Tool::Message)),
            action("pc-files", &icons::FOLDER, "Dosyaları", false, theme, move |st| st.open_files_of(files.clone())),
            action(
                "pc-show",
                &icons::CAST,
                if shown { "Yayını durdur" } else { "Sınıfa göster" },
                shown,
                theme,
                move |st| st.broadcast_student_host(show.clone()),
            ),
            action("pc-shot", &icons::CAMERA, "Ekranı kaydet", false, theme, move |st| st.save_screenshot(shot.clone())),
            action("pc-reboot", &icons::REFRESH, "Yeniden başlat", false, theme, power(PowerConfirmAction::Reboot)),
        ]));
    } else {
        page = page.child(actions(vec![
            action("pc-wake", &icons::BOLT, "Aç", false, theme, power(PowerConfirmAction::Wake)),
            action("pc-forget", &icons::TRASH, "Kaydını sil", false, theme, power(PowerConfirmAction::Forget)),
        ]));
    }

    let (version, old) = version_text(pc);
    let mut blocked = Vec::new();
    for (on, name) in [(pc.wan_blocked, "internet"), (pc.usb_blocked, "USB bellek"), (pc.sites_blocked, "site listesi")] {
        if on {
            blocked.push(name);
        }
    }
    let or_dash = |t: &str| if t.trim().is_empty() { "—".to_owned() } else { t.to_owned() };
    let mut facts = section("Bilgiler", theme);
    if pc.is_on() {
        facts = facts.child(fact("Şu anda", or_dash(&pc.fg_app), c.text_base, theme));
    }
    facts = facts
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
    page.child(rule(theme)).child(facts)
}

/// A PC that was just drawn, large enough to be read from the back of the room.
pub(crate) fn random_result(s: &AppState, id: &str, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let Some(pc) = s.pcs.iter().find(|p| p.id == id) else { return el() };
    let show = id.to_owned();
    col()
        .w_full()
        .gap(16.0)
        .items_center()
        .child(
            col()
                .w_full()
                .py(26.0)
                .gap(4.0)
                .center()
                .radius(k.radius.lg)
                .fill(theme.colors.accent_soft)
                .child(text(pc.name().to_owned()).font(rune::TextStyle::new(34.0, 600.0)).color(theme.colors.accent))
                .child(text(pc.fg_app.clone()).font(k.ty.small).color(c.text_muted)),
        )
        .child(
            row()
                .gap(8.0)
                .child(
                    Button::new("Başka birini seç")
                        .icon(&icons::DICE)
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Small)
                        .on_press(AppState::draw_random_pc)
                        .build(k)
                        .key("random-again"),
                )
                .child(
                    Button::new("Ekranını sınıfa göster")
                        .variant(ButtonVariant::Contrast)
                        .control_size(ControlSize::Small)
                        .on_press(move |st: &mut AppState| {
                            st.close_tool();
                            st.broadcast_student_host(show.clone());
                        })
                        .build(k)
                        .key("random-show"),
                ),
        )
}
