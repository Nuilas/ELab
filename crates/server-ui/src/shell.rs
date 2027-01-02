// SPDX-License-Identifier: GPL-3.0-or-later
//! Frame of the main window: the bar at the top with what just happened, the side menu, the
//! commands over the page, the bar under it, and the drop-down menus.

#![forbid(unsafe_code)]

use rune::{Color, Drag, El, Key, KeyEvent, Phase, ScrollSpec, Tx, WheelEvent, col, el, icon, row, text};
use rune_kit_core::{ControlSize, Kit, Slider, State};

use crate::class::{MenuKind, NetSwitch, SavedList, SwitchState, Tool};
use crate::icons;
use crate::model::{AppState, FilterKind, FreezeStatus, MonitorLayout, PcStatus, PowerConfirmAction, SettingsTab};
use crate::monitor::{Area, Grid, resize_cards, step_cards, turn_size_wheel};
use crate::source_capture::SourceKind;
use crate::theme::{AppTheme, TITLEBAR_HEIGHT};

pub(crate) const COMMAND_BAR_H: f32 = 60.0;
pub(crate) const BOTTOM_BAR_H: f32 = 40.0;
/// Below this width of the page the commands show words only.
const NARROW_PAGE: f32 = 1042.0;
const MENU_ROW_H: f32 = 30.0;
/// How long the server keeps a question of the AI tool open.
const APPROVAL_SECS: u64 = 60;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Normal,
    /// Switched on.
    Active,
    /// The one main thing to do.
    Primary,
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
        .radius(k.radius.md)
        .on_press(move |st: &mut AppState| f(st))
        .child(icon(ic, 16.0).color(if active { k.c.text_base } else { k.c.text_muted }));
    let bg = if active { k.c.layer_03 } else { Color::TRANSPARENT };
    k.surface_state(b, State::Rest, bg, k.c.hover, k.c.pressed, true)
}

/// `(background, border, words, background under the mouse)`.
fn tone_colors(tone: Tone, theme: &AppTheme) -> (Color, Color, Color, Color) {
    let c = &theme.kit.c;
    match tone {
        Tone::Normal => (c.bg_button_neutral, c.border_muted, c.text_base, c.hover),
        Tone::Active => (c.layer_03, c.border_strong, c.text_base, c.hover),
        Tone::Primary => (c.bg_inverse, c.bg_inverse, c.text_inverse, rune_kit_core::over(c.bg_base.alpha(0.1), c.bg_inverse)),
        Tone::Danger => (c.danger.bg, c.danger.border, c.danger.fg, c.hover),
    }
}

/// Button with words, 28 points high; without `on_press` yet.
fn word_btn(key: impl Into<String>, label: impl Into<String>, tone: Tone, theme: &AppTheme) -> El {
    let k = &theme.kit;
    let (bg, border, fg, hover) = tone_colors(tone, theme);
    let label = label.into();
    let b = row()
        .key(key.into())
        .role("button")
        .label(label.clone())
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .h(28.0)
        .px(10.0)
        .gap(6.0)
        .center()
        .radius(k.radius.md)
        .border(1.0, border)
        .child(text(label).font(k.ty.ui_medium).color(fg));
    k.surface_state(b, State::Rest, bg, hover, k.c.pressed, true)
}

/// Small button with a word.
pub(crate) fn text_btn(
    key: impl Into<String>,
    label: impl Into<String>,
    tone: Tone,
    theme: &AppTheme,
    f: impl Fn(&mut AppState) + 'static,
) -> El {
    word_btn(key, label, tone, theme).on_press(move |st: &mut AppState| f(st))
}

/// The little switch itself; what it does belongs to the element around it. A bar in the middle:
/// on for some, off for others.
pub(crate) fn toggle(state: SwitchState, on_when_blocked: bool, theme: &AppTheme) -> El {
    let c = &theme.kit.c;
    let on = state == if on_when_blocked { SwitchState::Blocked } else { SwitchState::Open };
    let knob = el().fill(Color::WHITE).motion(theme.kit.motion.control);
    let (bg, border, knob) = match state {
        SwitchState::Mixed => (c.layer_03, c.border_strong, knob.absolute(6.0, 6.0).size(12.0, 4.0).radius(2.0)),
        _ if on => (theme.colors.accent, theme.colors.accent, knob.absolute(10.0, 2.0).size(12.0, 12.0).radius(3.0)),
        _ => (c.layer_04, c.layer_04, knob.absolute(2.0, 2.0).size(12.0, 12.0).radius(3.0)),
    };
    el().size(24.0, 16.0).radius(4.0).fill(bg).border(1.0, border).child(knob)
}

/// Opens a menu right under the element with the key `under`.
fn drop_down(btn: El, under: &'static str, kind: MenuKind) -> El {
    btn.on_press(move |_: &mut AppState, tx: &mut Tx| {
        let kind = kind.clone();
        tx.read_layout(under, move |st: &mut AppState, rect, _| {
            let [x, y, _, h] = rect.unwrap_or([80.0, 60.0, 0.0, 32.0]);
            st.open_menu(kind, [x, y + h + 6.0]);
        });
    })
}

// ---- Top bar -----------------------------------------------------------------------------------

pub(crate) fn top_bar(s: &AppState, chrome: rune::ChromeInsets, theme: &AppTheme) -> El {
    let k = &theme.kit;
    let h = if chrome.height > 0.0 { chrome.height } else { TITLEBAR_HEIGHT };
    let mut bar = row()
        .key("title-bar")
        .w_full()
        .h(h)
        .pl(chrome.leading + 8.0)
        .pr(chrome.trailing.max(8.0))
        .gap(4.0)
        .center_y()
        .fill(theme.colors.canvas)
        .window_drag()
        .child(icon_btn("act-palette", &icons::MENU, "Komut ya da bilgisayar ara (Ctrl+K)", s.palette_open, theme, AppState::open_palette))
        .child(icon_btn(
            "act-side-menu",
            &icons::SIDEBAR,
            if s.prefs.menu_hidden { "Sol menüyü aç" } else { "Sol menüyü kapat" },
            false,
            theme,
            AppState::toggle_side_menu,
        ))
        .child(el().grow(1.0));
    if let Some(job) = &s.update_job {
        let bad = match job.failed_count() {
            0 => String::new(),
            n => format!(", {n} sorunlu"),
        };
        let words = format!("Öğrenci programı {}: {}/{} güncel{bad}", job.version, job.done_count(), job.hosts.len());
        let b = row()
            .key("update-banner")
            .role("button")
            .label(words.clone())
            .help("Güncelleme ayrıntıları")
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .h(24.0)
            .px(8.0)
            .center()
            .radius(k.radius.md)
            .on_press(|st: &mut AppState| st.open_settings_tab(SettingsTab::Maintenance))
            .child(text(words).font(k.ty.small).color(if job.failed_count() > 0 { k.c.warning.fg } else { k.c.text_muted }));
        bar = bar.child(k.surface_state(b, State::Rest, Color::TRANSPARENT, k.c.hover, k.c.pressed, true));
    }
    // Downloaded and verified release waiting: the only place it is announced (plan.md §8.1).
    bar.children(s.ready_update_version().map(|ver| {
        let label = if s.restart_pending { format!("ELab {ver} kuruluyor…") } else { format!("ELab {ver} hazır, yeniden başlat") };
        text_btn("btn-restart-update", label, Tone::Primary, theme, AppState::restart_for_update).h(24.0)
    }))
}

/// A line in the middle of the top bar. Longer words than fit there wrap, and it grows downwards.
fn notice(key: String, theme: &AppTheme) -> El {
    let k = &theme.kit;
    row()
        .key(key)
        .min_h(28.0)
        .pl(10.0)
        .pr(10.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .fill(theme.colors.window_bg)
        .border(1.0, theme.colors.card_border)
}

/// What just happened and what waits for an answer, over the middle of the top bar.
pub(crate) fn notices(s: &AppState, win: (f32, f32), theme: &AppTheme) -> Option<El> {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let mut items: Vec<El> = Vec::new();
    if let Some(what) = &s.mcp_pending_approval {
        // Wrapped, never cut: the teacher has to see all of what is approved, a command above all.
        let mut words = col().shrink().min_w(0.0).child(text(what.clone()).font(k.ty.ui).color(c.text_muted).wrap());
        if what.chars().count() > 900 {
            words = words.h(win.1 * 0.5).scroll(ScrollSpec { stick_bottom: false });
        }
        let left = s.mcp_pending_since.map(|t| APPROVAL_SECS.saturating_sub(t.elapsed().as_secs()));
        items.push(
            notice("mcp-banner".into(), theme)
                .role("alert")
                .shrink()
                .min_w(0.0)
                .pr(2.0)
                .py(2.0)
                .child(icon(&icons::MCP, 16.0).color(c.warning.fg))
                .child(text("Yapay zekâ").font(k.ty.ui_medium).color(c.text_base))
                .child(words)
                .children(left.map(|n| {
                    text(format!("{n} sn")).font(k.ty.small).color(c.text_faint).help("Süre bitince reddedilir")
                }))
                .child(text_btn("mcp-deny", "Reddet", Tone::Normal, theme, |st| st.decide_mcp_approval(false)).h(24.0))
                .child(text_btn("mcp-approve", "Onayla", Tone::Primary, theme, |st| st.decide_mcp_approval(true)).h(24.0)),
        );
    }
    for r in s.remote_sessions.iter().filter(|r| r.stalled) {
        let id = r.host_id.clone();
        items.push(
            notice(format!("remote-banner-{id}"), theme)
                .pr(2.0)
                .child(icon(&icons::WARNING, 16.0).color(c.warning.fg))
                .child(text(format!("{}: görüntü 10 saniyedir gelmiyor", s.name_of(&id))).font(k.ty.ui_medium).color(c.text_base))
                .child(text_btn(format!("remote-stop-{id}"), "Bitir", Tone::Normal, theme, move |st| st.stop_remote_for(&id)).h(24.0)),
        );
    }
    if let Some(words) = &s.status_banner {
        let done = s.banner_done.as_ref() == Some(words);
        items.push(
            notice("status-banner".into(), theme)
                .role("status")
                .label(words.clone())
                .shrink()
                .min_w(0.0)
                .py(3.0)
                .cursor(rune::Cursor::Pointer)
                .on_press(|st: &mut AppState| st.status_banner = None)
                .children(done.then(|| icon(&icons::CHECK, 16.0).color(c.success.fg)))
                .child(text(words.clone()).font(k.ty.ui_medium).color(c.text_base).wrap().shrink().min_w(0.0)),
        );
    }
    // Room for the buttons at both ends of the bar.
    let side = if s.ready_update_version().is_some() || s.update_job.is_some() { 250.0 } else { 140.0 };
    let w = (win.0 - 2.0 * side).clamp(320.0, 980.0);
    (!items.is_empty()).then(|| {
        row()
            .key("notices")
            .pin(Some((win.0 - w) / 2.0), Some(4.0), None, None)
            .w(w)
            .gap(12.0)
            .justify_center()
            .items_start()
            .children(items.into_iter().map(|i| k.elevate(i, &k.elevation.overlay)))
    })
}

// ---- Side menu ---------------------------------------------------------------------------------

fn menu_row(key: impl Into<String>, label: &str, current: bool, theme: &AppTheme) -> El {
    let k = &theme.kit;
    let b = row()
        .key(key.into())
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .w_full()
        .h(28.0)
        .px(6.0)
        .gap(6.0)
        .center_y()
        .radius(k.radius.md);
    let bg = if current { k.c.layer_02 } else { Color::TRANSPARENT };
    k.surface_state(b, State::Rest, bg, k.c.hover, k.c.pressed, true)
}

fn caption(words: &str, theme: &AppTheme) -> El {
    row().w_full().h(28.0).mt(14.0).px(6.0).center_y().justify_between().child(
        text(words.to_owned()).font(theme.kit.ty.ui_medium).color(theme.kit.c.text_muted),
    )
}

/// Coloured square with the first letter; the same name always has the same colour.
fn letter(title: &str, theme: &AppTheme) -> El {
    const COLORS: [&str; 8] = ["blue", "red", "green", "orange", "purple", "cyan", "pink", "yellow"];
    let sum = title.chars().fold(0usize, |a, ch| a.wrapping_mul(31).wrapping_add(ch as usize));
    let name = COLORS[sum % COLORS.len()];
    let t = rune_theme_opencode::theme(theme.dark);
    let first = match title.chars().next() {
        Some('i') => "İ".to_owned(),
        Some(ch) => ch.to_uppercase().to_string(),
        None => String::new(),
    };
    row()
        .size(16.0, 16.0)
        .center()
        .radius(4.0)
        .fill(t.try_color(&format!("v2-avatar-bg-{name}")).unwrap_or(theme.colors.accent))
        .border(1.0, t.try_color(&format!("v2-avatar-border-{name}")).unwrap_or(theme.colors.accent))
        .child(text(first).font(rune::TextStyle::new(10.0, 600.0)).color(Color::WHITE))
}

pub(crate) fn side_menu(s: &AppState, w: f32, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let on_page = s.settings_open || s.files_modal_open || s.zoomed().is_some();
    let filter = s.shown_filter();
    let filter_row = |kind: FilterKind, label: &str, mark: El, count: String| {
        let current = !on_page && filter == kind;
        menu_row(format!("filter-{kind:?}"), label, current, theme)
            .label(format!("{label}: {count}"))
            .on_press(move |st: &mut AppState| {
                st.close_settings();
                st.close_files_modal();
                st.set_filter(kind);
            })
            .child(mark)
            .child(text(label.to_owned()).font(k.ty.ui_medium).color(if current { c.text_base } else { c.text_muted }).truncate().min_w(0.0))
            .child(el().grow(1.0))
            .child(text(count).font(k.ty.ui).color(c.text_faint))
    };
    let mark = |ic: &'static rune::Icon| icon(ic, 16.0).color(c.icon_muted);
    let on = s.pcs.iter().filter(|p| p.is_on()).count();
    let count = |kind: FilterKind| s.count_of(kind);

    let mut list = col()
        .w_full()
        .gap(3.0)
        .child(filter_row(FilterKind::All, "Tüm sınıf", mark(&icons::GRID), format!("{on} / {}", s.pcs.len())))
        .child(
            menu_row("menu-search", "Ara", false, theme)
                .on_press(AppState::open_palette)
                .child(mark(&icons::SEARCH))
                .child(text("Ara").font(k.ty.ui_medium).color(c.text_muted))
                .child(el().grow(1.0))
                .child(text("Ctrl K").font(k.ty.ui).color(c.text_faint)),
        )
        .child(caption("Durum", theme).key("menu-cap-state"));
    list = list.child(if count(FilterKind::Problem) > 0 {
        let dot = row().size(16.0, 16.0).center().child(el().size(7.0, 7.0).radius(4.0).fill(c.warning.fg));
        filter_row(FilterKind::Problem, "Sorunlu", dot, count(FilterKind::Problem).to_string())
    } else {
        row()
            .key("no-problems")
            .w_full()
            .h(28.0)
            .px(6.0)
            .gap(6.0)
            .center_y()
            .child(mark(&icons::CHECK))
            .child(text("Sorun yok").font(k.ty.ui_medium).color(c.text_faint))
    });
    for (kind, label, ic) in [(FilterKind::Locked, "Kilitli", &icons::LOCK), (FilterKind::Offline, "Kapalı", &icons::POWER)] {
        if count(kind) > 0 {
            list = list.child(filter_row(kind, label, mark(ic), count(kind).to_string()));
        }
    }
    list = list.child(
        caption("Tek tıkla aç", theme)
            .key("menu-cap-quick")
            .pr(2.0)
            .child(icon_btn("quick-add", &icons::PLUS, "Sayfa ya da program ekle (Ctrl+O)", false, theme, |st| st.open_tool(Tool::Open)).size(24.0, 24.0)),
    );
    for (i, q) in s.prefs.quick.iter().enumerate() {
        list = list.child(
            row().key(format!("quick-row-{i}")).w_full().hover_group().child(
                menu_row(format!("quick-{i}"), &q.title, false, theme)
                    .help(format!("{} üzerinde aç: {}", s.target_label(), q.target.text()))
                    .on_press(move |st: &mut AppState| st.open_quick(i))
                    .child(letter(&q.title, theme))
                    .child(text(q.title.clone()).font(k.ty.ui_medium).color(c.text_muted).truncate().grow(1.0).min_w(0.0))
                    .child(
                        icon_btn(format!("quick-{i}-del"), &icons::CLEAR, "Listeden sil", false, theme, move |st| st.remove_quick(i))
                            .size(22.0, 22.0)
                            .group_opacity(0.0, 1.0),
                    ),
            ),
        );
    }

    let settings = menu_row("nav-Settings", "Ayarlar", s.settings_open, theme)
        .help("Ayarlar (Ctrl+,)")
        .on_press(AppState::toggle_settings)
        .child(mark(&icons::SETTINGS))
        .child(text("Ayarlar").font(k.ty.ui_medium).color(if s.settings_open { c.text_base } else { c.text_muted }));
    col()
        .key("side-menu")
        .role("navigation")
        .label("Sol menü")
        .w(w)
        .h_full()
        .px(10.0)
        .pb(10.0)
        .gap(6.0)
        .child(
            col()
                .key("side-menu-list")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .scroll(ScrollSpec { stick_bottom: false })
                .child(list),
        )
        .child(settings)
}

/// Edge of the side menu: drag for its width, double click for the usual one.
pub(crate) fn menu_edge(menu_w: f32, win_w: f32, theme: &AppTheme) -> El {
    el().key("menu-edge")
        .role("separator")
        .label("Sol menünün genişliği")
        .help("Genişlik için çekin, eski hâli için çift tıklayın")
        .focusable(true)
        .cursor(rune::Cursor::ResizeColumn)
        .pin(Some(menu_w - 5.0), Some(TITLEBAR_HEIGHT), None, Some(0.0))
        .w(10.0)
        .hover_group()
        .on_drag(move |st: &mut AppState, d: &mut Drag, tx: &mut Tx| match d.phase {
            Phase::Down => st.menu_drag = Some(menu_w),
            Phase::Move => {
                if let Some(from) = st.menu_drag {
                    tx.instant();
                    st.leave_page();
                    st.drag_menu_to(from + d.dx, win_w);
                }
            }
            Phase::Up => {
                if let Some(from) = st.menu_drag.take() {
                    if d.cancelled() {
                        st.drag_menu_to(from, win_w);
                    }
                    st.save_prefs();
                }
            }
        })
        .on_double_press(|st: &mut AppState| {
            st.prefs.menu_width = 0;
            st.save_prefs();
        })
        .on_key(move |st: &mut AppState, ev: &KeyEvent, _: &mut Tx| {
            let by = match ev.key {
                Key::Left => -16.0,
                Key::Right => 16.0,
                _ => return false,
            };
            // The keys make it narrow, they do not close it.
            st.drag_menu_to((menu_w + by).max(crate::class::MENU_MIN), win_w);
            st.save_prefs();
            true
        })
        .child(el().pin(Some(4.0), Some(10.0), None, Some(18.0)).w(2.0).fill(theme.colors.accent).group_opacity(0.0, 1.0).a11y_hidden())
}

// ---- Commands ----------------------------------------------------------------------------------

/// Look of a command: 32 points high, its icon left out where the page is narrow.
fn cmd(key: &'static str, label: &str, ic: Option<&'static rune::Icon>, tone: Tone, arrow: bool, theme: &AppTheme) -> El {
    let fg = tone_colors(tone, theme).2;
    let k = &theme.kit;
    let (bg, border, _, hover) = tone_colors(tone, theme);
    let b = row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .h(32.0)
        .px(if ic.is_some() { 12.0 } else { 10.0 })
        .gap(6.0)
        .center()
        .radius(k.radius.md)
        .border(1.0, border)
        .children(ic.map(|ic| icon(ic, 16.0).color(fg)))
        .child(text(label.to_owned()).font(k.ty.ui_medium).color(fg))
        .children(arrow.then(|| icon(&icons::CHEVRON_DOWN, 14.0).color(fg).mr(-4.0)));
    k.surface_state(b, State::Rest, bg, hover, k.c.pressed, true)
}

/// The arrow beside a command; its menu opens under the command.
fn cmd_more(key: &'static str, label: &str, tone: Tone, under: &'static str, kind: MenuKind, theme: &AppTheme) -> El {
    let k = &theme.kit;
    let (bg, border, fg, hover) = tone_colors(tone, theme);
    let b = row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .help(label.to_owned())
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .size(24.0, 32.0)
        .center()
        .radius(k.radius.md)
        .border(1.0, border)
        .child(icon(&icons::CHEVRON_DOWN, 14.0).color(fg));
    drop_down(k.surface_state(b, State::Rest, bg, hover, k.c.pressed, true), under, kind)
}

pub(crate) fn command_bar(s: &AppState, page_w: f32, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let narrow = page_w < NARROW_PAGE;
    let ic = |i: &'static rune::Icon| (!narrow).then_some(i);
    let to = s.target_label();

    let mut left = row().gap(6.0).center_y();
    if s.broadcast_active {
        left = left.child(
            cmd("act-broadcast", "Yayını bitir", ic(&icons::STOP), Tone::Danger, false, theme).on_press(AppState::toggle_broadcast),
        );
        if s.broadcast_source_host.is_none() {
            let (label, tone) = if s.broadcast_frozen { ("Devam et", Tone::Active) } else { ("Dondur", Tone::Normal) };
            left = left.child(
                cmd("act-freeze-broadcast", label, None, tone, false, theme)
                    .help("Öğrenciler son görüntüde kalır, siz çalışmaya devam edersiniz (Ctrl+Shift+F8)")
                    .on_press(AppState::toggle_broadcast_freeze),
            );
        }
    } else {
        left = left.child(
            row()
                .key("broadcast-pair")
                .gap(1.0)
                .child(
                    cmd("act-broadcast", "Ekranımı göster", ic(&icons::CAST), Tone::Normal, false, theme)
                        .help("Ana ekranınız öğrencilerde görünür")
                        .on_press(AppState::broadcast_primary),
                )
                .child(cmd_more("act-broadcast-more", "Yayın seçenekleri", Tone::Normal, "act-broadcast", MenuKind::Broadcast, theme)),
        );
    }
    let unlocks = s.lock_button_unlocks();
    let (label, tone, help) = if unlocks {
        ("Kilidi aç", Tone::Active, "ekranların kilidini açar (Ctrl+L)")
    } else {
        ("Kilitle", Tone::Normal, "ekranları ve klavyeyi kilitler (Ctrl+L)")
    };
    left = left
        .child(
            row()
                .key("lock-pair")
                .gap(1.0)
                .child(
                    cmd("act-lock", label, ic(if unlocks { &icons::UNLOCK } else { &icons::LOCK }), tone, false, theme)
                        .help(format!("{to}: {help}"))
                        .on_press(AppState::toggle_lock),
                )
                .child(cmd_more("act-lock-more", "Kilit seçenekleri", tone, "act-lock", MenuKind::Lock, theme)),
        )
        .child(
            cmd("act-files", "Dosyalar", ic(&icons::FOLDER), Tone::Normal, false, theme)
                .help("Dosya gönderir, ödev toplar (Ctrl+D)")
                .on_press(AppState::open_files_modal),
        )
        .child(
            cmd("act-msg-modal", "Mesaj", ic(&icons::MESSAGE), Tone::Normal, false, theme)
                .help(format!("{to}: öğrenci ekranında kısa bir yazı (Ctrl+M)"))
                .on_press(|st: &mut AppState| st.open_tool(Tool::Message)),
        )
        .child(drop_down(
            cmd("act-power", "Güç", None, Tone::Normal, true, theme).help("Aç, kapat, yeniden başlat"),
            "act-power",
            MenuKind::Power,
        ));

    let anybody = s.targets_on() > 0;
    // In the smallest window every point counts.
    let (pad, space) = if page_w < 920.0 { (4.0, 4.0) } else if narrow { (6.0, 6.0) } else { (8.0, 8.0) };
    let switch = |key: &'static str, name: &'static str, help: &str, state: SwitchState, on_when_blocked: bool| {
        let on = state == if on_when_blocked { SwitchState::Blocked } else { SwitchState::Open };
        let words = match state {
            SwitchState::Mixed => "karışık",
            _ if on => "açık",
            _ => "kapalı",
        };
        let b = row()
            .key(key)
            .role("switch")
            .label(format!("{name} {words}"))
            .help(format!("{to}: {help}"))
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .h(28.0)
            .px(pad)
            .gap(space)
            .center()
            .radius(k.radius.md)
            .child(text(name).font(k.ty.ui_medium).color(if on { c.text_base } else { c.text_muted }))
            .child(toggle(state, on_when_blocked, theme));
        k.surface_state(b, State::Rest, Color::TRANSPARENT, c.hover, c.pressed, true)
    };
    let net = |key, name, help, sw: NetSwitch| {
        switch(key, name, help, s.switch_state(sw), sw == NetSwitch::Sites).on_press(move |st: &mut AppState| st.toggle_switch(sw))
    };
    let sound = switch("act-sound", "Ses", "kapalıyken öğrenci sesi açamaz", s.sound_state(), false);
    let right = row()
        .gap(2.0)
        .mr(-8.0)
        .center_y()
        .child(net("act-wan", "İnternet", "dış internet; okul ağı açık kalır", NetSwitch::Internet))
        .child(net("act-usb", "USB bellek", "klavye ve fare her zaman çalışır", NetSwitch::Usb))
        .child(net("act-sites", "Site engeli", "açıkken Ayarlar'daki siteler engellenir", NetSwitch::Sites))
        .child(if anybody { sound.on_press(AppState::toggle_sound) } else { sound.disabled(true).layer_opacity(0.4) });

    row()
        .key("command-bar")
        .role("toolbar")
        .label("Sınıf komutları")
        .w_full()
        .h(COMMAND_BAR_H)
        .px(20.0)
        .gap(6.0)
        .center_y()
        .child(left)
        .child(el().grow(1.0))
        .child(right)
}

// ---- Bottom bar --------------------------------------------------------------------------------

/// "04:05", from an hour on "1:04:05".
fn duration(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m:02}:{s:02}") }
}

fn on_air(s: &AppState, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let what = match (&s.broadcast_source_host, &s.broadcast_source_label) {
        (Some(src), _) => format!("{} ekranı", s.name_of(src)),
        (None, Some(label)) => label.clone(),
        (None, None) => "Ekranınız".into(),
    };
    let to = match s.broadcast_targets.as_slice() {
        [] => "tüm sınıfta".to_owned(),
        [one] => format!("yalnız {} üzerinde", s.name_of(one)),
        ids => format!("{} bilgisayarda", ids.len()),
    };
    let words = format!("{what} {to} {}", if s.broadcast_frozen { "donuk duruyor" } else { "yayında" });
    let color = if s.broadcast_frozen { c.warning.fg } else { c.danger.fg };
    row()
        .key("broadcast-banner")
        .role("status")
        .label(words.clone())
        .shrink()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(el().size(8.0, 8.0).radius(4.0).fill(color))
        .child(text(words).font(k.ty.ui_medium).color(color).truncate().min_w(0.0))
        .children(s.broadcast_since.map(|t| text(duration(t.elapsed().as_secs())).font(k.ty.ui).color(c.text_muted)))
}

/// Size of the cards: fit, smaller, slider, larger. The wheel over it changes it too.
fn size_controls(grid: Grid, area: Area, narrow: bool, s: &AppState, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let small = |key: &'static str, label: &'static str, on: bool, inside: El| {
        let b = row()
            .key(key)
            .role("button")
            .label(label)
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .h(24.0)
            .min_w(24.0)
            .center()
            .radius(5.0)
            .child(inside);
        k.surface_state(b, State::Rest, if on { c.layer_02 } else { Color::TRANSPARENT }, c.hover, c.pressed, true)
    };
    let fit = s.prefs.columns == 0;
    let most = grid.most as f32;
    let at = s.size_drag.unwrap_or(most + 1.0 - grid.columns.min(grid.most) as f32);
    let slider = Slider::new("card-size", at)
        .range(1.0..=most.max(1.5))
        .label("Ekran boyutu")
        .hide_label()
        .value_text(format!("Satırda {} ekran", grid.columns))
        .width(if narrow { 110.0 } else { 150.0 })
        .control_size(ControlSize::Small)
        .keyboard_step(1.0)
        .disabled(grid.most < 2)
        .on_change_tx(move |st: &mut AppState, v: f32, done: bool, tx: &mut Tx| {
            // The knob follows the hand; let go, it settles on the step.
            st.size_drag = (!done).then_some(v);
            let columns = (most + 1.0 - v).round().clamp(1.0, most) as usize;
            if columns != grid.columns || st.prefs.columns == 0 {
                resize_cards(st, columns, None, area, tx);
            }
            if done {
                st.save_prefs();
            }
        })
        .on_cancel_tx(|st: &mut AppState, _: &mut Tx| st.size_drag = None)
        .build(k);
    row()
        .key("size-controls")
        .role("group")
        .label("Ekran boyutu")
        .h_full()
        .gap(4.0)
        .center_y()
        .on_wheel(move |st: &mut AppState, ev: WheelEvent, tx: &mut Tx| turn_size_wheel(st, &ev, None, area, tx))
        .child(
            small("card-fit", "Hepsini sığdır", fit, text("Sığdır").font(k.ty.ui_medium).color(if fit { c.text_base } else { c.text_muted }))
                .px(9.0)
                .mr(6.0)
                .help("Bütün ekranları kaydırmadan gösterir (Ctrl+0)")
                .on_press(move |st: &mut AppState, tx: &mut Tx| {
                    resize_cards(st, 0, None, area, tx);
                    st.save_prefs();
                }),
        )
        .child(
            small("card-smaller", "Ekranları küçült", false, icon(&icons::MINUS, 16.0).color(c.text_muted))
                .help("Ekranları küçült (Ctrl+−)")
                .on_press(move |st: &mut AppState, tx: &mut Tx| {
                    step_cards(st, false, None, area, tx);
                }),
        )
        .child(slider)
        .child(
            small("card-larger", "Ekranları büyüt", false, icon(&icons::PLUS, 16.0).color(c.text_muted))
                .help("Ekranları büyüt (Ctrl++)")
                .on_press(move |st: &mut AppState, tx: &mut Tx| {
                    step_cards(st, true, None, area, tx);
                }),
        )
}

pub(crate) fn bottom_bar(s: &AppState, grid: Grid, page_w: f32, area: Area, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let narrow = page_w < NARROW_PAGE;
    let large = s.zoomed().is_some();
    let view_btn = |key: &'static str, ic: &'static rune::Icon, label: &'static str, v: MonitorLayout| {
        let on = !large && s.view() == v;
        let fg = if on { c.text_base } else { c.text_muted };
        let b = row()
            .key(key)
            .role("button")
            .label(label)
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .h(24.0)
            .px(9.0)
            .gap(6.0)
            .center()
            .radius(5.0)
            .on_press(move |st: &mut AppState| st.set_view(v))
            .child(icon(ic, 16.0).color(fg))
            .child(text(label).font(k.ty.ui_medium).color(fg));
        k.surface_state(b, State::Rest, if on { c.layer_02 } else { Color::TRANSPARENT }, c.hover, c.pressed, true)
    };
    let left = row()
        .key("bottom-left")
        .gap(2.0)
        .center_y()
        .child(view_btn("mode-grid", &icons::GRID, "Ekranlar", MonitorLayout::Screens))
        .child(view_btn("mode-list", &icons::LIST, "Liste", MonitorLayout::List))
        .children((s.view() == MonitorLayout::Room).then(|| view_btn("mode-room", &icons::ROOM, "Oda", MonitorLayout::Room)));

    let mut middle = row().key("bottom-middle").grow(1.0).min_w(0.0).gap(14.0).center();
    if s.broadcast_active {
        middle = middle.child(on_air(s, theme));
    }
    if !s.selected_ids.is_empty() && !large {
        let n = s.selected_ids.len();
        let words = match n {
            1 => format!("{} seçili", s.target_label()),
            _ if narrow => format!("{n} seçili"),
            _ => format!("{n} bilgisayar seçili"),
        };
        middle = middle.child(
            row()
                .key("act-select-none")
                .role("button")
                .label(format!("{words}, seçimi bırak"))
                .help("Komutlar yalnız bunlara gider. Seçimi bırakır (Esc)")
                .focusable(true)
                .cursor(rune::Cursor::Pointer)
                .h(26.0)
                .pl(11.0)
                .pr(6.0)
                .gap(6.0)
                .center()
                .radius(13.0)
                .fill(theme.colors.accent)
                .on_press(AppState::clear_selection)
                .child(text(words).font(k.ty.ui_medium).color(theme.colors.on_accent))
                .child(icon(&icons::CLEAR, 14.0).color(theme.colors.on_accent)),
        );
    } else if !large && s.shown_filter() == FilterKind::Problem && !s.alarm_ids().is_empty() {
        middle = middle.child(
            text_btn("act-refreeze-all", "Dondurması kapatılanları yeniden dondur…", Tone::Normal, theme, |st| {
                st.request_power_confirm(PowerConfirmAction::Refreeze);
            })
            .h(26.0),
        );
    }

    let right = match s.view() {
        _ if large || s.pcs.is_empty() => el(),
        MonitorLayout::Screens => size_controls(grid, area, narrow, s, theme),
        MonitorLayout::Room if s.room_edit => text_btn("room-done", "Yerleşim tamam", Tone::Primary, theme, AppState::finish_room).h(26.0),
        MonitorLayout::Room => text_btn("room-edit", "Yerleşimi düzenle", Tone::Normal, theme, |st| st.room_edit = true).h(26.0),
        MonitorLayout::List => el(),
    };
    col()
        .key("bottom-bar")
        .w_full()
        .h(BOTTOM_BAR_H)
        .child(theme.h_divider("div-bottom-bar"))
        .child(row().w_full().grow(1.0).pl(11.0).pr(14.0).gap(14.0).center_y().child(left).child(middle).child(right))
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
        .px(8.0)
        .gap(8.0)
        .center_y()
        .radius(5.0)
        .hover_fill(c.hover)
        .on_press(move |st: &mut AppState| st.run_menu_item(&f))
        .child(icon(ic, 16.0).color(if danger { fg } else { c.text_muted }))
        .child(text(label).font(k.ty.ui).color(fg).truncate().grow(1.0).min_w(0.0));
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
        Self { rows: Vec::new(), height: 10.0, theme }
    }

    fn title(mut self, words: impl Into<String>) -> Self {
        let k: &Kit = &self.theme.kit;
        self.rows.push(
            row().w_full().h(26.0).px(8.0).center_y().child(
                text(words.into()).font(k.ty.small).color(k.c.text_faint).truncate(),
            ),
        );
        self.height += 26.0;
        self
    }

    fn line(mut self) -> Self {
        self.rows.push(el().w_full().h(1.0).my(4.0).fill(self.theme.colors.card_border).a11y_hidden());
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
        MenuKind::Broadcast => ("broadcast-menu", 240.0, broadcast_menu(theme)),
        MenuKind::Power => ("power-menu", 250.0, power_menu(s, theme)),
        MenuKind::Pc(id) => ("pc-context-menu", 250.0, pc_menu(s, id, theme)),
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
        .padding(4.0)
        .radius(k.radius.lg)
        .fill(theme.colors.card)
        .border(1.0, theme.colors.card_border)
        .children(rows.rows);
    Some((backdrop, k.elevate(menu, &k.elevation.overlay)))
}

fn lock_menu<'a>(s: &AppState, theme: &'a AppTheme) -> MenuRows<'a> {
    let mut m = MenuRows::new(theme);
    // The button itself does only one of the two when some are locked and some are not.
    let locked = s.targets().iter().filter(|p| p.status == PcStatus::Locked).count();
    if locked > 0 && !s.lock_button_unlocks() {
        m = m.item("lock-open", &icons::UNLOCK, "Kilitli olanları aç", "", |st| st.set_lock(&st.target_ids(), false, None));
    }
    m = m.item("lock-note", &icons::PENCIL, "Yazıyla kilitle…", "", |st| st.open_tool(Tool::LockNote));
    for (i, note) in s.prefs.lock_notes.iter().enumerate() {
        let words = note.clone();
        m = m.saved(
            format!("lock-note-{i}"),
            &icons::MESSAGE,
            &format!("“{note}” yazısıyla"),
            move |st| st.lock_with_note(&words),
            move |st| st.remove_text(SavedList::LockNotes, i),
        );
    }
    m
}

fn broadcast_menu(theme: &AppTheme) -> MenuRows<'_> {
    MenuRows::new(theme)
        .item("bcast-primary", &icons::CAST, "Ana ekranım", "", AppState::broadcast_primary)
        .item("bcast-monitor", &icons::MONITOR, "Başka bir ekran…", "", |st| st.open_source_picker(SourceKind::Monitor))
        .item("bcast-window", &icons::WINDOW, "Yalnız bir pencere…", "", |st| st.open_source_picker(SourceKind::Window))
}

fn power_menu<'a>(s: &AppState, theme: &'a AppTheme) -> MenuRows<'a> {
    let ask = |action| move |st: &mut AppState| st.request_power_confirm(action);
    let mut m = MenuRows::new(theme).item("close-apps", &icons::CLEAR, "Açık programları kapat…", "", ask(PowerConfirmAction::CloseApps));
    if !s.alarm_ids().is_empty() {
        m = m.item("power-refreeze", &icons::SNOW, "Çözülenleri yeniden dondur…", "", ask(PowerConfirmAction::Refreeze));
    }
    m.line()
        .item("act-wake", &icons::BOLT, "Kapalı olanları aç…", "", ask(PowerConfirmAction::Wake))
        .item("act-reboot", &icons::REFRESH, "Yeniden başlat…", "", ask(PowerConfirmAction::Reboot))
        .danger("act-shutdown", &icons::POWER, "Kapat…", ask(PowerConfirmAction::Shutdown))
}

/// Right click on a PC, or on one of several chosen ones; also the "⋯" of a PC shown large.
fn pc_menu<'a>(s: &AppState, id: &str, theme: &'a AppTheme) -> MenuRows<'a> {
    let power = |action| move |st: &mut AppState| st.request_power_confirm(action);
    let many = s.target_ids();
    if many.len() > 1 {
        return MenuRows::new(theme)
            .title(format!("{} bilgisayar seçili", many.len()))
            .item("ctx-lock", &icons::LOCK, "Kilitle", "Ctrl L", |st| st.set_lock(&st.target_ids(), true, None))
            .item("ctx-unlock", &icons::UNLOCK, "Kilidi aç", "", |st| st.set_lock(&st.target_ids(), false, None))
            .item("ctx-message", &icons::MESSAGE, "Mesaj gönder…", "Ctrl M", |st| st.open_tool(Tool::Message))
            .item("ctx-files", &icons::FOLDER, "Dosyalar…", "Ctrl D", AppState::open_files_modal)
            .line()
            .item("ctx-reboot", &icons::REFRESH, "Yeniden başlat…", "", power(PowerConfirmAction::Reboot))
            .danger("ctx-shutdown", &icons::POWER, "Kapat…", power(PowerConfirmAction::Shutdown));
    }
    let Some(pc) = s.pcs.iter().find(|p| p.id == id) else { return MenuRows::new(theme) };
    let own = || id.to_owned();
    let mut m = MenuRows::new(theme).title(pc.name());
    if s.zoom.as_deref() != Some(id) {
        let large = own();
        m = m.item("ctx-zoom", &icons::EXPAND, "Büyüt", "", move |st| st.open_zoom(&large));
    }
    if pc.is_on() {
        let (control, watch, show, lock, files, shot) = (own(), own(), own(), own(), own(), own());
        let shown = s.broadcast_active && s.broadcast_source_host.as_deref() == Some(id);
        let locked = pc.status == PcStatus::Locked;
        m = m
            .item("ctx-control", &icons::POINTER, "Uzaktan kontrol", "", move |st| st.start_remote_for(&control, true))
            .item("ctx-watch", &icons::EYE, "Yalnız izle", "", move |st| st.start_remote_for(&watch, false))
            .item(
                "ctx-broadcast-student",
                &icons::CAST,
                if shown { "Ekran yayınını bitir" } else { "Ekranını sınıfa göster" },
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
            .item("ctx-shot", &icons::CAMERA, "Ekranı kaydet", "", move |st| st.save_screenshot(shot.clone()));
    }
    let (alias, info) = (own(), own());
    m = m
        .line()
        .item("ctx-alias", &icons::PENCIL, "Ad ver…", "", move |st| st.open_tool(Tool::Alias(alias.clone())))
        .item("ctx-info", &icons::MONITOR, "Bilgiler…", "", move |st| st.open_tool(Tool::Info(info.clone())));
    if pc.is_on() {
        if pc.freeze == FreezeStatus::TamperedAlarm {
            let host = own();
            m = m.item("ctx-refreeze", &icons::SNOW, "Yeniden dondur…", "", move |st| {
                st.ask_for_pc(PowerConfirmAction::Freeze, host.clone());
            });
        }
        m.line()
            .item("ctx-reboot", &icons::REFRESH, "Yeniden başlat…", "", power(PowerConfirmAction::Reboot))
            .danger("ctx-shutdown", &icons::POWER, "Kapat…", power(PowerConfirmAction::Shutdown))
    } else {
        m.line()
            .item("ctx-wake", &icons::BOLT, "Aç…", "", power(PowerConfirmAction::Wake))
            .danger("ctx-forget", &icons::TRASH, "Kaydını sil…", power(PowerConfirmAction::Forget))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_broadcast_shows_its_hours() {
        assert_eq!((duration(5), duration(245), duration(3845)), ("00:05".into(), "04:05".into(), "1:04:05".into()));
    }
}
