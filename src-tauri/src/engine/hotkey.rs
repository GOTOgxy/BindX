use crate::config::HotkeyEntry;
use crate::engine::win32::{
    find_installed_web_app_for_url, find_running_process_path, get_vk_code, launch_app,
    launch_installed_web_app, open_url_in_browser, resolve_app_executable_path,
    restore_all_hidden_windows, restore_hidden_windows_for_inactive_rules, toggle_entry_windows,
};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, PostThreadMessageW, TranslateMessage, MSG, WM_HOTKEY, WM_QUIT,
    WM_USER,
};

const WM_HOTKEY_RELOAD: u32 = WM_USER + 101;
const WM_HOTKEY_PAUSE: u32 = WM_USER + 102;
const WM_HOTKEY_RESUME: u32 = WM_USER + 103;

pub struct RegisteredRule {
    pub id: i32,
    pub entry: HotkeyEntry,
}

pub struct HotkeyEngine {
    thread_id: Arc<AtomicU32>,
    running: Arc<AtomicBool>,
    rules: Arc<Mutex<Vec<HotkeyEntry>>>,
    toggle_window_sender: Arc<Mutex<Option<Box<dyn Fn() + Send + Sync + 'static>>>>,
}

impl HotkeyEngine {
    pub fn new() -> Self {
        Self {
            thread_id: Arc::new(AtomicU32::new(0)),
            running: Arc::new(AtomicBool::new(false)),
            rules: Arc::new(Mutex::new(Vec::new())),
            toggle_window_sender: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_toggle_window_handler<F>(&self, handler: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        let mut h = self.toggle_window_sender.lock().unwrap();
        *h = Some(Box::new(handler));
    }

    pub fn start(&self, initial_entries: Vec<HotkeyEntry>) {
        if self.running.load(Ordering::SeqCst) {
            self.reload(initial_entries);
            return;
        }

        {
            let mut r = self.rules.lock().unwrap();
            *r = initial_entries;
        }

        self.running.store(true, Ordering::SeqCst);

        let thread_id_atomic = self.thread_id.clone();
        let running_atomic = self.running.clone();
        let rules_mutex = self.rules.clone();
        let toggle_cb_mutex = self.toggle_window_sender.clone();

        thread::spawn(move || {
            let tid = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
            thread_id_atomic.store(tid, Ordering::SeqCst);

            let mut active_registered: Vec<RegisteredRule> = Vec::new();

            // Initial registration
            register_all(&mut active_registered, &rules_mutex);

            let mut msg = MSG::default();
            unsafe {
                while running_atomic.load(Ordering::SeqCst) {
                    let b_ret = GetMessageW(&mut msg, HWND::default(), 0, 0);
                    if b_ret.0 == 0 || b_ret.0 == -1 {
                        break;
                    }

                    if msg.message == WM_HOTKEY_RELOAD {
                        unregister_all(&mut active_registered);
                        register_all(&mut active_registered, &rules_mutex);
                        continue;
                    }

                    if msg.message == WM_HOTKEY_PAUSE {
                        unregister_all(&mut active_registered);
                        continue;
                    }

                    if msg.message == WM_HOTKEY_RESUME {
                        unregister_all(&mut active_registered);
                        register_all(&mut active_registered, &rules_mutex);
                        continue;
                    }

                    if msg.message == WM_HOTKEY {
                        let hotkey_id = msg.wParam.0 as i32;
                        if let Some(rule) = active_registered.iter().find(|r| r.id == hotkey_id) {
                            handle_hotkey_trigger(&rule.entry, &toggle_cb_mutex);
                        }
                    }

                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                unregister_all(&mut active_registered);
            }

            thread_id_atomic.store(0, Ordering::SeqCst);
        });
    }

    pub fn reload(&self, new_entries: Vec<HotkeyEntry>) {
        restore_hidden_windows_for_inactive_rules(&new_entries);
        {
            let mut r = self.rules.lock().unwrap();
            *r = new_entries;
        }

        let tid = self.thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_HOTKEY_RELOAD, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0));
            }
        }
    }

    pub fn pause(&self) {
        let tid = self.thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_HOTKEY_PAUSE, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0));
            }
        }
    }

    pub fn resume(&self) {
        let tid = self.thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_HOTKEY_RESUME, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0));
            }
        }
    }

    pub fn stop(&self) {
        restore_all_hidden_windows();
        if !self.running.load(Ordering::SeqCst) {
            return;
        }
        self.running.store(false, Ordering::SeqCst);

        let tid = self.thread_id.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, windows::Win32::Foundation::WPARAM(0), windows::Win32::Foundation::LPARAM(0));
            }
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }
}

fn register_all(
    active: &mut Vec<RegisteredRule>,
    rules_mutex: &Arc<Mutex<Vec<HotkeyEntry>>>,
) {
    let entries = {
        let lock = rules_mutex.lock().unwrap();
        lock.clone()
    };

    let mut id_counter = 1;
    for entry in entries {
        if !entry.enabled {
            continue;
        }

        if let Some((mods, vk)) = parse_hotkey(&entry.hotkey) {
            unsafe {
                let ok = RegisterHotKey(HWND::default(), id_counter, mods | MOD_NOREPEAT, vk);
                if ok.is_ok() {
                    active.push(RegisteredRule {
                        id: id_counter,
                        entry,
                    });
                    id_counter += 1;
                }
            }
        }
    }
}

fn unregister_all(active: &mut Vec<RegisteredRule>) {
    unsafe {
        for rule in active.drain(..) {
            let _ = UnregisterHotKey(HWND::default(), rule.id);
        }
    }
}

fn parse_hotkey(hotkey_str: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let parts: Vec<&str> = hotkey_str.split('+').map(|s| s.trim()).collect();
    let mut mods = HOT_KEY_MODIFIERS(0);
    let mut vk_code: Option<u32> = None;

    for part in parts {
        let upper = part.to_uppercase();
        match upper.as_str() {
            "CTRL" | "CONTROL" => mods |= MOD_CONTROL,
            "ALT" | "MENU" => mods |= MOD_ALT,
            "SHIFT" => mods |= MOD_SHIFT,
            "WIN" | "WINDOWS" => mods |= MOD_WIN,
            _ => {
                if let Some(vk) = get_vk_code(part) {
                    vk_code = Some(vk.0 as u32);
                }
            }
        }
    }

    let vk = vk_code?;
    Some((mods, vk))
}

fn handle_hotkey_trigger(
    entry: &HotkeyEntry,
    toggle_cb: &Arc<Mutex<Option<Box<dyn Fn() + Send + Sync + 'static>>>>,
) {
    crate::engine::win32::debug_log(&format!("hotkey trigger app={} name={:?}", entry.app, entry.name));
    // 1. Check if this is BindX itself
    if entry.app == "hot_key_manager" || entry.name.as_deref() == Some("BindX") {
        if let Some(cb) = toggle_cb.lock().unwrap().as_ref() {
            cb();
        }
        return;
    }

    let hide_behavior = entry._runtime_profile.get("hide_behavior")
        .and_then(|v| v.as_str());

    // Toggle matching windows (restores any BindX-hidden windows first; downgrades unsafe
    // SW_HIDE to minimize on multi-window / owned windows).
    if toggle_entry_windows(entry, hide_behavior) {
        return;
    }

    let exe_name = match entry.target_type.as_deref() {
        Some("browser_tab") => entry.exe_name.as_deref(),
        Some("builtin") | _ => {
            if let Some(ref e) = entry.exe_name {
                Some(e.as_str())
            } else {
                match entry.app.to_lowercase().as_str() {
                    "cloudmusic" => Some("cloudmusic.exe"),
                    "wechat" => Some("WeChat.exe"),
                    "termius" => Some("Termius.exe"),
                    "zotero" => Some("zotero.exe"),
                    "vscode" | "code" => Some("Code.exe"),
                    "terminal" => Some("wt.exe"),
                    _ => None,
                }
            }
        }
    };

    // Window was not found!
    // Either the app is running in tray without an active window (e.g. QQ Music / NetEase Cloud Music),
    // or the app has not been launched yet.
    let tray_aware = entry.tray_aware.unwrap_or(false)
        || entry
            ._runtime_profile
            .get("show_behavior")
            .and_then(|v| v.as_str())
            == Some("relaunch_existing_instance");

    if !entry.launch_if_not_running {
        if tray_aware {
            let running_exe = exe_name
                .and_then(find_running_process_path)
                .or_else(|| {
                    std::path::Path::new(entry.install_path.trim())
                        .file_name()
                        .and_then(|n| n.to_str())
                        .and_then(find_running_process_path)
                });
            if let Some(path) = running_exe {
                let _ = launch_app(&path);
            }
        }
        return;
    }

    if entry.target_type.as_deref() == Some("browser_tab") {
        // For a browser tab, "launching" means reopening the target URL: ShellExecute
        // Never spawn a bare browser window: reopen goes through the installed
        // app, an app-mode window, or the default handler — in that order.
        let app_window = entry.tab_mode.as_deref() == Some("app_window");
        let url = entry.tab_url.as_deref().filter(|u| !u.trim().is_empty());
        let hints: Vec<String> = [entry.title_keyword.clone(), entry.name.clone()]
            .into_iter()
            .flatten()
            .collect();
        // Installed web app first (full browser identity: app menu, pins), matched
        // by URL when configured, otherwise by name affinity. Detection is
        // per-machine at trigger time; nothing machine-specific is stored.
        if app_window {
            if let Some(a) = find_installed_web_app_for_url(url.unwrap_or(""), &hints) {
                if launch_installed_web_app(&a).is_ok() {
                    return;
                }
            }
        }
        if let Some(u) = url {
            let _ = open_url_in_browser(u, exe_name, app_window);
        }
        return;
    }

    let mut launch_target: Option<String> = None;
    if !entry.install_path.trim().is_empty() {
        launch_target = Some(entry.install_path.clone());
    } else if let Some(target_exe) = exe_name {
        launch_target = resolve_app_executable_path(target_exe);
    }

    if let Some(target) = launch_target {
        let _ = launch_app(&target);
    }
}
