use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APP_NAME: &str = "BindX";
const TASK_NAME: &str = "BindXAutostart";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn to_wide_chars(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn is_autostart_enabled() -> bool {
    let subkey = to_wide_chars(RUN_KEY);
    let app_val = to_wide_chars(APP_NAME);
    let mut hkey = windows::Win32::System::Registry::HKEY::default();

    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_QUERY_VALUE,
            &mut hkey,
        ) != ERROR_SUCCESS
        {
            return false;
        }

        let mut data_type = REG_SZ;
        let mut data_len = 0u32;
        let status = RegQueryValueExW(
            hkey,
            PCWSTR(app_val.as_ptr()),
            None,
            Some(&mut data_type),
            None,
            Some(&mut data_len),
        );
        let _ = RegCloseKey(hkey);
        status == ERROR_SUCCESS
    }
}

pub fn set_autostart(enable: bool) -> Result<(), String> {
    let subkey = to_wide_chars(RUN_KEY);
    let app_val = to_wide_chars(APP_NAME);
    let mut hkey = windows::Win32::System::Registry::HKEY::default();

    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        ) != ERROR_SUCCESS
        {
            return Err("无法打开 Windows 注册表开机启动项".to_string());
        }

        let res = if enable {
            let current_exe = std::env::current_exe()
                .map_err(|e| format!("获取程序路径失败: {}", e))?;
            let exe_str = format!("\"{}\" --autostart", current_exe.to_string_lossy());
            let exe_wide = to_wide_chars(&exe_str);
            let byte_len = (exe_wide.len() * 2) as u32;

            RegSetValueExW(
                hkey,
                PCWSTR(app_val.as_ptr()),
                0,
                REG_SZ,
                Some(std::slice::from_raw_parts(exe_wide.as_ptr() as *const u8, byte_len as usize)),
            )
        } else {
            RegDeleteValueW(hkey, PCWSTR(app_val.as_ptr()))
        };

        let _ = RegCloseKey(hkey);
        if res == ERROR_SUCCESS || (!enable && res.0 as u32 == 2) /* ERROR_FILE_NOT_FOUND */ {
            Ok(())
        } else {
            Err(format!("注册表操作失败: 错误码 {}", res.0))
        }
    }
}

/// Elevated autostart uses a Task Scheduler logon task with highest privileges,
/// so BindX starts as admin on every logon without any UAC prompt. Creating or
/// deleting the task requires one UAC confirmation (via `runas`).
pub fn is_elevated_autostart_enabled() -> bool {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("schtasks")
        .args(["/Query", "/TN", TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn run_elevated(file: &str, params: &str) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let file_w = to_wide_chars(file);
    let params_w = to_wide_chars(params);
    let verb_w = to_wide_chars("runas");
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(file_w.as_ptr()),
            PCWSTR(params_w.as_ptr()),
            None,
            SW_HIDE,
        )
    };
    if result.0 as isize <= 32 {
        let code = result.0 as isize;
        if code == 5 {
            // SE_ERR_ACCESSDENIED: user dismissed the UAC consent dialog.
            Err("已取消 UAC 提权确认".to_string())
        } else {
            Err(format!("启动提权进程失败: 代码 {}", code))
        }
    } else {
        Ok(())
    }
}

fn wait_for_task_state(expected: bool, timeout_secs: u64) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(timeout_secs) {
        if is_elevated_autostart_enabled() == expected {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    is_elevated_autostart_enabled() == expected
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn build_task_xml() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| format!("获取程序路径失败: {}", e))?;
    let exe_str = xml_escape(&exe.to_string_lossy());
    let dir_str = xml_escape(
        &exe.parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default(),
    );
    let user = xml_escape(&format!(
        "{}\\{}",
        std::env::var("USERDOMAIN").unwrap_or_default(),
        std::env::var("USERNAME").unwrap_or_default()
    ));
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Author>BindX</Author><Description>BindX 最高权限开机自启</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><AllowHardTerminate>true</AllowHardTerminate><StartWhenAvailable>true</StartWhenAvailable><AllowStartOnDemand>true</AllowStartOnDemand><Enabled>true</Enabled><Hidden>false</Hidden><RunOnlyIfIdle>false</RunOnlyIfIdle><WakeToRun>false</WakeToRun><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>7</Priority></Settings>
  <Actions Context="Author"><Exec><Command>{exe_str}</Command><Arguments>--autostart</Arguments><WorkingDirectory>{dir_str}</WorkingDirectory></Exec></Actions>
</Task>"#
    ))
}

pub fn set_elevated_autostart(enable: bool) -> Result<(), String> {
    if enable {
        let xml = build_task_xml()?;
        let xml_path = std::env::temp_dir().join("bindx_autostart_task.xml");
        let mut bytes: Vec<u8> = vec![0xFF, 0xFE]; // UTF-16 LE BOM (required by schtasks /XML)
        for unit in xml.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        std::fs::write(&xml_path, &bytes).map_err(|e| format!("写入任务定义失败: {}", e))?;
        let params = format!(
            "/Create /TN {} /XML \"{}\" /F",
            TASK_NAME,
            xml_path.to_string_lossy()
        );
        let result = run_elevated("schtasks.exe", &params);
        // ShellExecuteW returns once schtasks is launched, not finished: keep the
        // XML file alive until the task actually appears (or the wait times out).
        let created = result.is_ok() && wait_for_task_state(true, 15);
        let _ = std::fs::remove_file(&xml_path);
        result?;
        if !created {
            return Err("创建计划任务超时或失败".to_string());
        }
        // Elevated task replaces the ordinary registry Run autostart.
        let _ = set_autostart(false);
        Ok(())
    } else {
        if !is_elevated_autostart_enabled() {
            return Ok(());
        }
        run_elevated("schtasks.exe", &format!("/Delete /TN {} /F", TASK_NAME))?;
        if !wait_for_task_state(false, 15) {
            return Err("删除计划任务超时或失败".to_string());
        }
        Ok(())
    }
}
