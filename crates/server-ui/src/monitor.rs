// SPDX-License-Identifier: GPL-3.0-or-later
//! The student PCs: their screens in a grid whose size the teacher sets, one of them large, the
//! room plan, the list, and the first steps of a new lab.

#![forbid(unsafe_code)]

use rune::{Color, Drag, El, Mods, Phase, ScrollGlide, Spring, Tx, WheelEvent, col, el, icon, row, text};
use rune_kit_core::{BadgeVariant, Button, ButtonVariant};

use crate::class::{MenuKind, NetSwitch, ROOM_COLUMNS, ROOM_MAX, RoomDrag, SwitchState};
use crate::icons;
use crate::model::{
    AppState, FreezeStatus, MarqueeDrag, MonitorLayout, PcEntry, PcStatus, PowerConfirmAction, SizeAnchor, SortBy,
};
use crate::shell::{Tone, icon_btn, text_btn, toggle};
use crate::theme::AppTheme;
use crate::views::update_status_badge;

/// Free space left and right of the cards.
pub(crate) const PAGE_PAD: f32 = 20.0;
/// Free space above and under them, together.
pub(crate) const PAGE_ENDS: f32 = 12.0;
const TOP: f32 = 4.0;
const GAP: f32 = 16.0;
/// The line under a screen.
const LABEL_H: f32 = 28.0;
/// As large as the cards get on their own.
const FIT_MAX_W: f32 = 620.0;
/// Smaller screens say nothing; from here on the page scrolls.
const FIT_MIN_W: f32 = 96.0;
/// The smallest card that can be set by hand.
const SET_MIN_W: f32 = 140.0;
/// Wider gaps than this look like missing PCs.
const WIDEST_GAP: f32 = 72.0;
/// One notch of a mouse wheel, in points, when the event does not count notches itself.
const WHEEL_NOTCH: f32 = 40.0;
/// How long the card under the mouse is remembered between two notches.
const ANCHOR_KEPT: std::time::Duration = std::time::Duration::from_secs(2);

const ROOM_GAP: f32 = 16.0;
const DESK_H: f32 = 34.0;

/// Cards and page glide on the same spring, so that the card under the mouse stays there.
fn size_spring() -> Spring {
    Spring::new(0.32, 0.0)
}

/// Space the cards have, in points.
#[derive(Clone, Copy)]
pub(crate) struct Area {
    pub w: f32,
    pub h: f32,
}

/// Where the cards are on the page.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Grid {
    pub columns: usize,
    /// Most columns that can be set by hand.
    pub most: usize,
    pub card_w: f32,
    count: usize,
    gap: f32,
    left: f32,
}

fn screen_h(w: f32) -> f32 {
    (w * 9.0 / 16.0).round()
}

fn set_width(area: Area, columns: usize) -> f32 {
    let n = columns.max(1) as f32;
    ((area.w - GAP * (n - 1.0)) / n).floor().max(FIT_MIN_W)
}

/// Also more than there are PCs: a few screens can be made small too.
fn most_columns(area: Area) -> usize {
    (((area.w + GAP) / (SET_MIN_W + GAP)) as usize).max(1)
}

impl Grid {
    /// `columns` = 0: the largest cards that are all seen without scrolling.
    pub fn new(count: usize, columns: usize, area: Area) -> Self {
        let most = most_columns(area);
        if columns > 0 {
            let columns = columns.min(most);
            return Self { columns, most, card_w: set_width(area, columns), count, gap: GAP, left: PAGE_PAD };
        }
        let fits = |n: usize| {
            let rows = count.max(1).div_ceil(n) as f32;
            let by_height = ((area.h + GAP) / rows - LABEL_H - GAP) * 16.0 / 9.0;
            let by_width = (area.w - GAP * (n as f32 - 1.0)) / n as f32;
            by_width.min(by_height).min(FIT_MAX_W).floor()
        };
        let (mut columns, mut card_w) = (1, fits(1));
        for n in 2..=count {
            if fits(n) > card_w {
                (columns, card_w) = (n, fits(n));
            }
        }
        if card_w < FIT_MIN_W {
            card_w = FIT_MIN_W;
            columns = (((area.w + GAP) / (FIT_MIN_W + GAP)) as usize).clamp(1, count.max(1));
        }
        let n = columns as f32;
        let even = if columns > 1 { (area.w - n * card_w) / (n - 1.0) } else { f32::INFINITY };
        let (gap, left) = if even <= WIDEST_GAP {
            (even, PAGE_PAD)
        } else if count > 3 {
            (GAP, PAGE_PAD + ((area.w - n * card_w - (n - 1.0) * GAP) / 2.0).max(0.0))
        } else {
            (GAP, PAGE_PAD)
        };
        Self { columns, most, card_w, count, gap, left }
    }

    pub fn of(s: &AppState, area: Area) -> Self {
        Self::new(s.filtered_indices().len(), s.prefs.columns, area)
    }

    fn card_h(&self) -> f32 {
        screen_h(self.card_w) + LABEL_H
    }

    fn cell(&self, i: usize) -> [f32; 2] {
        [
            self.left + (i % self.columns) as f32 * (self.card_w + self.gap),
            TOP + (i / self.columns) as f32 * (self.card_h() + GAP),
        ]
    }

    fn height(&self) -> f32 {
        let rows = self.count.div_ceil(self.columns) as f32;
        TOP + (rows * (self.card_h() + GAP) - GAP).max(0.0) + PAGE_ENDS - TOP
    }

    /// The card at this point of the page; a gap belongs to the card before it.
    fn card_at(&self, x: f32, y: f32) -> Option<usize> {
        let column = ((x - self.left).max(0.0) / (self.card_w + self.gap)) as usize;
        let row = ((y - TOP).max(0.0) / (self.card_h() + GAP)) as usize;
        let last = self.count.checked_sub(1)?;
        Some((row * self.columns + column.min(self.columns - 1)).min(last))
    }
}

// ---- Size of the cards -------------------------------------------------------------------------

/// Sets the columns (0: fit) and keeps the card at `at`, a point of the visible part of the page,
/// where it is; without a point the first card that is seen.
pub(crate) fn resize_cards(s: &mut AppState, columns: usize, at: Option<[f32; 2]>, area: Area, tx: &mut Tx) {
    let old = Grid::of(s, area);
    let shown = s.filtered_indices();
    let same = |a: &SizeAnchor| {
        a.used.elapsed() < ANCHOR_KEPT
            && match (a.at, at) {
                (None, None) => true,
                (Some(a), Some(b)) => (a[0] - b[0]).hypot(a[1] - b[1]) < 4.0,
                _ => false,
            }
    };
    let (x, y) = at.map_or((PAGE_PAD, 0.0), |p| (p[0], p[1]));
    // The cards move under a mouse that stays where it is: it still means the one it pointed at.
    let anchor = s.size_anchor.take().filter(|a| same(a)).or_else(|| {
        let on_page = y + s.cards_scroll.get()[0];
        let i = old.card_at(x, on_page)?;
        let part = ((on_page - old.cell(i)[1]) / old.card_h()).clamp(0.0, 1.0);
        Some(SizeAnchor { at, host_id: s.pcs[shown[i]].id.clone(), part, used: std::time::Instant::now() })
    });
    s.prefs.columns = columns;
    let new = Grid::of(s, area);
    let Some(mut anchor) = anchor else { return };
    anchor.used = std::time::Instant::now();
    let i = shown.iter().position(|&i| s.pcs[i].id == anchor.host_id).unwrap_or(0);
    let end = (new.height() - area.h - PAGE_ENDS).max(0.0);
    let to = if at.is_none() && anchor.part == 0.0 && i < new.columns {
        0.0
    } else {
        (new.cell(i)[1] + anchor.part * new.card_h() - y).clamp(0.0, end)
    };
    s.size_anchor = Some(anchor);
    // The next notch can come before a frame has reported where the page is.
    s.cards_scroll.set([to, end]);
    tx.motion(size_spring());
    tx.scroll_to_glide("page-Monitor", 0.0, to, ScrollGlide::new().spring(size_spring()).pre_jump(false));
}

/// Columns for the next larger or smaller cards, from any size they have now.
fn next_columns(now: f32, larger: bool, most: usize, area: Area) -> Option<usize> {
    if larger {
        (1..=most).rev().find(|&n| set_width(area, n) > now * 1.02)
    } else {
        (1..=most).find(|&n| set_width(area, n) < now * 0.98)
    }
}

pub(crate) fn step_cards(s: &mut AppState, larger: bool, at: Option<[f32; 2]>, area: Area, tx: &mut Tx) -> bool {
    let grid = Grid::of(s, area);
    let Some(columns) = next_columns(grid.card_w, larger, grid.most, area) else { return false };
    resize_cards(s, columns, at, area, tx);
    s.save_prefs();
    true
}

/// A wheel that sets the size: up larger, down smaller, a step for each notch.
pub(crate) fn turn_size_wheel(s: &mut AppState, ev: &WheelEvent, at: Option<[f32; 2]>, area: Area, tx: &mut Tx) -> bool {
    if s.covered() || s.marquee.is_some() || s.zoom.is_some() {
        return false;
    }
    // Points depend on how many lines Windows is set to scroll; a notch is always a notch.
    let turned = ev.ticks.unwrap_or(ev.dy / WHEEL_NOTCH);
    if s.wheel_rest * turned < 0.0 {
        s.wheel_rest = 0.0;
    }
    s.wheel_rest += turned;
    while s.wheel_rest.abs() > 0.98 {
        let larger = s.wheel_rest > 0.0;
        s.wheel_rest -= 1f32.copysign(s.wheel_rest);
        if !step_cards(s, larger, at, area, tx) {
            s.wheel_rest = 0.0;
        }
    }
    true
}

/// The wheel over the cards: with Ctrl their size, else the page scrolls as usual.
pub(crate) fn page_wheel(s: &mut AppState, ev: &WheelEvent, area: Area, tx: &mut Tx) -> bool {
    if ev.mods.ctrl || ev.mods.cmd {
        return turn_size_wheel(s, ev, Some([ev.x, ev.y]), area, tx);
    }
    s.size_anchor = None;
    false
}

// ---- Selecting with a frame --------------------------------------------------------------------

fn rects_intersect(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}

pub(crate) fn handle_marquee_drag(s: &mut AppState, d: &mut Drag, tx: &mut Tx) {
    if matches!(d.phase, Phase::Up) {
        if let Some(m) = s.marquee.take() {
            if d.cancelled() {
                s.selected_ids = m.base_selection;
                if !s.selected_ids.contains(&s.selected_id) {
                    s.selected_id = s.selected_ids.first().cloned().unwrap_or_default();
                }
            }
            tx.instant();
        }
        return;
    }
    if s.covered() || s.room_edit || s.zoom.is_some() {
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
            let Some(m) = s.marquee.as_mut() else { return };
            m.active |= moved;
            m.current = pt;
            if !m.active {
                return;
            }
            let (frame, base) = (m.rect(), if m.additive { m.base_selection.clone() } else { Default::default() });
            tx.instant();
            s.selected_ids = base;
            if !s.selected_ids.contains(&s.selected_id) {
                s.selected_id.clear();
            }
            let prefix = if s.view() == MonitorLayout::List { "row-" } else { "pc-" };
            let visible: Vec<String> = s.filtered_indices().into_iter().map(|i| s.pcs[i].id.clone()).collect();
            for id in visible {
                tx.read_layout(format!("{prefix}{id}"), move |st: &mut AppState, rect, _| {
                    if rect.is_some_and(|r| rects_intersect(frame, r)) {
                        st.selected_ids.insert(id.clone());
                        st.selected_id = id;
                    }
                });
            }
        }
        Phase::Up => {}
    }
}

/// Click, Ctrl+click, Shift+click, double click, right click and the selection frame.
fn selectable(card: El, id: &str) -> El {
    let [plain, ctrl, shift, open, menu] = [(); 5].map(|()| id.to_owned());
    card.focusable(true)
        .cursor(rune::Cursor::Pointer)
        .on_press(move |st: &mut AppState| st.select_only_pc(plain.clone()))
        .on_press_with(Mods::CMD, move |st: &mut AppState| st.toggle_select_pc(ctrl.clone()))
        .on_press_with(Mods::SHIFT, move |st: &mut AppState| st.extend_selection_to(&shift))
        .on_double_press(move |st: &mut AppState| {
            st.start_remote_for(&open, true);
        })
        .on_secondary_press(move |st: &mut AppState, p, _| st.open_pc_menu(menu.clone(), [p.x, p.y]))
        .on_drag(handle_marquee_drag)
}

/// The box in the corner of a screen, and at the start of a row.
fn select_box(pc: &PcEntry, checked: bool, on_screen: bool, theme: &AppTheme) -> El {
    let c = &theme.kit.c;
    let toggle = pc.id.clone();
    let (fill, border) = match (checked, on_screen) {
        (true, _) => (theme.colors.accent, theme.colors.accent),
        (false, true) => (Color::srgba(0x0000_0080), Color::srgba(0xffff_ffcc)),
        (false, false) => (Color::TRANSPARENT, c.border_strong),
    };
    row()
        .key(format!("sel-{}", pc.id))
        .role("checkbox")
        .label(format!("{} seç{}", pc.name(), if checked { ", seçili" } else { "" }))
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .size(20.0, 20.0)
        .radius(5.0)
        .center()
        .fill(fill)
        .border(1.5, border)
        .on_press(move |st: &mut AppState| st.toggle_select_pc(toggle.clone()))
        .children(checked.then(|| icon(&icons::CHECK, 14.0).color(theme.colors.on_accent)))
}

// ---- Cards -------------------------------------------------------------------------------------

/// Only some of the PCs that are on have it: then their cards say so.
fn differs(s: &AppState, has: impl Fn(&PcEntry) -> bool) -> bool {
    let mut on = s.pcs.iter().filter(|p| p.is_on()).map(has);
    on.next().is_some_and(|first| on.any(|other| other != first))
}

/// What is out of the ordinary at a PC, in a word or two.
fn flag(s: &AppState, pc: &PcEntry, theme: &AppTheme) -> Option<(&'static str, Color)> {
    let c = &theme.kit.c;
    if let Some(r) = s.remote_session_for(&pc.id) {
        return Some(if r.stalled {
            ("Görüntü yok", c.warning.fg)
        } else if r.control {
            ("Kontrol sizde", c.text_accent)
        } else {
            ("İzleniyor", c.text_accent)
        });
    }
    if s.broadcast_active && s.broadcast_source_host.as_deref() == Some(pc.id.as_str()) {
        return Some(("Ekranı yayında", c.danger.fg));
    }
    if pc.freeze == FreezeStatus::TamperedAlarm {
        return Some(("Dondurma kapalı", c.warning.fg));
    }
    if s.problem_of(pc).is_some() {
        return Some(("Sorun", c.warning.fg));
    }
    if let Some(u) = pc.update_status.filter(|u| *u != elab_update::HostUpdateStatus::Guncel) {
        let (words, variant) = update_status_badge(u);
        let color = match variant {
            BadgeVariant::Danger => c.danger.fg,
            BadgeVariant::Warning => c.warning.fg,
            _ => c.text_muted,
        };
        return Some((words, color));
    }
    if !pc.is_on() {
        return None;
    }
    if s.broadcast_active && (s.broadcast_targets.is_empty() || s.broadcast_targets.contains(&pc.id)) {
        return Some(("Yayını izliyor", c.text_faint));
    }
    if pc.freeze == FreezeStatus::ThawedByTeacher {
        return Some(("Bakımda", c.warning.fg));
    }
    if pc.wan_blocked && differs(s, |p| p.wan_blocked) {
        return Some(("İnternet yok", c.text_faint));
    }
    if pc.muted && differs(s, |p| p.muted) {
        return Some(("Ses kapalı", c.text_faint));
    }
    (!pc.usb_blocked && differs(s, |p| p.usb_blocked)).then_some(("USB açık", c.text_faint))
}

/// The student's screen, or why there is none.
fn screen(pc: &PcEntry, w: f32, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let h = screen_h(w);
    let note = |ic: &'static rune::Icon, words: &str, bg: Color, fg: Color| {
        col()
            .size(w, h)
            .center()
            .gap(6.0)
            .fill(bg)
            .child(icon(ic, if w < 170.0 { 16.0 } else { 20.0 }).color(fg))
            .child(text(words.to_owned()).font(k.ty.small_medium).color(fg))
    };
    match (pc.status, &pc.thumb) {
        (PcStatus::Offline, _) => note(&icons::POWER, "Kapalı", c.bg_deep, c.text_faint),
        (PcStatus::Locked, _) => note(&icons::LOCK, "Kilitli", c.layer_02, c.text_muted),
        (PcStatus::Online, Some(img)) => el().size(w, h).pixels(img.pixels()),
        (PcStatus::Online, None) => note(&icons::MONITOR, "Görüntü bekleniyor", c.layer_01, c.text_faint),
    }
}

/// What the student is doing; of a PC that is off, when it was last seen.
fn doing(pc: &PcEntry) -> String {
    match pc.status {
        PcStatus::Offline => pc.last_seen().unwrap_or_else(|| "Henüz bağlanmadı".into()),
        _ if pc.fg_app.trim().is_empty() => "Masaüstü".into(),
        _ => pc.fg_app.clone(),
    }
}

/// The screen with rounded corners and what its edge says: chosen, controlled.
fn framed(s: &AppState, pc: &PcEntry, w: f32, theme: &AppTheme) -> El {
    let c = &theme.kit.c;
    let (edge, color) = if s.is_selected(&pc.id) {
        (2.0, c.border_focus)
    } else if s.remote_session_for(&pc.id).is_some_and(|r| r.control) {
        (2.0, theme.colors.accent)
    } else {
        (1.0, c.border_base)
    };
    let h = screen_h(w);
    let mut ring = el().absolute(0.0, 0.0).size(w, h).radius(6.0).border(edge, color).a11y_hidden();
    if edge < 2.0 {
        ring = ring.group_border(c.border_strong);
    }
    el().size(w, h).child(screen(pc, w, theme).radius(6.0).clip_rounded(6.0)).child(ring)
}

fn pc_card(s: &AppState, pc: &PcEntry, at: [f32; 2], w: f32, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let selected = s.is_selected(&pc.id);
    let flag = flag(s, pc, theme);
    let mut label = row()
        .w(w)
        .h(LABEL_H)
        .px(2.0)
        .gap(6.0)
        .center_y()
        .child(text(pc.name().to_owned()).font(k.ty.ui_medium).color(c.text_base).truncate().max_w(w * 0.72));
    // The state counts for more than the program where there is no room for both.
    if flag.is_none() || w >= 205.0 {
        // Takes what the name leaves, so that the name is never cut for it.
        label = label.child(text(doing(pc)).font(k.ty.ui).color(c.text_faint).truncate().w(0.0).grow(1.0));
    }
    if let Some((words, color)) = flag {
        if w < 205.0 {
            label = label.child(el().grow(1.0));
        }
        label = label.child(if w >= 160.0 {
            text(words).font(k.ty.ui).color(color)
        } else {
            el().size(7.0, 7.0).radius(4.0).fill(color).help(words)
        });
    }
    let show_box = selected || !s.selected_ids.is_empty();
    col()
        .key(format!("pc-{}", pc.id))
        .role("button")
        .label(format!("{}, {}{}", pc.name(), s.problem_of(pc).unwrap_or_else(|| doing(pc)), flag.map_or(String::new(), |f| format!(", {}", f.0))))
        .absolute(at[0], at[1])
        .size(w, screen_h(w) + LABEL_H)
        .hover_group()
        .child(framed(s, pc, w, theme))
        .child(label)
        .child(select_box(pc, selected, true, theme).absolute(8.0, 8.0).group_opacity(if show_box { 1.0 } else { 0.0 }, 1.0))
}

fn screens_view(s: &AppState, shown: &[usize], grid: Grid, theme: &AppTheme) -> El {
    el().w_full().h(grid.height()).children(shown.iter().enumerate().map(|(n, &i)| {
        let pc = &s.pcs[i];
        selectable(pc_card(s, pc, grid.cell(n), grid.card_w, theme), &pc.id)
    }))
}

// ---- One PC large ------------------------------------------------------------------------------

/// Back to the cards, where the page was.
pub(crate) fn leave_zoom(s: &mut AppState, tx: &mut Tx) {
    s.close_zoom();
    tx.scroll_to_y("page-Monitor", s.cards_scroll.get()[0]);
}

fn zoom_view(s: &AppState, pc: &PcEntry, area: Area, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let w = area.w.min((area.h - 50.0) * 16.0 / 9.0).max(240.0).floor();
    let h = screen_h(w);
    let bar_w = w.max(area.w.min(820.0));
    let (left, bar_left) = (PAGE_PAD + (area.w - w) / 2.0, PAGE_PAD + (area.w - bar_w) / 2.0);
    let id = || pc.id.clone();

    let mut bar = row()
        .key("zoom-bar")
        .absolute(bar_left, h + 14.0)
        .size(bar_w, 30.0)
        .gap(6.0)
        .center_y()
        .child(icon_btn("zoom-back", &icons::BACK, "Önceki (←)", false, theme, |st| st.zoom_step(true)))
        .child(icon_btn("zoom-next", &icons::FORWARD, "Sonraki (→)", false, theme, |st| st.zoom_step(false)))
        .child(text(pc.name().to_owned()).font(k.ty.ui_medium).color(c.text_base).truncate().min_w(0.0).ml(4.0));
    bar = bar.child(match (s.problem_of(pc), flag(s, pc, theme)) {
        (Some(why), _) => text(why).font(k.ty.ui).color(c.warning.fg).truncate().w(0.0).grow(1.0),
        (None, Some((words, color))) => text(words).font(k.ty.ui).color(color).truncate().w(0.0).grow(1.0),
        (None, None) => text(doing(pc)).font(k.ty.ui).color(c.text_faint).truncate().w(0.0).grow(1.0),
    });
    if pc.freeze == FreezeStatus::TamperedAlarm {
        let host = id();
        bar = bar.child(text_btn("zoom-refreeze", "Yeniden dondur…", Tone::Danger, theme, move |st| {
            st.ask_for_pc(PowerConfirmAction::Freeze, host.clone());
        }));
    }
    if pc.is_on() {
        let (host, show) = (id(), id());
        bar = bar.child(if s.remote_session_for(&pc.id).is_some() {
            text_btn("zoom-control", "Kontrolü bırak", Tone::Active, theme, move |st| st.stop_remote_for(&host))
        } else {
            text_btn("zoom-control", "Uzaktan kontrol", Tone::Normal, theme, move |st| st.start_remote_for(&host, true))
        });
        let shown = s.broadcast_active && s.broadcast_source_host.as_deref() == Some(pc.id.as_str());
        let (words, tone) = if shown { ("Yayını bitir", Tone::Danger) } else { ("Sınıfa göster", Tone::Normal) };
        bar = bar.child(text_btn("zoom-show", words, tone, theme, move |st| st.broadcast_student_host(show.clone())));
    } else {
        bar = bar.child(text_btn("zoom-wake", "Bilgisayarı aç…", Tone::Normal, theme, |st| {
            st.request_power_confirm(PowerConfirmAction::Wake);
        }));
    }
    let more = id();
    bar = bar
        .child(icon_btn("zoom-more", &icons::DOTS, "Diğer komutlar", false, theme, |_| {}).on_press(
            move |_: &mut AppState, tx: &mut Tx| {
                let more = more.clone();
                tx.read_layout("zoom-more", move |st: &mut AppState, rect, _| {
                    let [x, y, _, h] = rect.unwrap_or([400.0, 400.0, 0.0, 28.0]);
                    st.open_menu(MenuKind::Pc(more.clone()), [x, y + h + 6.0]);
                });
            },
        ))
        .child(text_btn("zoom-close", "Küçült", Tone::Normal, theme, |_| {}).on_press(leave_zoom));

    let (open, menu) = (id(), id());
    let large = el()
        .key(format!("pc-{}", pc.id))
        .label(format!("{}, büyük", pc.name()))
        .absolute(left, 2.0)
        .size(w, h)
        .child(framed(s, pc, w, theme))
        .on_double_press(move |st: &mut AppState| st.start_remote_for(&open, true))
        .on_secondary_press(move |st: &mut AppState, p, _| st.open_pc_menu(menu.clone(), [p.x, p.y]));
    el().w_full().h(area.h).child(large).child(bar)
}

// ---- Room --------------------------------------------------------------------------------------

/// Where the PCs stand, seen from above; the teacher's desk is at the front.
fn room_view(s: &AppState, shown: &[usize], area: Area, theme: &AppTheme) -> El {
    let k = &theme.kit;
    let plan = s.room_plan();
    let used = |f: fn(&(i32, i32)) -> i32| plan.values().map(f).max().unwrap_or(0) + 1;
    // While arranging there is always a free column and row to put a PC on.
    let spare = i32::from(s.room_edit);
    let cols = (used(|c| c.0) + spare).clamp(if s.room_edit { ROOM_COLUMNS + 1 } else { 1 }, ROOM_MAX);
    let rows = (used(|c| c.1) + spare).clamp(1, ROOM_MAX);

    let by_width = ((area.w + ROOM_GAP) / cols as f32 - ROOM_GAP).floor();
    let by_height = (((area.h - DESK_H - ROOM_GAP) / rows as f32 - ROOM_GAP - LABEL_H) * 16.0 / 9.0).floor();
    let w = by_width.min(by_height).clamp(FIT_MIN_W, 300.0);
    let h = screen_h(w) + LABEL_H;
    let pitch = (w + ROOM_GAP, h + ROOM_GAP);
    let size = (cols as f32 * pitch.0 - ROOM_GAP, rows as f32 * pitch.1 - ROOM_GAP);
    let left = PAGE_PAD + ((area.w - size.0) / 2.0).max(0.0);
    let top = DESK_H + ROOM_GAP;

    let desk = row()
        .key("room-desk")
        .absolute(left + (size.0 - 220.0).max(0.0) / 2.0, 0.0)
        .size(220.0, DESK_H - 4.0)
        .gap(7.0)
        .center()
        .radius(k.radius.md)
        .border(1.0, theme.colors.card_border)
        .child(icon(&icons::MONITOR, 16.0).color(k.c.text_muted))
        .child(text("Öğretmen masası").font(k.ty.ui).color(k.c.text_muted));
    let mut room = el().w_full().h(top + size.1 + PAGE_ENDS).child(desk);

    if s.room_edit {
        for y in 0..rows {
            for x in 0..cols {
                room = room.child(
                    el().key(format!("seat-{x}-{y}"))
                        .absolute(left + x as f32 * pitch.0, top + y as f32 * pitch.1)
                        .size(w, h)
                        .radius(k.radius.md)
                        .border(1.0, theme.colors.divider)
                        .a11y_hidden(),
                );
            }
        }
    }
    // The moved card last, so that it is above the others.
    let moved = s.room_drag.as_ref().map(|d| d.host_id.as_str());
    let mut order: Vec<usize> = (0..s.pcs.len()).collect();
    order.sort_by_key(|&i| moved == Some(s.pcs[i].id.as_str()));
    for i in order {
        let pc = &s.pcs[i];
        let Some(&cell) = plan.get(&pc.id) else { continue };
        let mut at = [left + cell.0 as f32 * pitch.0, top + cell.1 as f32 * pitch.1];
        if let Some(d) = s.room_drag.as_ref().filter(|d| d.host_id == pc.id) {
            at = [at[0] + d.offset[0], at[1] + d.offset[1]];
        }
        let card = pc_card(s, pc, at, w, theme);
        room = room.child(if s.room_edit {
            let id = pc.id.clone();
            card.cursor(rune::Cursor::Grab).on_drag(move |st: &mut AppState, d: &mut Drag, tx: &mut Tx| {
                match d.phase {
                    Phase::Down => {}
                    Phase::Move => {
                        st.room_drag = Some(RoomDrag { host_id: id.clone(), offset: [d.dx, d.dy] });
                        tx.instant();
                    }
                    Phase::Up => {
                        if let Some(drag) = st.room_drag.take().filter(|_| !d.cancelled()) {
                            let to = |from: i32, by: f32, step: f32| from + (by / step).round() as i32;
                            st.move_in_room(&id, (to(cell.0, drag.offset[0], pitch.0), to(cell.1, drag.offset[1], pitch.1)));
                        }
                    }
                }
            })
        } else if shown.contains(&i) {
            selectable(card, &pc.id)
        } else {
            // Its place stays visible; the filter only makes it step back.
            selectable(card.dim(0.35), &pc.id)
        });
    }
    room
}

// ---- List --------------------------------------------------------------------------------------

const ROW_H: f32 = 44.0;
const SWITCHES: [(&str, f32); 4] = [("İnternet", 62.0), ("USB", 48.0), ("Site engeli", 76.0), ("Ses", 48.0)];
const FREEZE_W: f32 = 84.0;

fn list_view(s: &AppState, shown: &[usize], area: Area, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    const SPACE: f32 = 12.0;
    // What the fixed columns leave is shared by the name, the program and the state.
    let fixed = 20.0 + 64.0 + FREEZE_W + SWITCHES.iter().map(|w| w.1).sum::<f32>() + 9.0 * SPACE;
    let share = ((area.w - fixed) / 3.3).max(76.0);
    let (name_w, doing_w, state_w) = ((share * 1.3).floor(), share.floor(), share.floor());

    let head = |by: SortBy, label: &'static str, w: f32| {
        let on = s.sort.0 == by;
        let arrow = match (on, s.sort.1) {
            (false, _) => "",
            (true, false) => " ↓",
            (true, true) => " ↑",
        };
        row()
            .key(format!("sort-{by:?}"))
            .role("button")
            .label(format!("{label} sırasına göre"))
            .focusable(true)
            .cursor(rune::Cursor::Pointer)
            .size(w, 24.0)
            .center_y()
            .on_press(move |st: &mut AppState| st.sort_by(by))
            .child(text(format!("{label}{arrow}")).font(k.ty.small).color(if on { c.text_base } else { c.text_faint }))
    };
    let plain = |label: &'static str, w: f32| el().w(w).child(text(label).font(k.ty.small).color(c.text_faint));
    let on: Vec<&PcEntry> = shown.iter().map(|&i| &s.pcs[i]).filter(|p| p.is_on()).collect();
    let all = !on.is_empty() && on.iter().all(|p| s.is_selected(&p.id));
    let header = row()
        .key("list-head")
        .sticky_top(0.0)
        .w_full()
        .h(32.0)
        .px(PAGE_PAD)
        .gap(SPACE)
        .center_y()
        .fill(theme.colors.window_bg)
        .child(
            row()
                .key("act-select-all")
                .role("checkbox")
                .label("Açık olanların hepsini seç")
                .help("Açık olanların hepsini seç (Ctrl+A)")
                .focusable(true)
                .cursor(rune::Cursor::Pointer)
                .size(20.0, 20.0)
                .center()
                .radius(5.0)
                .fill(if all { theme.colors.accent } else { Color::TRANSPARENT })
                .border(1.5, if all { theme.colors.accent } else { c.border_strong })
                .on_press(AppState::toggle_select_all)
                .children(all.then(|| icon(&icons::CHECK, 14.0).color(theme.colors.on_accent))),
        )
        .child(el().w(64.0))
        .child(head(SortBy::Name, "Bilgisayar", name_w))
        .child(head(SortBy::Doing, "Şu anda", doing_w))
        .child(head(SortBy::Status, "Durum", state_w))
        .children(SWITCHES.map(|(label, w)| plain(label, w)))
        .child(head(SortBy::Freeze, "Dondurma", FREEZE_W));

    let mut list = col().w_full().pb(PAGE_ENDS).child(header);
    for &i in shown {
        let pc = &s.pcs[i];
        let selected = s.is_selected(&pc.id);
        let (state, color) = flag(s, pc, theme).unwrap_or(match pc.status {
            PcStatus::Online => ("Açık", c.text_muted),
            PcStatus::Locked => ("Kilitli", c.text_base),
            PcStatus::Offline => ("Kapalı", c.text_faint),
        });
        let words = |w: f32, words: String, color: Color| {
            el().w(w).child(text(words).font(k.ty.ui).color(color).w_full().truncate())
        };
        let mut name = row()
            .w(name_w)
            .gap(6.0)
            .center_y()
            .child(text(pc.name().to_owned()).font(k.ty.ui_medium).color(c.text_base).truncate().min_w(0.0));
        let other = if pc.student.is_empty() { pc.hostname.as_str() } else { pc.pc_name() };
        if pc.name() != other && !other.is_empty() {
            name = name.child(text(other.to_owned()).font(k.ty.small).color(c.text_faint).truncate().shrink().min_w(0.0));
        }
        let off = !pc.is_on();
        let cell = |n: usize, blocked: bool, flip: fn(&mut AppState, &str, bool)| {
            let (label, w) = SWITCHES[n];
            if off {
                return el().w(w);
            }
            let on_when_blocked = n == 2;
            let host = pc.id.clone();
            el().w(w).child(
                row()
                    .key(format!("row-sw-{n}-{}", pc.id))
                    .role("switch")
                    .label(format!("{}, {label} {}", pc.name(), if blocked == on_when_blocked { "açık" } else { "kapalı" }))
                    .focusable(true)
                    .cursor(rune::Cursor::Pointer)
                    .size(32.0, 28.0)
                    .center_y()
                    .on_press(move |st: &mut AppState| flip(st, &host, !blocked))
                    .child(toggle(if blocked { SwitchState::Blocked } else { SwitchState::Open }, on_when_blocked, theme)),
            )
        };
        let net = move |sw: NetSwitch| AppState::blocked(pc, sw);
        let freeze_color = match pc.freeze {
            FreezeStatus::TamperedAlarm => c.warning.fg,
            _ if off => c.text_faint,
            _ => c.text_muted,
        };
        let r = row()
            .key(format!("row-{}", pc.id))
            .label(format!("{}, {state}, {}", pc.name(), doing(pc)))
            .w_full()
            .h(ROW_H)
            .px(PAGE_PAD)
            .gap(SPACE)
            .center_y()
            .border_sides([0.0, 0.0, 1.0, 0.0], c.border_muted)
            .fill(if selected { c.layer_02 } else { Color::TRANSPARENT })
            .hover_fill(if selected { c.layer_02 } else { c.hover })
            .child(el().w(20.0).child(select_box(pc, selected, false, theme)))
            .child(small_screen(pc, theme))
            .child(name)
            .child(words(doing_w, doing(pc), if off { c.text_faint } else { c.text_muted }))
            .child(words(state_w, s.problem_of(pc).unwrap_or_else(|| state.to_owned()), color))
            .child(cell(0, net(NetSwitch::Internet), |st, id, b| st.set_switch(NetSwitch::Internet, b, Some(vec![id.to_owned()]))))
            .child(cell(1, net(NetSwitch::Usb), |st, id, b| st.set_switch(NetSwitch::Usb, b, Some(vec![id.to_owned()]))))
            .child(cell(2, net(NetSwitch::Sites), |st, id, b| st.set_switch(NetSwitch::Sites, b, Some(vec![id.to_owned()]))))
            .child(cell(3, pc.muted, |st, id, _| st.toggle_sound_of(id)))
            .child(words(FREEZE_W, freeze_text(pc.freeze).into(), freeze_color));
        list = list.child(selectable(r, &pc.id));
    }
    list
}

/// The screen in a row of the list: too small for words.
fn small_screen(pc: &PcEntry, theme: &AppTheme) -> El {
    let c = &theme.kit.c;
    let b = row().size(64.0, 32.0).center().radius(4.0).clip_rounded(4.0);
    match (pc.status, &pc.thumb) {
        (PcStatus::Online, Some(img)) => b.child(el().size(64.0, 36.0).pixels(img.pixels())),
        (PcStatus::Online, None) => b.fill(c.layer_01),
        (PcStatus::Locked, _) => b.fill(c.layer_03).child(icon(&icons::LOCK, 14.0).color(c.text_muted)),
        (PcStatus::Offline, _) => b.fill(c.bg_deep).child(icon(&icons::POWER, 14.0).color(c.text_faint)),
    }
}

pub(crate) fn freeze_text(f: FreezeStatus) -> &'static str {
    match f {
        FreezeStatus::Frozen => "Donuk",
        FreezeStatus::TamperedAlarm => "Kapatılmış!",
        FreezeStatus::ThawedByTeacher => "Bakımda",
        FreezeStatus::UwfDisabled => "Kapalı",
        FreezeStatus::UnsupportedPro => "Desteklenmiyor",
    }
}

/// Version of the student program, and whether it differs from the teacher's.
pub(crate) fn version_text(pc: &PcEntry) -> (String, bool) {
    match pc.app_version.as_str() {
        "" => ("—".into(), false),
        v => (v.to_owned(), v != env!("CARGO_PKG_VERSION")),
    }
}

// ---- Nothing to show ---------------------------------------------------------------------------

/// No PC was ever enrolled: the lab gets its name, then how a PC is added, with the code.
fn first_steps(s: &AppState, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let title = |words: &str| text(words.to_owned()).font(k.ty.body_medium).color(c.text_base);
    let card = col()
        .w(470.0)
        .padding(26.0)
        .gap(14.0)
        .radius(k.radius.lg)
        .fill(theme.colors.card)
        .border(1.0, theme.colors.card_border);
    let page = col().key("first-steps").w_full().pt(56.0).items_center();
    if s.lab_unnamed() {
        let why = "Öğrenci bilgisayarları bu adla kaydolur. Okulda birden çok laboratuvar varsa her birine \
                   farklı bir ad verin. Adı sonradan Ayarlar'dan değiştirebilirsiniz.";
        return page.child(
            card.child(title("Laboratuvarınıza bir ad verin"))
                .child(text(why).font(k.ty.small).color(c.text_muted).wrap())
                .child(crate::tools::new_lab_name(false, s, k)),
        );
    }
    let step = |n: &str, words: String| {
        row()
            .w_full()
            .gap(12.0)
            .items_start()
            .child(
                row()
                    .size(22.0, 22.0)
                    .center()
                    .radius(11.0)
                    .fill(theme.colors.accent_soft)
                    .child(text(n.to_owned()).font(k.ty.small_medium).color(theme.colors.accent)),
            )
            .child(text(words).font(k.ty.small).color(c.text_base).wrap().grow(1.0).min_w(0.0).pt(3.0))
    };
    let code = if s.enroll_open {
        row()
            .w_full()
            .h(64.0)
            .center()
            .gap(14.0)
            .radius(k.radius.md)
            .fill(theme.colors.accent_soft)
            .child(text("Kayıt kodu").font(k.ty.small).color(c.text_muted))
            .child(text(s.enroll_code.clone()).font(rune::TextStyle::new(28.0, 600.0)).color(theme.colors.accent))
    } else {
        row().w_full().justify_center().child(
            Button::new("Kaydı aç ve kodu göster")
                .variant(ButtonVariant::Contrast)
                .on_press(AppState::toggle_enroll)
                .build(k)
                .key("btn-first-enroll"),
        )
    };
    page.child(
        card.child(title("İlk bilgisayarı ekleyin"))
            .child(step("1", "Öğrenci bilgisayarında ELab-Setup.exe dosyasını açın, “Öğrenci Bilgisayarı”nı seçin.".into()))
            .child(step("2", format!("Aşağıdaki 6 haneli kodu yazın. Laboratuvar adı boş kalabilir ya da “{}” yazılır.", s.lab_name)))
            .child(step("3", "Kurulum bitince bilgisayar burada kendiliğinden görünür.".into()))
            .child(code),
    )
}

/// The page for the chosen view.
pub(crate) fn page(s: &AppState, grid: Grid, area: Area, theme: &AppTheme) -> El {
    if s.pcs.is_empty() {
        return if s.loaded { first_steps(s, theme) } else { el() };
    }
    if let Some(pc) = s.zoomed() {
        return zoom_view(s, pc, area, theme);
    }
    let shown = s.filtered_indices();
    match s.view() {
        MonitorLayout::Screens => screens_view(s, &shown, grid, theme),
        MonitorLayout::Room => room_view(s, &shown, area, theme),
        MonitorLayout::List => list_view(s, &shown, area, theme),
    }
}

/// Frame drawn while selecting with the mouse.
pub(crate) fn marquee(s: &AppState, theme: &AppTheme) -> Option<El> {
    let [x, y, w, h] = s.marquee.as_ref().filter(|m| m.active)?.rect();
    (w > 1.0 && h > 1.0).then(|| {
        el().key("marquee-box")
            .absolute(x, y)
            .size(w, h)
            .radius(3.0)
            .fill(theme.colors.accent.alpha(0.16))
            .border(1.5, theme.colors.accent)
            .a11y_hidden()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Area = Area { w: 950.0, h: 560.0 };

    #[test]
    fn cards_are_as_large_as_they_can_be_without_scrolling() {
        for count in 1..=40 {
            let g = Grid::new(count, 0, AREA);
            assert!(g.height() - PAGE_ENDS <= AREA.h + 1.0, "{count}: {g:?}");
            let [x, _] = g.cell(g.columns.min(count) - 1);
            assert!(x + g.card_w <= PAGE_PAD + AREA.w + 1.0, "{count}: {g:?}");
            assert!((FIT_MIN_W..=FIT_MAX_W).contains(&g.card_w));
        }
        let crowd = Grid::new(400, 0, AREA);
        assert_eq!(crowd.card_w, FIT_MIN_W, "too many to fit: a readable size, and scrolling");
        assert!(crowd.height() > AREA.h);
        assert_eq!(Grid::new(5, 0, Area { w: 80.0, h: 40.0 }).columns, 1);
    }

    #[test]
    fn a_point_finds_its_card() {
        let g = Grid::new(8, 3, AREA);
        for i in 0..8 {
            let [x, y] = g.cell(i);
            assert_eq!(g.card_at(x + 5.0, y + 5.0), Some(i));
        }
        assert_eq!(g.card_at(900.0, 5000.0), Some(7), "under the last row: the last one");
        assert_eq!(Grid::new(0, 3, AREA).card_at(5.0, 5.0), None);
    }

    #[test]
    fn every_size_step_can_be_seen_and_taken_back() {
        for w in [560.0, 950.0, 1230.0, 1580.0, 2200.0, 3500.0] {
            let area = Area { w, h: 700.0 };
            for count in [2, 14, 30] {
                let most = Grid::new(count, 0, area).most;
                for columns in 1..=most {
                    let now = Grid::new(count, columns, area).card_w;
                    let (up, down) = (next_columns(now, true, most, area), next_columns(now, false, most, area));
                    assert_eq!(up, (columns > 1).then(|| columns - 1), "{w}");
                    assert_eq!(down, (columns < most).then_some(columns + 1), "{w}");
                }
                let fit = Grid::new(count, 0, area).card_w;
                if let Some(n) = next_columns(fit, true, most, area) {
                    assert!(set_width(area, n) > fit);
                }
                if let Some(n) = next_columns(fit, false, most, area) {
                    assert!(set_width(area, n) < fit);
                }
            }
        }
    }
}
