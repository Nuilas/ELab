// SPDX-License-Identifier: GPL-3.0-or-later
//! Ctrl+K: one field that finds every command, PC, group and saved item.

#![forbid(unsafe_code)]

use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, icon, row, text};
use rune_kit_core::TextInput;

use crate::class::{NetSwitch, SwitchState, Tool, fold};
use crate::icons;
use crate::model::{AppState, MonitorLayout, PowerConfirmAction, SettingsTab};
use crate::source_capture::SourceKind;
use crate::theme::AppTheme;

const MAX_HITS: usize = 9;

/// What Enter does; plain functions and names, so that the list can be built on every key.
#[derive(Clone)]
enum Act {
    Do(fn(&mut AppState)),
    Pc(String),
    Group(String),
    Quick(usize),
}

struct Hit {
    ic: &'static rune::Icon,
    title: String,
    hint: String,
    act: Act,
}

fn commands(s: &AppState) -> Vec<Hit> {
    let to = s.target_label();
    let mut all: Vec<Hit> = Vec::new();
    let mut add = |ic: &'static rune::Icon, title: &str, hint: &str, f: fn(&mut AppState)| {
        all.push(Hit { ic, title: title.to_owned(), hint: hint.to_owned(), act: Act::Do(f) });
    };
    if s.lock_button_unlocks() {
        add(&icons::UNLOCK, "Kilidi aç", &to, AppState::toggle_lock);
    } else {
        add(&icons::LOCK, "Kilitle", &to, AppState::toggle_lock);
    }
    add(&icons::PENCIL, "Yazıyla kilitle", &to, |st| st.open_tool(Tool::LockNote));
    if s.broadcast_active {
        add(&icons::CAST, "Yayını durdur", "", AppState::toggle_broadcast);
        add(&icons::PAUSE, "Yayını dondur / devam ettir", "", AppState::toggle_broadcast_freeze);
    } else {
        add(&icons::CAST, "Yayınla", &to, AppState::broadcast_primary);
        add(&icons::WINDOW, "Uygulamayı göster", &to, |st| st.open_source_picker(SourceKind::Window));
        add(&icons::MONITOR, "Ekranı göster", &to, |st| st.open_source_picker(SourceKind::Monitor));
    }
    add(&icons::MESSAGE, "Mesaj gönder", &to, |st| st.open_tool(Tool::Message));
    add(&icons::OPEN, "Web sayfası ya da program aç", &to, |st| st.open_tool(Tool::Open));
    add(&icons::CLEAR, "Açık programları kapat", &to, |st| st.request_power_confirm(PowerConfirmAction::CloseApps));
    add(&icons::FOLDER, "Dosyalar: gönder ve topla", "", AppState::open_files_modal);
    add(&icons::CLOCK, "Süre başlat", &to, |st| st.open_tool(Tool::Timer));
    if s.timer.is_some() {
        add(&icons::CLOCK, "Süreyi bitir", "", AppState::stop_timer);
    }
    add(&icons::MUTE, "Sesi kapat", &to, |st| st.set_mute(true));
    add(&icons::SOUND, "Sesi aç", &to, |st| st.set_mute(false));
    let shut = |sw| s.switch_state(sw) == SwitchState::Blocked;
    add(
        &icons::GLOBE,
        if shut(NetSwitch::Internet) { "İnterneti aç" } else { "İnterneti kapat" },
        &to,
        |st| st.toggle_switch(NetSwitch::Internet),
    );
    add(
        &icons::USB,
        if shut(NetSwitch::Usb) { "USB bellekleri serbest bırak" } else { "USB bellekleri engelle" },
        &to,
        |st| st.toggle_switch(NetSwitch::Usb),
    );
    add(
        &icons::SITES,
        if shut(NetSwitch::Sites) { "Site engelini kaldır" } else { "Listedeki siteleri engelle" },
        &to,
        |st| st.toggle_switch(NetSwitch::Sites),
    );
    add(&icons::DICE, "Rastgele öğrenci bilgisayarı seç", "", AppState::draw_random_pc);
    add(&icons::RESET, "Sınıfı normale döndür", "tüm sınıf", AppState::back_to_normal);
    add(&icons::BOLT, "Kapalı bilgisayarları aç", &to, |st| st.request_power_confirm(PowerConfirmAction::Wake));
    add(&icons::REFRESH, "Yeniden başlat", &to, |st| st.request_power_confirm(PowerConfirmAction::Reboot));
    add(&icons::POWER, "Bilgisayarları kapat", &to, |st| st.request_power_confirm(PowerConfirmAction::Shutdown));
    add(&icons::GRID, "Görünüm: ekranlar", "", |st| st.set_view(MonitorLayout::Screens));
    add(&icons::ROOM, "Görünüm: oda yerleşimi", "", |st| st.set_view(MonitorLayout::Room));
    add(&icons::LIST, "Görünüm: liste", "", |st| st.set_view(MonitorLayout::List));
    add(&icons::PANEL, "Ayrıntı panelini aç / kapat", "", AppState::toggle_panel);
    add(&icons::PLUS, "Yeni bilgisayar kaydet", "ayarlar", |st| st.open_settings_tab(SettingsTab::Enroll));
    add(&icons::SITES, "Engelli site listesi", "ayarlar", |st| st.open_settings_tab(SettingsTab::Restrictions));
    add(&icons::SNOW, "Dondurma ve bakım", "ayarlar", |st| st.open_settings_tab(SettingsTab::Freeze));
    add(&icons::REFRESH, "Güncelleme ve yedek", "ayarlar", |st| st.open_settings_tab(SettingsTab::Maintenance));
    add(&icons::SETTINGS, "Ayarlar", "", AppState::toggle_settings);
    add(&icons::KEYBOARD, "Kısayollar", "", |st| st.open_tool(Tool::Shortcuts));
    all
}

/// How well `title` answers what was typed: 0 is best, `None` not at all.
fn rank(title: &str, wanted: &str) -> Option<u8> {
    let title = fold(title);
    if title.starts_with(wanted) {
        return Some(0);
    }
    if title.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(wanted)) {
        return Some(1);
    }
    wanted.split_whitespace().all(|w| title.contains(w)).then_some(2)
}

fn hits(s: &AppState) -> Vec<Hit> {
    let wanted = fold(s.palette_edit.text.trim());
    let mut all = commands(s);
    if wanted.is_empty() {
        all.truncate(MAX_HITS);
        return all;
    }
    all.extend(s.prefs.quick.iter().enumerate().map(|(i, q)| Hit {
        ic: &icons::OPEN,
        title: format!("{} aç", q.title),
        hint: s.target_label(),
        act: Act::Quick(i),
    }));
    all.extend(s.prefs.groups.iter().map(|(name, ids)| Hit {
        ic: &icons::GROUP,
        title: format!("{name} grubunu seç"),
        hint: format!("{} bilgisayar", ids.len()),
        act: Act::Group(name.clone()),
    }));
    all.extend(s.pcs.iter().map(|p| Hit {
        ic: &icons::MONITOR,
        title: if p.alias.is_empty() { p.id.clone() } else { format!("{} ({})", p.alias, p.id) },
        hint: if p.is_on() { p.fg_app.clone() } else { "kapalı".into() },
        act: Act::Pc(p.id.clone()),
    }));
    let mut ranked: Vec<(u8, Hit)> = all.into_iter().filter_map(|h| Some((rank(&h.title, &wanted)?, h))).collect();
    ranked.sort_by_key(|(r, _)| *r);
    ranked.into_iter().take(MAX_HITS).map(|(_, h)| h).collect()
}

impl AppState {
    pub fn open_palette(&mut self) {
        self.menu = None;
        self.marquee = None;
        self.tool = None;
        self.settings_open = false;
        self.files_modal_open = false;
        self.palette_edit = TextEdit::default();
        self.palette_index = 0;
        self.palette_open = true;
    }

    pub fn close_palette(&mut self) {
        self.palette_open = false;
    }

    fn run_palette(&mut self, index: usize) {
        let Some(act) = hits(self).get(index).map(|h| h.act.clone()) else { return };
        self.palette_open = false;
        match act {
            Act::Do(f) => f(self),
            Act::Pc(id) => self.select_only_pc(id),
            Act::Group(name) => self.select_group(&name),
            Act::Quick(i) => self.open_quick(i),
        }
    }

    fn palette_key(&mut self, key: &Key) -> bool {
        let last = hits(self).len().saturating_sub(1);
        match key {
            Key::Down => self.palette_index = if self.palette_index >= last { 0 } else { self.palette_index + 1 },
            Key::Up => self.palette_index = self.palette_index.checked_sub(1).unwrap_or(last),
            Key::Enter => self.run_palette(self.palette_index.min(last)),
            Key::Escape => self.close_palette(),
            _ => {
                // Typed text changes the list: start at its top.
                self.palette_index = 0;
                return false;
            }
        }
        true
    }
}

pub(crate) fn layer(s: &AppState, win: (f32, f32), theme: &AppTheme) -> Option<Vec<El>> {
    const W: f32 = 540.0;
    if !s.palette_open {
        return None;
    }
    let (k, c) = (&theme.kit, &theme.kit.c);
    let found = hits(s);
    let chosen = s.palette_index.min(found.len().saturating_sub(1));
    let mut list = col().w_full().padding(6.0);
    if found.is_empty() {
        list = list.child(
            row().w_full().h(44.0).center().child(text("Eşleşen bir şey yok").font(k.ty.small).color(c.text_muted)),
        );
    }
    for (i, hit) in found.into_iter().enumerate() {
        let on = i == chosen;
        list = list.child(
            row()
                .key(format!("palette-{i}"))
                .role("option")
                .label(hit.title.clone())
                .cursor(rune::Cursor::Pointer)
                .w_full()
                .h(36.0)
                .px(10.0)
                .gap(11.0)
                .center_y()
                .radius(k.radius.sm)
                .fill(if on { theme.colors.accent_soft } else { theme.colors.card })
                .hover_fill(if on { theme.colors.accent_soft } else { c.hover })
                .on_press(move |st: &mut AppState| st.run_palette(i))
                .child(icon(hit.ic, 15.0).color(if on { theme.colors.accent } else { c.text_muted }))
                .child(text(hit.title).font(k.ty.ui).color(c.text_base).truncate().grow(1.0).min_w(0.0))
                .child(text(hit.hint).font(k.ty.small).color(c.text_faint).truncate().max_w(170.0)),
        );
    }
    let input = TextInput::new(&s.palette_edit)
        .text_style(k.ty.ui)
        .label("Ara")
        .placeholder("Komut, bilgisayar, grup ya da kayıtlı öğe yazın")
        .width(None)
        .on_edit(|st: &mut AppState| &mut st.palette_edit)
        .on_key_preview(|st: &mut AppState, ev: &KeyEvent, _: &mut Tx| st.palette_key(&ev.key))
        .build(k)
        .key("inp-palette")
        .on_mount(|_: &mut AppState, tx: &mut Tx| tx.focus("inp-palette", false));
    let backdrop = el()
        .key("palette-backdrop")
        .absolute(0.0, 0.0)
        .size(win.0, win.1)
        .fill(c.scrim)
        .on_press(AppState::close_palette)
        .a11y_hidden();
    let panel = col()
        .key("palette")
        .role("dialog")
        .label("Komut ara")
        .absolute(((win.0 - W) / 2.0).max(8.0), (win.1 * 0.14).max(44.0))
        .w(W.min(win.0 - 16.0))
        .radius(k.radius.lg)
        .clip_rounded(k.radius.lg)
        .fill(theme.colors.card)
        .border(1.0, theme.colors.card_border)
        .child(col().w_full().px(12.0).pt(12.0).pb(8.0).child(input))
        .child(theme.h_divider("palette-line"))
        .child(list);
    Some(vec![backdrop, k.elevate(panel, &k.elevation.overlay)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(s: &mut AppState, typed: &str) -> Vec<String> {
        s.palette_edit = TextEdit::new(typed);
        hits(s).into_iter().map(|h| h.title).collect()
    }

    #[test]
    fn finds_commands_pcs_groups_and_saved_items() {
        let mut s = AppState::sample_lab();
        assert_eq!(titles(&mut s, "KİLİT")[0], "Kilitle");
        assert_eq!(titles(&mut s, "pc-03"), ["PC-03"]);
        assert_eq!(titles(&mut s, "ön sı")[0], "Ön sıra grubunu seç");
        assert_eq!(titles(&mut s, "eba")[0], "EBA aç");
        assert!(titles(&mut s, "zzz").is_empty());
        assert!(titles(&mut s, "").len() <= MAX_HITS);
    }

    #[test]
    fn enter_runs_the_chosen_line_and_closes() {
        let mut s = AppState::sample_lab();
        s.open_palette();
        s.palette_edit = TextEdit::new("pc-05");
        assert!(s.palette_key(&Key::Enter));
        assert!(!s.palette_open);
        assert_eq!(s.target_ids(), ["PC-05"]);

        s.open_palette();
        assert!(s.palette_key(&Key::Up), "from the top to the end");
        assert_eq!(s.palette_index, MAX_HITS - 1);
        assert!(s.palette_key(&Key::Escape));
        assert!(!s.palette_open);
    }
}
