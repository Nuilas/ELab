// SPDX-License-Identifier: GPL-3.0-or-later
//! The student PCs: cards with their screens, the room plan, the list, and what is shown when
//! there is nothing to show.

#![forbid(unsafe_code)]

use rune::{Color, Drag, El, Mods, Phase, Spring, Tx, WheelEvent, col, el, icon, oklch, row, text};
use rune_kit_core::{Badge, BadgeVariant, Button, ButtonVariant};

use crate::PAGE_PAD;
use crate::class::{ROOM_COLUMNS, ROOM_MAX, RoomDrag};
use crate::icons;
use crate::model::{AppState, FilterKind, FreezeStatus, MarqueeDrag, MonitorLayout, PcEntry, PcStatus};
use crate::shell::{Tone, text_btn};
use crate::theme::AppTheme;
use crate::views::update_status_badge;

pub(crate) const GAP: f32 = 12.0;
const CARD_MIN_W: f32 = 168.0;
/// As large as the cards get on their own.
const CARD_FIT_W: f32 = 420.0;
/// As large as the teacher can make them: the student PC sends its screen 960 pixels wide.
const CARD_MAX_W: f32 = 960.0;
/// Width when the cards cannot all be shown at once anyway.
const CARD_ROLL_W: f32 = 200.0;
const CARD_BODY_H: f32 = 48.0;
const MAX_COLUMNS: usize = 12;
/// A step in card size that is smaller than this cannot be seen.
const VISIBLE_STEP: f32 = 0.92;
/// One notch of a mouse wheel, in points.
const WHEEL_NOTCH: f32 = 40.0;

const ROOM_GAP: f32 = 14.0;
const ROOM_BODY_H: f32 = 30.0;
const DESK_H: f32 = 34.0;

/// Space the cards have, in points.
#[derive(Clone, Copy)]
pub(crate) struct Area {
    pub w: f32,
    pub h: f32,
}

fn width_side_by_side(area_w: f32, columns: usize, most: f32) -> f32 {
    let n = columns.max(1) as f32;
    ((area_w - GAP * (n - 1.0)) / n).floor().clamp(96.0, most)
}

fn fit_width(area: Area, columns: usize) -> f32 {
    width_side_by_side(area.w, columns, CARD_FIT_W)
}

/// A size the teacher chose; one card is never higher than the space there is.
fn chosen_width(area: Area, columns: usize) -> f32 {
    let whole = ((area.h - CARD_BODY_H) * 16.0 / 9.0).floor();
    width_side_by_side(area.w, columns, whole.clamp(CARD_FIT_W, CARD_MAX_W))
}

fn card_height(card_w: f32) -> f32 {
    (card_w * 9.0 / 16.0).round() + CARD_BODY_H
}

/// The largest cards that all fit without scrolling; a comfortable size if they cannot.
fn auto_columns(cards: usize, area: Area) -> usize {
    let most = (((area.w + GAP) / (CARD_MIN_W + GAP)) as usize).max(1);
    (1..=most)
        .find(|&n| {
            let rows = cards.div_ceil(n) as f32;
            rows * (card_height(fit_width(area, n)) + GAP) - GAP <= area.h
        })
        .unwrap_or_else(|| (((area.w + GAP) / (CARD_ROLL_W + GAP)) as usize).clamp(1, most))
}

pub(crate) fn card_width(s: &AppState, cards: usize, area: Area) -> f32 {
    match s.prefs.columns {
        0 => fit_width(area, auto_columns(cards, area)),
        n => chosen_width(area, n.min(MAX_COLUMNS)),
    }
}

/// Columns for the next smaller cards. In a wide window one, two or three columns can have the
/// same largest card, so one column more is not always a smaller card.
pub(crate) fn smaller_step(now: f32, area: Area) -> Option<usize> {
    (1..=MAX_COLUMNS).find(|&n| chosen_width(area, n) <= now * VISIBLE_STEP)
}

/// Columns for the next larger cards.
pub(crate) fn larger_step(now: f32, area: Area) -> Option<usize> {
    (1..=MAX_COLUMNS).rev().find(|&n| chosen_width(area, n) * VISIBLE_STEP >= now)
}

/// Which of the cards is at this point of the scrolled page. A gap belongs to the card before it.
fn card_at(cards: usize, card_w: f32, area: Area, x: f32, y: f32) -> Option<usize> {
    let (across, down) = (card_w + GAP, card_height(card_w) + GAP);
    let in_row = (((area.w + GAP) / across) as usize).max(1);
    let (column, row) = ((x / across) as usize, (y / down) as usize);
    let i = row * in_row + column;
    (x >= 0.0 && y >= 0.0 && column < in_row && i < cards).then_some(i)
}

/// The wheel changes the size of the cards: up larger, down smaller. The card under the mouse
/// stays in view. Shift, which turns the wheel sideways, scrolls instead.
pub(crate) fn handle_wheel(s: &mut AppState, ev: WheelEvent, tx: &mut Tx, area: Area) -> bool {
    if s.covered() {
        return false;
    }
    if ev.dx.abs() > ev.dy.abs() {
        let [at, end] = s.cards_scroll.get();
        let to = (at - 2.0 * ev.dx).clamp(0.0, end.max(0.0));
        // Two notches can come before the next frame reports where the page is.
        s.cards_scroll.set([to, end]);
        s.wheel_over = None;
        tx.scroll_to_y("page-Monitor", to);
        return true;
    }
    if s.marquee.is_some() {
        return true;
    }
    // The cards move under a mouse that stays where it is: it still means the one it pointed at.
    if s.wheel_over.as_ref().is_none_or(|(p, _)| (p[0] - ev.x).hypot(p[1] - ev.y) > 4.0) {
        let shown = s.filtered_indices();
        let card_w = card_width(s, shown.len(), area);
        let id = card_at(shown.len(), card_w, area, ev.x - PAGE_PAD, ev.y + s.cards_scroll.get()[0])
            .map(|i| s.pcs[shown[i]].id.clone());
        s.wheel_over = Some(([ev.x, ev.y], id));
    }
    if s.wheel_rest * ev.dy < 0.0 {
        s.wheel_rest = 0.0;
    }
    s.wheel_rest += ev.dy;
    let before = s.prefs.columns;
    while s.wheel_rest.abs() > WHEEL_NOTCH - 0.5 {
        let now = card_width(s, s.filtered_indices().len(), area);
        let step = if s.wheel_rest > 0.0 { larger_step(now, area) } else { smaller_step(now, area) };
        let Some(columns) = step else {
            s.wheel_rest = 0.0;
            break;
        };
        s.wheel_rest -= WHEEL_NOTCH.copysign(s.wheel_rest);
        s.prefs.columns = columns;
    }
    if s.prefs.columns != before {
        s.save_prefs();
    }
    if let Some((_, Some(id))) = &s.wheel_over {
        tx.scroll_into_view(format!("pc-{id}"));
    }
    true
}

impl AppState {
    /// `0`: as many as fit.
    pub fn set_columns(&mut self, columns: usize) {
        self.prefs.columns = columns.min(MAX_COLUMNS);
        self.save_prefs();
    }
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
    if s.covered() || s.room_edit {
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
        .on_press(move |st: &mut AppState| st.press_pc(&plain))
        .on_press_with(Mods::CMD, move |st: &mut AppState| st.toggle_select_pc(ctrl.clone()))
        .on_press_with(Mods::SHIFT, move |st: &mut AppState| st.extend_selection_to(&shift))
        .on_double_press(move |st: &mut AppState| {
            st.select_only_pc(open.clone());
            st.start_remote_for(&open, true);
        })
        .on_secondary_press(move |st: &mut AppState, p, _| st.open_pc_menu(menu.clone(), [p.x, p.y]))
        .on_drag(handle_marquee_drag)
}

fn select_box(pc: &PcEntry, checked: bool, theme: &AppTheme) -> El {
    let c = &theme.kit.c;
    let toggle = pc.id.clone();
    let mut b = row()
        .key(format!("sel-{}", pc.id))
        .role("checkbox")
        .label(format!("{} seç", pc.name()))
        .focusable(true)
        .cursor(rune::Cursor::Pointer)
        .size(20.0, 20.0)
        .radius(5.0)
        .center()
        .fill(if checked { theme.colors.accent } else { theme.colors.card })
        .border(1.5, if checked { theme.colors.accent } else { c.border_strong })
        .on_press(move |st: &mut AppState| st.toggle_select_pc(toggle.clone()));
    if checked {
        b = b.child(icon(&icons::CHECK, 13.0).color(theme.colors.on_accent));
    }
    b
}

// ---- Cards -------------------------------------------------------------------------------------

/// Shown on the card only when it is out of the ordinary.
fn badge(s: &AppState, pc: &PcEntry) -> Option<(&'static str, BadgeVariant)> {
    if let Some(r) = s.remote_session_for(&pc.id) {
        return Some(if r.stalled {
            ("Görüntü yok", BadgeVariant::Warning)
        } else if r.control {
            ("Kontrol", BadgeVariant::Accent)
        } else {
            ("İzleniyor", BadgeVariant::Accent)
        });
    }
    if s.broadcast_active && s.broadcast_source_host.as_deref() == Some(pc.id.as_str()) {
        return Some(("Yayında", BadgeVariant::Accent));
    }
    if pc.freeze == FreezeStatus::TamperedAlarm {
        return Some(("Alarm", BadgeVariant::Danger));
    }
    if s.problem_of(pc).is_some() {
        return Some(("Sorun", BadgeVariant::Danger));
    }
    if let Some(u) = pc.update_status.filter(|u| *u != elab_update::HostUpdateStatus::Guncel) {
        return Some(update_status_badge(u));
    }
    (pc.freeze == FreezeStatus::ThawedByTeacher).then_some(("Bakım", BadgeVariant::Warning))
}

/// Below this width a card shows a mark instead of the words of its badge.
const NARROW_CARD: f32 = 138.0;

/// The student's screen, or why there is none.
pub(crate) fn screen(pc: &PcEntry, w: f32, theme: &AppTheme) -> El {
    let k = &theme.kit;
    let h = (w * 9.0 / 16.0).round();
    let note = |ic: &'static rune::Icon, words: &str, bg: Color, fg: Color| {
        col()
            .w_full()
            .h(h)
            .center()
            .gap(5.0)
            .fill(bg)
            .child(icon(ic, (w / 11.0).clamp(14.0, 24.0)).color(fg))
            .child(text(words.to_owned()).font(k.ty.small).color(fg))
    };
    match (pc.status, &pc.thumb) {
        (PcStatus::Offline, _) => {
            let (bg, fg) = if theme.dark {
                (oklch(0.21, 0.004, 255.0), oklch(0.58, 0.006, 255.0))
            } else {
                (oklch(0.93, 0.005, 255.0), oklch(0.56, 0.01, 255.0))
            };
            note(&icons::POWER, "Kapalı", bg, fg)
        }
        (PcStatus::Locked, _) => note(&icons::LOCK, "Kilitli", oklch(0.27, 0.045, 258.0), oklch(0.90, 0.02, 255.0)),
        (PcStatus::Online, Some(img)) => el().w_full().h(h).pixels(img.pixels()),
        (PcStatus::Online, None) => {
            let (bg, fg) = if theme.dark {
                (oklch(0.26, 0.02, 250.0), oklch(0.66, 0.03, 250.0))
            } else {
                (oklch(0.89, 0.022, 250.0), oklch(0.52, 0.05, 250.0))
            };
            note(&icons::MONITOR, "Görüntü bekleniyor", bg, fg)
        }
    }
}

fn status_color(pc: &PcEntry, theme: &AppTheme) -> Color {
    match pc.status {
        PcStatus::Online => theme.kit.c.success.fg,
        PcStatus::Locked => theme.colors.accent,
        PcStatus::Offline => theme.kit.c.text_faint,
    }
}

/// One line under the name: the problem, else what the student is doing.
fn second_line(s: &AppState, pc: &PcEntry) -> (String, bool) {
    if let Some(why) = s.problem_of(pc) {
        return (why, true);
    }
    let words = match pc.status {
        PcStatus::Offline => pc.last_seen().map_or_else(|| "Henüz bağlanmadı".into(), |t| format!("Son görülme {t}")),
        _ if pc.fg_app.trim().is_empty() => "Masaüstü".into(),
        _ => pc.fg_app.clone(),
    };
    (words, false)
}

fn card_frame(s: &AppState, pc: &PcEntry, w: f32, theme: &AppTheme) -> El {
    let k = &theme.kit;
    let selected = s.is_selected(&pc.id);
    let trouble = pc.freeze == FreezeStatus::TamperedAlarm;
    let border = if selected {
        theme.colors.accent
    } else if trouble {
        k.c.danger.border
    } else {
        theme.colors.card_border
    };
    col()
        .key(format!("pc-{}", pc.id))
        .label(format!("{}, {}", pc.name(), second_line(s, pc).0))
        .w(w)
        .radius(k.radius.md)
        .clip_rounded(k.radius.md)
        .fill(if selected { theme.colors.accent_soft } else { theme.colors.card })
        .border(if selected { 2.0 } else { 1.0 }, border)
        .motion(Spring::new(0.10, 0.0))
}

fn name_row(s: &AppState, pc: &PcEntry, w: f32, theme: &AppTheme) -> El {
    let k = &theme.kit;
    let mut r = row()
        .w_full()
        .h(18.0)
        .gap(6.0)
        .center_y()
        .child(el().size(7.0, 7.0).radius(4.0).fill(status_color(pc, theme)))
        .child(text(pc.name().to_owned()).font(k.ty.small_medium).color(k.c.text_base).truncate().grow(1.0).min_w(0.0));
    if pc.wan_blocked && pc.is_on() && internet_differs(s) {
        r = r.child(icon(&icons::GLOBE, 12.0).color(theme.colors.accent));
    }
    if let Some((words, variant)) = badge(s, pc) {
        // On a narrow card the words would push the name out.
        r = r.child(if w < NARROW_CARD {
            let color = match variant {
                BadgeVariant::Danger => k.c.danger.fg,
                BadgeVariant::Warning => k.c.warning.fg,
                _ => theme.colors.accent,
            };
            icon(&icons::WARNING, 14.0).color(color)
        } else {
            Badge::new(words).variant(variant).build(k)
        });
    }
    r
}

fn pc_card(s: &AppState, pc: &PcEntry, w: f32, theme: &AppTheme) -> El {
    let k = &theme.kit;
    let selected = s.is_selected(&pc.id);
    let (words, trouble) = second_line(s, pc);
    let card = card_frame(s, pc, w, theme)
        .h(card_height(w))
        .hover_group()
        .child(screen(pc, w, theme))
        .child(
            col().w_full().grow(1.0).px(10.0).gap(3.0).justify_center().child(name_row(s, pc, w, theme)).child(
                text(words)
                    .font(k.ty.small)
                    .color(if trouble { k.c.danger.fg } else { k.c.text_muted })
                    .w_full()
                    .truncate(),
            ),
        )
        .child(select_box(pc, selected, theme).absolute(8.0, 8.0).group_opacity(if selected { 1.0 } else { 0.0 }, 1.0));
    selectable(card, &pc.id)
}

fn screens_view(s: &AppState, shown: &[usize], card_w: f32, theme: &AppTheme) -> El {
    row().w_full().gap(GAP).flex_wrap().children(shown.iter().map(|&i| pc_card(s, &s.pcs[i], card_w, theme)))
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
    let by_height = (((area.h - DESK_H - ROOM_GAP) / rows as f32 - ROOM_GAP - ROOM_BODY_H) * 16.0 / 9.0).floor();
    let w = by_width.min(by_height).clamp(112.0, 300.0);
    let h = (w * 9.0 / 16.0).round() + ROOM_BODY_H;
    let pitch = (w + ROOM_GAP, h + ROOM_GAP);
    let size = (cols as f32 * pitch.0 - ROOM_GAP, rows as f32 * pitch.1 - ROOM_GAP);
    let left = ((area.w - size.0) / 2.0).max(0.0);
    let top = DESK_H + ROOM_GAP;

    let desk = row()
        .key("room-desk")
        .absolute(left + (size.0 - 220.0).max(0.0) / 2.0, 0.0)
        .size(220.0, DESK_H - 4.0)
        .gap(7.0)
        .center()
        .radius(k.radius.md)
        .border(1.0, theme.colors.card_border)
        .fill(theme.colors.window_bg)
        .child(icon(&icons::MONITOR, 14.0).color(k.c.text_muted))
        .child(text("Öğretmen masası").font(k.ty.small).color(k.c.text_muted));
    let mut room = el().w_full().h(top + size.1).child(desk);

    if s.room_edit {
        for y in 0..rows {
            for x in 0..cols {
                room = room.child(
                    el().absolute(left + x as f32 * pitch.0, top + y as f32 * pitch.1)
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
        let card = card_frame(s, pc, w, theme)
            .h(h)
            .absolute(at[0], at[1])
            .child(screen(pc, w, theme))
            .child(row().w_full().grow(1.0).px(9.0).center_y().child(name_row(s, pc, w, theme)));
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

fn list_view(s: &AppState, shown: &[usize], theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    let cell = |w: f32, words: String, color: Color| {
        el().w(w).child(text(words).font(k.ty.small).color(color).w_full().truncate())
    };
    let title = |words: &str| text(words.to_owned()).font(k.ty.small).color(c.text_faint);
    let header = row()
        .w_full()
        .px(12.0)
        .h(26.0)
        .gap(12.0)
        .center_y()
        .child(el().w(20.0))
        .child(el().w(150.0).child(title("Bilgisayar")))
        .child(el().w(84.0).child(title("Durum")))
        .child(el().grow(1.0).min_w(0.0).child(title("Şu anda")))
        .child(el().w(96.0).child(title("Dondurma")))
        .child(el().w(150.0).child(title("Sistem")))
        .child(el().w(96.0).child(title("Sürüm")));
    let mut list = col().w_full().child(header);
    for &i in shown {
        let pc = &s.pcs[i];
        let selected = s.is_selected(&pc.id);
        let (words, trouble) = second_line(s, pc);
        let status = match pc.status {
            PcStatus::Online => "Açık",
            PcStatus::Locked => "Kilitli",
            PcStatus::Offline => "Kapalı",
        };
        let (version, old) = version_text(pc);
        let name = col().w(150.0).child(
            text(pc.name().to_owned()).font(k.ty.small_medium).color(c.text_base).w_full().truncate(),
        );
        let r = row()
            .key(format!("row-{}", pc.id))
            .label(format!("{}, {status}, {words}", pc.name()))
            .w_full()
            .px(12.0)
            .h(36.0)
            .gap(12.0)
            .center_y()
            .radius(k.radius.sm)
            .fill(if selected { theme.colors.accent_soft } else { Color::TRANSPARENT })
            .hover_fill(if selected { theme.colors.accent_soft } else { c.hover })
            .child(el().w(20.0).child(select_box(pc, selected, theme)))
            .child(name)
            .child(
                row()
                    .w(84.0)
                    .gap(6.0)
                    .center_y()
                    .child(el().size(7.0, 7.0).radius(4.0).fill(status_color(pc, theme)))
                    .child(text(status).font(k.ty.small).color(c.text_base)),
            )
            .child(
                text(words)
                    .font(k.ty.small)
                    .color(if trouble { c.danger.fg } else { c.text_base })
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(cell(96.0, freeze_text(pc.freeze).into(), c.text_muted))
            .child(cell(150.0, pc.os_label.clone(), c.text_muted))
            .child(cell(96.0, version, if old { c.warning.fg } else { c.text_muted }));
        list = list.child(selectable(r, &pc.id));
    }
    col()
        .w_full()
        .padding(6.0)
        .radius(k.radius.md)
        .fill(theme.colors.card)
        .border(1.0, theme.colors.card_border)
        .child(list)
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

fn empty(ic: &'static rune::Icon, title: &str, words: &str, actions: Vec<El>, theme: &AppTheme) -> El {
    let (k, c) = (&theme.kit, &theme.kit.c);
    col()
        .key("empty-state")
        .w_full()
        .pt(90.0)
        .gap(8.0)
        .items_center()
        .child(icon(ic, 34.0).color(c.text_faint))
        .child(el().h(2.0))
        .child(text(title.to_owned()).font(k.ty.body_medium).color(c.text_base))
        .child(text(words.to_owned()).font(k.ty.small).color(c.text_muted))
        .child(row().pt(8.0).gap(8.0).children(actions))
}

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

fn nothing_shown(s: &AppState, theme: &AppTheme) -> El {
    if s.pcs.is_empty() {
        return if s.loaded { first_steps(s, theme) } else { el() };
    }
    let all = || {
        text_btn("empty-show-all", "Tümünü göster", Tone::Normal, theme, |st| {
            st.filter = FilterKind::All;
            st.search_edit = Default::default();
        })
    };
    if !s.search_edit.text.trim().is_empty() {
        return empty(&icons::SEARCH, "Aramaya uyan bilgisayar yok", "Adı ya da açık programı farklı yazmayı deneyin.", vec![all()], theme);
    }
    match s.filter {
        FilterKind::Online => empty(
            &icons::POWER,
            "Açık bilgisayar yok",
            "Bilgisayarlar açılınca birkaç saniye içinde burada görünür.",
            vec![
                text_btn("empty-wake", "Hepsini aç", Tone::Active, theme, AppState::wake_everybody),
                text_btn("empty-show-off", "Kapalıları göster", Tone::Normal, theme, |st| st.filter = FilterKind::Offline),
            ],
            theme,
        ),
        FilterKind::Offline => empty(&icons::CHECK, "Tüm bilgisayarlar açık", "", vec![all()], theme),
        FilterKind::Locked => empty(&icons::UNLOCK, "Kilitli bilgisayar yok", "", vec![all()], theme),
        FilterKind::Problem => empty(&icons::CHECK, "Sorun yok", "Dikkat gerektiren bilgisayar kalmadı.", vec![all()], theme),
        FilterKind::All => empty(&icons::MONITOR, "Bilgisayar yok", "", Vec::new(), theme),
    }
}

/// The page for the chosen view.
pub(crate) fn page(s: &AppState, shown: &[usize], card_w: f32, area: Area, theme: &AppTheme) -> El {
    let room = s.view() == MonitorLayout::Room;
    if s.pcs.is_empty() || (shown.is_empty() && !room) {
        return nothing_shown(s, theme);
    }
    match s.view() {
        MonitorLayout::Screens => screens_view(s, shown, card_w, theme),
        MonitorLayout::Room => room_view(s, shown, area, theme),
        MonitorLayout::List => list_view(s, shown, theme),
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

/// Only some PCs have no internet: then their cards say so.
fn internet_differs(s: &AppState) -> bool {
    let mut on = s.pcs.iter().filter(|p| p.is_on()).map(|p| p.wan_blocked);
    on.next().is_some_and(|first| on.any(|other| other != first))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_are_as_large_as_they_can_be_without_scrolling() {
        let area = Area { w: 950.0, h: 560.0 };
        let n = auto_columns(14, area);
        let w = fit_width(area, n);
        assert!(14_usize.div_ceil(n) as f32 * (card_height(w) + GAP) - GAP <= area.h);
        if n > 1 {
            let wider = fit_width(area, n - 1);
            assert!(14_usize.div_ceil(n - 1) as f32 * (card_height(wider) + GAP) - GAP > area.h);
        }
        assert_eq!(auto_columns(1, area), 1);
        let crowd = auto_columns(60, area);
        assert!(fit_width(area, crowd) >= CARD_ROLL_W, "too many to fit: a readable size, and scrolling");
        assert!(auto_columns(5, Area { w: 80.0, h: 40.0 }) >= 1);
    }

    #[test]
    fn a_point_finds_its_card() {
        let area = Area { w: 950.0, h: 560.0 };
        let at = |x, y| card_at(8, 300.0, area, x, y); // 3 in a row, 300 × 217
        assert_eq!((at(5.0, 5.0), at(320.0, 5.0), at(5.0, 235.0)), (Some(0), Some(1), Some(3)));
        assert_eq!((at(940.0, 5.0), at(700.0, 470.0), at(5.0, 900.0), at(-3.0, 5.0)), (None, None, None, None));
    }

    #[test]
    fn every_size_step_can_be_seen() {
        for w in [560.0, 950.0, 1230.0, 1580.0, 2200.0, 3500.0] {
            let area = Area { w, h: 700.0 };
            let on_its_own = fit_width(area, auto_columns(2, area));
            assert!(smaller_step(on_its_own, area).is_some(), "{w}: two PCs can be made smaller");
            assert!(larger_step(on_its_own, area).is_some(), "{w}: two PCs can be made larger");
            for now in (1..=MAX_COLUMNS).map(|n| chosen_width(area, n)).chain([on_its_own]) {
                if let Some(to) = smaller_step(now, area) {
                    let next = chosen_width(area, to);
                    assert!(next < now * 0.95, "{w}: {now} -> {next}");
                    assert!(larger_step(next, area).is_some(), "{w}: the way back from {next}");
                }
                if let Some(to) = larger_step(now, area) {
                    assert!(chosen_width(area, to) * 0.95 > now, "{w}: {now} -> {to}");
                }
            }
            assert_eq!(larger_step(chosen_width(area, 1), area), None);
            assert_eq!(smaller_step(chosen_width(area, MAX_COLUMNS), area), None);
            assert!(card_height(chosen_width(area, 1)) <= area.h, "{w}: the largest card is seen whole");
        }
    }
}
