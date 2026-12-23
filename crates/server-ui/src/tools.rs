// SPDX-License-Identifier: GPL-3.0-or-later
//! The small windows of the main screen: message, lock note, open a page or program, countdown,
//! names, groups, the drawn PC, shortcuts; and the question before something is lost.

#![forbid(unsafe_code)]

use rune::{El, KeyEvent, TextEdit, Tx, col, el, icon, row, text};
use rune_kit_core::{Button, ButtonVariant, ControlSize, Dialog, Kit, TextInput};

use crate::class::{SavedList, Tool};
use crate::icons;
use crate::model::{AppState, PowerConfirmAction};
use crate::shell::{Tone, icon_btn, text_btn};
use crate::theme::AppTheme;

/// Text field that has the focus when its window opens (`first`) and acts on Enter.
fn field(
    key: &'static str,
    edit: &TextEdit,
    placeholder: &str,
    first: bool,
    k: &Kit,
    of: impl Fn(&mut AppState) -> &mut TextEdit + 'static,
    enter: impl Fn(&mut AppState) + 'static,
) -> El {
    let input = TextInput::new(edit)
        .text_style(k.ty.ui)
        .label(placeholder.to_owned())
        .placeholder(placeholder.to_owned())
        .width(None)
        .clear_button()
        .on_edit(of)
        .on_key_preview(move |st: &mut AppState, ev: &KeyEvent, _: &mut Tx| {
            let hit = ev.key == rune::Key::Enter;
            if hit {
                enter(st);
            }
            hit
        })
        .build(k)
        .key(key);
    if first { input.on_mount(move |_: &mut AppState, tx: &mut Tx| tx.focus(key, false)) } else { input }
}

fn button(
    key: &'static str,
    label: impl Into<String>,
    variant: ButtonVariant,
    k: &Kit,
    f: impl Fn(&mut AppState) + 'static,
) -> El {
    Button::new(label.into())
        .variant(variant)
        .control_size(ControlSize::Small)
        .on_press(move |st: &mut AppState| f(st))
        .build(k)
        .key(key)
}

/// Asks for the name of a new lab, on the main screen or in the settings; the enrolment code comes
/// with the answer.
pub(crate) fn new_lab_name(in_settings: bool, s: &AppState, k: &Kit) -> El {
    const EXAMPLE: &str = "Ör. BT Lab 1";
    let (name, go) = if in_settings {
        let save = AppState::start_new_lab;
        (
            field("inp-enroll-lab", &s.lab_edit, EXAMPLE, false, k, |st| &mut st.lab_edit, save),
            button("btn-enroll-lab", "Devam", ButtonVariant::Contrast, k, save),
        )
    } else {
        let save = AppState::name_new_lab;
        (
            field("inp-first-lab", &s.new_lab_edit, EXAMPLE, true, k, |st| &mut st.new_lab_edit, save),
            button("btn-first-lab", "Devam", ButtonVariant::Contrast, k, save),
        )
    };
    row()
        .w_full()
        .gap(8.0)
        .center_y()
        .child(name.grow(1.0).min_w(0.0))
        .child(go)
}

fn caption(words: impl Into<String>, k: &Kit) -> El {
    text(words.into()).font(k.ty.small).color(k.c.text_muted).wrap()
}

fn foot(items: Vec<El>) -> El {
    row().w_full().pt(4.0).gap(8.0).justify_end().center_y().children(items)
}

/// Saved texts; a click uses one, the cross deletes it.
fn saved_texts(
    list: SavedList,
    texts: &[String],
    theme: &AppTheme,
    pick: impl Fn(&mut AppState, &str) + Clone + 'static,
) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let mut lines = col().w_full();
    for (i, words) in texts.iter().enumerate() {
        let (chosen, pick) = (words.clone(), pick.clone());
        lines = lines.child(
            row()
                .w_full()
                .h(32.0)
                .gap(6.0)
                .center_y()
                .hover_group()
                .child(
                    row()
                        .key(format!("saved-text-{i}"))
                        .role("button")
                        .label(words.clone())
                        .focusable(true)
                        .cursor(rune::Cursor::Pointer)
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .px(10.0)
                        .gap(9.0)
                        .center_y()
                        .radius(k.radius.sm)
                        .hover_fill(c.hover)
                        .on_press(move |st: &mut AppState| pick(st, &chosen))
                        .child(icon(&icons::MESSAGE, 13.0).color(c.text_muted))
                        .child(text(words.clone()).font(k.ty.small).color(c.text_base).truncate().min_w(0.0)),
                )
                .child(
                    icon_btn(format!("saved-text-{i}-del"), &icons::CLEAR, "Listeden sil", false, theme, move |st| {
                        st.remove_text(list, i);
                    })
                    .group_opacity(0.0, 1.0),
                ),
        );
    }
    lines
}

fn message(s: &AppState, theme: &AppTheme) -> El {
    let k = &theme.kit;
    let mut how_long = row().gap(6.0).center_y().child(caption("Ekranda kalsın:", k));
    for (label, secs) in [("10 sn", Some(10)), ("30 sn", Some(30)), ("1 dk", Some(60)), ("Kapatana kadar", None)] {
        let tone = if s.message_secs == secs { Tone::Active } else { Tone::Normal };
        how_long = how_long
            .child(text_btn(format!("msg-secs-{}", secs.unwrap_or(0)), label, tone, theme, move |st| st.message_secs = secs));
    }
    let mut body = col().w_full().gap(12.0).child(field(
        "inp-message",
        &s.message_edit,
        "Öğrencilerin göreceği yazı",
        true,
        k,
        |st| &mut st.message_edit,
        AppState::send_message,
    ));
    if !s.prefs.messages.is_empty() {
        body = body.child(saved_texts(SavedList::Messages, &s.prefs.messages, theme, |st, words| {
            st.message_edit = TextEdit::new(words);
        }));
    }
    body.child(how_long).child(foot(vec![
        button("btn-msg-save", "Listeye ekle", ButtonVariant::Ghost, k, |st| st.save_text(SavedList::Messages)),
        button("btn-msg-send", "Gönder", ButtonVariant::Contrast, k, AppState::send_message),
    ]))
}

fn lock_note(s: &AppState, theme: &AppTheme) -> El {
    let k = &theme.kit;
    let lock = |st: &mut AppState| {
        let words = st.lock_edit.text.clone();
        st.lock_with_note(&words);
    };
    let mut body = col()
        .w_full()
        .gap(12.0)
        .child(field("inp-lock-note", &s.lock_edit, "Kilit ekranında görünecek yazı", true, k, |st| &mut st.lock_edit, lock));
    if !s.prefs.lock_notes.is_empty() {
        body = body.child(saved_texts(SavedList::LockNotes, &s.prefs.lock_notes, theme, |st, words| {
            st.lock_edit = TextEdit::new(words);
        }));
    }
    body.child(foot(vec![
        button("btn-lock-save", "Listeye ekle", ButtonVariant::Ghost, k, |st| st.save_text(SavedList::LockNotes)),
        button("btn-lock-note", "Kilitle", ButtonVariant::Contrast, k, lock),
    ]))
}

fn open(s: &AppState, theme: &AppTheme) -> El {
    let k = &theme.kit;
    col()
        .w_full()
        .gap(12.0)
        .child(field(
            "inp-open",
            &s.open_edit,
            r"eba.gov.tr, Excel ya da C:\Uygulama\ders.exe",
            true,
            k,
            |st| &mut st.open_edit,
            AppState::open_typed,
        ))
        .child(caption("Nokta içeren yazı web sayfası, diğerleri program sayılır. Program öğrencinin bilgisayarında kurulu olmalı.", k))
        .child(field(
            "inp-open-title",
            &s.name_edit,
            "Listedeki adı (isteğe bağlı)",
            false,
            k,
            |st| &mut st.name_edit,
            AppState::save_typed_target,
        ))
        .child(foot(vec![
            button("btn-open-save", "Listeye ekle", ButtonVariant::Ghost, k, AppState::save_typed_target),
            button("btn-open", "Aç", ButtonVariant::Contrast, k, AppState::open_typed),
        ]))
}

fn timer(s: &AppState, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let mut minutes = row().w_full().gap(8.0).flex_wrap();
    for m in [5, 10, 15, 20, 30, 40] {
        let b = col()
            .key(format!("timer-{m}"))
            .role("button")
            .label(format!("{m} dakika"))
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .size(62.0, 54.0)
            .center()
            .radius(k.radius.md)
            .border(1.0, theme.colors.card_border)
            .on_press(move |st: &mut AppState| st.start_timer(m))
            .child(text(m.to_string()).font(k.ty.body_medium).color(c.text_base))
            .child(text("dk").font(k.ty.small).color(c.text_muted));
        minutes = minutes.child(k.surface_state(b, rune_kit_core::State::Rest, theme.colors.card, c.hover, c.pressed, true));
    }
    col()
        .w_full()
        .gap(12.0)
        .child(field(
            "inp-timer-text",
            &s.timer_edit,
            "Yazı (isteğe bağlı), ör. Uygulama süresi",
            false,
            k,
            |st| &mut st.timer_edit,
            |_| {},
        ))
        .child(minutes)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    field(
                        "inp-timer-minutes",
                        &s.minutes_edit,
                        "Başka bir süre (dakika)",
                        false,
                        k,
                        |st| &mut st.minutes_edit,
                        AppState::start_typed_timer,
                    )
                    .grow(1.0)
                    .min_w(0.0),
                )
                .child(button("btn-timer", "Başlat", ButtonVariant::Contrast, k, AppState::start_typed_timer)),
        )
}

fn one_name(
    s: &AppState,
    placeholder: &str,
    help: &str,
    k: &Kit,
    save: impl Fn(&mut AppState) + Clone + 'static,
) -> El {
    col()
        .w_full()
        .gap(12.0)
        .child(field("inp-name", &s.name_edit, placeholder, true, k, |st| &mut st.name_edit, save.clone()))
        .child(caption(help, k))
        .child(foot(vec![button("btn-name-save", "Kaydet", ButtonVariant::Contrast, k, save)]))
}

const SHORTCUTS: [(&str, &str); 11] = [
    ("Ctrl K", "Komut, bilgisayar ya da kayıtlı öğe ara"),
    ("Ctrl F", "Bilgisayarları süz"),
    ("Ctrl A", "Görünen bilgisayarların hepsini seç ya da bırak"),
    ("Ctrl L", "Kilitle / kilidi aç"),
    ("Ctrl M", "Mesaj gönder"),
    ("Ctrl O", "Web sayfası ya da program aç"),
    ("Ctrl D", "Dosyalar"),
    ("Ctrl ,", "Ayarlar"),
    ("Ctrl Shift F8", "Yayını dondur / devam ettir (her programda çalışır)"),
    ("Esc", "Menüyü, pencereyi ya da seçimi kapat"),
    ("F1", "Bu liste"),
];

fn shortcuts(theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let line = |keys: &str, what: &str| {
        let caps = keys.split(' ').map(|key| {
            row()
                .h(22.0)
                .min_w(22.0)
                .px(6.0)
                .center()
                .radius(4.0)
                .fill(theme.colors.canvas)
                .border(1.0, theme.colors.card_border)
                .child(text(key.to_owned()).font(k.ty.small).color(c.text_base))
        });
        row()
            .w_full()
            .h(30.0)
            .gap(12.0)
            .center_y()
            .child(row().w(118.0).gap(4.0).children(caps))
            .child(text(what.to_owned()).font(k.ty.small).color(c.text_base))
    };
    let mut list = col().w_full();
    for (keys, what) in SHORTCUTS {
        list = list.child(line(keys, what));
    }
    list.child(el().h(8.0))
        .child(caption("Fareyle: tıklamak yalnız o bilgisayarı seçer. Ctrl ile tıklamak ekler, Shift ile tıklamak aradakileri de alır, boş alandan sürüklemek çerçeveyle seçer. Çift tıklamak uzaktan kontrolü açar. Tekerlek kartları büyütüp küçültür, Shift ile tekerlek sayfayı kaydırır.", k))
}

pub(crate) fn tool_dialog(s: &AppState, theme: &AppTheme, overlays: &mut Vec<El>) {
    let k = &theme.kit;
    let to = |what: &str| format!("{what} · {}", s.target_label());
    let mut wide = 460.0;
    let (title, body) = match &s.tool {
        None => (String::new(), el()),
        Some(Tool::Message) => (to("Mesaj"), message(s, theme)),
        Some(Tool::LockNote) => (to("Yazıyla kilitle"), lock_note(s, theme)),
        Some(Tool::Open) => (to("Aç"), open(s, theme)),
        Some(Tool::Timer) => (to("Süre başlat"), timer(s, theme)),
        Some(Tool::Alias(id)) => {
            let host = id.clone();
            let help = format!("Kartta ve listede bu ad görünür. Boş bırakırsanız {id} yazar.");
            ("Bilgisayara ad ver".into(), one_name(s, "ör. Kapı yanı", &help, k, move |st| st.save_alias(&host)))
        }
        Some(Tool::Group) => {
            let help = format!("Seçili {} bilgisayar daha sonra tek tıkla seçilebilir.", s.selected_ids.len());
            ("Grup kaydet".into(), one_name(s, "ör. Ön sıra", &help, k, AppState::save_group))
        }
        Some(Tool::Random(id)) => ("Rastgele seçildi".into(), crate::details::random_result(s, id, theme)),
        Some(Tool::Shortcuts) => {
            wide = 520.0;
            ("Kısayollar".into(), shortcuts(theme))
        }
    };
    Dialog::new("tool", title)
        .open(s.tool.is_some())
        .width(wide)
        .fit()
        .body_padded(true)
        .close_label("Kapat")
        .focus_return("ribbon-bar")
        .on_close(AppState::close_tool)
        .child(body)
        .build(k, overlays);
}

/// Asked before something that cannot be taken back.
pub(crate) fn confirm_dialog(s: &AppState, theme: &AppTheme, overlays: &mut Vec<El>) {
    let k = &theme.kit;
    let (mut title, mut words, mut yes, mut variant) = ("", String::new(), "Evet", ButtonVariant::Contrast);
    if let Some(p) = &s.pending_power_confirm {
        let names: Vec<String> = p.targets.iter().take(5).map(|id| s.name_of(id)).collect();
        let who = match p.targets.len() {
            1 => names.concat(),
            n if n > 5 => format!("{n} bilgisayar ({} +{})", names.join(", "), n - 5),
            n => format!("{n} bilgisayar ({})", names.join(", ")),
        };
        (title, words, yes) = match p.action {
            PowerConfirmAction::Wake => (
                "Bilgisayarlar açılsın mı?",
                format!("{who} ağ üzerinden açılacak. Açılmaları bir iki dakika sürebilir."),
                "Aç",
            ),
            PowerConfirmAction::Reboot => (
                "Yeniden başlatılsın mı?",
                format!("{who} yeniden başlatılacak. Kaydedilmemiş çalışmalar kaybolur."),
                "Yeniden başlat",
            ),
            PowerConfirmAction::Shutdown => (
                "Kapatılsın mı?",
                format!("{who} kapatılacak. Kaydedilmemiş çalışmalar kaybolur."),
                "Kapat",
            ),
            PowerConfirmAction::CloseApps => (
                "Açık programlar kapatılsın mı?",
                format!("{who} üzerindeki pencereler kapatılacak. Kaydedilmemiş iş varsa program öğrenciye sorar."),
                "Programları kapat",
            ),
            PowerConfirmAction::Refreeze => (
                "Yeniden dondurulsun mu?",
                format!("{who} hemen yeniden başlayacak ve donuk açılacak. Kaydedilmemiş çalışmalar kaybolur."),
                "Yeniden dondur",
            ),
            PowerConfirmAction::Freeze => (
                "Dondurulsun mu?",
                format!("{who} hemen yeniden başlayacak ve donuk açılacak. Kaydedilmemiş çalışmalar kaybolur."),
                "Dondur",
            ),
            PowerConfirmAction::Thaw => (
                "Dondurma çözülsün mü?",
                format!(
                    "{who} hemen yeniden başlayacak. Yeniden dondurana kadar yapılan değişiklikler kalıcı olur. \
                     Kaydedilmemiş çalışmalar kaybolur."
                ),
                "Çöz",
            ),
            PowerConfirmAction::ClearFolder => (
                "Ödev klasörü silinsin mi?",
                format!("{who} üzerindeki O: sürücüsünde bulunan öğrenci dosyalarının tümü silinecek. Geri alınamaz."),
                "Dosyaları sil",
            ),
            PowerConfirmAction::Forget => (
                "Kayıt silinsin mi?",
                format!("{who} listeden kalkar ve artık bağlanamaz. Yeniden kullanmak için kayıt kodu gerekir."),
                "Kaydı sil",
            ),
        };
        if matches!(
            p.action,
            PowerConfirmAction::Shutdown | PowerConfirmAction::ClearFolder | PowerConfirmAction::Forget
        ) {
            variant = ButtonVariant::Danger;
        }
    }
    let body = if s.pending_power_confirm.is_some() {
        foot(vec![
            button("btn-power-cancel", "Vazgeç", ButtonVariant::Ghost, k, AppState::cancel_power_confirm),
            button("btn-power-confirm", yes, variant, k, AppState::execute_power_confirm),
        ])
    } else {
        el()
    };
    Dialog::new("power-confirm-modal", title)
        .description(words)
        .open(s.pending_power_confirm.is_some())
        .width(440.0)
        .fit()
        .body_padded(true)
        .close_label("Vazgeç")
        .focus_return("act-power")
        .on_close(AppState::cancel_power_confirm)
        .child(body)
        .build(k, overlays);
}
