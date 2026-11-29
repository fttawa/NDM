//! Current-user startup and Chromium native messaging. No download data crosses
//! the native channel: it can only start this executable in the background.
use std::io::{Read, Write};
use std::path::Path;

const HOST: &str = "com.ndm.launcher";
const ORIGIN: &str = "chrome-extension://poafjagbgkfejcpciemakblkdagcfdch/";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const BROWSER_KEYS: [&str; 3] = [
    r"Software\Google\Chrome\NativeMessagingHosts",
    r"Software\Microsoft\Edge\NativeMessagingHosts",
    r"Software\Chromium\NativeMessagingHosts",
];

fn startup_command(executable: &Path) -> String {
    format!("\"{}\" --background", executable.display())
}

#[tauri::command]
pub fn get_startup() -> Result<bool, String> {
    if std::env::var_os("NDM_DATA_DIR").is_some() {
        return Ok(false);
    }
    let key = match winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).open_subkey(RUN_KEY) {
        Ok(key) => key,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.to_string()),
    };
    match key.get_value::<String, _>("NDM") {
        Ok(value) => {
            Ok(value == startup_command(&std::env::current_exe().map_err(|e| e.to_string())?))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

#[tauri::command]
pub fn set_startup(enabled: bool) -> Result<bool, String> {
    if std::env::var_os("NDM_DATA_DIR").is_some() {
        return Err("独立测试实例不修改系统开机启动项".into());
    }
    let (key, _) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
        .create_subkey(RUN_KEY)
        .map_err(|e| e.to_string())?;
    if enabled {
        let executable = std::env::current_exe().map_err(|e| e.to_string())?;
        key.set_value("NDM", &startup_command(&executable))
            .map_err(|e| format!("无法设置开机启动：{e}"))?;
    } else if let Err(error) = key.delete_value("NDM") {
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(format!("无法关闭开机启动：{error}"));
        }
    }
    get_startup()
}

pub fn register_host() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::var_os("NDM_DATA_DIR").is_some() {
        return Ok(());
    }
    let executable = std::env::current_exe()?;
    let manifest = executable
        .parent()
        .ok_or("Missing executable directory")?
        .join("ndm-native-host.json");
    // Installers provide the manifest alongside ndm.exe. Development builds do
    // not replace registration for an installed copy.
    if !manifest.is_file() {
        return Ok(());
    }
    let registry = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    for browser in BROWSER_KEYS {
        let (key, _) = registry.create_subkey(format!(r"{browser}\{HOST}"))?;
        key.set_value("", &manifest.to_string_lossy().as_ref())?;
    }
    Ok(())
}

fn read_request(mut input: impl Read) -> Result<(), String> {
    let mut header = [0; 4];
    input.read_exact(&mut header).map_err(|e| e.to_string())?;
    let length = u32::from_le_bytes(header) as usize;
    if length == 0 || length > 4096 {
        return Err("Invalid native message length".into());
    }
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes).map_err(|e| e.to_string())?;
    let request: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if request != serde_json::json!({"type": "launch"}) {
        return Err("Unsupported native message".into());
    }
    Ok(())
}

fn launch_background() -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
    };
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let application: Vec<u16> = executable
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut command: Vec<u16> = std::ffi::OsStr::new(&startup_command(&executable))
        .encode_wide()
        .chain(Some(0))
        .collect();
    // Do not inherit the browser's pipe handles. Otherwise the background app
    // holds the native channel open even after this short-lived host exits.
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: UTF-16 buffers are terminated, command is writable, and output
    // structures are valid for the call. The new process inherits no handles.
    let created = unsafe {
        CreateProcessW(
            application.as_ptr(),
            command.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NO_WINDOW,
            std::ptr::null(),
            std::ptr::null(),
            &startup,
            &mut process,
        )
    };
    if created == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    // SAFETY: successful CreateProcessW returned these owned handles.
    unsafe {
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
    }
    Ok(())
}

pub fn native_invocation() -> bool {
    let Some(origin) = std::env::args()
        .nth(1)
        .filter(|arg| arg.starts_with("chrome-extension://"))
    else {
        return false;
    };
    let result = (|| -> Result<(), String> {
        if origin != ORIGIN {
            return Err("Extension origin is not allowed".into());
        }
        read_request(std::io::stdin().lock())?;
        launch_background()
    })();
    let response = match result {
        Ok(()) => serde_json::json!({"ok":true}),
        Err(error) => serde_json::json!({"ok":false,"error":error}),
    };
    if let Ok(bytes) = serde_json::to_vec(&response) {
        let mut output = std::io::stdout().lock();
        let _ = output.write_all(&(bytes.len() as u32).to_le_bytes());
        let _ = output.write_all(&bytes);
        let _ = output.flush();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    fn framed(body: &[u8]) -> Vec<u8> {
        let mut bytes = (body.len() as u32).to_le_bytes().to_vec();
        bytes.extend(body);
        bytes
    }
    #[test]
    fn only_a_bounded_launch_request_is_accepted() {
        assert!(read_request(&framed(br#"{"type":"launch"}"#)[..]).is_ok());
        for body in [
            br#"{"type":"download","url":"https://example.com"}"#.as_slice(),
            br#"{"type":"launch","command":"other.exe"}"#,
            b"not json",
            b"",
        ] {
            assert!(read_request(&framed(body)[..]).is_err());
        }
        assert!(read_request(&u32::MAX.to_le_bytes()[..]).is_err());
        assert!(read_request(&[1, 0][..]).is_err());
        assert!(read_request(&[5, 0, 0, 0, b'{'][..]).is_err());
    }
    #[test]
    fn launch_command_quotes_paths_and_manifests_share_the_origin() {
        assert_eq!(
            startup_command(Path::new(r"C:\Program Files\NDM\ndm.exe")),
            r#""C:\Program Files\NDM\ndm.exe" --background"#
        );
        let manifest: serde_json::Value =
            serde_json::from_str(include_str!("../windows/com.ndm.launcher.json")).unwrap();
        assert_eq!(manifest["allowed_origins"], serde_json::json!([ORIGIN]));
        assert_eq!(manifest["name"], HOST);
    }
}
