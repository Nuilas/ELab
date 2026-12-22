// SPDX-License-Identifier: GPL-3.0-or-later
//! Lesson tools in the student's own session and with the student's own rights: open a page, start
//! a program, close windows, mute the sound.

use super::*;
use crate::state::LessonTool;
use elab_proto::validate::{validate_lesson_url, validate_program};
use windows::Win32::Foundation::BOOL;
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eConsole, eRender};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GetClassNameW, GetWindow, GetWindowLongPtrW, GetWindowTextLengthW,
};

/// Runs a tool and reports what became of it. The service checked the values, but the pipe is not
/// the place to trust them (OWASP A03).
pub(super) fn run_lesson_tool(tool: &LessonTool) -> Result<String, String> {
    match tool {
        LessonTool::OpenUrl { url } => {
            let url = validate_lesson_url(url).map_err(|_| "web adresi geçersiz")?;
            if shell_open(&url) { Ok("sayfa açıldı".into()) } else { Err("tarayıcı açılamadı".into()) }
        }
        LessonTool::OpenApp { program } => {
            let program = validate_program(program).map_err(|_| "program adı geçersiz")?;
            if shell_open(&program) || start_menu_entry(&program).is_some_and(|link| shell_open(&link.to_string_lossy())) {
                Ok("program açıldı".into())
            } else {
                Err(format!("program bulunamadı: {program}"))
            }
        }
        LessonTool::CloseApps => Ok(match close_open_windows() {
            0 => "açık pencere yok".into(),
            n => format!("{n} pencereye kapanması söylendi"),
        }),
        LessonTool::Mute { on } => set_mute(*on).map(|()| if *on { "ses kapatıldı" } else { "ses açıldı" }.into()),
    }
}

/// Opens a page or starts a program like a double click would, never with arguments.
pub(super) fn shell_open(target: &str) -> bool {
    let (verb, target) = (wide("open"), wide(target));
    let _com = ComApartment::enter();
    let code = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    code.0 as isize > 32
}

struct ComApartment(bool);

impl ComApartment {
    fn enter() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

/// Start menu entry with exactly this name: most programs are known by it and not by their file
/// name ("Scratch 3", "Word").
fn start_menu_entry(program: &str) -> Option<PathBuf> {
    let wanted = program.strip_suffix(".exe").unwrap_or(program).to_lowercase();
    ["ProgramData", "APPDATA"]
        .into_iter()
        .filter_map(std::env::var_os)
        .find_map(|base| find_shortcut(&Path::new(&base).join(r"Microsoft\Windows\Start Menu\Programs"), &wanted, 4))
}

fn find_shortcut(dir: &Path, wanted: &str, depth: usize) -> Option<PathBuf> {
    let mut folders = Vec::new();
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => folders.push(path),
            Ok(kind) if kind.is_file() => {
                let is_link = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
                if is_link && path.file_stem().is_some_and(|stem| stem.to_string_lossy().to_lowercase() == wanted) {
                    return Some(path);
                }
            }
            _ => {}
        }
    }
    let deeper = depth.checked_sub(1)?;
    folders.iter().find_map(|folder| find_shortcut(folder, wanted, deeper))
}

/// Parts of the Windows shell that look like windows but are not programs of the student.
const SHELL_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "Windows.UI.Core.CoreWindow",
];

fn close_open_windows() -> usize {
    unsafe extern "system" fn visit(hwnd: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the vector below; EnumWindows calls back before it returns.
        let found = unsafe { &mut *(found.0 as *mut Vec<isize>) };
        if unsafe { is_program_window(hwnd) } {
            found.push(hwnd.0 as isize);
        }
        true.into()
    }
    let mut found: Vec<isize> = Vec::new();
    let _ = unsafe { EnumWindows(Some(visit), LPARAM(&raw mut found as isize)) };
    found
        .into_iter()
        .filter(|hwnd| unsafe { PostMessageW(Some(HWND(*hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok())
        .count()
}

unsafe fn is_program_window(hwnd: HWND) -> bool {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == std::process::id()
            || !IsWindowVisible(hwnd).as_bool()
            || GetWindowTextLengthW(hwnd) == 0
            || GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.is_invalid())
            || GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0
        {
            return false;
        }
        // Store apps leave invisible ("cloaked") windows behind that still count as visible.
        let mut cloaked = 0u32;
        let size = std::mem::size_of::<u32>() as u32;
        if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size).is_ok() && cloaked != 0 {
            return false;
        }
        let mut class = [0u16; 128];
        let len = usize::try_from(GetClassNameW(hwnd, &mut class)).unwrap_or(0);
        let class = String::from_utf16_lossy(&class[..len.min(class.len())]);
        !SHELL_CLASSES.contains(&class.as_str())
    }
}

fn set_mute(on: bool) -> Result<(), String> {
    let _com = ComApartment::enter();
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|e| format!("ses aygıtı okunamadı: {e}"))?;
        let speaker = devices.GetDefaultAudioEndpoint(eRender, eConsole).map_err(|_| "ses aygıtı yok")?;
        let volume: IAudioEndpointVolume =
            speaker.Activate(CLSCTX_ALL, None).map_err(|e| format!("ses aygıtı açılamadı: {e}"))?;
        volume.SetMute(on, std::ptr::null()).map_err(|e| format!("ses değiştirilemedi: {e}"))
    }
}
