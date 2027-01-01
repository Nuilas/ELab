// SPDX-License-Identifier: GPL-3.0-or-later
//! Win32 implementation behind the safe wrappers in `crate::win`. Shared imports, constants and
//! window/remote state live here; each submodule covers one Windows subsystem.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawSocket, FromRawHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use elab_proto::messages::{PowerKind, RemoteInputMsg};
use elab_proto::remote::{RemoteCursor, validate_input};
use elab_proto::validate::is_safe_message_url;
use windows::Win32::Foundation::{
    COLORREF, CloseHandle, ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, ERROR_NO_TOKEN,
    ERROR_NOT_FOUND, ERROR_PIPE_CONNECTED, FILETIME, HANDLE, HLOCAL, HWND, INVALID_HANDLE_VALUE,
    LPARAM, LRESULT, LUID, LocalFree, POINT, RECT, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, COLOR_BTNFACE,
    CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush,
    DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW,
    EndPaint, FillRect, GetDC, HALFTONE, HBITMAP, HBRUSH, HDC, HGDIOBJ, InvalidateRect,
    PAINTSTRUCT, ReleaseDC, SRCCOPY, SelectObject, SetBkMode, SetBrushOrgEx, SetStretchBltMode,
    SetTextColor, StretchBlt, StretchDIBits, TRANSPARENT,
};
use windows::Win32::Networking::WinSock::{SOCKET, SOL_SOCKET, SO_RCVBUF, setsockopt};
use windows::Win32::NetworkManagement::WindowsFilteringPlatform::{
    FWP_ACTION_BLOCK, FWP_ACTION_PERMIT, FWP_MATCH_EQUAL, FWP_UINT8, FWP_UINT16,
    FWP_V4_ADDR_AND_MASK, FWP_V4_ADDR_MASK, FWP_V6_ADDR_AND_MASK, FWP_V6_ADDR_MASK,
    FWP_VALUE0, FWP_VALUE0_0, FWPM_CONDITION_IP_REMOTE_ADDRESS, FWPM_CONDITION_IP_REMOTE_PORT,
    FWPM_DISPLAY_DATA0, FWPM_FILTER_CONDITION0, FWPM_FILTER_ENUM_TEMPLATE0, FWPM_FILTER0,
    FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6, FWPM_PROVIDER0,
    FWPM_SUBLAYER0, FwpmEngineClose0, FwpmEngineOpen0, FwpmFilterAdd0,
    FwpmFilterCreateEnumHandle0, FwpmFilterDeleteById0, FwpmFilterDestroyEnumHandle0,
    FwpmFilterEnum0, FwpmFreeMemory0, FwpmProviderAdd0, FwpmProviderDeleteByKey0,
    FwpmSubLayerAdd0, FwpmSubLayerDeleteByKey0, FwpmSubLayerGetByKey0, FwpmTransactionAbort0,
    FwpmTransactionBegin0, FwpmTransactionCommit0,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_KERNEL_OBJECT,
    SetSecurityInfo,
};
use windows::Win32::Security::{
    ACL, AdjustTokenPrivileges, DACL_SECURITY_INFORMATION, DuplicateTokenEx,
    GetSecurityDescriptorDacl, GetTokenInformation, IsWellKnownSid, LookupPrivilegeValueW,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME, SecurityImpersonation, SetTokenInformation,
    TOKEN_ADJUST_PRIVILEGES, TOKEN_ALL_ACCESS, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER,
    TokenPrimary, TokenSessionId, TokenUser, WinLocalSystemSid,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND,
};
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, RRF_RT_REG_DWORD, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
    RegGetValueW, RegSetValueExW,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    GetNamedPipeServerProcessId, GetNamedPipeServerSessionId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::RemoteDesktop::{
    WTSGetActiveConsoleSessionId,
    WTSQueryUserToken,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_ACCESS_FLAGS, GetUserObjectInformationW, OpenInputDesktop,
    SetThreadDesktop, UOI_NAME,
};
use windows::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    RegisterServiceCtrlHandlerExW, SC_MANAGER_CONNECT, SERVICE_ACCEPT_SHUTDOWN,
    SERVICE_ACCEPT_STOP, SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN,
    SERVICE_CONTROL_STOP, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START_PENDING,
    SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING, SERVICE_STOPPED,
    SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
    StartServiceCtrlDispatcherW,
};
use windows::Win32::System::Shutdown::{
    InitiateShutdownW, SHUTDOWN_FORCE_OTHERS, SHUTDOWN_FORCE_SELF, SHUTDOWN_POWEROFF,
    SHUTDOWN_REASON, SHUTDOWN_RESTART,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateEventW,
    CreateProcessAsUserW, GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
    PROCESS_INFORMATION, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW, ResumeThread, STARTF_USESHOWWINDOW, STARTUPINFOW, SetEvent,
    TerminateProcess, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS,
    KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MOUSE_EVENT_FLAGS,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    SendInput, SetFocus, VIRTUAL_KEY, VK_ESCAPE, VK_F4, VK_F7, VK_LWIN, VK_RWIN, VK_TAB,
};
use windows::Win32::UI::Shell::{GetUserProfileDirectoryW, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{
    BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW, CallNextHookEx, CreateWindowExW,
    DefWindowProcW, DispatchMessageW, ES_AUTOHSCROLL, ES_PASSWORD, GetClientRect, GetCursorPos,
    GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowTextW,
    GetWindowThreadProcessId, HICON, HMENU, HWND_TOPMOST, ICON_BIG, ICON_SMALL, IDC_ARROW,
    IMAGE_ICON, IsDialogMessageW, IsWindowVisible, KBDLLHOOKSTRUCT, KillTimer,
    LLMHF_INJECTED, LR_DEFAULTCOLOR, LoadCursorW, LoadImageW, LWA_ALPHA, MSG,
    MSLLHOOKSTRUCT, PostMessageW,
    RegisterClassW, SendMessageW, SM_CXICON, SM_CXSMICON, SM_CXVIRTUALSCREEN, SM_CYICON,
    SM_CYSMICON, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_HIDE, SW_SHOW,
    SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetCursor,
    SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowPos, SetWindowTextW,
    SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_APP, WM_CLOSE, WM_COMMAND, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_PAINT,
    WM_SETCURSOR, WM_SETICON, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSW, WS_BORDER,
    WS_CAPTION, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
};
use windows::core::{GUID, PCWSTR, PWSTR};

use crate::h264_dec::{
    D3D11Presenter, DxgiCaptureOutcome, DxgiRemoteCapturer, MfH264Decoder, MfH264Encoder,
};
use crate::remote::{
    EncodedRemoteChunk, PreviousPicture, REMOTE_CALM_TILES, RemoteStep, RemoteTileEncoder,
    StillTracker, clamp_remote_dimensions, scale_cursor_to_remote,
};
use crate::state::{PipeCommand, PipeReply};
use crate::win::{
    ELAB_INPUT_TAG, HELD_CTRL, HELD_SHIFT, RemoteTilesReply, SECURE_CMD_PIPE, SECURE_REP_PIPE,
    ShowFrameBuffer, UI_CMD_PIPE, UI_REP_PIPE, UiPipeHandle, injected_key_allowed, letterbox_rect,
    parse_ipv4_cidr, pipe_arg, pipe_path, track_modifiers, verify_pipe_client_pid,
};

mod capture;
mod lesson;
mod paint;
mod pipe_codec;
mod service;
mod student_ui;
mod supervisor;
mod system;
mod ui_helper;
mod wfp;
mod wnd_procs;

pub use capture::*;
pub(in crate::win) use pipe_codec::*;
pub use service::*;
pub use supervisor::*;
pub use system::*;
pub use ui_helper::*;
pub use wfp::*;
use wnd_procs::*;

const PROVIDER_GUID: GUID = GUID::from_u128(0x7f8b3c10_4b2a_4e9d_9f41_8a1c6e0d2026);
const SUBLAYER_GUID: GUID = GUID::from_u128(0x9a2d5e31_6c4b_4a8e_b722_3d5f1c9a2026);
const RPC_C_AUTHN_WINNT: u32 = 10;

const WM_APP_LOCK_SHOW: u32 = WM_APP + 1;
const WM_APP_LOCK_HIDE: u32 = WM_APP + 2;
const WM_APP_KVKK_UPDATE: u32 = WM_APP + 3;
const WM_APP_EMERGENCY_OPEN: u32 = WM_APP + 4;
const WM_APP_EMERGENCY_RESULT: u32 = WM_APP + 5;
const WM_APP_SHOW_START: u32 = WM_APP + 6;
const WM_APP_SHOW_REPAINT: u32 = WM_APP + 7;
const WM_APP_SHOW_STOP: u32 = WM_APP + 8;
const WM_APP_SHOW_COMMIT: u32 = WM_APP + 9;
const WM_APP_NOTICE: u32 = WM_APP + 10;

const ID_EDIT_PASS: isize = 201;
const ID_BTN_UNLOCK: isize = 202;
const ID_BTN_UNBLOCK: isize = 203;
const ID_BTN_CANCEL: isize = 204;
const ID_LBL_STATUS: isize = 205;

static LOCK_ACTIVE: AtomicBool = AtomicBool::new(false);
static HELD_MODIFIERS: AtomicU8 = AtomicU8::new(0);
static LOCK_HWND: AtomicIsize = AtomicIsize::new(0);
static KVKK_HWND: AtomicIsize = AtomicIsize::new(0);
static SHOW_HWND: AtomicIsize = AtomicIsize::new(0);
static SHOW_ACTIVE: AtomicBool = AtomicBool::new(false);
static SHOW_WINDOWED: AtomicBool = AtomicBool::new(false);
static SHOW_REPAINT_PENDING: AtomicBool = AtomicBool::new(false);
/// Off-screen staging framebuffer where incoming `ShowTile`s accumulate silently.
static SHOW_STAGING: Mutex<ShowFrameBuffer> = Mutex::new(ShowFrameBuffer {
    width: 0,
    height: 0,
    bgra: Vec::new(),
});
/// An H.264 frame reached `SHOW_FB` after the last tile: `SHOW_STAGING` holds an older picture and
/// must be refreshed before tiles (lossless pass over a still picture) are drawn into it.
static SHOW_STAGING_STALE: AtomicBool = AtomicBool::new(false);
/// Visible front framebuffer swapped atomically from `SHOW_STAGING` on `EndOfFrame` (`ShowCommit`).
static SHOW_FB: Mutex<ShowFrameBuffer> = Mutex::new(ShowFrameBuffer {
    width: 0,
    height: 0,
    bgra: Vec::new(),
});
/// Raw NV12 frame from `MfH264Decoder::decode_nv12`, uploaded straight to D3D11 VideoProcessor
/// without running CPU `nv12_to_bgra`.
struct ShowNv12Buffer {
    width: u16,
    height: u16,
    stride: usize,
    coded_h: usize,
    data: Vec<u8>,
}
static SHOW_NV12: Mutex<ShowNv12Buffer> = Mutex::new(ShowNv12Buffer {
    width: 0,
    height: 0,
    stride: 0,
    coded_h: 0,
    data: Vec::new(),
});
static SHOW_USE_NV12: AtomicBool = AtomicBool::new(false);
static SHOW_NV12_DISABLED: AtomicBool = AtomicBool::new(false);
/// Windows Media Foundation H.264 Low-Latency decoder for teacher screen broadcast.
static SHOW_H264_DEC: Mutex<Option<MfH264Decoder>> = Mutex::new(None);
/// Direct3D 11 VideoProcessor + VSync SwapChain presenter (UI thread only).
static SHOW_D3D11: Mutex<Option<D3D11Presenter>> = Mutex::new(None);
static SHOW_D3D11_DISABLED: AtomicBool = AtomicBool::new(false);
static EMERGENCY_HWND: AtomicIsize = AtomicIsize::new(0);
static EMERGENCY_EDIT_HWND: AtomicIsize = AtomicIsize::new(0);
static EMERGENCY_STATUS_HWND: AtomicIsize = AtomicIsize::new(0);
static LOCK_TEXT: Mutex<String> = Mutex::new(String::new());
static KVKK_TEXT: Mutex<String> = Mutex::new(String::new());
static REMOTE_BANNER_TEXT: Mutex<String> = Mutex::new(String::new());
static REMOTE_ACTIVE: AtomicBool = AtomicBool::new(false);
static REMOTE_CONTROL_ALLOWED: AtomicBool = AtomicBool::new(false);
static REMOTE_MAX_FPS: AtomicU8 = AtomicU8::new(15);
static REMOTE_GEN: AtomicU64 = AtomicU64::new(0);
static REMOTE_FORCE_KEYFRAME: AtomicBool = AtomicBool::new(false);
static REMOTE_THREAD_STARTED: AtomicBool = AtomicBool::new(false);
/// Wakes the capture thread when a remote session starts.
static REMOTE_WAKE_LOCK: Mutex<()> = Mutex::new(());
static REMOTE_WAKE: std::sync::Condvar = std::sync::Condvar::new();
static EMERGENCY_RESULT_STATE: Mutex<(bool, String)> = Mutex::new((false, String::new()));
static HELPER_OUTBOX: Mutex<Vec<PipeReply>> = Mutex::new(Vec::new());
static HELPER_OUTBOX_CV: std::sync::Condvar = std::sync::Condvar::new();
static PREV_CPU_SAMPLE: Mutex<Option<(Instant, u64)>> = Mutex::new(None);

static SERVICE_ENTRY: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
static SERVICE_STOP: AtomicBool = AtomicBool::new(false);
static SERVICE_STOP_EVENT: AtomicIsize = AtomicIsize::new(0);
static SERVICE_STATUS_HANDLE_RAW: AtomicIsize = AtomicIsize::new(0);

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}
