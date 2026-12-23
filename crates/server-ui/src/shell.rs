// SPDX-License-Identifier: GPL-3.0-or-later
//! Frame of the main window: who is meant and the commands, the filter row, what is running now,
//! and the drop-down menus.

#![forbid(unsafe_code)]

use rune::{Color, El, Tx, col, el, icon, row, text};
use rune_kit_core::{State, TextInput};

use crate::class::{MenuKind, NetSwitch, SwitchState, Tool, clock};
use crate::icons;
use crate::model::{AppState, FilterKind, MonitorLayout, PcStatus, PowerConfirmAction};
use crate::monitor::{Area, larger_step, smaller_step};
use crate::source_capture::SourceKind;
use crate::theme::AppTheme;

pub(crate) const COMMAND_BAR_H: f32 = 62.0;
pub(crate) const FILTER_ROW_H: f32 = 46.0;
const MENU_ROW_H: f32 = 32.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Normal,
    /// Switched on.
    Active,
    Danger,
}

/// Square button with an icon only; the label is read out and shown as a tooltip.
pub(crate) fn icon_btn(
    key: impl Into<String>,
    ic: &'static rune::Icon,
    label: &str,
    active: bool,
    theme: &AppTheme,
    f: impl Fn(&mut AppState) + 'static,
) -> El {
    let k = &theme.kit;
    let b = row()
        .key(key.into())
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .size(28.0, 28.0)
        .center()
        .radius(k.radius.sm)
        .on_press(move |st: &mut AppState| f(st))
        .child(icon(ic, 15.0).color(if active { theme.colors.accent } else { k.c.text_muted }));
    let bg = if active { theme.colors.accent_soft } else { Color::TRANSPARENT };
    k.surface_state(b, State::Rest, bg, k.c.hover, k.c.pressed, true)
}

/// Small button with a word, for the strips and panels.
pub(crate) fn text_btn(
    key: impl Into<String>,
    label: impl Into<String>,
    tone: Tone,
    theme: &AppTheme,
    f: impl Fn(&mut AppState) + 'static,
) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let (bg, border, fg) = match tone {
        Tone::Normal => (theme.colors.card, theme.colors.card_border, c.text_base),
        Tone::Active => (theme.colors.accent, theme.colors.accent, theme.colors.on_accent),
        Tone::Danger => (c.danger.bg, c.danger.border, c.danger.fg),
    };
    let label = label.into();
    let b = row()
        .key(key.into())
        .role("button")
        .label(label.clone())
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .h(26.0)
        .px(10.0)
        .center()
        .radius(k.radius.sm)
        .border(1.0, border)
        .on_press(move |st: &mut AppState| f(st))
        .child(text(label).font(k.ty.small_medium).color(fg));
    let hover = if tone == Tone::Active { rune_kit_core::over(Color::WHITE.alpha(0.14), bg) } else { c.hover };
    k.surface_state(b, State::Rest, bg, hover, c.pressed, true)
}

/// Icon over a word; `menu` adds the small arrow of a drop-down.
fn bar_btn(key: &'static str, label: &str, ic: &'static rune::Icon, tone: Tone, menu: bool, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let (bg, fg, ink) = match tone {
        Tone::Normal => (Color::TRANSPARENT, c.text_muted, c.text_base),
        Tone::Active => (theme.colors.accent_soft, theme.colors.accent, theme.colors.accent),
        Tone::Danger => (c.danger.bg, c.danger.fg, c.danger.fg),
    };
    let mut words = row().gap(2.0).center_y().child(text(label.to_owned()).font(k.ty.small).color(ink));
    if menu {
        words = words.child(icon(&icons::CHEVRON_DOWN, 10.0).color(fg));
    }
    let b = col()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .min_w(56.0)
        .h(46.0)
        .px(8.0)
        .gap(4.0)
        .center()
        .radius(k.radius.md)
        .child(icon(ic, 17.0).color(fg))
        .child(words);
    k.surface_state(b, State::Rest, bg, c.hover, c.pressed, true)
}

/// Opens a menu right under the button with this key.
fn drop_down(btn: El, key: &'static str, kind: MenuKind) -> El {
    btn.on_press(move |_: &mut AppState, tx: &mut Tx| {
        let kind = kind.clone();
        tx.read_layout(key, move |st: &mut AppState, rect, _| {
            let [x, y, _, h] = rect.unwrap_or([80.0, 60.0, 0.0, 44.0]);
            st.open_menu(kind, [x, y + h + 4.0]);
        });
    })
}

/// "Kime?": always says who the next command goes to.
fn target_box(s: &AppState, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let chosen = s.selected_ids.len();
    let (on, all) = (s.targets_on(), s.target_ids().len());
    let detail = match chosen {
        0 if all == 0 => "kayıtlı bilgisayar yok".to_owned(),
        0 => format!("{on} bilgisayar açık"),
        1 if on == 0 => "kapalı".to_owned(),
        1 => "seçili bilgisayar".to_owned(),
        _ => {
            let names: Vec<String> = s.selected_ids.iter().take(3).map(|id| s.name_of(id)).collect();
            let more = if chosen > 3 { format!(" +{}", chosen - 3) } else { String::new() };
            format!("{}{more}", names.join(", "))
        }
    };
    let (bg, border, ink) = if chosen > 0 {
        (theme.colors.accent_soft, theme.colors.accent, theme.colors.accent)
    } else {
        (theme.colors.canvas, theme.colors.card_border, c.text_base)
    };
    let mut b = row()
        .key("target-box")
        .role("status")
        .label(format!("Komutların hedefi: {}, {detail}", s.target_label()))
        .w(188.0)
        .h(46.0)
        .pl(12.0)
        .pr(6.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md)
        .fill(bg)
        .border(1.0, border)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(text(s.target_label()).font(k.ty.small_medium).color(ink).w_full().truncate())
                .child(text(detail).font(k.ty.small).color(c.text_muted).w_full().truncate()),
        );
    if chosen > 0 {
        b = b.child(icon_btn("act-select-none", &icons::CLEAR, "Seçimi kaldır (Esc)", false, theme, AppState::clear_selection));
    }
    b
}

pub(crate) fn command_bar(s: &AppState, theme: &AppTheme) -> El {
    let k = &theme.kit;
    let gap = || theme.v_divider(28.0, 5.0);
    let unlocks = s.lock_button_unlocks();
    let lock = bar_btn(
        "act-lock",
        if unlocks { "Kilidi aç" } else { "Kilitle" },
        if unlocks { &icons::UNLOCK } else { &icons::LOCK },
        if unlocks { Tone::Active } else { Tone::Normal },
        false,
        theme,
    )
    .help(if unlocks { "Ekranların kilidini açar (Ctrl+L)" } else { "Ekranları ve klavyeyi kilitler (Ctrl+L)" })
    .on_press(AppState::toggle_lock);
    let lock_more = {
        let b = row()
            .key("act-lock-more")
            .role("button")
            .label("Kilit seçenekleri")
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .size(16.0, 46.0)
            .ml(-3.0)
            .center()
            .radius(k.radius.sm)
            .child(icon(&icons::CHEVRON_DOWN, 10.0).color(k.c.text_muted));
        drop_down(
            k.surface_state(b, State::Rest, Color::TRANSPARENT, k.c.hover, k.c.pressed, true),
            "act-lock",
            MenuKind::Lock,
        )
    };
    let broadcast = if s.broadcast_active {
        bar_btn("act-broadcast", "Durdur", &icons::CAST, Tone::Danger, false, theme)
            .help("Yayını bitirir")
            .on_press(AppState::toggle_broadcast)
    } else {
        let b = bar_btn("act-broadcast", "Yayın", &icons::CAST, Tone::Normal, true, theme)
            .help("Ekranınızı öğrencilere gösterir");
        drop_down(b, "act-broadcast", MenuKind::Broadcast)
    };
    let tool = |key: &'static str, label: &'static str, ic: &'static rune::Icon, help: &'static str, t: Tool| {
        let tone = if s.tool.as_ref() == Some(&t) { Tone::Active } else { Tone::Normal };
        bar_btn(key, label, ic, tone, false, theme).help(help).on_press(move |st: &mut AppState| st.open_tool(t.clone()))
    };
    let switch = |key: &'static str, name: &'static str, ic: &'static rune::Icon, help: &'static str, sw: NetSwitch| {
        let (state, tone) = match s.switch_state(sw) {
            SwitchState::Open if sw == NetSwitch::Sites => ("serbest", Tone::Normal),
            SwitchState::Open => ("açık", Tone::Normal),
            SwitchState::Blocked if sw == NetSwitch::Sites => ("engelli", Tone::Active),
            SwitchState::Blocked => ("kapalı", Tone::Active),
            SwitchState::Mixed => ("karışık", Tone::Normal),
        };
        bar_btn(key, &format!("{name} {state}"), ic, tone, false, theme)
            .help(help)
            .on_press(move |st: &mut AppState| st.toggle_switch(sw))
    };

    row()
        .key("ribbon-bar")
        .role("toolbar")
        .label("Sınıf komutları")
        .w_full()
        .h(COMMAND_BAR_H)
        .px(12.0)
        .gap(2.0)
        .center_y()
        .fill(theme.colors.window_bg)
        .child(target_box(s, theme))
        .child(el().w(6.0))
        .child(row().center_y().child(lock).child(lock_more))
        .child(broadcast)
        .child(tool("act-msg-modal", "Mesaj", &icons::MESSAGE, "Öğrenci ekranında kısa bir yazı (Ctrl+M)", Tool::Message))
        .child(drop_down(
            bar_btn("act-open", "Aç", &icons::OPEN, Tone::Normal, true, theme).help("Web sayfası ya da program açar"),
            "act-open",
            MenuKind::Open,
        ))
        .child(
            bar_btn("act-files", "Dosyalar", &icons::FOLDER, Tone::Normal, false, theme)
                .help("Dosya gönderir, ödev toplar")
                .on_press(AppState::toggle_files_modal),
        )
        .child(gap())
        .child(tool("act-timer", "Süre", &icons::CLOCK, "Öğrenci ekranında geri sayım", Tool::Timer))
        .child(drop_down(
            bar_btn("act-sound", "Ses", &icons::SOUND, Tone::Normal, true, theme).help("Öğrenci bilgisayarlarının sesi"),
            "act-sound",
            MenuKind::Sound,
        ))
        .child(gap())
        .child(switch("act-wan", "İnternet", &icons::GLOBE, "Dış internet; okul ağı açık kalır", NetSwitch::Internet))
        .child(switch("act-usb", "USB", &icons::USB, "USB bellekler; klavye ve fare çalışır", NetSwitch::Usb))
        .child(switch("act-sites", "Siteler", &icons::SITES, "Ayarlardaki site listesi", NetSwitch::Sites))
        .child(gap())
        .child(drop_down(
            bar_btn("act-power", "Güç", &icons::POWER, Tone::Normal, true, theme).help("Aç, kapat, yeniden başlat"),
            "act-power",
            MenuKind::Power,
        ))
        .child(el().grow(1.0))
        .child(icon_btn("act-palette", &icons::SEARCH, "Komut ya da bilgisayar ara (Ctrl+K)", s.palette_open, theme, AppState::open_palette))
        .child(icon_btn("nav-Settings", &icons::SETTINGS, "Ayarlar (Ctrl+,)", s.settings_open, theme, AppState::toggle_settings))
}

// ---- Filter row --------------------------------------------------------------------------------

fn chip(s: &AppState, kind: FilterKind, label: &str, count: usize, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let active = s.filter == kind;
    let alarm = kind == FilterKind::Problem && count > 0;
    let (bg, border, fg) = if active {
        (theme.colors.accent_soft, theme.colors.accent, theme.colors.accent)
    } else {
        (Color::TRANSPARENT, theme.colors.card_border, if alarm { c.danger.fg } else { c.text_base })
    };
    let b = row()
        .key(format!("filter-{kind:?}"))
        .role("button")
        .label(format!("{label}: {count}"))
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .h(26.0)
        .px(10.0)
        .gap(5.0)
        .center()
        .radius(13.0)
        .border(1.0, border)
        .on_press(move |st: &mut AppState| st.filter = kind)
        .child(text(label.to_owned()).font(k.ty.small_medium).color(fg))
        .child(text(count.to_string()).font(k.ty.small).color(if active || alarm { fg } else { c.text_muted }));
    k.surface_state(b, State::Rest, bg, c.hover, c.pressed, true)
}

/// Makes the cards one step smaller or larger; without a step left it stays in its place, dimmed.
fn size_btn(key: &'static str, ic: &'static rune::Icon, label: &str, to: Option<usize>, theme: &AppTheme) -> El {
    let b = match to {
        Some(columns) => icon_btn(key, ic, label, false, theme, move |st| st.set_columns(columns)),
        None => row()
            .key(key)
            .role("button")
            .label(label.to_owned())
            .disabled(true)
            .size(28.0, 28.0)
            .center()
            .layer_opacity(0.4)
            .child(icon(ic, 15.0).color(theme.kit.c.text_muted)),
    };
    b.help(format!("{label} (fare tekerleği)"))
}

pub(crate) fn filter_row(s: &AppState, card_w: f32, area: Area, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let count = |f: &dyn Fn(&crate::model::PcEntry) -> bool| s.pcs.iter().filter(|p| f(p)).count();
    let on = count(&|p| p.is_on());
    let locked = count(&|p| p.status == PcStatus::Locked);
    let problems = s.problems().len();

    let mut search = TextInput::new(&s.search_edit)
        .text_style(k.ty.small)
        .label("Bilgisayar ara")
        .placeholder("Ad ya da program ara")
        .width(None)
        .on_edit(|st: &mut AppState| &mut st.search_edit);
    if !s.search_edit.text.is_empty() {
        search = search.clear_button();
    }
    let mut left = row()
        .min_w(0.0)
        .shrink()
        .gap(6.0)
        .center_y()
        .child(search.build(k).w(180.0).shrink().min_w(90.0).key("inp-search"))
        .child(chip(s, FilterKind::All, "Tümü", s.pcs.len(), theme))
        .child(chip(s, FilterKind::Online, "Açık", on, theme))
        .child(chip(s, FilterKind::Offline, "Kapalı", s.pcs.len() - on, theme));
    if locked > 0 || s.filter == FilterKind::Locked {
        left = left.child(chip(s, FilterKind::Locked, "Kilitli", locked, theme));
    }
    if problems > 0 || s.filter == FilterKind::Problem {
        left = left.child(chip(s, FilterKind::Problem, "Sorun", problems, theme));
    }
    let word = |key: &'static str, label: &'static str, ic: &'static rune::Icon| {
        let b = row()
            .key(key)
            .role("button")
            .label(label.to_owned())
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .h(26.0)
            .px(8.0)
            .gap(5.0)
            .center()
            .radius(k.radius.sm)
            .child(icon(ic, 14.0).color(c.text_muted))
            .child(text(label).font(k.ty.small).color(c.text_base));
        k.surface_state(b, State::Rest, Color::TRANSPARENT, c.hover, c.pressed, true)
    };
    left = left
        .child(theme.v_divider(18.0, 2.0))
        .child(
            word("act-select-all", "Tümünü seç", &icons::CHECK_ALL)
                .help("Görünen bilgisayarları seçer ya da bırakır (Ctrl+A)")
                .on_press(AppState::toggle_select_all),
        )
        .child(drop_down(word("act-groups", "Gruplar", &icons::GROUP), "act-groups", MenuKind::Group));

    let view = s.view();
    let view_btn = |key: &'static str, ic: &'static rune::Icon, label: &'static str, v: MonitorLayout| {
        icon_btn(key, ic, label, view == v, theme, move |st| st.set_view(v))
    };
    let mut right = row().gap(2.0).center_y();
    match view {
        MonitorLayout::Screens => {
            // Left of the two buttons: the row is held at its right end, so on their other side it
            // would push them away from under the mouse between two presses.
            if s.prefs.columns != 0 {
                right = right.child(text_btn("card-fit", "Sığdır", Tone::Normal, theme, |st| st.set_columns(0)));
            }
            right = right
                .child(size_btn("card-smaller", &icons::MINUS, "Kartları küçült", smaller_step(card_w, area), theme))
                .child(size_btn("card-larger", &icons::ADD, "Kartları büyüt", larger_step(card_w, area), theme))
                .child(theme.v_divider(18.0, 5.0));
        }
        MonitorLayout::Room => {
            right = right
                .child(if s.room_edit {
                    text_btn("room-done", "Yerleşim tamam", Tone::Active, theme, AppState::finish_room)
                } else {
                    text_btn("room-edit", "Yerleşimi düzenle", Tone::Normal, theme, |st| st.room_edit = true)
                })
                .child(theme.v_divider(18.0, 5.0));
        }
        MonitorLayout::List => {}
    }
    right = right
        .child(view_btn("mode-grid", &icons::GRID, "Ekranlar", MonitorLayout::Screens))
        .child(view_btn("mode-room", &icons::ROOM, "Oda yerleşimi", MonitorLayout::Room))
        .child(view_btn("mode-list", &icons::LIST, "Liste", MonitorLayout::List))
        .child(theme.v_divider(18.0, 5.0))
        .child(icon_btn("panel-toggle", &icons::PANEL, "Ayrıntı paneli", !s.prefs.panel_hidden, theme, AppState::toggle_panel));

    row()
        .key("filter-row")
        .w_full()
        .fill(theme.colors.canvas)
        .h(FILTER_ROW_H)
        .px(14.0)
        .gap(10.0)
        .center_y()
        .child(left)
        .child(el().grow(1.0))
        .child(right)
}

// ---- What is running now -----------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Mood {
    Info,
    Warning,
    Danger,
}

fn pill(key: String, mood: Mood, ic: &'static rune::Icon, msg: String, actions: Vec<El>, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let (bg, border, fg) = match mood {
        Mood::Info => (theme.colors.accent_soft, theme.colors.accent.alpha(0.35), theme.colors.accent),
        Mood::Warning => (c.warning.bg, c.warning.border, c.warning.fg),
        Mood::Danger => (c.danger.bg, c.danger.border, c.danger.fg),
    };
    row()
        .key(key)
        .max_w(760.0)
        .min_h(34.0)
        .pl(10.0)
        .pr(4.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .fill(bg)
        .border(1.0, border)
        .child(icon(ic, 14.0).color(fg))
        .child(text(msg).font(k.ty.small_medium).color(c.text_base).truncate().shrink().min_w(0.0))
        .child(row().gap(4.0).center_y().children(actions))
}

fn some_names(s: &AppState, ids: &[String]) -> String {
    let names: Vec<String> = ids.iter().take(3).map(|id| s.name_of(id)).collect();
    if ids.len() > 3 { format!("{} +{}", names.join(", "), ids.len() - 3) } else { names.join(", ") }
}

/// Everything that goes on until the teacher ends it, or that waits for a decision. It has its own
/// row: nothing lies over the student screens.
pub(crate) fn now_strip(s: &AppState, theme: &AppTheme) -> Option<El> {
    let mut items: Vec<El> = Vec::new();
    if let Some(what) = &s.mcp_pending_approval {
        let item = pill(
            "mcp-banner".into(),
            Mood::Warning,
            &icons::KEY,
            format!("Yapay zekâ aracı onay istiyor (60 sn): {what}"),
            vec![
                text_btn("mcp-approve", "Onayla", Tone::Active, theme, |st| st.decide_mcp_approval(true)),
                text_btn("mcp-deny", "Reddet", Tone::Normal, theme, |st| st.decide_mcp_approval(false)),
            ],
            theme,
        );
        items.push(item.role("alert"));
    }
    let alarms: Vec<String> = s.alarm_ids().into_iter().map(str::to_owned).collect();
    if !alarms.is_empty() {
        let item = pill(
            "alarm-banner".into(),
            Mood::Danger,
            &icons::WARNING,
            format!("Dondurma izinsiz kapatılmış: {}", some_names(s, &alarms)),
            vec![text_btn("act-refreeze-all", "Yeniden dondur", Tone::Danger, theme, |st| {
                st.request_power_confirm(PowerConfirmAction::Refreeze);
            })],
            theme,
        );
        items.push(item.role("alert"));
    }
    if let Some(t) = &s.timer {
        let left = t.left_secs();
        let about = if t.text.is_empty() { String::new() } else { format!(" · {}", t.text) };
        let who = t.hosts.as_ref().map_or_else(String::new, |ids| format!(" · {}", some_names(s, ids)));
        items.push(if left > 0 {
            pill(
                "timer-banner".into(),
                if left <= 60 { Mood::Warning } else { Mood::Info },
                &icons::CLOCK,
                format!("Süre {}{about}{who}", clock(left)),
                vec![
                    text_btn("timer-add", "+1 dk", Tone::Normal, theme, |st| st.add_to_timer(1)),
                    text_btn("timer-add-5", "+5 dk", Tone::Normal, theme, |st| st.add_to_timer(5)),
                    text_btn("timer-stop", "Bitir", Tone::Normal, theme, AppState::stop_timer),
                ],
                theme,
            )
        } else {
            pill(
                "timer-banner".into(),
                Mood::Danger,
                &icons::CLOCK,
                format!("Süre doldu{about}{who}"),
                vec![text_btn("timer-stop", "Ekranlardan kaldır", Tone::Normal, theme, AppState::stop_timer)],
                theme,
            )
        });
    }
    if s.broadcast_active {
        let to = match s.broadcast_targets.as_slice() {
            [] => "tüm sınıfa".to_owned(),
            ids => format!("şunlara: {}", some_names(s, ids)),
        };
        let what = match (&s.broadcast_source_host, &s.broadcast_source_label) {
            (Some(src), _) => format!("{} ekranı", s.name_of(src)),
            (None, Some(label)) => label.clone(),
            (None, None) => "Ekranınız".into(),
        };
        let mut actions = Vec::new();
        if s.broadcast_source_host.is_none() {
            actions.push(
                text_btn(
                    "act-freeze-broadcast",
                    if s.broadcast_frozen { "Devam et" } else { "Dondur" },
                    if s.broadcast_frozen { Tone::Active } else { Tone::Normal },
                    theme,
                    AppState::toggle_broadcast_freeze,
                )
                .help("Öğrenciler son görüntüde kalır, siz çalışmaya devam edersiniz (Ctrl+Shift+F8)"),
            );
        }
        actions.push(text_btn("act-stop-broadcast", "Durdur", Tone::Danger, theme, AppState::toggle_broadcast));
        let (mood, msg) = if s.broadcast_frozen {
            (Mood::Warning, "Yayın donuk: öğrenciler sabit görüntüyü görüyor".to_owned())
        } else {
            (Mood::Info, format!("{what} {to} yayınlanıyor"))
        };
        items.push(pill("broadcast-banner".into(), mood, &icons::CAST, msg, actions, theme));
    }
    for r in &s.remote_sessions {
        if s.broadcast_active && s.broadcast_source_host.as_deref() == Some(r.host_id.as_str()) {
            continue;
        }
        let name = s.name_of(&r.host_id);
        let (mood, msg) = if r.stalled {
            (Mood::Warning, format!("{name}: görüntü 10 saniyedir gelmiyor"))
        } else if r.control {
            (Mood::Info, format!("{name} kontrol ediliyor"))
        } else {
            (Mood::Info, format!("{name} izleniyor"))
        };
        let id = r.host_id.clone();
        let stop = text_btn(format!("remote-stop-{id}"), "Bitir", Tone::Normal, theme, move |st| st.stop_remote_for(&id));
        items.push(pill(format!("remote-banner-{}", r.host_id), mood, &icons::EYE, msg, vec![stop], theme));
    }
    let of = |f: &dyn Fn(&crate::model::PcEntry) -> bool| -> Vec<String> {
        s.pcs.iter().filter(|p| f(p)).map(|p| p.id.clone()).collect()
    };
    let everybody_or = |ids: &[String]| {
        if ids.len() == of(&|p| p.is_on()).len() { "tüm sınıfta".to_owned() } else { format!("{} bilgisayarda", ids.len()) }
    };
    let locked = of(&|p| p.status == PcStatus::Locked);
    if !locked.is_empty() {
        let msg = format!("Ekran {} kilitli", everybody_or(&locked));
        let open = text_btn("now-unlock", "Kilidi aç", Tone::Normal, theme, move |st| st.set_lock(&locked, false, None));
        items.push(pill("lock-banner".into(), Mood::Info, &icons::LOCK, msg, vec![open], theme));
    }
    let offline_net = of(&|p| p.is_on() && p.wan_blocked);
    if !offline_net.is_empty() {
        let msg = format!("İnternet {} kapalı", everybody_or(&offline_net));
        let open = text_btn("now-internet", "Aç", Tone::Normal, theme, |st| st.set_switch(NetSwitch::Internet, false, None));
        items.push(pill("internet-banner".into(), Mood::Info, &icons::GLOBE, msg, vec![open], theme));
    }
    if let Some(job) = &s.update_job {
        let finished = job.is_finished();
        let bad = match job.failed_count() {
            0 => String::new(),
            n => format!(", {n} sorunlu"),
        };
        let msg = format!(
            "Öğrenci programı {} {}: {}/{} güncel{bad}",
            job.version,
            if finished { "güncellendi" } else { "güncelleniyor" },
            job.done_count(),
            job.hosts.len()
        );
        let mood = if job.failed_count() > 0 { Mood::Warning } else { Mood::Info };
        let actions = vec![
            text_btn("act-show-update", "Ayrıntı", Tone::Normal, theme, |st| {
                st.open_settings_tab(crate::model::SettingsTab::Maintenance);
            }),
            text_btn("act-cancel-update", if finished { "Kapat" } else { "İptal et" }, Tone::Normal, theme, AppState::cancel_update_job),
        ];
        items.push(pill("update-banner".into(), mood, &icons::REFRESH, msg, actions, theme));
    }
    (!items.is_empty()).then(|| row().key("now-strip").w_full().px(14.0).pb(10.0).gap(8.0).flex_wrap().children(items))
}

/// Height the strip takes, to know how much is left for the cards. Its pills are as wide as their
/// words, so this is an estimate; a wrong one only makes the cards a little smaller or scroll.
pub(crate) fn now_strip_height(s: &AppState, width: f32) -> f32 {
    let words = |n: usize, buttons: f32| 7.0 * n as f32 + 60.0 + buttons;
    let mut pills: Vec<f32> = Vec::new();
    if let Some(what) = &s.mcp_pending_approval {
        pills.push(words(40 + what.chars().count(), 130.0).min(760.0));
    }
    if !s.alarm_ids().is_empty() {
        pills.push(words(48, 120.0));
    }
    if s.timer.is_some() {
        pills.push(words(24, 170.0));
    }
    if s.broadcast_active {
        pills.push(words(40, 130.0));
    }
    pills.extend(s.remote_sessions.iter().map(|_| words(24, 60.0)));
    if s.pcs.iter().any(|p| p.status == PcStatus::Locked) {
        pills.push(words(24, 80.0));
    }
    if s.pcs.iter().any(|p| p.is_on() && p.wan_blocked) {
        pills.push(words(26, 50.0));
    }
    if s.update_job.is_some() {
        pills.push(words(44, 140.0));
    }
    if pills.is_empty() {
        return 0.0;
    }
    let (mut rows, mut x) = (1.0, 0.0);
    for w in pills {
        if x > 0.0 && x + w > width - 28.0 {
            rows += 1.0;
            x = 0.0;
        }
        x += w + 8.0;
    }
    rows * 42.0 + 2.0
}

/// The short answer to the last command, at the bottom in the middle.
pub(crate) fn toast(s: &AppState, win: (f32, f32), theme: &AppTheme) -> Option<El> {
    const W: f32 = 560.0;
    let words = s.status_banner.as_ref()?;
    let k = &theme.kit;
    let (bg, fg) = if theme.dark {
        (Color::srgb_u8(0xEC, 0xEE, 0xF1), Color::srgb_u8(0x17, 0x18, 0x1A))
    } else {
        (Color::srgb_u8(0x22, 0x26, 0x2C), Color::srgb_u8(0xF5, 0xF6, 0xF8))
    };
    let pill = row()
        .key("status-banner")
        .role("status")
        .label(words.clone())
        .max_w(W)
        .px(16.0)
        .py(10.0)
        .gap(10.0)
        .center_y()
        .radius(k.radius.md)
        .fill(bg)
        .cursor(rune::Cursor::Pointer)
        .on_press(|st: &mut AppState| st.status_banner = None)
        .child(text(words.clone()).font(k.ty.small_medium).color(fg).wrap().shrink().min_w(0.0));
    Some(
        row()
            .key("toast-stack")
            .pin(Some(((win.0 - W) / 2.0).max(8.0)), None, None, Some(18.0))
            .w(W.min(win.0 - 16.0))
            .justify_center()
            .child(k.elevate(pill, &k.elevation.overlay)),
    )
}

// ---- Menus -------------------------------------------------------------------------------------

fn menu_item(
    key: impl Into<String>,
    ic: &'static rune::Icon,
    label: impl Into<String>,
    hint: &str,
    danger: bool,
    theme: &AppTheme,
    f: impl Fn(&mut AppState) + 'static,
) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let label = label.into();
    let fg = if danger { c.danger.fg } else { c.text_base };
    let mut item = row()
        .key(key.into())
        .role("menuitem")
        .label(label.clone())
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .w_full()
        .h(MENU_ROW_H)
        .px(10.0)
        .gap(10.0)
        .center_y()
        .radius(k.radius.sm)
        .hover_fill(c.hover)
        .on_press(move |st: &mut AppState| {
            st.close_menu();
            f(st);
        })
        .child(icon(ic, 14.0).color(if danger { fg } else { c.text_muted }))
        .child(text(label).font(k.ty.small_medium).color(fg).truncate().grow(1.0).min_w(0.0));
    if !hint.is_empty() {
        item = item.child(text(hint.to_owned()).font(k.ty.small).color(c.text_faint));
    }
    item
}

/// Rows of a menu and the height they take.
struct MenuRows<'a> {
    rows: Vec<El>,
    height: f32,
    theme: &'a AppTheme,
}

impl<'a> MenuRows<'a> {
    fn new(theme: &'a AppTheme) -> Self {
        Self { rows: Vec::new(), height: 14.0, theme }
    }

    fn title(mut self, words: impl Into<String>) -> Self {
        let k = &self.theme.kit;
        self.rows.push(
            row().w_full().h(26.0).px(10.0).center_y().child(
                text(words.into()).font(k.ty.small).color(k.c.text_faint).truncate(),
            ),
        );
        self.height += 26.0;
        self
    }

    fn line(mut self) -> Self {
        self.rows.push(el().w_full().h(1.0).my(4.0).fill(self.theme.colors.divider).a11y_hidden());
        self.height += 9.0;
        self
    }

    fn item(
        self,
        key: impl Into<String>,
        ic: &'static rune::Icon,
        label: impl Into<String>,
        hint: &str,
        f: impl Fn(&mut AppState) + 'static,
    ) -> Self {
        let item = menu_item(key, ic, label, hint, false, self.theme, f);
        self.push(item)
    }

    fn danger(self, key: &str, ic: &'static rune::Icon, label: &str, f: impl Fn(&mut AppState) + 'static) -> Self {
        let item = menu_item(key, ic, label, "", true, self.theme, f);
        self.push(item)
    }

    /// An entry of a saved list with a button to delete it.
    fn saved(
        mut self,
        key: String,
        ic: &'static rune::Icon,
        label: &str,
        use_it: impl Fn(&mut AppState) + 'static,
        remove: impl Fn(&mut AppState) + 'static,
    ) -> Self {
        let theme = self.theme;
        self.rows.push(
            row()
                .w_full()
                .center_y()
                .hover_group()
                .child(menu_item(key.clone(), ic, label, "", false, theme, use_it).w_full().shrink().min_w(0.0))
                .child(icon_btn(format!("{key}-del"), &icons::CLEAR, "Listeden sil", false, theme, remove).group_opacity(0.0, 1.0)),
        );
        self.height += MENU_ROW_H;
        self
    }

    fn push(mut self, item: El) -> Self {
        self.rows.push(item);
        self.height += MENU_ROW_H;
        self
    }
}

/// The open drop-down, over a layer that closes it.
pub(crate) fn menu_layers(s: &AppState, win: (f32, f32), theme: &AppTheme) -> Option<(El, El)> {
    let (kind, [x, y]) = s.menu.as_ref()?;
    let (key, width, rows) = match kind {
        MenuKind::Lock => ("lock-menu", 270.0, lock_menu(s, theme)),
        MenuKind::Broadcast => ("broadcast-menu", 290.0, broadcast_menu(theme)),
        MenuKind::Open => ("open-menu", 270.0, open_menu(s, theme)),
        MenuKind::Sound => ("sound-menu", 220.0, sound_menu(theme)),
        MenuKind::Power => ("power-menu", 260.0, power_menu(theme)),
        MenuKind::Group => ("group-menu", 260.0, group_menu(s, theme)),
        MenuKind::Pc(id) => ("pc-context-menu", 260.0, pc_menu(s, id, theme)),
    };
    let k = &theme.kit;
    let backdrop = el()
        .key("menu-backdrop")
        .absolute(0.0, 0.0)
        .size(win.0, win.1)
        .on_press(AppState::close_menu)
        .on_secondary_press(|st: &mut AppState, _, _| st.close_menu())
        .a11y_hidden();
    let menu = col()
        .key(key)
        .role("menu")
        .absolute(
            x.clamp(8.0, (win.0 - width - 8.0).max(8.0)),
            y.clamp(8.0, (win.1 - rows.height - 8.0).max(8.0)),
        )
        .w(width)
        .padding(6.0)
        .radius(k.radius.md)
        .fill(theme.colors.card)
        .border(1.0, theme.colors.card_border)
        .children(rows.rows);
    Some((backdrop, k.elevate(menu, &k.elevation.overlay)))
}

fn lock_menu<'a>(s: &AppState, theme: &'a AppTheme) -> MenuRows<'a> {
    let mut m = MenuRows::new(theme)
        .title(format!("Kilit · {}", s.target_label()))
        .item("lock-now", &icons::LOCK, "Kilitle", "Ctrl+L", |st| st.set_lock(&st.target_ids(), true, None))
        .item("lock-open", &icons::UNLOCK, "Kilidi aç", "", |st| st.set_lock(&st.target_ids(), false, None))
        .item("lock-note", &icons::PENCIL, "Yazıyla kilitle…", "", |st| st.open_tool(Tool::LockNote));
    if !s.prefs.lock_notes.is_empty() {
        m = m.line().title("Kayıtlı yazıyla kilitle");
    }
    for (i, note) in s.prefs.lock_notes.iter().enumerate() {
        let words = note.clone();
        m = m.saved(
            format!("lock-note-{i}"),
            &icons::MESSAGE,
            note,
            move |st| st.lock_with_note(&words),
            move |st| st.remove_text(crate::class::SavedList::LockNotes, i),
        );
    }
    m
}

/// The three ways to share; the names and their order are the teacher's choice.
fn broadcast_menu(theme: &AppTheme) -> MenuRows<'_> {
    let (k, c) = (&theme.kit, &theme.kit.c);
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
            .gap(12.0)
            .center_y()
            .radius(k.radius.sm)
            .hover_fill(c.hover)
            .child(icon(ic, 17.0).color(c.text_muted))
            .child(
                col()
                    .gap(1.0)
                    .child(text(title).font(k.ty.small_medium).color(c.text_base))
                    .child(text(desc).font(k.ty.small).color(c.text_muted)),
            )
    };
    let rows = vec![
        item("bcast-primary", &icons::CAST, "Yayınla", "Ana ekranı hemen paylaşır").on_press(AppState::broadcast_primary),
        item("bcast-window", &icons::WINDOW, "Uygulamayı göster", "Yalnız seçilen pencere görünür")
            .on_press(|st: &mut AppState| st.open_source_picker(SourceKind::Window)),
        item("bcast-monitor", &icons::MONITOR, "Ekranı göster", "Birden çok ekran varsa sorar")
            .on_press(|st: &mut AppState| st.open_source_picker(SourceKind::Monitor)),
    ];
    MenuRows { rows, height: 152.0, theme }
}

fn quick_icon(target: &elab_server_core::lesson::QuickTarget) -> &'static rune::Icon {
    match target {
        elab_server_core::lesson::QuickTarget::Page(_) => &icons::GLOBE,
        elab_server_core::lesson::QuickTarget::Program(_) => &icons::WINDOW,
    }
}

fn open_menu<'a>(s: &AppState, theme: &'a AppTheme) -> MenuRows<'a> {
    let mut m = MenuRows::new(theme)
        .title(format!("Aç · {}", s.target_label()))
        .item("open-typed", &icons::OPEN, "Sayfa ya da program…", "Ctrl+O", |st| st.open_tool(Tool::Open));
    if !s.prefs.quick.is_empty() {
        m = m.line().title("Kayıtlı");
    }
    for (i, q) in s.prefs.quick.iter().enumerate() {
        m = m.saved(format!("quick-{i}"), quick_icon(&q.target), &q.title, move |st| st.open_quick(i), move |st| st.remove_quick(i));
    }
    m.line().danger("close-apps", &icons::CLEAR, "Açık programları kapat…", |st| {
        st.request_power_confirm(PowerConfirmAction::CloseApps);
    })
}

fn sound_menu(theme: &AppTheme) -> MenuRows<'_> {
    MenuRows::new(theme)
        .item("sound-off", &icons::MUTE, "Sesi kapat", "", |st| st.set_mute(true))
        .item("sound-on", &icons::SOUND, "Sesi aç", "", |st| st.set_mute(false))
}

fn power_menu(theme: &AppTheme) -> MenuRows<'_> {
    MenuRows::new(theme)
        .item("act-wake", &icons::BOLT, "Kapalı olanları aç…", "", |st| st.request_power_confirm(PowerConfirmAction::Wake))
        .item("act-reboot", &icons::REFRESH, "Yeniden başlat…", "", |st| st.request_power_confirm(PowerConfirmAction::Reboot))
        .danger("act-shutdown", &icons::POWER, "Kapat…", |st| st.request_power_confirm(PowerConfirmAction::Shutdown))
        .line()
        .item("act-normal", &icons::RESET, "Sınıfı normale döndür", "", AppState::back_to_normal)
}

fn group_menu<'a>(s: &AppState, theme: &'a AppTheme) -> MenuRows<'a> {
    let mut m = MenuRows::new(theme);
    if s.prefs.groups.is_empty() {
        m = m.title("Henüz grup yok");
    }
    for (name, ids) in &s.prefs.groups {
        let (pick, gone) = (name.clone(), name.clone());
        m = m.saved(
            format!("group-{name}"),
            &icons::GROUP,
            &format!("{name} · {}", ids.len()),
            move |st| st.select_group(&pick),
            move |st| st.remove_group(&gone),
        );
    }
    m = m.line();
    if s.selected_ids.is_empty() {
        m.title("Kaydetmek için önce bilgisayar seçin")
    } else {
        m.item("group-save", &icons::ADD, "Seçilenleri grup yap…", "", |st| st.open_tool(Tool::Group))
    }
}

/// Right click on a PC, or on one of several chosen ones.
fn pc_menu<'a>(s: &AppState, id: &str, theme: &'a AppTheme) -> MenuRows<'a> {
    let power = |action| move |st: &mut AppState| st.request_power_confirm(action);
    if s.selected_ids.len() > 1 {
        return MenuRows::new(theme)
            .title(format!("{} bilgisayar seçili", s.selected_ids.len()))
            .item("ctx-lock", &icons::LOCK, "Kilitle", "", |st| st.set_lock(&st.target_ids(), true, None))
            .item("ctx-unlock", &icons::UNLOCK, "Kilidi aç", "", |st| st.set_lock(&st.target_ids(), false, None))
            .item("ctx-message", &icons::MESSAGE, "Mesaj gönder…", "", |st| st.open_tool(Tool::Message))
            .item("ctx-files", &icons::FOLDER, "Dosya gönder…", "", AppState::open_files_modal)
            .item("ctx-group", &icons::GROUP, "Grup yap…", "", |st| st.open_tool(Tool::Group))
            .line()
            .item("ctx-reboot", &icons::REFRESH, "Yeniden başlat…", "", power(PowerConfirmAction::Reboot))
            .danger("ctx-shutdown", &icons::POWER, "Kapat…", power(PowerConfirmAction::Shutdown));
    }
    let Some(pc) = s.pcs.iter().find(|p| p.id == id) else { return MenuRows::new(theme) };
    let own = || id.to_owned();
    let mut m = MenuRows::new(theme).title(pc.name());
    if pc.is_on() {
        let (control, watch, show, lock, files, shot) = (own(), own(), own(), own(), own(), own());
        let shown = s.broadcast_active && s.broadcast_source_host.as_deref() == Some(id);
        let locked = pc.status == PcStatus::Locked;
        m = m
            .item("ctx-control", &icons::POINTER, "Kontrol et", "çift tık", move |st| st.start_remote_for(&control, true))
            .item("ctx-watch", &icons::EYE, "Yalnız izle", "", move |st| st.start_remote_for(&watch, false))
            .item(
                "ctx-broadcast-student",
                &icons::CAST,
                if shown { "Ekran yayınını durdur" } else { "Ekranını sınıfa göster" },
                "",
                move |st| st.broadcast_student_host(show.clone()),
            )
            .line()
            .item(
                "ctx-lock",
                if locked { &icons::UNLOCK } else { &icons::LOCK },
                if locked { "Kilidi aç" } else { "Kilitle" },
                "",
                move |st| st.set_lock(std::slice::from_ref(&lock), !locked, None),
            )
            .item("ctx-message", &icons::MESSAGE, "Mesaj gönder…", "", |st| st.open_tool(Tool::Message))
            .item("ctx-files", &icons::FOLDER, "Dosyaları…", "", move |st| st.open_files_of(files.clone()))
            .item("ctx-shot", &icons::CAMERA, "Ekran görüntüsünü kaydet", "", move |st| st.save_screenshot(shot.clone()))
            .line();
    }
    let alias = own();
    m = m.item("ctx-alias", &icons::PENCIL, "Ad ver…", "", move |st| st.open_tool(Tool::Alias(alias.clone())));
    if pc.is_on() {
        m.item("ctx-reboot", &icons::REFRESH, "Yeniden başlat…", "", power(PowerConfirmAction::Reboot))
            .danger("ctx-shutdown", &icons::POWER, "Kapat…", power(PowerConfirmAction::Shutdown))
    } else {
        m.item("ctx-wake", &icons::BOLT, "Aç…", "", power(PowerConfirmAction::Wake))
            .danger("ctx-forget", &icons::TRASH, "Kaydını sil…", power(PowerConfirmAction::Forget))
    }
}
