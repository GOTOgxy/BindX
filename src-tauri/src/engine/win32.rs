use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use crate::config::HotkeyEntry;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, BOOL, ERROR_ACCESS_DENIED, HWND, LPARAM, MAX_PATH,
    WIN32_ERROR,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::GetModuleFileNameExW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_READ, REG_SZ,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};

use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_F1, VK_F10, VK_F11,
    VK_F12, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_LEFT, VK_LWIN, VK_MENU,
    VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use serde::{Deserialize, Serialize};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindow, GetWindowLongW,
    GetWindowPlacement, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
    IsIconic, IsWindow, IsWindowVisible, IsZoomed, SetForegroundWindow, SetWindowPos, ShowWindow,
    ShowWindowAsync, GWL_EXSTYLE, GWL_STYLE, GW_OWNER, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE,
    SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SW_SHOWMAXIMIZED,
    WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED, WS_DISABLED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TRANSPARENT, WS_MINIMIZEBOX, WS_THICKFRAME,
};

pub const BINDX_EXTRA_INFO: usize = 0x42494E58;

pub fn get_vk_code(key: &str) -> Option<VIRTUAL_KEY> {
    let lower = key.trim().to_lowercase();
    match lower.as_str() {
        "ctrl" | "control" => Some(VK_CONTROL),
        "alt" | "menu" => Some(VK_MENU),
        "shift" => Some(VK_SHIFT),
        "win" | "windows" | "super" => Some(VK_LWIN),
        "enter" | "return" => Some(VK_RETURN),
        "space" => Some(VK_SPACE),
        "tab" => Some(VK_TAB),
        "esc" | "escape" => Some(VK_ESCAPE),
        "backspace" => Some(VK_BACK),
        "delete" | "del" => Some(VK_DELETE),
        "up" => Some(VK_UP),
        "down" => Some(VK_DOWN),
        "left" => Some(VK_LEFT),
        "right" => Some(VK_RIGHT),
        "f1" => Some(VK_F1),
        "f2" => Some(VK_F2),
        "f3" => Some(VK_F3),
        "f4" => Some(VK_F4),
        "f5" => Some(VK_F5),
        "f6" => Some(VK_F6),
        "f7" => Some(VK_F7),
        "f8" => Some(VK_F8),
        "f9" => Some(VK_F9),
        "f10" => Some(VK_F10),
        "f11" => Some(VK_F11),
        "f12" => Some(VK_F12),
        "x1" | "xbutton1" | "mouse4" | "后退键" | "侧键1" => Some(VIRTUAL_KEY(0x05)),
        "x2" | "xbutton2" | "mouse5" | "前进键" | "侧键2" => Some(VIRTUAL_KEY(0x06)),
        "mbutton" | "mouse3" | "中键" => Some(VIRTUAL_KEY(0x04)),
        k if k.len() == 1 => {
            let ch = k.chars().next()?.to_ascii_uppercase();
            if ch.is_ascii_alphanumeric() {
                Some(VIRTUAL_KEY(ch as u16))
            } else {
                None
            }
        }
        _ => None,
    }
}

pub fn send_key_sequence(keys: &[String]) {
    let vks: Vec<VIRTUAL_KEY> = keys.iter().filter_map(|k| get_vk_code(k)).collect();
    if vks.is_empty() {
        return;
    }

    let mut inputs: Vec<INPUT> = Vec::new();

    // 1. Key down for all in sequence
    for &vk in &vks {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::KEYBD_EVENT_FLAGS(0),
                    time: 0,
                    dwExtraInfo: BINDX_EXTRA_INFO,
                },
            },
        });
    }

    // 2. Key up for all in reverse
    for &vk in vks.iter().rev() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: BINDX_EXTRA_INFO,
                },
            },
        });
    }

    unsafe {
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    unsafe {
        let hr = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut _ as *mut _,
            std::mem::size_of::<u32>() as u32,
        );
        hr.is_ok() && cloaked != 0
    }
}

pub fn get_window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len == 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut buf);
        OsString::from_wide(&buf[..copied as usize]).to_string_lossy().to_string()
    }
}

pub fn get_window_class_name(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 256];
        let len = GetClassNameW(hwnd, &mut buf);
        if len == 0 {
            return String::new();
        }
        OsString::from_wide(&buf[..len as usize]).to_string_lossy().to_string()
    }
}

pub fn get_window_exe_name(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }

        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; MAX_PATH as usize];
        let mut len = buf.len() as u32;

        // QueryFullProcessImageNameW supports 32-bit processes from 64-bit caller
        let success = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();

        let full_path = if success && len > 0 {
            OsString::from_wide(&buf[..len as usize]).to_string_lossy().to_string()
        } else {
            let len2 = GetModuleFileNameExW(handle, None, &mut buf);
            if len2 == 0 {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
                return None;
            }
            OsString::from_wide(&buf[..len2 as usize]).to_string_lossy().to_string()
        };

        let _ = windows::Win32::Foundation::CloseHandle(handle);

        let file_name = Path::new(&full_path)
            .file_name()?
            .to_string_lossy()
            .to_string();
        Some(file_name)
    }
}


pub fn normalize_exe_name(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_lowercase();
    let base = lower.trim_end_matches(".exe");
    match base {
        "microsoft edge" | "msedge" | "edge" => "msedge.exe".to_string(),
        "google chrome" | "chrome" => "chrome.exe".to_string(),
        "firefox" | "mozilla firefox" => "firefox.exe".to_string(),
        "brave" => "brave.exe".to_string(),
        "opera" => "opera.exe".to_string(),
        "wechat" | "微信" => "WeChat.exe".to_string(),
        "cloudmusic" | "网易云音乐" => "cloudmusic.exe".to_string(),
        "zotero" => "zotero.exe".to_string(),
        "termius" => "Termius.exe".to_string(),
        "vscode" | "code" => "Code.exe".to_string(),
        "terminal" | "wt" => "wt.exe".to_string(),
        _ => {
            if lower.ends_with(".exe") {
                trimmed.to_string()
            } else {
                format!("{}.exe", trimmed)
            }
        }
    }
}

fn parse_pwa_family(family_name: &str) -> Option<(&str, &str)> {
    let (prefix, _pub_id) = family_name.split_once('_')?;
    let (domain, hash) = prefix.rsplit_once('-')?;
    if domain.contains('.') && hash.len() == 8 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
        Some((domain, hash))
    } else {
        None
    }
}

fn is_pwa_aumid(aumid: &str) -> bool {
    let trimmed = aumid.trim();
    if let Some(family) = trimmed.strip_suffix("!App").or_else(|| trimmed.strip_suffix("!app")) {
        parse_pwa_family(family).is_some()
    } else {
        false
    }
}

pub fn is_pwa_window(hwnd: HWND) -> bool {
    if let Some(aumid) = window_aumid(hwnd) {
        if is_pwa_aumid(&aumid) {
            return true;
        }
        let a = aumid.to_lowercase();
        if a.ends_with("!app") && (a.contains('-') || a.contains('.')) {
            return true;
        }
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HideAction {
    Minimize,
    SwHide,
}

#[derive(Clone, Copy, Debug)]
struct CandidateMeta {
    index: usize,
    is_visible: bool,
    is_foreground: bool,
    score: i32,
}

#[derive(Clone, Copy, Debug)]
struct WindowCandidate {
    hwnd: HWND,
    is_visible: bool,
    is_foreground: bool,
    owner: HWND,
    disabled: bool,
    is_minimized: bool,
    score: i32,
}

#[derive(Clone, Debug)]
struct HiddenWindowRecord {
    hwnd_raw: isize,
    rule_key: String,
}

static HIDDEN_WINDOWS: OnceLock<Mutex<Vec<HiddenWindowRecord>>> = OnceLock::new();

fn hidden_windows_store() -> &'static Mutex<Vec<HiddenWindowRecord>> {
    HIDDEN_WINDOWS.get_or_init(|| Mutex::new(Vec::new()))
}

pub fn wants_sw_hide(hide_behavior: Option<&str>) -> bool {
    let behavior = hide_behavior.unwrap_or("minimize").trim().to_lowercase();
    behavior.contains("tray") || behavior.contains("taskbar_hidden") || behavior == "hide"
}

pub fn debug_log(msg: &str) {
    if std::env::var_os("BINDX_DEBUG_LOG").is_none() {
        return;
    }
    use std::io::Write;
    let path = std::env::temp_dir().join("bindx_debug.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let _ = writeln!(f, "[{}] {}", ts, msg);
    }
}

type WarningHandler = Box<dyn Fn(&str) + Send + Sync + 'static>;
static WARNING_HANDLER: OnceLock<Mutex<Option<WarningHandler>>> = OnceLock::new();
static WARNING_COOLDOWN: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();

pub fn set_warning_handler<F>(handler: F)
where
    F: Fn(&str) + Send + Sync + 'static,
{
    let cell = WARNING_HANDLER.get_or_init(|| Mutex::new(None));
    *cell.lock().unwrap() = Some(Box::new(handler));
}

fn notify_warning(cooldown_key: &str, message: &str) {
    debug_log(&format!("warning: {}", message));
    let cooldowns = WARNING_COOLDOWN.get_or_init(|| Mutex::new(HashMap::new()));
    {
        let mut map = cooldowns.lock().unwrap();
        let now = Instant::now();
        if let Some(last) = map.get(cooldown_key) {
            if now.duration_since(*last) < std::time::Duration::from_secs(30) {
                return;
            }
        }
        map.insert(cooldown_key.to_string(), now);
    }
    if let Some(handler) = WARNING_HANDLER.get() {
        if let Some(cb) = handler.lock().unwrap().as_ref() {
            cb(message);
        }
    }
}

/// UIPI blocks ShowWindow on windows of elevated (admin) processes from a
/// non-elevated caller: it fails with ERROR_ACCESS_DENIED and the window stays
/// visible. Detect this instead of silently pretending the toggle worked.
fn show_window_checked(hwnd: HWND, cmd: windows::Win32::UI::WindowsAndMessaging::SHOW_WINDOW_CMD) -> Result<bool, u32> {
    unsafe {
        SetLastError(WIN32_ERROR(0));
        let prev_visible = ShowWindow(hwnd, cmd).as_bool();
        let err = GetLastError();
        if err == ERROR_ACCESS_DENIED {
            Err(err.0)
        } else {
            Ok(prev_visible)
        }
    }
}

/// Never SW_HIDE an owned window (modals/dialogs/popups) or any window when multiple
/// matching windows are visible — doing so hides it from Taskbar/Alt+Tab and can
/// permanently orphan it behind another visible window.
pub fn select_hide_action(wants_hide: bool, visible_window_count: usize, is_unowned: bool) -> HideAction {
    if !wants_hide || !is_unowned || visible_window_count > 1 {
        HideAction::Minimize
    } else {
        HideAction::SwHide
    }
}

fn select_best_candidate_index(candidates: &[CandidateMeta]) -> Option<usize> {
    if let Some(fg) = candidates.iter().find(|c| c.is_visible && c.is_foreground) {
        return Some(fg.index);
    }
    if let Some(vis) = candidates
        .iter()
        .filter(|c| c.is_visible)
        .max_by(|a, b| a.score.cmp(&b.score).then_with(|| b.index.cmp(&a.index)))
    {
        return Some(vis.index);
    }
    candidates
        .iter()
        .filter(|c| !c.is_visible)
        .max_by(|a, b| a.score.cmp(&b.score).then_with(|| b.index.cmp(&a.index)))
        .map(|c| c.index)
}

fn select_best_candidate(candidates: &[WindowCandidate]) -> Option<WindowCandidate> {
    let metas: Vec<CandidateMeta> = candidates
        .iter()
        .enumerate()
        .map(|(index, c)| CandidateMeta {
            index,
            is_visible: c.is_visible,
            is_foreground: c.is_foreground,
            score: c.score,
        })
        .collect();
    select_best_candidate_index(&metas).map(|idx| candidates[idx])
}

struct SearchCriteria<'a> {
    exe_name: Option<String>,
    title_keyword: Option<&'a str>,
    hints: &'a [String],
    is_web_app: bool,
    fg_hwnd: HWND,
    candidates: Vec<WindowCandidate>,
}

fn collect_matching_windows(
    exe_name: Option<&str>,
    title_keyword: Option<&str>,
    hints: &[String],
    is_web_app: bool,
) -> Vec<WindowCandidate> {
    let norm_exe = exe_name.map(|s| normalize_exe_name(s)).filter(|s| !s.is_empty());
    let title_keyword = title_keyword.map(|s| s.trim()).filter(|s| !s.is_empty());

    if norm_exe.is_none() && title_keyword.is_none() && hints.is_empty() {
        return Vec::new();
    }

    let fg_hwnd = unsafe { GetForegroundWindow() };

    let mut criteria = SearchCriteria {
        exe_name: norm_exe,
        title_keyword,
        hints,
        is_web_app,
        fg_hwnd,
        candidates: Vec::new(),
    };

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let criteria = &mut *(lparam.0 as *mut SearchCriteria);

        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE);
        if (ex_style & (WS_EX_TOOLWINDOW.0 as i32)) != 0 {
            return BOOL(1);
        }
        if criteria.title_keyword.is_none()
            && (ex_style & ((WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0) as i32)) != 0
        {
            return BOOL(1);
        }

        let style = GetWindowLongW(hwnd, GWL_STYLE);
        let disabled = (style & WS_DISABLED.0 as i32) != 0;

        let class_name = get_window_class_name(hwnd);
        let ignored_classes = [
            "Chrome_SystemMessageWindow",
            "GDI+ Hook Window Class",
            "Base_PowerMessageWindow",
            "IME",
            "MSCTFIME UI",
            "OrpheusShadow",
            "MozillaDropShadowWindowClass",
            "QQMusic_Daemon_Wnd",
        ];
        if ignored_classes.iter().any(|&c| class_name.eq_ignore_ascii_case(c)) {
            return BOOL(1);
        }

        // Exe filter (using normalized exe names)
        if let Some(ref target_exe) = criteria.exe_name {
            if let Some(w_exe) = get_window_exe_name(hwnd) {
                if !w_exe.eq_ignore_ascii_case(target_exe) {
                    return BOOL(1);
                }
            } else {
                return BOOL(1);
            }
        }

        let title = get_window_title(hwnd);
        let mut matched = false;

        // 1. Web App / PWA: AUMID check comes first!
        // Solves ChatGPT dynamically renaming window title to current chat topic (e.g. "Thor Launcher替代方案").
        if criteria.is_web_app {
            if let Some(aumid) = window_aumid(hwnd) {
                let aumid_low = aumid.to_lowercase();
                if criteria.hints.iter().any(|h| {
                    let h_low = h.trim().to_lowercase();
                    h_low.len() >= 2 && aumid_low.contains(&h_low)
                }) {
                    matched = true;
                }
            }
        } else {
            // 2. Regular desktop application (e.g. general Edge / Chrome browser window):
            // IMPORTANT: If targeting a browser exe (msedge.exe / chrome.exe) as a general desktop client
            // without a specific title keyword, WE MUST EXCLUDE PWA windows (like ChatGPT/Gemini)!
            if let Some(ref target_exe) = criteria.exe_name {
                let t_low = target_exe.to_lowercase();
                if (t_low == "msedge.exe" || t_low == "chrome.exe") && criteria.title_keyword.is_none() {
                    if is_pwa_window(hwnd) {
                        return BOOL(1); // Skip PWA windows so we don't accidentally control ChatGPT/Gemini
                    }
                }
            }
        }

        // 3. Title keyword filter (fallback if not matched via AUMID)
        if !matched {
            if let Some(kw) = criteria.title_keyword {
                if title.to_lowercase().contains(&kw.to_lowercase()) {
                    matched = true;
                }
            } else if criteria.exe_name.is_some() && !criteria.is_web_app {
                matched = true;
            }
        }

        if !matched {
            return BOOL(1);
        }

        let is_visible = IsWindowVisible(hwnd).as_bool() && !is_window_cloaked(hwnd);

        let trimmed_title = title.trim();
        if criteria.title_keyword.is_none() {
            let ignored_titles = [
                "DynamicLyricWindow",
                "DesktopLyric",
                "LyricWindow",
            ];
            if ignored_titles.iter().any(|&t| trimmed_title.eq_ignore_ascii_case(t)) {
                return BOOL(1);
            }
        }

        let is_primary_class = class_name.eq_ignore_ascii_case("OrpheusBrowserHost")
            || class_name.eq_ignore_ascii_case("WeChatMainWndForPC")
            || class_name.eq_ignore_ascii_case("Chrome_WidgetWin_1")
            || class_name.eq_ignore_ascii_case("MozillaWindowClass")
            || class_name.eq_ignore_ascii_case("TXGuiFoundation");

        let has_meaningful_title = !trimmed_title.is_empty();
        if !(has_meaningful_title || is_primary_class) {
            return BOOL(1);
        }

        let mut wp = WINDOWPLACEMENT::default();
        wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        let (norm_w, norm_h) = if GetWindowPlacement(hwnd, &mut wp).is_ok() {
            let rc = wp.rcNormalPosition;
            (rc.right - rc.left, rc.bottom - rc.top)
        } else {
            (0, 0)
        };

        // Filter out zero-sized or tiny helper/ghost windows unless matched by explicit title/primary class
        if criteria.title_keyword.is_none() && !is_primary_class && (norm_w < 120 || norm_h < 80) {
            return BOOL(1);
        }

        // Score window quality so real main windows always beat auxiliary/lyric/daemon windows
        let mut score: i32 = 0;
        let owner = GetWindow(hwnd, GW_OWNER).unwrap_or_default();
        if owner.is_invalid() {
            score += 100;
        }
        if (style & ((WS_MINIMIZEBOX.0 | WS_THICKFRAME.0) as i32)) != 0 {
            score += 40;
        }
        if is_primary_class {
            score += 30;
        }
        if norm_w >= 400 && norm_h >= 300 {
            score += 50;
        } else if norm_w >= 200 && norm_h >= 150 {
            score += 20;
        }
        if has_meaningful_title {
            score += 10;
        }

        criteria.candidates.push(WindowCandidate {
            hwnd,
            is_visible,
            is_foreground: hwnd == criteria.fg_hwnd,
            owner,
            disabled,
            is_minimized: IsIconic(hwnd).as_bool(),
            score,
        });

        BOOL(1)
    }

    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut criteria as *mut _ as isize));
    }

    let mut candidates = criteria.candidates;
    if title_keyword.is_none() {
        let owners: Vec<_> = candidates.iter()
            .filter(|window| window.is_visible && !window.owner.is_invalid())
            .map(|window| window.owner)
            .collect();
        candidates.retain(|window| !window.disabled || (window.is_visible
            && (window.is_minimized || owners.contains(&window.hwnd))));
    }
    candidates
}

pub fn find_window_ex(
    exe_name: Option<&str>,
    title_keyword: Option<&str>,
    hints: &[String],
    is_web_app: bool,
) -> Option<HWND> {
    let candidates = collect_matching_windows(exe_name, title_keyword, hints, is_web_app);
    select_best_candidate(&candidates).map(|c| c.hwnd)
}

pub fn find_window(exe_name: Option<&str>, title_keyword: Option<&str>) -> Option<HWND> {
    find_window_ex(exe_name, title_keyword, &[], false)
}

pub fn resolve_entry_exe_and_title(entry: &HotkeyEntry) -> (Option<String>, Option<String>) {
    let title_keyword = entry
        .title_keyword
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let exe_name = match entry.target_type.as_deref() {
        Some("browser_tab") => entry
            .exe_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        Some("builtin") | _ => {
            if let Some(ref e) = entry.exe_name {
                let t = e.trim();
                if !t.is_empty() {
                    Some(t.to_string())
                } else {
                    None
                }
            } else {
                None
            }
            .or_else(|| match entry.app.to_lowercase().as_str() {
                "cloudmusic" => Some("cloudmusic.exe".to_string()),
                "wechat" => Some("WeChat.exe".to_string()),
                "termius" => Some("Termius.exe".to_string()),
                "zotero" => Some("zotero.exe".to_string()),
                "vscode" | "code" => Some("Code.exe".to_string()),
                "terminal" => Some("wt.exe".to_string()),
                "edge" | "msedge" => Some("msedge.exe".to_string()),
                "chrome" => Some("chrome.exe".to_string()),
                _ => None,
            })
            .or_else(|| {
                let p = entry.install_path.trim();
                if p.is_empty() {
                    None
                } else {
                    Path::new(p)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|s| s.to_string())
                }
            })
        }
    };

    (exe_name, title_keyword)
}

pub fn entry_rule_key(entry: &HotkeyEntry) -> String {
    let target_type = entry.target_type.as_deref().unwrap_or("win32").trim().to_lowercase();
    let (exe_name, title_keyword) = resolve_entry_exe_and_title(entry);
    let norm_exe = exe_name
        .as_deref()
        .map(normalize_exe_name)
        .unwrap_or_default()
        .to_lowercase();
    let norm_title = title_keyword.unwrap_or_default().to_lowercase();
    let norm_app = entry.app.trim().to_lowercase();
    format!("{}|{}|{}|{}", target_type, norm_exe, norm_title, norm_app)
}

fn build_entry_hints(entry: &HotkeyEntry) -> Vec<String> {
    let mut hints = Vec::new();
    if let Some(ref kw) = entry.title_keyword {
        hints.push(kw.clone());
    }
    if let Some(ref n) = entry.name {
        hints.push(n.clone());
    }
    if let Some(ref url) = entry.tab_url {
        let domain = url_origin(url);
        let domain_clean = domain
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/');
        if !domain_clean.is_empty() {
            hints.push(domain_clean.to_string());
        }
    }
    hints
}

pub fn find_window_for_entry(entry: &HotkeyEntry) -> Option<HWND> {
    let is_web_app = entry.target_type.as_deref() == Some("browser_tab");
    let (exe_name, title_keyword) = resolve_entry_exe_and_title(entry);
    let hints = build_entry_hints(entry);
    find_window_ex(
        exe_name.as_deref(),
        title_keyword.as_deref(),
        &hints,
        is_web_app,
    )
}

fn record_hidden_window(hwnd: HWND, rule_key: &str) {
    let raw = hwnd.0 as isize;
    if raw == 0 {
        return;
    }
    if let Ok(mut guard) = hidden_windows_store().lock() {
        if let Some(existing) = guard.iter_mut().find(|r| r.hwnd_raw == raw) {
            existing.rule_key = rule_key.to_string();
        } else {
            guard.push(HiddenWindowRecord {
                hwnd_raw: raw,
                rule_key: rule_key.to_string(),
            });
        }
    }
}

fn take_hidden_windows_for_rule(rule_key: &str) -> Vec<HWND> {
    let mut to_restore = Vec::new();
    if let Ok(mut guard) = hidden_windows_store().lock() {
        let mut retained = Vec::with_capacity(guard.len());
        for rec in guard.drain(..) {
            let hwnd = HWND(rec.hwnd_raw as *mut _);
            let alive = unsafe { IsWindow(hwnd).as_bool() };
            if !alive {
                continue;
            }
            let still_hidden = unsafe { !IsWindowVisible(hwnd).as_bool() };
            if !still_hidden {
                // Window was already restored externally (e.g. via app tray icon).
                continue;
            }
            if rec.rule_key == rule_key {
                to_restore.push(hwnd);
            } else {
                retained.push(rec);
            }
        }
        *guard = retained;
    }
    to_restore
}

pub fn restore_hidden_windows_for_inactive_rules(entries: &[HotkeyEntry]) {
    let active_hide_keys: HashSet<String> = entries
        .iter()
        .filter(|e| {
            let hide_behavior = e._runtime_profile.get("hide_behavior").and_then(|v| v.as_str());
            e.enabled && wants_sw_hide(hide_behavior)
        })
        .map(entry_rule_key)
        .collect();

    let mut to_restore = Vec::new();
    if let Ok(mut guard) = hidden_windows_store().lock() {
        let mut retained = Vec::with_capacity(guard.len());
        for rec in guard.drain(..) {
            let hwnd = HWND(rec.hwnd_raw as *mut _);
            let alive = unsafe { IsWindow(hwnd).as_bool() };
            if !alive {
                continue;
            }
            let still_hidden = unsafe { !IsWindowVisible(hwnd).as_bool() };
            if !still_hidden {
                continue;
            }
            if active_hide_keys.contains(&rec.rule_key) {
                retained.push(rec);
            } else {
                to_restore.push(hwnd);
            }
        }
        *guard = retained;
    }

    for hwnd in to_restore {
        unsafe {
            let _ = ShowWindowAsync(hwnd, SW_SHOW);
        }
    }
}

pub fn restore_all_hidden_windows() {
    let drained: Vec<HiddenWindowRecord> = if let Ok(mut guard) = hidden_windows_store().lock() {
        guard.drain(..).collect()
    } else {
        return;
    };

    for rec in drained {
        let hwnd = HWND(rec.hwnd_raw as *mut _);
        unsafe {
            if IsWindow(hwnd).as_bool() && !IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindowAsync(hwnd, SW_SHOW);
            }
        }
    }
}

fn show_window_preserving_size(hwnd: HWND) {
    unsafe {
        let mut wp = WINDOWPLACEMENT::default();
        wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        let got_placement = GetWindowPlacement(hwnd, &mut wp).is_ok();

        // Check if the window is currently maximized or was maximized prior to being minimized/hidden
        let is_max = IsZoomed(hwnd).as_bool()
            || (got_placement && (wp.flags.0 & WPF_RESTORETOMAXIMIZED.0) != 0);

        if IsIconic(hwnd).as_bool() {
            // If the minimized window was previously maximized, restore it as maximized;
            // otherwise restore normal size and position.
            if is_max {
                let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
            } else {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
        } else {
            // Window is already not iconic (e.g. was hidden via SW_HIDE, or behind other windows).
            // Crucial: DO NOT call SW_RESTORE here! SW_RESTORE forces maximized windows to unmaximize!
            let _ = ShowWindow(hwnd, SW_SHOW);
            if is_max {
                let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
            }
        }

    }
}

pub fn activate_window(hwnd: HWND) {
    show_window_preserving_size(hwnd);
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOSIZE | SWP_NOMOVE | SWP_SHOWWINDOW,
        );
        let _ = SetWindowPos(
            hwnd,
            HWND_NOTOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOSIZE | SWP_NOMOVE | SWP_SHOWWINDOW,
        );

        let fg = GetForegroundWindow();
        if fg != hwnd {
            let cur_thread = GetCurrentThreadId();
            let fg_thread = GetWindowThreadProcessId(fg, None);
            if cur_thread != fg_thread && fg_thread != 0 {
                let _ = AttachThreadInput(cur_thread, fg_thread, true);
                let _ = SetForegroundWindow(hwnd);
                let _ = AttachThreadInput(cur_thread, fg_thread, false);
            } else {
                let _ = SetForegroundWindow(hwnd);
            }
        }

        // Some foreground apps refuse to yield (foreground lock / continuous
        // input). A simulated ALT tap makes this process the last-input process,
        // granting SetForegroundWindow rights; retry only when the first attempt
        // failed so normal switches stay keystroke-free.
        if GetForegroundWindow() != hwnd {
            let alt_inputs = [
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VK_MENU,
                            wScan: 0,
                            dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::KEYBD_EVENT_FLAGS(0),
                            time: 0,
                            dwExtraInfo: BINDX_EXTRA_INFO,
                        },
                    },
                },
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VK_MENU,
                            wScan: 0,
                            dwFlags: KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: BINDX_EXTRA_INFO,
                        },
                    },
                },
            ];
            SendInput(&alt_inputs, std::mem::size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(hwnd);
            debug_log(&format!(
                "activate fallback ALT-tap: fg_now={:?} target={:?}",
                GetForegroundWindow().0 as isize,
                hwnd.0 as isize
            ));
        }
    }
}

pub fn minimize_or_hide_window(hwnd: HWND, hide_behavior: &str) {
    unsafe {
        if wants_sw_hide(Some(hide_behavior)) {
            let _ = ShowWindow(hwnd, SW_HIDE);
        } else {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        }
    }
}

pub fn toggle_app_window(
    hwnd: HWND,
    hide_behavior: Option<&str>,
) {
    unsafe {
        let fg = GetForegroundWindow();
        let is_fg = fg == hwnd;
        let is_min = IsIconic(hwnd).as_bool();
        let is_vis = IsWindowVisible(hwnd).as_bool();

        if is_fg && !is_min && is_vis {
            // Already in foreground and visible: toggle to hide/minimize
            minimize_or_hide_window(hwnd, hide_behavior.unwrap_or("minimize"));
        } else {
            // Not in foreground, or minimized, or hidden: activate
            activate_window(hwnd);
        }
    }
}

fn group_roots(candidates: &[WindowCandidate]) -> Vec<WindowCandidate> {
    candidates.iter().copied().filter(|window| {
        window.is_visible && !candidates.iter().any(|other| {
            other.is_visible && other.hwnd == window.owner
        })
    }).collect()
}

fn raise_group(roots: &[WindowCandidate], focus: HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{HWND_TOP, SWP_NOACTIVATE};

    for window in roots.iter().rev().filter(|window| window.hwnd != focus) {
        unsafe {
            if !IsWindowVisible(window.hwnd).as_bool() {
                continue;
            }
            if window.is_minimized {
                show_window_preserving_size(window.hwnd);
            }
            let _ = SetWindowPos(window.hwnd, HWND_TOP, 0, 0, 0, 0,
                SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE);
        }
    }
    activate_window(focus);
}

pub fn toggle_entry_windows(entry: &HotkeyEntry, hide_behavior: Option<&str>) -> bool {
    let rule_key = entry_rule_key(entry);
    let mut tracked = take_hidden_windows_for_rule(&rule_key);
    let is_web_app = entry.target_type.as_deref() == Some("browser_tab");
    let (exe_name, title_keyword) = resolve_entry_exe_and_title(entry);
    let hints = build_entry_hints(entry);
    let candidates = collect_matching_windows(
        exe_name.as_deref(),
        title_keyword.as_deref(),
        &hints,
        is_web_app,
    );

    let roots = group_roots(&candidates);
    if let Some(focus) = tracked.pop() {
        for hwnd in tracked {
            show_window_preserving_size(hwnd);
        }
        raise_group(&roots, focus);
        return true;
    }

    let Some(target) = select_best_candidate(&candidates) else {
        return false;
    };
    debug_log(&format!("toggle {} roots={} target={:?} foreground={}",
        rule_key, roots.len(), target.hwnd, target.is_foreground));

    if !target.is_foreground || target.is_minimized || !target.is_visible {
        raise_group(&roots, target.hwnd);
        return true;
    }

    let visible_count = candidates.iter().filter(|window| window.is_visible).count();
    let action = select_hide_action(
        wants_sw_hide(hide_behavior), visible_count, target.owner.is_invalid() && !target.disabled,
    );
    let (command, verb) = match action {
        HideAction::SwHide => (SW_HIDE, "隐藏"),
        HideAction::Minimize => (SW_MINIMIZE, "最小化"),
    };
    let mut denied = false;
    for window in roots.iter().rev().filter(|window| !window.is_minimized) {
        if !unsafe { IsWindowVisible(window.hwnd).as_bool() } {
            continue;
        }
        let result = show_window_checked(window.hwnd, command);
        debug_log(&format!("{:?} hwnd={:?} result={:?}", action, window.hwnd, result));
        match result {
            Ok(true) if action == HideAction::SwHide => record_hidden_window(window.hwnd, &rule_key),
            Err(_) => denied = true,
            _ => {}
        }
    }
    if denied {
        let name = entry.name.as_deref().map(str::trim)
            .filter(|name| !name.is_empty()).unwrap_or(&entry.app);
        notify_warning(&rule_key, &format!(
            "Windows 拒绝{verb}「{name}」的部分或全部窗口（错误 5）。请检查应用权限，或在设置中开启「最高权限自启」。"
        ));
    }
    true
}

pub fn launch_app(install_path: &str) -> Result<(), String> {
    if install_path.trim().is_empty() {
        return Err("未配置可执行程序路径".to_string());
    }
    Command::new(install_path)
        .spawn()
        .map_err(|e| format!("启动程序失败: {}", e))?;
    Ok(())
}

pub fn find_running_process_path(target_exe: &str) -> Option<String> {
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        let mut found_path: Option<String> = None;
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let name = OsString::from_wide(&entry.szExeFile)
                    .to_string_lossy()
                    .trim_matches('\0')
                    .to_string();
                if name.eq_ignore_ascii_case(target_exe) {
                    if let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, entry.th32ProcessID) {
                        let mut buf = [0u16; MAX_PATH as usize];
                        let mut len = buf.len() as u32;
                        if QueryFullProcessImageNameW(
                            handle,
                            PROCESS_NAME_FORMAT(0),
                            windows::core::PWSTR(buf.as_mut_ptr()),
                            &mut len,
                        )
                        .is_ok()
                            && len > 0
                        {
                            let p = OsString::from_wide(&buf[..len as usize]).to_string_lossy().to_string();
                            let _ = windows::Win32::Foundation::CloseHandle(handle);
                            found_path = Some(p);
                            break;
                        }
                        let _ = windows::Win32::Foundation::CloseHandle(handle);
                    }
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = windows::Win32::Foundation::CloseHandle(snapshot);
        found_path
    }
}

pub fn find_app_path_from_registry(target_exe: &str) -> Option<String> {
    unsafe {
        let sub_key: Vec<u16> = format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\{}\0", target_exe)
            .encode_utf16()
            .collect();

        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(root, windows::core::PCWSTR(sub_key.as_ptr()), 0, KEY_READ, &mut hkey).is_ok() {
                let mut buf = [0u16; MAX_PATH as usize];
                let mut cb_data = (buf.len() * 2) as u32;
                let mut reg_type = REG_SZ;
                let status = RegQueryValueExW(
                    hkey,
                    windows::core::PCWSTR::null(),
                    None,
                    Some(&mut reg_type),
                    Some(buf.as_mut_ptr() as *mut u8),
                    Some(&mut cb_data),
                );
                let _ = RegCloseKey(hkey);
                if status.is_ok() && cb_data > 0 {
                    let len = (cb_data as usize / 2).saturating_sub(1);
                    let path = OsString::from_wide(&buf[..len]).to_string_lossy().to_string();
                    let trimmed = path.trim_matches('"').trim();
                    if Path::new(trimmed).exists() {
                        return Some(trimmed.to_string());
                    }
                }
            }
        }
        None
    }
}

/// A browser web app installed via "Install this site as an app", discovered by
/// scanning Start Menu shortcuts whose targets carry `--app-id=` arguments.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledWebApp {
    pub id: String,
    pub name: String,
    pub profile: String,
    pub browser_exe: String,
    /// The `--app-url` recorded in a shortcut, when one exists; used as the
    /// strongest matching signal between a BindX entry and an installed app.
    pub app_url: String,
    /// OS-level AppUserModelID (e.g. "chatgpt.com-…!App"): the launch key for
    /// installed web apps via `explorer shell:AppsFolder\<aumid>`.
    #[serde(default)]
    pub aumid: String,
}

fn utf16_needle(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn find_utf16(hay: &[u16], needle: &[u16]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Read the value of a `--key=value` style argument out of a .lnk's UTF-16 string data.
fn read_utf16_arg(hay: &[u16], key: &str) -> Option<String> {
    let pos = find_utf16(hay, &utf16_needle(key))?;
    let mut out = String::new();
    for &c in &hay[pos + key.len()..] {
        if c == 0 || c == u16::from(b' ') || c == u16::from(b'"') {
            break;
        }
        out.push(char::from_u32(c as u32)?);
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Same as read_utf16_arg but for .lnk files whose string data is stored as ANSI
/// (Windows omits the Unicode flag when every string in the shortcut is ASCII).
fn read_ansi_arg(bytes: &[u8], key: &str) -> Option<String> {
    let nb = key.as_bytes();
    let pos = bytes.windows(nb.len()).position(|w| w == nb)?;
    let mut out = String::new();
    for &c in &bytes[pos + nb.len()..] {
        if c == 0 || c == b' ' || c == b'"' {
            break;
        }
        out.push(c as char);
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn read_lnk_arg(bytes: &[u8], hay: &[u16], key: &str) -> Option<String> {
    read_utf16_arg(hay, key).or_else(|| read_ansi_arg(bytes, key))
}

/// Browser roots that keep a per-profile installed-web-app registry on disk.
fn browser_roots() -> Vec<(&'static str, std::path::PathBuf)> {
    let Some(local) = dirs::data_local_dir() else { return Vec::new() };
    vec![
        ("msedge.exe", local.join("Microsoft").join("Edge").join("User Data")),
        ("chrome.exe", local.join("Google").join("Chrome").join("User Data")),
    ]
}

/// Collect app-id → app-url pairs from Start Menu / Desktop shortcut arguments.
/// Only a supplementary source: shortcuts exist for pinned / autostart apps,
/// not necessarily for every installed one.
fn shortcut_app_urls() -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    let mut stack = Vec::new();
    if let Some(d) = dirs::data_dir() {
        stack.push(d.join("Microsoft").join("Windows").join("Start Menu").join("Programs"));
    }
    if let Some(d) = dirs::desktop_dir() {
        stack.push(d);
    }
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for ent in rd.flatten() {
            let path = ent.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) != Some("lnk") {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else { continue };
            let hay: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let id = read_lnk_arg(&bytes, &hay, "--app-id=");
            let url = read_lnk_arg(&bytes, &hay, "--app-url=");
            if let (Some(id), Some(url)) = (id, url) {
                map.entry(id).or_insert(url);
            }
        }
    }
    map
}

/// Display name of an installed web app: the `_crx__<id>\<name>.ico` file name.
fn web_app_display_name(web_apps: &std::path::Path, id: &str) -> String {
    let Ok(rd) = std::fs::read_dir(web_apps.join(format!("_crx__{}", id))) else {
        return String::new();
    };
    for ent in rd.flatten() {
        let p = ent.path();
        if p.extension().and_then(|e| e.to_str()) == Some("ico") {
            if let Some(stem) = p.file_stem() {
                return stem.to_string_lossy().to_string();
            }
        }
    }
    String::new()
}

/// Enumerate installed browser web apps from each browser profile's own registry
/// (`<profile>\Web Applications\Manifest Resources\<id>`), which exists for every
/// installed app regardless of shortcuts or autostart settings. Browser family and
/// profile name come from the directory structure; display names from the icon file;
/// shortcut arguments only supplement the URL→id pairing.
pub fn list_installed_web_apps() -> Vec<InstalledWebApp> {
    let mut out = Vec::new();
    let url_pairs = shortcut_app_urls();
    for (browser_exe, root) in browser_roots() {
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        for profile_ent in rd.flatten() {
            let web_apps = profile_ent.path().join("Web Applications");
            if !web_apps.is_dir() {
                continue;
            }
            let profile = profile_ent.file_name().to_string_lossy().to_string();
            let Ok(mr) = std::fs::read_dir(web_apps.join("Manifest Resources")) else {
                continue;
            };
            for id_ent in mr.flatten() {
                if !id_ent.path().is_dir() {
                    continue;
                }
                let id = id_ent.file_name().to_string_lossy().to_string();
                out.push(InstalledWebApp {
                    name: web_app_display_name(&web_apps, &id),
                    app_url: url_pairs.get(&id).cloned().unwrap_or_default(),
                    id,
                    profile: profile.clone(),
                    browser_exe: browser_exe.to_string(),
                    aumid: String::new(),
                });
            }
        }
    }
    out
}

/// AppUserModelID of a window — the OS-level identity of installed web apps
/// (e.g. "chatgpt.com-DFCB3CE4_…!App"). This is also what backs the Start Menu
/// tiles that have no .lnk behind them.
pub fn window_aumid(hwnd: HWND) -> Option<String> {
    use windows::Win32::UI::Shell::PropertiesSystem::{
        SHGetPropertyStoreForWindow, IPropertyStore, PROPERTYKEY,
    };
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        let key = PROPERTYKEY {
            fmtid: windows::core::GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
            pid: 5,
        };
        let v = store.GetValue(&key as *const PROPERTYKEY).ok()?;
        let r = v.as_raw();
        let vt = r.Anonymous.Anonymous.vt;
        if vt != 8 && vt != 31 {
            return None;
        }
        let p = r.Anonymous.Anonymous.Anonymous.bstrVal as *const u16;
        if p.is_null() {
            return None;
        }
        let mut n = 0usize;
        while *p.add(n) != 0 {
            n += 1;
        }
        if n == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(p, n)))
    }
}

fn process_name_for_pid(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; MAX_PATH as usize];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return None;
        }
        let path = OsString::from_wide(&buf[..len as usize])
            .to_string_lossy()
            .to_lowercase();
        path.rsplit(['\\', '/']).next().map(|s| s.to_string())
    }
}

#[allow(dead_code)]
fn cmd_arg(cmd: &str, key: &str) -> Option<String> {
    let i = cmd.find(key)?;
    let mut rest = &cmd[i + key.len()..];
    if let Some(stripped) = rest.strip_prefix('"') {
        rest = stripped;
        let end = rest.find('"').unwrap_or(rest.len());
        let v = &rest[..end];
        return if v.is_empty() { None } else { Some(v.to_string()) };
    }
    let end = rest.find(' ').unwrap_or(rest.len());
    let v = &rest[..end];
    if v.is_empty() {
        None
    } else {
        Some(v.to_string())
    }
}

/// Harvest installed web apps from **open app windows**: each carries an
/// AppUserModelID (the OS launch key) plus its window title (display name).
///
/// Why windows and not process command lines: Chromium uses a handoff model —
/// launching an app while the browser runs delegates the window to the existing
/// browser process, whose command line never shows --app-id. The window's AUMID
/// is the only contract that survives the handoff.
pub fn harvest_running_web_apps() -> Vec<InstalledWebApp> {
    let mut out: Vec<InstalledWebApp> = Vec::new();

    unsafe extern "system" fn proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let out = &mut *(lparam.0 as *mut Vec<InstalledWebApp>);
        if IsWindowVisible(hwnd).as_bool() {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let browser = match process_name_for_pid(pid).as_deref() {
                Some("msedge.exe") => "msedge.exe",
                Some("chrome.exe") => "chrome.exe",
                _ => "",
            };
            if !browser.is_empty() {
                if let Some(aumid) = window_aumid(hwnd) {
                    if aumid.ends_with("!App") && !out.iter().any(|a| a.aumid == aumid) {
                        let len = GetWindowTextLengthW(hwnd);
                        let mut name = String::new();
                        if len > 0 {
                            let mut buf = vec![0u16; len as usize + 1];
                            let got = GetWindowTextW(hwnd, &mut buf);
                            if got > 0 {
                                name = String::from_utf16_lossy(&buf[..got as usize]);
                            }
                        }
                        if !name.is_empty() {
                            out.push(InstalledWebApp {
                                id: aumid.clone(),
                                name,
                                profile: String::new(),
                                browser_exe: browser.to_string(),
                                app_url: String::new(),
                                aumid,
                            });
                        }
                    }
                }
            }
        }
        BOOL(1)
    }

    unsafe {
        let _ = EnumWindows(Some(proc), LPARAM(&mut out as *mut Vec<InstalledWebApp> as isize));
    }
    out
}

/// Machine-local cache so a web app learned once is recognized ever after,
/// even while its window is closed. Never part of the synced config.
fn web_apps_cache_path() -> Option<std::path::PathBuf> {
    dirs::data_local_dir().map(|d| d.join("BindX").join("webapps_cache.json"))
}

fn load_web_apps_cache() -> Vec<InstalledWebApp> {
    web_apps_cache_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<Vec<InstalledWebApp>>(&s).ok())
        .unwrap_or_default()
}

fn save_web_apps_cache(cache: &[InstalledWebApp]) {
    if let Some(p) = web_apps_cache_path() {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(s) = serde_json::to_string(cache) {
            let _ = std::fs::write(p, s);
        }
    }
}

/// Live view of installed web apps: machine-local cache (topped up from running
/// app processes right now) merged with the on-disk profile registry and any
/// shortcut URL pairings.
pub fn refresh_installed_web_apps() -> Vec<InstalledWebApp> {
    let reg_pwas = list_windows_pwa_apps();
    let running_apps = harvest_running_web_apps();
    let old_cache = load_web_apps_cache();

    // 1. Live Windows AppModel PWA Registry comes FIRST (authoritative, reflects uninstall/reinstall)
    let mut apps: Vec<InstalledWebApp> = reg_pwas.clone();

    // 2. Merge live open web app windows
    for h in &running_apps {
        if let Some(slot) = apps.iter_mut().find(|c| {
            (!c.aumid.is_empty() && c.aumid == h.aumid) || (c.id == h.id && c.profile == h.profile)
        }) {
            if slot.app_url.is_empty() && !h.app_url.is_empty() {
                slot.app_url = h.app_url.clone();
            }
            if slot.name.is_empty() && !h.name.is_empty() {
                slot.name = h.name.clone();
            }
        } else {
            apps.push(h.clone());
        }
    }

    // 3. Retain cached entries only if they are still valid (purge uninstalled/dead AUMIDs and non-PWA UWP pollution)
    for cached in &old_cache {
        if cached.aumid.ends_with("!App") || cached.aumid.ends_with("!app") {
            let still_installed = reg_pwas.iter().any(|p| p.aumid == cached.aumid)
                || running_apps.iter().any(|h| h.aumid == cached.aumid);
            if !still_installed || !is_pwa_aumid(&cached.aumid) {
                continue;
            }
        }
        if !apps.iter().any(|a| {
            (!a.aumid.is_empty() && a.aumid == cached.aumid) || (a.id == cached.id && a.profile == cached.profile)
        }) {
            apps.push(cached.clone());
        }
    }

    let cache_changed = apps.len() != old_cache.len()
        || apps.iter().zip(old_cache.iter()).any(|(a, b)| {
            a.aumid != b.aumid || a.id != b.id || a.name != b.name || a.app_url != b.app_url
        });
    if cache_changed {
        save_web_apps_cache(&apps);
    }

    for reg in list_installed_web_apps() {
        match apps.iter_mut().find(|a| a.id == reg.id && a.profile == reg.profile) {
            Some(slot) => {
                if slot.name.is_empty() && !reg.name.is_empty() {
                    slot.name = reg.name;
                }
                if slot.app_url.is_empty() && !reg.app_url.is_empty() {
                    slot.app_url = reg.app_url;
                }
            }
            None => apps.push(reg),
        }
    }
    apps
}

fn url_origin(url: &str) -> String {
    let t = url.trim().to_lowercase();
    match t.find("://") {
        Some(i) => {
            let rest = &t[i + 3..];
            let end = rest.find('/').unwrap_or(rest.len());
            t[..i + 3 + end].to_string()
        }
        None => String::new(),
    }
}

fn url_norm(url: &str) -> String {
    url.trim().to_lowercase().trim_end_matches('/').to_string()
}

/// Match a BindX entry against the installed web apps.
///
/// 1. URL pairing: an app whose recorded `--app-url` shares the entry URL's origin,
///    or where one normalized URL is a prefix of the other (recorded URLs carry
///    launch query params the user never types).
/// 2. Name affinity: the entry's title keyword / display name contained in (or
///    containing) an app's display name — covers apps without any shortcut,
///    since the registry and icon name always exist.
///
/// `hints` should carry the entry's title_keyword and name.
pub fn find_installed_web_app_for_url(url: &str, hints: &[String]) -> Option<InstalledWebApp> {
    let apps = refresh_installed_web_apps();

    let want = url_norm(url);
    if !want.is_empty() {
        let want_origin = url_origin(url);
        if let Some(app) = apps.iter().find(|a| {
            if a.app_url.trim().is_empty() {
                let aumid_low = a.aumid.to_lowercase();
                if !want_origin.is_empty() {
                    let domain = want_origin.trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/');
                    if !domain.is_empty() && aumid_low.contains(domain) {
                        return true;
                    }
                }
                return false;
            }
            let got = url_norm(&a.app_url);
            url_origin(&a.app_url) == want_origin || got.starts_with(&want) || want.starts_with(&got)
        }) {
            return Some(app.clone());
        }
    }

    let hints: Vec<String> = hints
        .iter()
        .map(|h| h.trim().to_lowercase())
        .filter(|h| h.chars().count() >= 2)
        .collect();
    if hints.is_empty() {
        return None;
    }
    apps.iter().find(|a| {
        let name = a.name.trim().to_lowercase();
        let aumid_low = a.aumid.trim().to_lowercase();
        (!name.is_empty() && hints.iter().any(|h| name.contains(h.as_str()) || h.contains(name.as_str())))
            || (!aumid_low.is_empty() && hints.iter().any(|h| aumid_low.contains(h.as_str())))
    }).cloned()
}

pub fn launch_installed_web_app(app: &InstalledWebApp) -> Result<(), String> {
    if !app.aumid.is_empty() {
        return std::process::Command::new("explorer.exe")
            .arg(format!("shell:AppsFolder\\{}", app.aumid))
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("以 AUMID 启动已安装应用失败: {}", e));
    }
    let path = resolve_app_executable_path(&app.browser_exe)
        .ok_or_else(|| format!("未找到浏览器: {}", app.browser_exe))?;
    let profile = if app.profile.is_empty() { "Default" } else { &app.profile };
    Command::new(&path)
        .arg(format!("--profile-directory={}", profile))
        .arg(format!("--app-id={}", app.id))
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("启动已安装网页应用失败: {}", e))
}

/// Look up an app's install path via the uninstall registry (HKCU/HKLM, both
/// 64/32-bit views). Catches per-user installers (Termius, VS Code, etc.) that
/// have no App Paths entry. Matches DisplayName prefix, then prefers
/// DisplayIcon and falls back to InstallLocation\<exe>.
unsafe fn reg_string(hkey: HKEY, value: &str) -> Option<String> {
    use windows::Win32::System::Registry::RegQueryValueExW;
    let value_wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = vec![0u16; 512];
    let mut cb_data = (buf.len() * 2) as u32;
    let mut reg_type = REG_SZ;
    let status = RegQueryValueExW(
        hkey,
        windows::core::PCWSTR(value_wide.as_ptr()),
        None,
        Some(&mut reg_type),
        Some(buf.as_mut_ptr() as *mut u8),
        Some(&mut cb_data),
    );
    if status.is_ok() && cb_data > 0 {
        let len = (cb_data as usize / 2).saturating_sub(1);
        return Some(OsString::from_wide(&buf[..len]).to_string_lossy().to_string());
    }
    None
}

/// Enumerate installed PWA applications registered with Windows AppModel
/// (e.g. Edge and Chrome web apps installed via "Install site as app").
/// Registered under:
/// HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Families
pub fn list_windows_pwa_apps() -> Vec<InstalledWebApp> {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };

    let mut out = Vec::new();
    let families_path = "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\Repository\\Families";
    let families_wide: Vec<u16> = families_path.encode_utf16().chain(std::iter::once(0)).collect();

    let mut h_families = HKEY::default();
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            windows::core::PCWSTR(families_wide.as_ptr()),
            0,
            KEY_READ,
            &mut h_families,
        ).is_err() {
            return out;
        }

        let packages_base = "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\Repository\\Packages";

        let mut index = 0u32;
        loop {
            let mut name_buf = [0u16; 256];
            let mut name_len = name_buf.len() as u32;
            let rc = RegEnumKeyExW(
                h_families,
                index,
                windows::core::PWSTR(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                windows::core::PWSTR::null(),
                None,
                None,
            );
            if rc.is_err() {
                break;
            }
            index += 1;

            let family_name = OsString::from_wide(&name_buf[..name_len as usize]).to_string_lossy().to_string();

            // PWA family names strictly follow: <domain.tld>-<8-HEX-HASH>_<PUBLISHER_ID>
            // E.g. "chatgpt.com-DFCB3CE4_ch69rtgtz055j" or "www.qianwen.com-A99A5E84_gr2d9dnezjevw"
            let Some((domain, _hash)) = parse_pwa_family(&family_name) else {
                continue;
            };

            let aumid = format!("{}!App", family_name);
            let app_url = format!("https://{}/", domain);

            // Open the family subkey to verify an installed package exists and read its DisplayName
            let family_sub_path = format!("{}\\{}", families_path, family_name);
            let family_sub_wide: Vec<u16> = family_sub_path.encode_utf16().chain(std::iter::once(0)).collect();
            let mut h_family_sub = HKEY::default();
            let mut display_name = String::new();
            let mut has_installed_pkg = false;

            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                windows::core::PCWSTR(family_sub_wide.as_ptr()),
                0,
                KEY_READ,
                &mut h_family_sub,
            ).is_ok() {
                let mut pkg_buf = [0u16; 256];
                let mut pkg_len = pkg_buf.len() as u32;
                if RegEnumKeyExW(
                    h_family_sub,
                    0,
                    windows::core::PWSTR(pkg_buf.as_mut_ptr()),
                    &mut pkg_len,
                    None,
                    windows::core::PWSTR::null(),
                    None,
                    None,
                ).is_ok() {
                    let pkg_name = OsString::from_wide(&pkg_buf[..pkg_len as usize]).to_string_lossy().to_string();
                    let pkg_path = format!("{}\\{}", packages_base, pkg_name);
                    let pkg_wide: Vec<u16> = pkg_path.encode_utf16().chain(std::iter::once(0)).collect();
                    let mut h_pkg = HKEY::default();
                    if RegOpenKeyExW(
                        HKEY_CURRENT_USER,
                        windows::core::PCWSTR(pkg_wide.as_ptr()),
                        0,
                        KEY_READ,
                        &mut h_pkg,
                    ).is_ok() {
                        has_installed_pkg = true;
                        if let Some(dn) = reg_string(h_pkg, "DisplayName") {
                            display_name = dn;
                        }
                        let _ = RegCloseKey(h_pkg);
                    }
                }
                let _ = RegCloseKey(h_family_sub);
            }

            if !has_installed_pkg {
                continue;
            }

            if display_name.is_empty() {
                display_name = domain.split('.').next().unwrap_or(domain).to_string();
            }

            out.push(InstalledWebApp {
                id: aumid.clone(),
                name: display_name,
                profile: String::new(),
                browser_exe: "msedge.exe".to_string(),
                app_url,
                aumid,
            });
        }

        let _ = RegCloseKey(h_families);
    }

    out
}


fn find_app_path_from_uninstall(exe_name: &str) -> Option<String> {
    use windows::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY};
    let base = exe_name.to_lowercase();
    let base = base.trim_end_matches(".exe");

    unsafe {
        for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
            for view in [
                "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
                "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            ] {
                let view_wide: Vec<u16> = view.encode_utf16().chain(std::iter::once(0)).collect();
                let mut hkey = HKEY::default();
                if RegOpenKeyExW(
                    root,
                    windows::core::PCWSTR(view_wide.as_ptr()),
                    0,
                    KEY_READ,
                    &mut hkey,
                )
                .is_err()
                {
                    continue;
                }
                let mut index = 0u32;
                loop {
                    let mut name_buf = [0u16; 256];
                    let mut name_len = name_buf.len() as u32;
                    let rc = RegEnumKeyExW(
                        hkey,
                        index,
                        windows::core::PWSTR(name_buf.as_mut_ptr()),
                        &mut name_len,
                        None,
                        windows::core::PWSTR::null(),
                        None,
                        None,
                    );
                    if rc.is_err() {
                        break;
                    }
                    index += 1;
                    let mut sub = HKEY::default();
                    let sub_wide: Vec<u16> = OsString::from_wide(&name_buf[..name_len as usize])
                        .to_string_lossy()
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    if RegOpenKeyExW(
                        hkey,
                        windows::core::PCWSTR(sub_wide.as_ptr()),
                        0,
                        KEY_READ,
                        &mut sub,
                    )
                    .is_err()
                    {
                        continue;
                    }
                    let display = reg_string(sub, "DisplayName").unwrap_or_default();
                    let matched = display.to_lowercase().starts_with(base);
                    let mut found = None;
                    if matched {
                        if let Some(icon) = reg_string(sub, "DisplayIcon") {
                            let cand = icon
                                .trim_matches('"')
                                .split(',')
                                .next()
                                .unwrap_or_default()
                                .trim()
                                .to_string();
                            if cand.to_lowercase().ends_with(".exe") && Path::new(&cand).is_file() {
                                found = Some(cand);
                            }
                        }
                        if found.is_none() {
                            if let Some(loc) = reg_string(sub, "InstallLocation") {
                                let cand = Path::new(loc.trim_matches('"')).join(exe_name);
                                if cand.is_file() {
                                    found = Some(cand.to_string_lossy().to_string());
                                }
                            }
                        }
                    }
                    let _ = RegCloseKey(sub);
                    if let Some(p) = found {
                        let _ = RegCloseKey(hkey);
                        return Some(p);
                    }
                }
                let _ = RegCloseKey(hkey);
            }
        }
        None
    }
}

pub fn resolve_app_executable_path(exe_name: &str) -> Option<String> {
    let norm = normalize_exe_name(exe_name);
    for name in [&norm as &str, exe_name] {
        if let Some(p) = find_running_process_path(name) {
            return Some(p);
        }
        if let Some(p) = find_app_path_from_registry(name) {
            return Some(p);
        }
        if let Some(p) = find_app_path_from_uninstall(name) {
            return Some(p);
        }
    }
    let mut common_dirs: Vec<String> = vec![
        r"C:\Program Files".to_string(),
        r"C:\Program Files (x86)".to_string(),
        r"D:\Program Files".to_string(),
        r"D:\Program Files (x86)".to_string(),
    ];
    if let Some(local) = dirs::data_local_dir() {
        common_dirs.push(local.join("Programs").to_string_lossy().to_string());
    }
    for dir in &common_dirs {
        let candidate = Path::new(dir).join(exe_name);
        if candidate.exists() {
            return Some(candidate.to_string_lossy().to_string());
        }
        // Per-user installers nest one level deep (e.g. %LOCALAPPDATA%\Programs\Termius\Termius.exe)
        if let Ok(rd) = std::fs::read_dir(dir) {
            for ent in rd.flatten() {
                let candidate = ent.path().join(exe_name);
                if candidate.is_file() {
                    return Some(candidate.to_string_lossy().to_string());
                }
            }
        }
    }
    None
}


/// Open a URL in a browser, either as a standalone app-mode window or as a tab.
///
/// - `app_window = true`: launch the browser with `--app=<url>`, yielding a standalone
///   window without tab strip / address bar (the "installed web app" look). Requires a
///   resolvable browser exe; probes common browsers when none is configured.
/// - `app_window = false`: reuse a running browser instance (new tab), falling back to
///   ShellExecuteW so the system default handler picks the browser.
pub fn open_url_in_browser(url: &str, browser_exe: Option<&str>, app_window: bool) -> Result<(), String> {
    if url.trim().is_empty() {
        return Err("目标 URL 为空".to_string());
    }

    if app_window {
        let candidates: Vec<&str> = match browser_exe.filter(|e| !e.trim().is_empty()) {
            Some(exe) => vec![exe],
            None => vec!["msedge.exe", "chrome.exe"],
        };
        for exe in candidates {
            if let Some(browser_path) = resolve_app_executable_path(exe) {
                return Command::new(&browser_path)
                    .arg(format!("--app={}", url))
                    .spawn()
                    .map(|_| ())
                    .map_err(|e| format!("启动 app 窗口失败: {}", e));
            }
        }
        // No known browser resolved: fall through to the default handler below.
    } else if let Some(exe) = browser_exe.filter(|e| !e.trim().is_empty()) {
        // If a specific browser exe is requested and we can find it, launch it directly with the URL.
        // Many browsers accept a URL as argument and will open it in an existing window.
        if let Some(browser_path) = resolve_app_executable_path(exe) {
            let _ = Command::new(&browser_path).arg(url).spawn();
            return Ok(());
        }
    }

    // Fallback: ShellExecuteW with "open" verb – the system picks the default browser and
    // reuses an existing browser instance (opens a new tab, not a new window).
    let url_wide: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    let verb_wide: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();

    unsafe {
        let result = ShellExecuteW(
            HWND::default(),
            windows::core::PCWSTR(verb_wide.as_ptr()),
            windows::core::PCWSTR(url_wide.as_ptr()),
            windows::core::PCWSTR::null(),
            windows::core::PCWSTR::null(),
            windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
        );
        if result.0 as isize > 32 {
            Ok(())
        } else {
            Err(format!("ShellExecuteW 失败，返回值: {}", result.0 as isize))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn toggle_restores_both_windows_and_owned_popup() {
        use windows::core::w;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
        };

        let exe = std::env::current_exe().unwrap();
        let entry = sample_entry("group-test", exe.file_name().unwrap().to_str(), Some("BindX group"));
        unsafe {
            let create = |owner: HWND| {
                CreateWindowExW(
                    Default::default(), w!("STATIC"), w!("BindX group"),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE, 0, 0, 240, 120,
                    owner, None, None, None,
                ).unwrap()
            };
            let main = create(HWND::default());
            let peer = create(HWND::default());
            let popup = create(main);
            activate_window(popup);
            assert_eq!(GetForegroundWindow(), popup);
            assert!(toggle_entry_windows(&entry, Some("hide")));
            assert!(IsIconic(main).as_bool() && IsIconic(peer).as_bool());
            assert!(!IsWindowVisible(popup).as_bool());
            assert!(toggle_entry_windows(&entry, Some("hide")));
            for hwnd in [popup, peer, main] {
                assert!(IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool());
                DestroyWindow(hwnd).unwrap();
            }
        }
    }

    #[test]
    fn group_keeps_minimized_peers_and_skips_hidden_helpers_and_owned_dialogs() {
        let make_window = |id: usize| WindowCandidate {
            hwnd: HWND(id as *mut _),
            owner: HWND::default(),
            disabled: false,
            is_visible: true,
            is_foreground: false,
            is_minimized: false,
            score: 0,
        };
        let main = WindowCandidate { disabled: true, ..make_window(1) };
        let peer = WindowCandidate { is_minimized: true, ..make_window(2) };
        let dialog = WindowCandidate {
            owner: main.hwnd, is_foreground: true, ..make_window(3)
        };
        let helper = WindowCandidate { is_visible: false, ..make_window(4) };
        let windows = [dialog, main, peer, helper];
        let roots = group_roots(&windows);
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0].hwnd, main.hwnd);
        assert_eq!(roots[1].hwnd, peer.hwnd);
        assert_eq!(select_best_candidate(&windows).unwrap().hwnd, dialog.hwnd);
        assert_eq!(group_roots(&[dialog])[0].hwnd, dialog.hwnd);
    }

    fn sample_entry(app: &str, exe_name: Option<&str>, title_keyword: Option<&str>) -> HotkeyEntry {
        HotkeyEntry {
            app: app.to_string(),
            hotkey: "CTRL+ALT+E".to_string(),
            launch_if_not_running: true,
            install_path: String::new(),
            enabled: true,
            _runtime_profile: serde_json::json!({ "hide_behavior": "hide" }),
            target_type: Some("win32".to_string()),
            name: Some(app.to_string()),
            exe_name: exe_name.map(|s| s.to_string()),
            title_keyword: title_keyword.map(|s| s.to_string()),
            tab_url: None,
            tab_mode: None,
            tray_aware: None,
            extra: HashMap::new(),
        }
    }

    #[test]
    fn hide_action_downgrades_to_minimize_for_multi_window_and_owned_windows() {
        assert_eq!(select_hide_action(false, 1, true), HideAction::Minimize);
        assert_eq!(select_hide_action(true, 1, true), HideAction::SwHide);
        assert_eq!(select_hide_action(true, 2, true), HideAction::Minimize);
        assert_eq!(select_hide_action(true, 1, false), HideAction::Minimize);
        assert_eq!(select_hide_action(true, 2, false), HideAction::Minimize);
    }

    #[test]
    fn wants_sw_hide_recognizes_hide_and_tray_only() {
        assert!(!wants_sw_hide(None));
        assert!(!wants_sw_hide(Some("minimize")));
        assert!(wants_sw_hide(Some("hide")));
        assert!(wants_sw_hide(Some("HIDE")));
        assert!(wants_sw_hide(Some("tray")));
        assert!(wants_sw_hide(Some("taskbar_hidden")));
    }

    #[test]
    fn best_candidate_prefers_foreground_then_visible_highest_score() {
        let candidates = vec![
            CandidateMeta {
                index: 0,
                is_visible: true,
                is_foreground: false,
                score: 230,
            },
            CandidateMeta {
                index: 1,
                is_visible: true,
                is_foreground: true,
                score: 180,
            },
            CandidateMeta {
                index: 2,
                is_visible: false,
                is_foreground: false,
                score: 230,
            },
        ];
        assert_eq!(select_best_candidate_index(&candidates), Some(1));

        let no_fg = vec![
            CandidateMeta {
                index: 0,
                is_visible: true,
                is_foreground: false,
                score: 180,
            },
            CandidateMeta {
                index: 1,
                is_visible: false,
                is_foreground: false,
                score: 230,
            },
        ];
        assert_eq!(select_best_candidate_index(&no_fg), Some(0));
    }

    #[test]
    fn rule_key_survives_hotkey_change_but_isolates_distinct_titles() {
        let mut e1 = sample_entry("Obsidian", Some("obsidian.exe"), None);
        let mut e2 = sample_entry("Obsidian", Some("obsidian.exe"), None);
        e2.hotkey = "CTRL+ALT+O".to_string();
        assert_eq!(entry_rule_key(&e1), entry_rule_key(&e2));

        e1.target_type = Some("browser_tab".to_string());
        e1.exe_name = Some("msedge.exe".to_string());
        e1.title_keyword = Some("ChatGPT".to_string());

        let mut e3 = e1.clone();
        e3.title_keyword = Some("Gemini".to_string());
        assert_ne!(entry_rule_key(&e1), entry_rule_key(&e3));
    }
}
