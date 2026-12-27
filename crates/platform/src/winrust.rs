//! WinRust integration layer: lets Smooth replace `topbar.exe` seamlessly under `rs-shell --overlay`
//! without ever modifying WinRust binaries and without relaunching `explorer.exe`.
//!
//! Responsibilities when active:
//! 1. Hidden `"topbar"` sentinel window sized to Smooth's primary bar (`rs-shell`, `reshell`, `rust-explorer --desktop`).
//! 2. `SetTaskmanWindow` + `SPI_SETMINIMIZEDMETRICS(ARW_HIDE)` so minimized windows leave no Win95 stubs.
//! 3. WinRust `rtaskmgr-win32` Speed-page guards on a single low-overhead thread:
//!    - AppX shell blocker (`StartMenuExperienceHost`, `Widgets`, `WidgetService`, `PhoneExperienceHost`)
//!    - Optional standby-list auto-purge (`%ProgramData%\WinRust\autopurge.txt`)
//!    - Optional Game Eco / Calm background throttling (`profile.txt` / `calm.txt`)
//! 4. Safe idle reaper for orphaned `explorer.exe /factory,{...} -Embedding` COM hosts (~78 MB RAM).
//! 5. Redirects for folders (`rust-explorer.exe`), `ms-settings:` (`rust-settings.exe`), `taskmgr.exe`, and `Win+R` / `Win+Arrows`.
use crate::util::{hwnd, id, reg_text};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering::Relaxed};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
use windows::Win32::Security::{
    AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_PRIVILEGES,
};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Registry::{
    RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_NOTIFY,
    REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_CHANGE_NAME,
};
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::*;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static CLEAN_FACTORY: AtomicBool = AtomicBool::new(true);
static REDIRECT_SETTINGS: AtomicBool = AtomicBool::new(true);
static SENTINEL: AtomicIsize = AtomicIsize::new(0);
static BAR_L: AtomicI32 = AtomicI32::new(0);
static BAR_T: AtomicI32 = AtomicI32::new(0);
static BAR_R: AtomicI32 = AtomicI32::new(0);
static BAR_B: AtomicI32 = AtomicI32::new(0);

const WM_SYNC_RECT: u32 = WM_APP + 40;
const TIMER_SWEEP: usize = 1;
const TIMER_FOLLOWUP: usize = 2;
const TIMER_SPEED: usize = 3;

const SHELL_EXES: [&str; 4] = [
    "StartMenuExperienceHost.exe",
    "Widgets.exe",
    "WidgetService.exe",
    "PhoneExperienceHost.exe",
];
const IFEO_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options";

/// Processes never throttled by Game Eco or Calm background throttling.
const KEEP: &[&str] = &[
    "system",
    "registry",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "dwm.exe",
    "audiodg.exe",
    "fontdrvhost.exe",
    "svchost.exe",
    "msmpeng.exe",
    "smooth.exe",
    "topbar.exe",
    "reshell.exe",
    "rs-shell.exe",
    "rust-explorer.exe",
    "rs.exe",
    "rs-launcher.exe",
    "task manager.exe",
    "rtaskmgr-win32.exe",
    "discord.exe",
    "obs64.exe",
    "obs32.exe",
    "streamlabs obs.exe",
    "teamspeak.exe",
    "ts3client_win64.exe",
    "mumble.exe",
];

const KEEP_CALM: &[&str] = &[
    "explorer.exe",
    "rust-explorer.exe",
    "applicationframehost.exe",
    "windowsterminal.exe",
    "openconsole.exe",
    "conhost.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
];

/// Returns `true` when WinRust's `rs-shell --overlay` or `rust-explorer --desktop` is running in this session.
pub fn detected() -> bool {
    unsafe {
        if let Ok(m) = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, w!("Local\\WinRustRsShellOverlay")) {
            let _ = CloseHandle(m);
            return true;
        }
        FindWindowW(w!("Progman"), w!("rs-desktop")).is_ok()
    }
}

pub fn enabled() -> bool {
    ACTIVE.load(Relaxed)
}

pub fn set_enabled(on: bool) {
    ACTIVE.store(on, Relaxed);
}

pub fn set_options(clean_factory: bool, redirect_settings: bool) {
    CLEAN_FACTORY.store(clean_factory, Relaxed);
    REDIRECT_SETTINGS.store(redirect_settings, Relaxed);
}

pub fn bar_rect() -> RECT {
    RECT {
        left: BAR_L.load(Relaxed),
        top: BAR_T.load(Relaxed),
        right: BAR_R.load(Relaxed),
        bottom: BAR_B.load(Relaxed),
    }
}

// ---------------------------------------------------------------------------
// WinRust binary discovery & zero-Explorer redirects
// ---------------------------------------------------------------------------

fn program_files_exe(rel: &str) -> Option<PathBuf> {
    let base = std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let p = base.join(rel);
    p.is_file().then_some(p)
}

pub fn rust_explorer_exe() -> Option<&'static PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| program_files_exe(r"rust-explorer\rust-explorer.exe")).as_ref()
}

pub fn rust_settings_exe() -> Option<&'static PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| program_files_exe(r"rust-settings\rust-settings.exe")).as_ref()
}

pub fn rtaskmgr_exe() -> Option<&'static PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| program_files_exe(r"rtaskmgr\rtaskmgr-win32.exe")).as_ref()
}

pub fn rs_launcher_exe() -> Option<&'static PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| program_files_exe(r"rs-search\rs-launcher.exe")).as_ref()
}

fn program_data_winrust(file: &str) -> PathBuf {
    let base = std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join("WinRust").join(file)
}

/// Only `ms-settings:` URIs that `rust-settings.exe` actually implements; everything else
/// (such as `ms-settings:privacy-location` or `ms-settings:regionlanguage`) goes to Windows Settings.
fn rust_settings_supports(uri: &str) -> bool {
    matches!(
        uri.trim().to_ascii_lowercase().as_str(),
        "ms-settings:"
            | "ms-settings:display"
            | "ms-settings:nightlight"
            | "ms-settings:sound"
            | "ms-settings:personalization"
            | "ms-settings:personalization-background"
            | "ms-settings:colors"
            | "ms-settings:personalization-colors"
            | "ms-settings:themes"
            | "ms-settings:lockscreen"
            | "ms-settings:powersleep"
            | "ms-settings:storagesense"
            | "ms-settings:batterysaver"
            | "ms-settings:network"
            | "ms-settings:network-status"
            | "ms-settings:network-wifi"
            | "ms-settings:network-wifisettings"
            | "ms-settings:network-vpn"
            | "ms-settings:network-proxy"
            | "ms-settings:network-mobilehotspot"
            | "ms-settings:bluetooth"
            | "ms-settings:network-airplanemode"
            | "ms-settings:appsfeatures"
            | "ms-settings:windowsupdate"
            | "ms-settings:about"
            | "ms-settings:shortcuts"
            | "ms-settings:keyboardshortcuts"
    )
}

/// If `target` would wake `explorer.exe` or UWP `SystemSettings.exe`, redirect it to the WinRust binary.
pub fn redirect_open(target: &str) -> Option<(String, String)> {
    if !enabled() {
        return None;
    }
    let t = target.trim();
    if t.eq_ignore_ascii_case("taskmgr.exe") {
        if let Some(exe) = rtaskmgr_exe() {
            return Some((exe.to_string_lossy().into_owned(), String::new()));
        }
    }
    if REDIRECT_SETTINGS.load(Relaxed) && rust_settings_supports(t) {
        if let Some(exe) = rust_settings_exe() {
            return Some((exe.to_string_lossy().into_owned(), t.to_string()));
        }
    }
    if !t.is_empty() && !t.contains("://") && Path::new(t).is_dir() {
        if let Some(exe) = rust_explorer_exe() {
            return Some((exe.to_string_lossy().into_owned(), format!("\"{t}\"")));
        }
    }
    None
}

/// Reveal a file selected in `rust-explorer.exe` instead of spawning `explorer.exe /select`.
pub fn reveal(path: &str) -> bool {
    if !enabled() {
        return false;
    }
    if let Some(exe) = rust_explorer_exe() {
        return crate::util::run(&exe.to_string_lossy(), &format!("/select,\"{path}\""), false);
    }
    false
}

/// Launch WinRust's `rs-launcher.exe` (or Windows Run dialog without Explorer) on `Win+R`.
pub fn open_run() {
    if let Some(exe) = rs_launcher_exe() {
        let _ = crate::util::run(&exe.to_string_lossy(), "", false);
        return;
    }
    // Fallback: shell32 ordinal 61 (`RunFileDlg`) runs in-proc without launching explorer.exe.
    unsafe {
        if let Ok(lib) = windows::Win32::System::LibraryLoader::LoadLibraryW(w!("shell32.dll")) {
            if let Some(f) = GetProcAddress(lib, PCSTR(61 as _)) {
                type RunFileDlg = unsafe extern "system" fn(HWND, HICON, PCWSTR, PCWSTR, PCWSTR, u32);
                let run_dlg: RunFileDlg = std::mem::transmute(f);
                run_dlg(HWND::default(), HICON::default(), PCWSTR::null(), PCWSTR::null(), PCWSTR::null(), 0);
            }
        }
    }
}

/// Direction for `Win+Arrows` window snapping when `explorer.exe` is not running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Snap {
    Left,
    Right,
    Up,
    Down,
}

/// Snap the active foreground window using the monitor's current work area (pure Win32, no Explorer).
pub fn snap_foreground(dir: Snap) {
    unsafe {
        let h = GetForegroundWindow();
        if h.is_invalid() {
            return;
        }
        let mut class = [0u16; 64];
        let n = GetClassNameW(h, &mut class) as usize;
        let cname = String::from_utf16_lossy(&class[..n]);
        if matches!(cname.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "topbar" | "SmoothShow" | "SmoothInput") {
            return;
        }
        let style = WINDOW_STYLE(GetWindowLongW(h, GWL_STYLE) as u32);
        if !style.contains(WS_THICKFRAME) && matches!(dir, Snap::Left | Snap::Right) {
            return;
        }
        match dir {
            Snap::Up => {
                if IsIconic(h).as_bool() {
                    let _ = ShowWindowAsync(h, SW_RESTORE);
                } else {
                    let _ = ShowWindowAsync(h, SW_MAXIMIZE);
                }
            }
            Snap::Down => {
                if IsZoomed(h).as_bool() {
                    let _ = ShowWindowAsync(h, SW_RESTORE);
                } else {
                    let _ = ShowWindowAsync(h, SW_MINIMIZE);
                }
            }
            Snap::Left | Snap::Right => {
                let m = MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
                if !GetMonitorInfoW(m, &mut mi).as_bool() {
                    return;
                }
                if IsZoomed(h).as_bool() || IsIconic(h).as_bool() {
                    let _ = ShowWindow(h, SW_RESTORE);
                }
                let mut wr = RECT::default();
                let mut fb = RECT::default();
                let (mut el, mut et, mut er, mut eb) = (0, 0, 0, 0);
                if GetWindowRect(h, &mut wr).is_ok()
                    && DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut fb as *mut _ as _, size_of::<RECT>() as u32).is_ok()
                {
                    el = (fb.left - wr.left).max(0);
                    et = (fb.top - wr.top).max(0);
                    er = (wr.right - fb.right).max(0);
                    eb = (wr.bottom - fb.bottom).max(0);
                }
                let w = mi.rcWork;
                let half = (w.right - w.left) / 2;
                let (x, width) = if dir == Snap::Left {
                    (w.left - el, half + el + er)
                } else {
                    (w.left + half - el, (w.right - w.left - half) + el + er)
                };
                let y = w.top - et;
                let height = (w.bottom - w.top) + et + eb;
                let _ = SetWindowPos(h, None, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Hidden `"topbar"` sentinel window + Taskman/ARW_HIDE + single guard thread
// ---------------------------------------------------------------------------

fn apply_taskman_and_minimized_metrics(h: HWND) {
    unsafe {
        if let Ok(u32_mod) = GetModuleHandleW(w!("user32.dll")) {
            if let Some(f) = GetProcAddress(u32_mod, s!("SetTaskmanWindow")) {
                type SetTaskman = unsafe extern "system" fn(HWND) -> BOOL;
                let set_taskman: SetTaskman = std::mem::transmute(f);
                let _ = set_taskman(h);
            }
        }
        let mut mm = MINIMIZEDMETRICS {
            cbSize: size_of::<MINIMIZEDMETRICS>() as u32,
            iWidth: 154,
            iHorzGap: 0,
            iVertGap: 0,
            iArrange: MINIMIZEDMETRICS_ARRANGE(ARW_HIDE | ARW_BOTTOMLEFT.0),
        };
        let _ = SystemParametersInfoW(SPI_SETMINIMIZEDMETRICS, mm.cbSize, Some(&mut mm as *mut _ as _), SPIF_SENDCHANGE);
    }
}

/// Update the `"topbar"` sentinel window rectangle so `rust-explorer --desktop` reserves exact margins.
pub fn update_bar_rect(left: i32, top: i32, right: i32, bottom: i32) {
    BAR_L.store(left, Relaxed);
    BAR_T.store(top, Relaxed);
    BAR_R.store(right, Relaxed);
    BAR_B.store(bottom, Relaxed);
    let h = SENTINEL.load(Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(hwnd(h)), WM_SYNC_RECT, WPARAM(0), LPARAM(0));
        }
    }
}

unsafe extern "system" fn sentinel_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_SYNC_RECT => {
                let r = bar_rect();
                let _ = SetWindowPos(
                    h,
                    None,
                    r.left,
                    r.top,
                    (r.right - r.left).max(0),
                    (r.bottom - r.top).max(0),
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
                );
                LRESULT(0)
            }
            WM_TIMER => {
                match w.0 {
                    TIMER_SWEEP => {
                        let mask = ACTIVE_MASK.get();
                        if mask != 0 {
                            kill_blocked_shell_exes(mask);
                        }
                        if CLEAN_FACTORY.load(Relaxed) {
                            reap_idle_factory_explorers();
                        }
                        maybe_purge_standby();
                    }
                    TIMER_FOLLOWUP => {
                        let _ = KillTimer(Some(h), TIMER_FOLLOWUP);
                        let mask = ACTIVE_MASK.get();
                        if mask != 0 {
                            kill_blocked_shell_exes(mask);
                        }
                    }
                    TIMER_SPEED => {
                        step_eco_and_calm();
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(h);
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = KillTimer(Some(h), TIMER_SWEEP);
                let _ = KillTimer(Some(h), TIMER_FOLLOWUP);
                let _ = KillTimer(Some(h), TIMER_SPEED);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}

/// Start the `"topbar"` sentinel window and WinRust background guards on one lightweight thread.
pub fn start() {
    if !enabled() || SENTINEL.load(Relaxed) != 0 {
        return;
    }
    crate::util::thread("winrust", move || unsafe {
        let Ok(hi) = GetModuleHandleW(None) else { return };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(sentinel_proc),
            hInstance: hi.into(),
            lpszClassName: w!("topbar"),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let r = bar_rect();
        let Ok(h) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("topbar"),
            w!("Smooth"),
            WS_POPUP,
            r.left,
            r.top,
            (r.right - r.left).max(0),
            (r.bottom - r.top).max(0),
            None,
            None,
            Some(hi.into()),
            None,
        ) else {
            return;
        };
        SENTINEL.store(id(h), Relaxed);
        apply_taskman_and_minimized_metrics(h);

        // Watch IFEO registry key for AppX shell blocker toggles from rtaskmgr-win32.
        let mut ifeo_key = HKEY::default();
        let key_ok = RegOpenKeyExW(HKEY_LOCAL_MACHINE, &HSTRING::from(IFEO_SUBKEY), Some(0), KEY_NOTIFY, &mut ifeo_key).is_ok();
        let reg_ev = CreateEventW(None, false, false, None).ok();
        if key_ok {
            if let Some(ev) = reg_ev {
                let _ = RegNotifyChangeKeyValue(ifeo_key, true, REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET, Some(ev), true);
            }
        }

        let mut hook = HWINEVENTHOOK::default();
        let initial_mask = blocked_mask();
        ACTIVE_MASK.set(initial_mask);
        if initial_mask != 0 {
            kill_blocked_shell_exes(initial_mask);
            hook = SetWinEventHook(
                EVENT_OBJECT_CREATE,
                EVENT_OBJECT_CREATE,
                None,
                Some(on_window_create),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            SetTimer(Some(h), TIMER_FOLLOWUP, 3000, None);
        }
        // Single 30 s sweep for AppX guard + idle /factory explorer reaper + optional standby autopurge.
        SetTimer(Some(h), TIMER_SWEEP, 30_000, None);
        // 5 s check for rtaskmgr Game Eco / Calm toggles (single cheap file stat when disabled).
        SetTimer(Some(h), TIMER_SPEED, 5_000, None);

        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    if !hook.is_invalid() {
                        let _ = UnhookWinEvent(hook);
                    }
                    if key_ok {
                        let _ = RegCloseKey(ifeo_key);
                    }
                    if let Some(ev) = reg_ev {
                        let _ = CloseHandle(ev);
                    }
                    restore_eco_and_calm();
                    SENTINEL.store(0, Relaxed);
                    let _ = UnregisterClassW(w!("topbar"), Some(hi.into()));
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let handles = reg_ev.map(|e| [e]);
            let wait = if let Some(ref hs) = handles {
                MsgWaitForMultipleObjects(Some(hs), false, INFINITE, QS_ALLINPUT)
            } else {
                MsgWaitForMultipleObjects(None, false, INFINITE, QS_ALLINPUT)
            };
            if reg_ev.is_some() && wait == WAIT_OBJECT_0 {
                let prev = ACTIVE_MASK.get();
                let next = blocked_mask();
                ACTIVE_MASK.set(next);
                if prev == 0 && next != 0 && hook.is_invalid() {
                    hook = SetWinEventHook(
                        EVENT_OBJECT_CREATE,
                        EVENT_OBJECT_CREATE,
                        None,
                        Some(on_window_create),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                    );
                } else if prev != 0 && next == 0 && !hook.is_invalid() {
                    let _ = UnhookWinEvent(hook);
                    hook = HWINEVENTHOOK::default();
                }
                let added = next & !prev;
                if added != 0 {
                    kill_blocked_shell_exes(added);
                    SetTimer(Some(h), TIMER_FOLLOWUP, 3000, None);
                }
                if key_ok {
                    if let Some(ev) = reg_ev {
                        let _ = RegNotifyChangeKeyValue(ifeo_key, true, REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET, Some(ev), true);
                    }
                }
            }
        }
    });
}

pub fn stop() {
    let h = SENTINEL.load(Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(hwnd(h)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        for _ in 0..100 {
            if SENTINEL.load(Relaxed) == 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

// ---------------------------------------------------------------------------
// AppX Shell Blocker (compatible with WinRust rtaskmgr-win32 Speed page)
// ---------------------------------------------------------------------------

thread_local! {
    static ACTIVE_MASK: Cell<u8> = const { Cell::new(0) };
    static LAST_CHECKED_PID: Cell<u32> = const { Cell::new(0) };
}

fn is_noop_debugger(v: &str) -> bool {
    v.to_lowercase().ends_with(r"\system32\systray.exe")
}

fn blocked_mask() -> u8 {
    let mut mask = 0u8;
    for (i, exe) in SHELL_EXES.iter().enumerate() {
        let key = format!(r"{IFEO_SUBKEY}\{exe}");
        if reg_text(HKEY_LOCAL_MACHINE, &key, "Debugger").is_some_and(|d| is_noop_debugger(&d)) {
            mask |= 1 << i;
        }
    }
    mask
}

fn matches_shell_mask(mask: u8, name: &str) -> bool {
    mask != 0 && SHELL_EXES.iter().enumerate().any(|(i, exe)| mask & (1 << i) != 0 && name.eq_ignore_ascii_case(exe))
}

fn list_processes() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                out.push((e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..len])));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

fn kill_pid(pid: u32) {
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(h, 1);
            let _ = CloseHandle(h);
        }
    }
}

fn kill_blocked_shell_exes(mask: u8) {
    let me = std::process::id();
    for (pid, name) in list_processes() {
        if pid != me && matches_shell_mask(mask, &name) {
            kill_pid(pid);
        }
    }
}

unsafe extern "system" fn on_window_create(
    _: HWINEVENTHOOK,
    _: u32,
    h: HWND,
    id_object: i32,
    id_child: i32,
    _: u32,
    _: u32,
) {
    let mask = ACTIVE_MASK.get();
    if mask == 0 || id_object != 0 || id_child != 0 || h.is_invalid() {
        return;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    if pid == 0 || pid == std::process::id() || pid == LAST_CHECKED_PID.get() {
        return;
    }
    LAST_CHECKED_PID.set(pid);
    if let Some(path) = crate::util::process_path(pid) {
        let name = path.rsplit(['\\', '/']).next().unwrap_or(&path);
        if matches_shell_mask(mask, name) {
            kill_pid(pid);
        }
    }
}

// ---------------------------------------------------------------------------
// Safe idle reaper for orphaned `explorer.exe /factory,{...} -Embedding` (~78 MB)
// ---------------------------------------------------------------------------

/// Matches Windows' COM Separate Folder Process host (e.g. `explorer.exe /factory,{75dff2b7-...} -Embedding`).
pub fn is_factory_explorer_cmdline(cmd: &str) -> bool {
    let low = cmd.to_ascii_lowercase();
    low.contains("explorer.exe") && low.contains("/factory,") && low.contains("-embedding")
}

fn process_cmdline(pid: u32) -> Option<String> {
    unsafe {
        type NtQueryInfo = unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32;
        let ntdll = GetModuleHandleW(w!("ntdll.dll")).ok()?;
        let f = GetProcAddress(ntdll, s!("NtQueryInformationProcess"))?;
        let query: NtQueryInfo = std::mem::transmute(f);
        let h = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid).ok()?;
        let read = |addr: usize, dst: *mut c_void, len: usize| -> bool {
            let mut got = 0usize;
            ReadProcessMemory(h, addr as *const c_void, dst, len, Some(&mut got)).is_ok() && got == len
        };
        let mut pbi = [0usize; 6];
        let ok = query(h, 0, pbi.as_mut_ptr().cast(), size_of_val(&pbi) as u32, std::ptr::null_mut()) == 0;
        let res = if ok {
            let mut params = 0usize;
            let mut us = [0u8; 16];
            if read(pbi[1] + 0x20, (&mut params as *mut usize).cast(), 8) && read(params + 0x70, us.as_mut_ptr().cast(), 16) {
                let len = (u16::from_le_bytes([us[0], us[1]]) as usize) & !1;
                let buf = usize::from_le_bytes(us[8..16].try_into().unwrap_or([0; 8]));
                if len > 0 && len <= 4096 && buf != 0 {
                    let mut w = vec![0u16; len / 2];
                    read(buf, w.as_mut_ptr().cast(), len).then(|| String::from_utf16_lossy(&w))
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        let _ = CloseHandle(h);
        res
    }
}

fn explorer_lent() -> bool {
    unsafe {
        if let Ok(m) = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, w!("Local\\WinRust-ExplorerLent")) {
            let _ = CloseHandle(m);
            return true;
        }
        false
    }
}

/// Returns `(pids with any visible window, whether any visible file/common #32770 dialog exists)`.
fn visible_window_state() -> (HashSet<u32>, bool) {
    struct State {
        pids: HashSet<u32>,
        has_dialog: bool,
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        unsafe {
            if !IsWindowVisible(h).as_bool() {
                return true.into();
            }
            let st = &mut *(l.0 as *mut State);
            let mut r = RECT::default();
            let sized = GetWindowRect(h, &mut r).is_ok() && r.right > r.left && r.bottom > r.top;
            if sized || IsIconic(h).as_bool() {
                let mut pid = 0u32;
                GetWindowThreadProcessId(h, Some(&mut pid));
                if pid != 0 {
                    st.pids.insert(pid);
                }
                let mut cls = [0u16; 32];
                let n = GetClassNameW(h, &mut cls) as usize;
                if n == 6 && String::from_utf16_lossy(&cls[..n]) == "#32770" {
                    st.has_dialog = true;
                }
            }
        }
        true.into()
    }
    let mut st = State { pids: HashSet::new(), has_dialog: false };
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut st as *mut _ as isize));
    }
    (st.pids, st.has_dialog)
}

thread_local! {
    static IDLE_FACTORIES: std::cell::RefCell<HashMap<u32, u8>> = std::cell::RefCell::default();
}

/// Terminates an `explorer.exe /factory,{...} -Embedding` only after 2 consecutive 30 s checks
/// (~60 s) with zero visible windows owned by it and zero open `#32770` file dialogs system-wide.
fn reap_idle_factory_explorers() {
    if explorer_lent() {
        IDLE_FACTORIES.with_borrow_mut(|m| m.clear());
        return;
    }
    let (visible_pids, has_dialog) = visible_window_state();
    if has_dialog {
        IDLE_FACTORIES.with_borrow_mut(|m| m.clear());
        return;
    }
    let mut seen = HashSet::new();
    for (pid, name) in list_processes() {
        if !name.eq_ignore_ascii_case("explorer.exe") {
            continue;
        }
        let Some(cmd) = process_cmdline(pid) else { continue };
        if !is_factory_explorer_cmdline(&cmd) {
            continue;
        }
        seen.insert(pid);
        if visible_pids.contains(&pid) {
            IDLE_FACTORIES.with_borrow_mut(|m| m.remove(&pid));
            continue;
        }
        let idle = IDLE_FACTORIES.with_borrow_mut(|m| {
            let e = m.entry(pid).or_insert(0);
            *e = e.saturating_add(1);
            *e
        });
        if idle >= 2 {
            kill_pid(pid);
            IDLE_FACTORIES.with_borrow_mut(|m| m.remove(&pid));
        }
    }
    IDLE_FACTORIES.with_borrow_mut(|m| m.retain(|pid, _| seen.contains(pid)));
}

// ---------------------------------------------------------------------------
// Standby RAM Auto-Purge (compatible with WinRust `%ProgramData%\WinRust\autopurge.txt`)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Default)]
struct MemoryLists {
    zero: usize,
    free: usize,
    modified: usize,
    modified_no_write: usize,
    bad: usize,
    standby_by_priority: [usize; 8],
    repurposed_by_priority: [usize; 8],
    modified_pagefile: usize,
}

thread_local! {
    static LAST_PURGE: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn enable_privilege(name: PCWSTR) -> bool {
    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES, &mut tok).is_err() {
            return false;
        }
        let mut luid = LUID::default();
        let mut ok = LookupPrivilegeValueW(None, name, &mut luid).is_ok();
        if ok {
            let tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }],
            };
            ok = AdjustTokenPrivileges(tok, false, Some(&tp), 0, None, None).is_ok() && GetLastError() == ERROR_SUCCESS;
        }
        let _ = CloseHandle(tok);
        ok
    }
}

fn maybe_purge_standby() {
    if !program_data_winrust("autopurge.txt").is_file() {
        return;
    }
    if LAST_PURGE.get().is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
        return;
    }
    if !enable_privilege(w!("SeProfileSingleProcessPrivilege")) {
        return;
    }
    unsafe {
        let Ok(ntdll) = GetModuleHandleW(w!("ntdll.dll")) else { return };
        let (Some(qf), Some(sf)) = (GetProcAddress(ntdll, s!("NtQuerySystemInformation")), GetProcAddress(ntdll, s!("NtSetSystemInformation"))) else {
            return;
        };
        type NtQuery = unsafe extern "system" fn(u32, *mut c_void, u32, *mut u32) -> i32;
        type NtSet = unsafe extern "system" fn(u32, *const c_void, u32) -> i32;
        let query: NtQuery = std::mem::transmute(qf);
        let set: NtSet = std::mem::transmute(sf);
        let mut lists = MemoryLists::default();
        if query(80, (&mut lists as *mut MemoryLists).cast(), size_of::<MemoryLists>() as u32, std::ptr::null_mut()) < 0 {
            return;
        }
        let mut ms = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        let _ = GlobalMemoryStatusEx(&mut ms);
        let total = ms.ullTotalPhys;
        let free = (lists.zero + lists.free) as u64 * 4096;
        let standby = lists.standby_by_priority.iter().sum::<usize>() as u64 * 4096;
        if free < (512 << 20).max(total / 20) && standby > (1 << 30) {
            let cmd = 4u32; // MemoryPurgeStandbyList
            if set(80, (&cmd as *const u32).cast(), 4) >= 0 {
                LAST_PURGE.set(Some(Instant::now()));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Game Eco & Calm Background Throttling (compatible with rtaskmgr-win32 Speed page)
// ---------------------------------------------------------------------------

const CALM_MARK: MEMORY_PRIORITY = MEMORY_PRIORITY_MEDIUM;

thread_local! {
    static ECO_CHANGED: std::cell::RefCell<HashMap<u32, (u64, u32)>> = std::cell::RefCell::default();
    static ECO_CPU: std::cell::RefCell<HashMap<u32, u64>> = std::cell::RefCell::default();
    static CALM_WAS_ON: Cell<bool> = const { Cell::new(false) };
}

fn game_profile_on() -> bool {
    std::fs::read_to_string(program_data_winrust("profile.txt"))
        .ok()
        .is_some_and(|t| t.lines().next().map(str::trim) == Some("game"))
}

fn calm_on() -> bool {
    program_data_winrust("calm.txt").is_file()
}

fn open_proc_info(pid: u32) -> Option<HANDLE> {
    unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_INFORMATION, false, pid).ok() }
}

fn proc_times(h: HANDLE) -> Option<(u64, u64)> {
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    let ft = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | (t.dwLowDateTime as u64);
    unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u).ok().map(|_| (ft(c), ft(k) + ft(u))) }
}

fn set_eco_qos(h: HANDLE, on: bool) {
    let s = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
        StateMask: if on { PROCESS_POWER_THROTTLING_EXECUTION_SPEED } else { 0 },
    };
    unsafe {
        let _ = SetProcessInformation(h, ProcessPowerThrottling, (&s as *const PROCESS_POWER_THROTTLING_STATE).cast(), size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32);
    }
}

fn get_mem_prio(h: HANDLE) -> Option<MEMORY_PRIORITY> {
    let mut m = MEMORY_PRIORITY_INFORMATION { MemoryPriority: MEMORY_PRIORITY(0) };
    unsafe {
        GetProcessInformation(h, ProcessMemoryPriority, (&mut m as *mut MEMORY_PRIORITY_INFORMATION).cast(), size_of_val(&m) as u32)
            .ok()
            .map(|_| m.MemoryPriority)
    }
}

fn set_mem_prio(h: HANDLE, p: MEMORY_PRIORITY) -> bool {
    let m = MEMORY_PRIORITY_INFORMATION { MemoryPriority: p };
    unsafe {
        SetProcessInformation(h, ProcessMemoryPriority, (&m as *const MEMORY_PRIORITY_INFORMATION).cast(), size_of_val(&m) as u32).is_ok()
    }
}

fn restore_eco_and_calm() {
    ECO_CHANGED.with_borrow_mut(|changed| {
        for (pid, (born, prio)) in changed.drain() {
            if let Some(h) = open_proc_info(pid) {
                if proc_times(h).is_some_and(|t| t.0 == born) {
                    set_eco_qos(h, false);
                    unsafe {
                        let _ = SetPriorityClass(h, PROCESS_CREATION_FLAGS(prio));
                    }
                }
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
        }
    });
    if CALM_WAS_ON.replace(false) {
        for (pid, _) in list_processes() {
            if pid > 4 {
                if let Some(h) = open_proc_info(pid) {
                    if get_mem_prio(h) == Some(CALM_MARK) {
                        set_eco_qos(h, false);
                        set_mem_prio(h, MEMORY_PRIORITY_NORMAL);
                    }
                    unsafe {
                        let _ = CloseHandle(h);
                    }
                }
            }
        }
    }
}

fn step_eco_and_calm() {
    let game = game_profile_on();
    let calm = !game && calm_on();
    if !game && !calm {
        if ECO_CHANGED.with_borrow(|c| !c.is_empty()) || CALM_WAS_ON.get() {
            restore_eco_and_calm();
            ECO_CPU.with_borrow_mut(|c| c.clear());
        }
        return;
    }
    let procs: Vec<(u32, String)> = list_processes().into_iter().map(|(p, n)| (p, n.to_lowercase())).collect();
    let me = std::process::id();

    if game {
        if CALM_WAS_ON.replace(false) {
            for (pid, _) in &procs {
                if *pid > 4 {
                    if let Some(h) = open_proc_info(*pid) {
                        if get_mem_prio(h) == Some(CALM_MARK) {
                            set_eco_qos(h, false);
                            set_mem_prio(h, MEMORY_PRIORITY_NORMAL);
                        }
                        unsafe {
                            let _ = CloseHandle(h);
                        }
                    }
                }
            }
        }
        let mut fg = 0u32;
        unsafe { GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut fg)) };
        let front = procs.iter().find(|p| p.0 == fg).map(|p| p.1.as_str()).unwrap_or("");
        for (pid, name) in &procs {
            if *pid <= 4 || *pid == me || KEEP.contains(&name.as_str()) {
                continue;
            }
            if name == front {
                if let Some((born, prio)) = ECO_CHANGED.with_borrow_mut(|c| c.remove(pid)) {
                    if let Some(h) = open_proc_info(*pid) {
                        if proc_times(h).is_some_and(|t| t.0 == born) {
                            set_eco_qos(h, false);
                            unsafe {
                                let _ = SetPriorityClass(h, PROCESS_CREATION_FLAGS(prio));
                            }
                        }
                        unsafe {
                            let _ = CloseHandle(h);
                        }
                    }
                }
                continue;
            }
            let Some(h) = open_proc_info(*pid) else { continue };
            if let Some((born, cpu)) = proc_times(h) {
                let prev = ECO_CPU.with_borrow_mut(|m| m.insert(*pid, cpu));
                // > 50% of one core over 5 s = 25_000_000 (100 ns units).
                if prev.is_some_and(|p| cpu.saturating_sub(p) > 25_000_000) {
                    let already = ECO_CHANGED.with_borrow(|c| c.contains_key(pid));
                    if !already {
                        let prio = unsafe { GetPriorityClass(h) };
                        if prio != 0 {
                            set_eco_qos(h, true);
                            unsafe {
                                let _ = SetPriorityClass(h, IDLE_PRIORITY_CLASS);
                            }
                            ECO_CHANGED.with_borrow_mut(|c| {
                                c.insert(*pid, (born, prio));
                            });
                        }
                    }
                }
            }
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        return;
    }

    // Calm mode: throttle fully minimized apps with low memory priority + EcoQoS.
    CALM_WAS_ON.set(true);
    let mut win_state: HashMap<u32, bool> = HashMap::new();
    unsafe extern "system" fn each_win(w: HWND, out: LPARAM) -> BOOL {
        unsafe {
            let minimized = IsIconic(w).as_bool();
            let mut r = RECT::default();
            if IsWindowVisible(w).as_bool() && (minimized || GetWindowRect(w, &mut r).is_ok() && r.right > r.left && r.bottom > r.top) {
                let mut pid = 0u32;
                GetWindowThreadProcessId(w, Some(&mut pid));
                *(*(out.0 as *mut HashMap<u32, bool>)).entry(pid).or_default() |= !minimized;
            }
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(each_win), LPARAM(&mut win_state as *mut _ as isize));
    }
    let awake: HashSet<&str> = procs.iter().filter(|(p, _)| win_state.get(p) == Some(&true)).map(|(_, n)| n.as_str()).collect();
    let minimized: HashSet<&str> = procs.iter().filter(|(p, _)| win_state.get(p) == Some(&false)).map(|(_, n)| n.as_str()).collect();
    for (pid, name) in &procs {
        if *pid <= 4 || *pid == me || KEEP.contains(&name.as_str()) || KEEP_CALM.contains(&name.as_str()) {
            continue;
        }
        let Some(h) = open_proc_info(*pid) else { continue };
        if awake.contains(name.as_str()) {
            if get_mem_prio(h) == Some(CALM_MARK) {
                set_eco_qos(h, false);
                set_mem_prio(h, MEMORY_PRIORITY_NORMAL);
            }
        } else if minimized.contains(name.as_str()) && get_mem_prio(h) == Some(MEMORY_PRIORITY_NORMAL) {
            if set_mem_prio(h, CALM_MARK) {
                set_eco_qos(h, true);
            }
        }
        unsafe {
            let _ = CloseHandle(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_cmdline_detection_is_precise() {
        assert!(is_factory_explorer_cmdline(r"C:\WINDOWS\explorer.exe /factory,{75dff2b7-6936-4c06-a8bb-676a7b00b24b} -Embedding"));
        assert!(is_factory_explorer_cmdline(r#""C:\Windows\Explorer.EXE" /factory,{5BD95610-9434-43C2-886C-57852CC8A120} -embedding"#));
        assert!(!is_factory_explorer_cmdline(r"C:\WINDOWS\explorer.exe"));
        assert!(!is_factory_explorer_cmdline(r"C:\WINDOWS\explorer.exe C:\Users\mariu"));
        assert!(!is_factory_explorer_cmdline(r"C:\Program Files\rust-explorer\rust-explorer.exe --desktop"));
    }

    #[test]
    fn shell_mask_matching() {
        assert!(matches_shell_mask(0b0001, "StartMenuExperienceHost.exe"));
        assert!(matches_shell_mask(0b0001, "startmenuexperiencehost.exe"));
        assert!(!matches_shell_mask(0b0001, "Widgets.exe"));
        assert!(matches_shell_mask(0b0010, "Widgets.exe"));
        assert!(matches_shell_mask(0b1111, "PhoneExperienceHost.exe"));
        assert!(!matches_shell_mask(0, "Widgets.exe"));
    }
}
