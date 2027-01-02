// SPDX-License-Identifier: GPL-3.0-or-later
//! ELab Sunucu — Tam Rune Pro Arayüzü (Aşama 1a–4 tüm ekranlar).
//! Geliştirme PC'sinde yalnız `cargo test` (headless `rune::Runtime`) çalıştırılır.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![deny(unsafe_code)]

mod bridge;
#[allow(unsafe_code)]
mod capture;
mod class;
mod details;
mod file_manager;
#[allow(unsafe_code)]
mod h264_enc;
mod icons;
mod model;
mod monitor;
mod palette;
mod release_notes;
#[allow(unsafe_code)]
mod remote_viewer;
mod self_update;
mod shell;
#[allow(unsafe_code)]
mod source_capture;
mod theme;
mod tools;
mod views;

use model::{AppState, FilterKind, MonitorLayout, SettingsTab};
use rune::{AppSpec, Cx, El, Key, KeyEvent, Mods, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit_core::{Dialog, Kit, root};
use source_capture::SourceKind;
use theme::AppTheme;
use views::settings_view;

fn view(s: &AppState, cx: &mut Cx<AppState>) -> El {
    let dark = s.prefs.dark.unwrap_or_else(|| cx.system_dark());
    let theme = AppTheme::build(dark);
    let k = &theme.kit;
    let c = &k.c;
    let modal_open = s.window_open();
    cx.caption_color(if modal_open { rune_kit_core::over(c.scrim, c.text_base) } else { c.text_base });
    #[cfg(windows)]
    remote_viewer::set_main_window_theme(theme.window_frame_colors(modal_open));
    let win = (cx.window_width(), cx.window_height());

    let menu_w = s.menu_width(win.0);
    let left_edge = if menu_w > 0.0 { menu_w } else { PANEL_MARGIN };
    let page_w = win.0 - left_edge - PANEL_MARGIN;
    let bars = theme::TITLEBAR_HEIGHT + PANEL_MARGIN + shell::COMMAND_BAR_H + shell::BOTTOM_BAR_H;
    let area = monitor::Area { w: page_w - 2.0 * monitor::PAGE_PAD, h: win.1 - bars - monitor::PAGE_ENDS };
    s.cards_area.set([area.w, area.h]);

    let mut panel = col()
        .key("main-panel")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .radius(k.radius.xl)
        .clip_rounded(k.radius.xl)
        .fill(theme.colors.window_bg);
    panel = if s.settings_open {
        panel.child(settings_view(s, page_w, dark, k))
    } else if s.files_modal_open {
        panel.child(file_manager::files_view(s, dark, k))
    } else {
        let grid = monitor::Grid::of(s, area);
        panel
            .child(shell::command_bar(s, page_w, &theme))
            .child(cards_page(s, grid, area, &theme))
            .child(shell::bottom_bar(s, grid, page_w, area, &theme))
    };
    // Over what the panel holds, so that its edge is never painted over.
    let panel = panel.child(
        el().key("panel-edge")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .radius(k.radius.xl)
            .border(1.0, c.border_base)
            .a11y_hidden(),
    );

    let mut body = row().w_full().grow(1.0).min_h(0.0).pr(PANEL_MARGIN).pb(PANEL_MARGIN);
    body = if menu_w > 0.0 { body.child(shell::side_menu(s, menu_w, &theme)) } else { body.pl(PANEL_MARGIN) };
    let mut app_shell = col()
        .key("app-shell")
        .w_full()
        .h_full()
        .fill(theme.colors.canvas)
        .child(shell::top_bar(s, cx.chrome_insets(), &theme))
        .child(body.child(panel));
    if menu_w > 0.0 {
        app_shell = app_shell.child(shell::menu_edge(menu_w, win.0, &theme));
    }

    let mut overlays = Vec::new();
    overlays.extend(monitor::marquee(s, &theme));
    tools::tool_dialog(s, &theme, &mut overlays);
    source_picker_dialog(s, k, &mut overlays);
    release_notes::dialog(s, k, &mut overlays);
    tools::confirm_dialog(s, &theme, &mut overlays);
    overlays.extend(palette::layer(s, win, &theme).into_iter().flatten());
    if let Some((backdrop, menu)) = shell::menu_layers(s, win, &theme) {
        overlays.push(backdrop);
        overlays.push(menu);
    }
    // Last, so that the answer to a command is seen over an open window too.
    overlays.extend(shell::notices(s, win, &theme));

    root(app_shell, overlays)
}

/// Free space right of and under the main panel.
const PANEL_MARGIN: f32 = 8.0;

fn cards_page(s: &AppState, grid: monitor::Grid, area: monitor::Area, theme: &AppTheme) -> El {
    let mut page = col()
        .key("page-Monitor")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(monitor::page(s, grid, area, theme));
    if s.zoomed().is_some() {
        return page;
    }
    // Not while one PC is large: the page goes back to where it was.
    let cards_scroll = s.cards_scroll.clone();
    page = page
        .on_scroll_offset(move |at| cards_scroll.set([at.offset[1], at.max[1]]))
        .on_drag(monitor::handle_marquee_drag)
        .on_background_press(|st: &mut AppState| {
            if !st.room_edit {
                st.clear_selection();
            }
        });
    if s.view() == MonitorLayout::Screens && !s.pcs.is_empty() {
        page = page.on_wheel(move |st: &mut AppState, ev, tx| monitor::page_wheel(st, &ev, area, tx));
    }
    page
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

/// Keys that no text field wanted.
fn on_key(s: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key == Key::Escape {
        if s.menu.is_some() {
            s.close_menu();
        } else if s.palette_open {
            s.close_palette();
        } else if s.window_open() {
            return false;
        } else if s.settings_open {
            s.close_settings();
        } else if s.files_modal_open {
            s.close_files_modal();
        } else if s.room_edit {
            s.finish_room();
        } else if s.zoom.is_some() {
            monitor::leave_zoom(s, tx);
        } else if !s.selected_ids.is_empty() {
            s.clear_selection();
        } else if s.shown_filter() != FilterKind::All {
            s.set_filter(FilterKind::All);
        } else {
            return false;
        }
        return true;
    }
    // Settings and files take each other's place.
    if ev.is_command(',') && (s.settings_open || s.files_modal_open || !s.covered()) {
        s.toggle_settings();
        return true;
    }
    if ev.is_command('k') && s.palette_open {
        s.close_palette();
        return true;
    }
    // The rest is about the class: not while a window lies over it.
    if s.covered() {
        return false;
    }
    let area = || {
        let [w, h] = s.cards_area.get();
        monitor::Area { w, h }
    };
    let sized = s.view() == MonitorLayout::Screens && s.zoom.is_none() && !s.pcs.is_empty();
    if s.zoom.is_some() && matches!(ev.key, Key::Left | Key::Right) && ev.mods == Mods::NONE {
        s.zoom_step(ev.key == Key::Left);
    } else if sized && (ev.is_command('+') || ev.is_command('=')) {
        let area = area();
        monitor::step_cards(s, true, None, area, tx);
    } else if sized && ev.is_command('-') {
        let area = area();
        monitor::step_cards(s, false, None, area, tx);
    } else if sized && ev.is_command('0') {
        let area = area();
        monitor::resize_cards(s, 0, None, area, tx);
        s.save_prefs();
    } else if ev.key == Key::Function(1) && ev.mods == Mods::NONE {
        s.open_tool(class::Tool::Shortcuts);
    } else if ev.is_command('k') || ev.is_command('f') {
        s.open_palette();
    } else if ev.is_command('a') {
        s.toggle_select_all();
    } else if ev.is_command('l') {
        s.toggle_lock();
    } else if ev.is_command('m') {
        s.open_tool(class::Tool::Message);
    } else if ev.is_command('o') {
        s.open_tool(class::Tool::Open);
    } else if ev.is_command('d') {
        s.open_files_modal();
    } else {
        return false;
    }
    true
}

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

/// Most students have given their name.
fn give_names(s: &mut AppState, view: MonitorLayout) {
    let names = ["Zeynep Yılmaz", "Ali Kaya", "", "Mehmet Can Demir", "Ayşe Nur Karaosmanoğlu", "Ece Ak"];
    for (pc, name) in s.pcs.iter_mut().filter(|p| p.is_on()).zip(names) {
        pc.student = name.into();
    }
    s.set_view(view);
    s.set_theme(Some(true));
}

/// Views of the window for `--scene`, to look at them without clicking through.
type Scene = (&'static str, fn(&mut AppState));
const SCENES: &[Scene] = &[
    ("freeze", |s: &mut AppState| s.open_settings_tab(SettingsTab::Freeze)),
    ("clear-folder", |s: &mut AppState| {
        s.open_settings_tab(SettingsTab::Freeze);
        s.ask_for_pc(model::PowerConfirmAction::ClearFolder, "PC-01".into());
    }),
    ("restrictions", |s: &mut AppState| s.open_settings_tab(SettingsTab::Restrictions)),
    ("files", |s: &mut AppState| s.open_files_modal()),
    ("enroll", |s: &mut AppState| s.open_settings_tab(SettingsTab::Enroll)),
    ("settings", |s: &mut AppState| s.settings_open = true),
    ("room", |s: &mut AppState| s.set_view(MonitorLayout::Room)),
    ("list", |s: &mut AppState| s.set_view(MonitorLayout::List)),
    ("names", |s: &mut AppState| give_names(s, MonitorLayout::Screens)),
    ("names-list", |s: &mut AppState| give_names(s, MonitorLayout::List)),
    ("one", |s: &mut AppState| s.open_zoom("PC-02")),
    ("one-alarm", |s: &mut AppState| s.open_zoom("PC-04")),
    ("several", |s: &mut AppState| s.selected_ids.extend(["PC-01", "PC-02", "PC-05"].map(String::from))),
    ("problems", |s: &mut AppState| s.set_filter(FilterKind::Problem)),
    ("large", |s: &mut AppState| s.prefs.columns = 3),
    ("info", |s: &mut AppState| s.open_tool(class::Tool::Info("PC-04".into()))),
    ("dark", |s: &mut AppState| {
        s.set_theme(Some(true));
        s.selected_ids.extend(["PC-01", "PC-08"].map(String::from));
    }),
    ("no-menu", |s: &mut AppState| s.prefs.menu_hidden = true),
    ("done", |s: &mut AppState| s.toggle_lock()),
    ("palette", AppState::open_palette),
    ("message", |s: &mut AppState| s.open_tool(class::Tool::Message)),
    ("open", |s: &mut AppState| s.open_tool(class::Tool::Open)),
    ("shortcuts", |s: &mut AppState| s.open_tool(class::Tool::Shortcuts)),
    ("two-pcs", |s: &mut AppState| s.pcs.truncate(2)),
    ("empty", |s: &mut AppState| s.pcs.clear()),
    #[cfg(any(test, debug_assertions))]
    ("new-lab", AppState::forget_lab),
    #[cfg(any(test, debug_assertions))]
    ("new-lab-enroll", |s: &mut AppState| {
        s.forget_lab();
        s.open_settings_tab(SettingsTab::Enroll);
    }),
    ("sites-left-open", |s: &mut AppState| {
        for pc in s.pcs.iter_mut().filter(|p| !p.is_on()) {
            pc.sites_blocked = false;
        }
        s.open_settings_tab(SettingsTab::Restrictions);
    }),
    ("general", |s: &mut AppState| s.open_settings_tab(SettingsTab::General)),
    ("security", |s: &mut AppState| s.open_settings_tab(SettingsTab::Security)),
    ("updates", |s: &mut AppState| s.open_settings_tab(SettingsTab::Maintenance)),
    #[cfg(any(test, debug_assertions))]
    ("back-to-stable", |s: &mut AppState| {
        s.updater = Some(elab_update::ipc::UpdaterStatus {
            state: elab_update::ipc::UpdaterState::Ready,
            ready_version: Some("0.1.0".into()),
            last_check_unix: 1,
            ..Default::default()
        });
        s.open_settings_tab(SettingsTab::Maintenance);
    }),
    #[cfg(any(test, debug_assertions))]
    ("sending", AppState::show_running_send),
    ("audit", |s: &mut AppState| s.open_settings_tab(SettingsTab::Audit)),
    ("menu-lock", |s: &mut AppState| s.open_menu(class::MenuKind::Lock, [460.0, 94.0])),
    ("menu-broadcast", |s: &mut AppState| s.open_menu(class::MenuKind::Broadcast, [268.0, 94.0])),
    ("menu-power", |s: &mut AppState| s.open_menu(class::MenuKind::Power, [770.0, 94.0])),
    ("menu-pc", |s: &mut AppState| s.open_pc_menu("PC-08".into(), [470.0, 420.0])),
    ("confirm", |s: &mut AppState| s.request_power_confirm(model::PowerConfirmAction::Shutdown)),
    ("alias", |s: &mut AppState| s.open_tool(class::Tool::Alias("PC-05".into()))),
    ("lock-note", |s: &mut AppState| s.open_tool(class::Tool::LockNote)),
    ("lesson", |s: &mut AppState| {
        s.mcp_pending_approval = None;
        s.toggle_broadcast();
    }),
    ("mcp-token", |s: &mut AppState| {
        s.prefs.dark = Some(true);
        s.open_settings_tab(SettingsTab::Mcp);
        s.mcp_token = "0123456789abcdef".repeat(4);
        s.mcp_token_edit = rune::TextEdit::new(&s.mcp_token);
        s.mcp_token_visible = true;
    }),
    ("settings-dark", |s: &mut AppState| {
        s.prefs.dark = Some(true);
        s.open_settings_tab(SettingsTab::General);
    }),
    ("calm", |s: &mut AppState| {
        s.mcp_pending_approval = None;
        for pc in &mut s.pcs {
            pc.freeze = model::FreezeStatus::Frozen;
            pc.alarm_note = None;
        }
    }),
    ("uninstall", |s: &mut AppState| {
        s.open_settings_tab(SettingsTab::Enroll);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(600);
        s.uninstall_code = Some(("PC-05".into(), "0000-0000".into(), until));
    }),
];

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

    for font in rune_theme_opencode::FONTS {
        rune::text::add_static_font(font);
    }
    rune::text::set_language(Some("tr"));

    #[cfg(debug_assertions)]
    let initial: fn() -> AppState = if demo { AppState::demo_lab } else { AppState::live_initial };
    #[cfg(not(debug_assertions))]
    let initial: fn() -> AppState = AppState::live_initial;

    let app = rune::App::new(AppSpec {
        families: rune_theme_opencode::FAMILIES,
        on_key: Some(on_key),
        scenes: SCENES,
        // The command bar in full; a 1366×768 screen at 125 % still has room for it.
        min_size: Some((1080.0, 600.0)),
        ..AppSpec::new("ELab", (1280.0, 760.0), initial, view)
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
    use crate::model::PcStatus;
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
        assert!(rt.find("command-bar").is_some());
        assert!(rt.find("side-menu").is_some());
        assert!(rt.find("bottom-bar").is_some());
        assert!(rt.find("settings-page").is_none());
        assert!(rt.find("filter-Problem").is_some());
        assert!(rt.find("mcp-banner").is_some());
        assert!(rt.find("pc-PC-01").is_some());
        assert!(rt.find("pc-PC-04").is_some());
    }

    /// Lets every glide come to rest.
    fn settle(rt: &mut Runtime<AppState>) {
        rt.invalidate();
        for _ in 0..120 {
            rt.frame(1.0 / 60.0);
        }
    }

    /// Pressing again without moving the mouse must do the same thing again.
    #[test]
    fn card_size_buttons_stay_under_the_mouse() {
        let mut rt = headless_rt();
        let (x, y) = rt.find("card-larger").unwrap();
        let mut columns = Vec::new();
        for _ in 0..3 {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            settle(&mut rt);
            columns.push(rt.state.prefs.columns);
            assert_eq!(rt.find("card-larger"), Some((x, y)));
        }
        assert!(columns[2] > 0 && columns.is_sorted_by(|a, b| a > b), "{columns:?}");
        click(&mut rt, "card-fit");
        assert_eq!(rt.state.prefs.columns, 0);
    }

    /// The new size is reached through those between, never in one jump.
    #[test]
    fn cards_glide_to_their_new_size() {
        let mut rt = headless_rt();
        settle(&mut rt);
        let (_, from) = rt.find("pc-PC-09").unwrap();
        let (x, y) = rt.find("card-larger").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        let path: Vec<f32> = (0..60).map(|_| {
            rt.frame(1.0 / 60.0);
            rt.find("pc-PC-09").unwrap().1
        }).collect();
        let to = *path.last().unwrap();
        assert!((to - from).abs() > 20.0, "{from} {to}");
        let between = path.iter().filter(|y| (**y - from).abs() > 1.0 && (**y - to).abs() > 1.0).count();
        assert!(between >= 5, "{path:?}");
    }

    /// The smallest window still shows every command.
    #[test]
    fn the_commands_fit_into_the_smallest_window() {
        let env = Env { system_dark: true, scale: 1.0 };
        for on_air in [false, true] {
            let mut state = AppState::sample_lab();
            state.toggle_lock();
            if on_air {
                state.broadcast_primary();
                state.broadcast_frozen = true;
            }
            let mut rt = Runtime::new(state, view, (1080.0, 600.0), env);
            settle(&mut rt);
            let (power, _) = rt.find("act-power").unwrap();
            let (wan, _) = rt.find("act-wan").unwrap();
            let (sound, _) = rt.find("act-sound").unwrap();
            assert!(wan - power > 60.0, "{power} {wan}");
            assert!(sound < 1080.0 - 8.0 - 30.0, "{sound}");
        }
    }

    /// One turn of the mouse wheel. `Runtime::wheel` would scroll and leave the handlers out.
    fn turn_wheel(rt: &mut Runtime<AppState>, (x, y): (f32, f32), dy: f32, ctrl: bool) {
        let mut ev = rune::WheelEvent::new(0.0, dy).at(x, y);
        ev.mods.ctrl = ctrl;
        rt.wheel_event(ev);
        settle(rt);
    }

    #[test]
    fn the_wheel_sets_the_size_with_ctrl_or_over_the_slider() {
        let mut rt = headless_rt();
        settle(&mut rt);
        let on_card = rt.find("pc-PC-02").unwrap();
        let slider = rt.find("card-size").unwrap();
        turn_wheel(&mut rt, on_card, 40.0, false);
        assert_eq!(rt.state.prefs.columns, 0, "the wheel alone scrolls");
        turn_wheel(&mut rt, on_card, 40.0, true);
        let first = rt.state.prefs.columns;
        assert!(first > 0);
        turn_wheel(&mut rt, slider, 40.0, false);
        assert_eq!(rt.state.prefs.columns, first - 1);
        turn_wheel(&mut rt, slider, 15.0, false);
        assert_eq!(rt.state.prefs.columns, first - 1, "a part of a notch is not a step yet");
        turn_wheel(&mut rt, slider, 25.0, false);
        assert_eq!(rt.state.prefs.columns, first - 2, "its rest is");
        for _ in 0..12 {
            turn_wheel(&mut rt, on_card, 40.0, true);
        }
        assert_eq!(rt.state.prefs.columns, 1, "stops at the largest");
        turn_wheel(&mut rt, slider, -40.0, false);
        assert_eq!(rt.state.prefs.columns, 2);
    }

    /// Windows can scroll one line for a notch or ten: it is one step of the size either way. A
    /// small class has steps in both directions too.
    #[test]
    fn a_notch_over_the_slider_is_one_step_for_a_few_pcs_as_well() {
        for (pcs, points) in [(1, 13.0), (2, 40.0), (3, 133.0)] {
            let mut rt = headless_rt();
            rt.state.pcs.truncate(pcs);
            settle(&mut rt);
            let notch = |rt: &mut Runtime<AppState>, up: f32| {
                let (x, y) = rt.find("card-size").unwrap();
                rt.wheel_event(rune::WheelEvent::new(0.0, up * points).at(x, y).ticks(Some(up)));
                settle(rt);
                rt.state.prefs.columns
            };
            let first = notch(&mut rt, -1.0);
            assert!(first > 0, "{pcs} PCs can be made smaller");
            assert_eq!(notch(&mut rt, -1.0), first + 1);
            assert_eq!(notch(&mut rt, 1.0), first);
        }
    }

    /// The mouse stays, the cards move away under it: the one it pointed at is still followed.
    #[test]
    fn the_card_under_the_mouse_stays_there_while_the_size_changes() {
        let mut rt = headless_rt();
        settle(&mut rt);
        let mouse = rt.find("pc-PC-08").unwrap();
        for dy in [40.0, 40.0, 40.0, -40.0, -40.0] {
            turn_wheel(&mut rt, mouse, dy, true);
            assert_eq!(rt.state.size_anchor.as_ref().map(|a| a.host_id.as_str()), Some("PC-08"));
            let [w, h] = rt.state.cards_area.get();
            let card_h = monitor::Grid::of(&rt.state, monitor::Area { w, h }).card_w * 9.0 / 16.0 + 28.0;
            let (_, y) = rt.find("pc-PC-08").unwrap();
            assert!((y - mouse.1).abs() <= card_h / 2.0 + 1.0, "{y} {card_h} {mouse:?}");
        }
    }

    #[test]
    fn a_pc_shown_large_comes_back_to_the_same_place() {
        let mut rt = headless_rt();
        rt.state.prefs.columns = 2;
        settle(&mut rt);
        let page = rt.find("page-Monitor").unwrap();
        turn_wheel(&mut rt, page, -400.0, false);
        let at = rt.state.cards_scroll.get()[0];
        assert!(at > 100.0, "{at}");
        rt.state.open_zoom("PC-05");
        settle(&mut rt);
        assert!(rt.find("zoom-bar").is_some() && rt.find("card-size").is_none());
        click(&mut rt, "zoom-next");
        assert_eq!(rt.state.zoom.as_deref(), Some("PC-06"));
        click(&mut rt, "zoom-close");
        settle(&mut rt);
        assert!(rt.state.zoom.is_none());
        assert!((rt.state.cards_scroll.get()[0] - at).abs() < 1.0, "{at} {:?}", rt.state.cards_scroll.get());
    }

    #[test]
    fn the_edge_of_the_side_menu_sets_its_width() {
        let mut rt = headless_rt();
        settle(&mut rt);
        rt.pointer_down(248.0, 400.0);
        rt.pointer_move(320.0, 400.0);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(320.0, 400.0);
        settle(&mut rt);
        assert_eq!(rt.state.prefs.menu_width, 320);
        click(&mut rt, "act-side-menu");
        settle(&mut rt);
        assert!(rt.find("side-menu").is_none() && rt.find("menu-edge").is_none());
    }

    #[test]
    fn the_list_sorts_and_switches_one_pc() {
        let mut rt = headless_rt();
        click(&mut rt, "mode-list");
        settle(&mut rt);
        click(&mut rt, "sort-Freeze");
        let first = |s: &AppState| s.pcs[s.filtered_indices()[0]].id.clone();
        assert_eq!(first(&rt.state), "PC-04", "those that need a look come first");
        click(&mut rt, "sort-Name");
        click(&mut rt, "sort-Name");
        assert_eq!(first(&rt.state), "PC-15");
        click(&mut rt, "sort-Name");
        settle(&mut rt);
        let before = rt.state.pcs[1].wan_blocked;
        click(&mut rt, "row-sw-0-PC-02");
        assert!(rt.state.pcs.iter().all(|p| (p.wan_blocked != before) == (p.id == "PC-02")));
        assert!(rt.state.zoom.is_none(), "a switch in the row does not open the PC");
        assert!(rt.find("row-sw-0-PC-09").is_none(), "nothing to switch at a PC that is off");
    }

    #[test]
    fn lock_and_broadcast_controls_update_state() {
        let mut rt = headless_rt();
        let locked = |s: &AppState| s.pcs.iter().filter(|p| p.status == PcStatus::Locked).count();
        assert!(rt.state.selected_ids.is_empty(), "nobody chosen: commands go to the whole class");
        click(&mut rt, "act-lock");
        assert_eq!(locked(&rt.state), 14);
        assert_eq!(rt.state.pcs[8].status, PcStatus::Offline);
        click(&mut rt, "act-lock");
        assert_eq!(locked(&rt.state), 0);
        open_broadcast_menu(&mut rt);
        assert!(!rt.state.broadcast_active);
        click(&mut rt, "bcast-primary");
        assert!(rt.state.broadcast_active);
        assert!(rt.state.menu.is_none());
        assert!(rt.find("broadcast-banner").is_some());
        settle(&mut rt);
        click(&mut rt, "act-broadcast");
        assert!(!rt.state.broadcast_active);
    }

    fn open_broadcast_menu(rt: &mut Runtime<AppState>) {
        click(rt, "act-broadcast-more");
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
        click(&mut rt, "act-broadcast");
        assert!(rt.state.broadcast_active, "the button itself shows the main screen");
        settle(&mut rt);
        click(&mut rt, "act-broadcast");
        rt.frame(2.0 / 60.0);
        assert!(!rt.state.broadcast_active);
        assert!(rt.state.menu.is_none());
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
    fn refreezing_asks_first_because_the_pcs_restart() {
        let mut rt = headless_rt();
        click(&mut rt, "filter-Problem");
        settle(&mut rt);
        click(&mut rt, "act-refreeze-all");
        rt.frame(2.0 / 60.0);
        assert_eq!(rt.state.alarm_ids(), ["PC-04", "PC-13"]);
        click(&mut rt, "btn-power-confirm");
        assert!(rt.state.alarm_ids().is_empty());
    }

    #[test]
    fn homework_is_not_deleted_and_no_pc_restarts_without_asking() {
        let mut rt = headless_rt();
        rt.state.open_settings_tab(SettingsTab::Freeze);
        rt.invalidate();
        rt.frame(1.0);
        for (key, action) in [("frz-clr-PC-01", "folder_clear"), ("frz-off-PC-01", "freeze_off")] {
            let done = |s: &AppState| s.audit.recent(50).iter().filter(|e| e.action == action).count();
            let before = done(&rt.state);
            rt.click(key);
            assert_eq!(done(&rt.state), before, "{key} asks first");
            rt.click("btn-power-cancel");
            assert_eq!(done(&rt.state), before);
            rt.click(key);
            rt.click("btn-power-confirm");
            assert_eq!(done(&rt.state), before + 1);
            assert!(rt.state.settings_open);
        }
    }

    #[test]
    fn mcp_approval_refreezes_and_clears_banners() {
        let mut rt = headless_rt();
        settle(&mut rt);
        click(&mut rt, "mcp-approve");
        settle(&mut rt);
        assert!(rt.state.mcp_pending_approval.is_none());
        assert!(rt.state.alarm_ids().is_empty());
        assert!(rt.find("filter-Problem").is_none());
    }

    #[test]
    fn restrictions_files_enroll_and_settings_modal_work_headlessly() {
        let mut rt = headless_rt();
        click(&mut rt, "act-files");
        assert!(rt.state.files_modal_open);
        assert!(rt.find("files-page").is_some());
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
        rt.click("fm-by-pc");
        assert!(!rt.state.files.by_student_folder);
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

        // Ayarlar ana panelde açılır; her açılışta Genel sekmesiyle başlar.
        click(&mut rt, "nav-Settings");
        assert!(rt.state.settings_open);
        assert_eq!(rt.state.settings_tab, SettingsTab::General);
        assert!(rt.find("settings-page").is_some());

        click(&mut rt, "st-tab-Restrictions");
        assert_eq!(rt.state.settings_tab, SettingsTab::Restrictions);
        let before = rt.state.blocked_sites.len();
        click(&mut rt, "del-site-0");
        assert_eq!(rt.state.blocked_sites.len(), before - 1);

        click(&mut rt, "st-tab-Enroll");
        assert_eq!(rt.state.settings_tab, SettingsTab::Enroll);
        click(&mut rt, "btn-toggle-enroll");
        assert!(!rt.state.enroll_open);
        rt.state.uninstall_code =
            Some(("PC-05".into(), "0000-0000".into(), std::time::Instant::now() + std::time::Duration::from_secs(60)));
        rt.invalidate();
        rt.frame(5.0);
        assert!(rt.find("uninstall-code").is_some(), "stays on screen until it runs out");

        click(&mut rt, "btn-close-settings");
        assert!(!rt.state.settings_open);
        assert!(rt.find("settings-page").is_none());
        click(&mut rt, "nav-Settings");
        assert_eq!(rt.state.settings_tab, SettingsTab::General, "not the page that was open last");
    }

    /// A narrow column in the middle, in the smallest window without losing anything.
    #[test]
    fn the_settings_stand_in_the_middle_of_the_panel() {
        let env = Env { system_dark: true, scale: 1.0 };
        for (w, h) in [(1080.0, 600.0), (1280.0, 760.0), (1920.0, 1040.0)] {
            let mut state = AppState::sample_lab();
            state.open_settings_tab(SettingsTab::General);
            let mut rt = Runtime::new(state, view, (w, h), env);
            settle(&mut rt);
            let (nav, _) = rt.find("settings-nav").unwrap();
            let (switch, _) = rt.find("sw-unlock-disc").unwrap();
            let middle = (rt.state.menu_width(w) + w - PANEL_MARGIN) / 2.0;
            let (left, right) = (middle - (nav - 95.0), switch - middle);
            assert!((left - right).abs() < 60.0 && right < 440.0, "{w}: {left} {right}");
        }
    }

    /// The token is longer than its field: it scrolls there and pushes nothing out of the card.
    #[test]
    fn a_shown_token_leaves_its_buttons_where_they_are() {
        let mut state = AppState::sample_lab();
        state.open_settings_tab(SettingsTab::Mcp);
        state.mcp_token = "0123456789abcdef".repeat(4);
        state.mcp_token_edit = rune::TextEdit::new(&state.mcp_token);
        let env = Env { system_dark: true, scale: 1.0 };
        let mut rt = Runtime::new(state, view, (1280.0, 760.0), env);
        settle(&mut rt);
        let hidden = rt.find("btn-mcp-tok-regen").unwrap();
        rt.state.mcp_token_visible = true;
        settle(&mut rt);
        let shown = rt.find("btn-mcp-tok-regen").unwrap();
        assert!((hidden.0 - shown.0).abs() < 1.0, "{hidden:?} {shown:?}");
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

    #[test]
    fn a_running_send_can_be_stopped() {
        let mut state = AppState::sample_lab();
        state.show_running_send();
        let env = Env { system_dark: true, scale: 1.0 };
        let mut rt = Runtime::new(state, view, (1280.0, 760.0), env);
        rt.frame(0.0);
        assert!(rt.find("fm-stop").is_some() && rt.find("fm-retry").is_none());
        rt.state.set_files_mode(file_manager::Mode::Collect);
        rt.invalidate();
        rt.frame(1.0);
        assert!(rt.find("fm-stop").is_none(), "collecting is another job");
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
        let before = rt.state.count_of(FilterKind::Problem);
        rt.state.open_tool(class::Tool::Info("PC-01".into()));
        settle(&mut rt);
        click(&mut rt, "pc-problem-seen");
        settle(&mut rt);
        assert!(rt.find("pc-problem").is_none(), "a seen error does not come back");
        assert_eq!(rt.state.count_of(FilterKind::Problem), before - 1);
    }

    #[test]
    fn remote_control_controls_and_stalled_banner_render_cleanly() {
        let mut rt = headless_rt();
        rt.state.open_zoom("PC-01");
        // Handler dışı durum değişikliği görünümü ancak invalidate() ile yeniden kurar.
        rt.invalidate();
        rt.frame(0.0);
        // Removed toolbar button must stay absent; double-click launches Control directly.
        assert!(rt.find("act-remote-control").is_none());

        rt.state.start_remote_for("PC-01", true);
        rt.invalidate();
        rt.frame(0.0);
        // The strip fades in: at opacity 0, before any time has passed, it takes no press.
        rt.frame(1.0);
        assert_eq!(rt.state.remote_sessions.len(), 1);
        assert!(rt.state.remote_sessions[0].control);
        assert!(rt.find("remote-banner-PC-01").is_none());
        assert!(rt.find("remote-toggle-PC-01").is_none());

        // Stalled state keeps banner visible with Stop button
        rt.state.remote_sessions[0].stalled = true;
        rt.invalidate();
        rt.frame(0.0);
        // The longer text moves the strips beside it; until they rest one may lie over the button.
        rt.frame(1.0);
        assert!(rt.find("remote-banner-PC-01").is_some());

        // Stop removes session and banner
        click(&mut rt, "remote-stop-PC-01");
        assert!(rt.state.remote_sessions.is_empty());
        assert!(rt.find("remote-banner-PC-01").is_none());
    }

    #[test]
    fn multi_select_locks_and_broadcasts_only_chosen_pcs() {
        let mut rt = headless_rt();
        let chosen = |s: &AppState| s.selected_ids.iter().cloned().collect::<Vec<_>>();

        // A plain click only chooses; the box in the corner adds to what is chosen.
        click(&mut rt, "pc-PC-01");
        assert!(rt.state.zoom.is_none());
        assert_eq!(chosen(&rt.state), ["PC-01"]);
        settle(&mut rt);
        click(&mut rt, "pc-PC-02");
        assert_eq!(chosen(&rt.state), ["PC-02"]);
        settle(&mut rt);
        click(&mut rt, "sel-PC-01");
        click(&mut rt, "sel-PC-04");
        assert_eq!(chosen(&rt.state), ["PC-01", "PC-02", "PC-04"]);
        click(&mut rt, "mode-list");
        settle(&mut rt);
        click(&mut rt, "sel-PC-02");
        assert_eq!(chosen(&rt.state), ["PC-01", "PC-04"]);
        click(&mut rt, "mode-grid");
        settle(&mut rt);

        click(&mut rt, "act-lock");
        assert_eq!(rt.state.pcs[0].status, PcStatus::Locked);
        assert_eq!(rt.state.pcs[3].status, PcStatus::Locked);
        assert_eq!(rt.state.pcs[1].status, PcStatus::Online);

        open_broadcast_menu(&mut rt);
        click(&mut rt, "bcast-primary");
        assert!(rt.state.broadcast_active);
        assert_eq!(rt.state.broadcast_targets, vec!["PC-01".to_owned(), "PC-04".to_owned()]);

        settle(&mut rt);
        click(&mut rt, "act-select-none");
        assert!(rt.state.selected_ids.is_empty());
        click(&mut rt, "mode-list");
        settle(&mut rt);
        click(&mut rt, "act-select-all");
        assert_eq!(rt.state.selected_ids.len(), 14);
        assert!(!rt.state.is_selected("PC-09"), "only those that are on");
        click(&mut rt, "act-select-all");
        assert!(rt.state.selected_ids.is_empty());
    }

    #[test]
    fn network_buttons_follow_the_selection() {
        let mut rt = headless_rt();
        rt.state.toggle_select_pc("PC-03".into());
        settle(&mut rt);
        click(&mut rt, "act-wan");
        assert!(rt.state.pcs.iter().all(|p| p.wan_blocked == (p.id == "PC-03")));
        click(&mut rt, "act-wan");
        assert!(rt.state.pcs.iter().all(|p| !p.wan_blocked));
    }

    #[test]
    fn a_small_window_opens_from_the_command_bar() {
        let mut rt = headless_rt();
        click(&mut rt, "act-msg-modal");
        rt.frame(1.0);
        assert!(rt.find("inp-message").is_some());
    }

    #[test]
    fn a_dragged_pc_keeps_its_new_place_in_the_room() {
        let mut rt = headless_rt();
        rt.state.set_view(MonitorLayout::Room);
        settle(&mut rt);
        click(&mut rt, "room-edit");
        settle(&mut rt);
        let before = rt.state.room_plan();
        let (x, y) = rt.find("pc-PC-01").unwrap();
        let (x2, _) = rt.find("pc-PC-02").unwrap();
        rt.pointer_down(x, y);
        rt.pointer_move(x2, y);
        rt.frame(1.0 / 60.0);
        rt.pointer_up(x2, y);
        rt.frame(2.0 / 60.0);
        let after = rt.state.room_plan();
        assert_eq!(after["PC-01"], before["PC-02"]);
        assert_eq!(after["PC-02"], before["PC-01"], "two PCs never share a place");
        click(&mut rt, "room-done");
        assert!(!rt.state.room_edit);
        assert_eq!(rt.state.room_plan(), after);
    }

    #[test]
    fn a_new_lab_gets_its_name_before_the_first_steps() {
        let mut state = AppState::sample_lab();
        state.forget_lab();
        state.loaded = false;
        let mut rt = Runtime::new(state, view, (1280.0, 760.0), Env { system_dark: false, scale: 1.0 });
        rt.frame(0.0);
        assert!(rt.find("first-steps").is_none(), "the saved PCs may still arrive");
        rt.state.loaded = true;
        rt.invalidate();
        rt.frame(1.0);
        click(&mut rt, "btn-first-lab");
        assert!(rt.state.lab_unnamed() && !rt.state.enroll_open, "no code without a name");
        rt.state.new_lab_edit = rune::TextEdit::new(" Bilgisayar Laboratuvarı 1 ");
        rt.invalidate();
        rt.frame(2.0);
        click(&mut rt, "btn-first-lab");
        assert_eq!(rt.state.lab_name, "Bilgisayar Laboratuvarı 1");
        assert!(rt.state.prefs.lab_named && rt.state.enroll_open);
        assert!(rt.find("first-steps").is_some());
        assert!(rt.find("btn-first-lab").is_none());
        click(&mut rt, "act-lock");
        assert!(rt.state.status_banner.as_ref().is_some_and(|b| b.contains("kaydedin")));
    }

    /// The main screen of a new lab, behind the settings, asks for the name too.
    #[test]
    fn the_name_field_in_the_settings_of_a_new_lab_takes_the_focus() {
        let mut state = AppState::sample_lab();
        state.forget_lab();
        state.open_settings_tab(SettingsTab::Enroll);
        let mut rt = Runtime::new(state, view, (1280.0, 760.0), Env { system_dark: false, scale: 1.0 });
        rt.frame(0.0);
        rt.frame(1.0);
        click(&mut rt, "inp-enroll-lab");
        rt.frame(2.0);
        assert!(rt.state.lab_edit.focused);
        rt.state.lab_edit = rune::TextEdit::new("Zemin Kat");
        rt.invalidate();
        rt.frame(3.0);
        click(&mut rt, "btn-enroll-lab");
        assert_eq!(rt.state.lab_name, "Zemin Kat");
        assert!(rt.find("btn-toggle-enroll").is_some(), "the code comes in its place");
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
        let pick = |rt: &mut Runtime<AppState>, item: &str| {
            click(rt, "act-power");
            rt.frame(1.0);
            click(rt, item);
        };
        pick(&mut rt, "act-shutdown");
        assert!(rt.state.menu.is_none());
        assert!(rt.find("power-confirm-modal-dialog").is_some());
        assert_eq!(rt.state.pending_power_confirm.as_ref().unwrap().targets.len(), 14, "PC-09 is off");
        let audit_before = rt.state.audit.recent(50).len();
        rt.click("btn-power-cancel");
        assert!(rt.state.pending_power_confirm.is_none());
        assert_eq!(rt.state.audit.recent(50).len(), audit_before);

        pick(&mut rt, "act-reboot");
        rt.click("btn-power-confirm");
        assert!(rt.state.pending_power_confirm.is_none());
        assert_eq!(rt.state.audit.recent(50).len(), audit_before + 1);

        rt.state.select_only_pc("PC-09".into());
        rt.invalidate();
        rt.frame(2.0);
        pick(&mut rt, "act-wake");
        rt.click("btn-power-confirm");
        assert!(rt.state.pending_power_confirm.is_none());
        assert_eq!(rt.state.pcs[8].status, PcStatus::Online);
    }
}
