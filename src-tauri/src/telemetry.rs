//! 匿名用户数统计：仅在用户同意后，每天最多上报一次设备标识的加盐哈希。
//!
//! 同意状态单独存放在数据目录的 telemetry.json，不随任务备份导出或导入，
//! 避免在另一台电脑上恢复备份时替用户做决定。
use crate::manager::Manager;
use hmac::{Hmac, Mac};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tauri::State;
use tokio::sync::Notify;

/// 上报地址；为空表示统计服务尚未上线，此时不询问、不显示开关、不上报
const ENDPOINT: &str = "https://ndm-stats.neko.xn--fiqs8s/v1/active";
/// 固定盐，所有客户端相同才能去重；仅用于避免与其他软件的标识关联，并非密钥
const SALT: &[u8] = b"ndm-telemetry-v1";
const DAY_MS: u64 = 86_400_000;

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
struct Saved {
    /// 是否已经询问过（无论用户是否作答，只问一次）
    asked: bool,
    consent: bool,
    /// 最近一次成功上报的日期（UTC 天数）
    last_day: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    available: bool,
    asked: bool,
    consent: bool,
}

pub struct Telemetry {
    path: PathBuf,
    endpoint: Option<String>,
    saved: Mutex<Saved>,
    wake: Notify,
}

fn hash_id(guid: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(SALT).expect("HMAC 接受任意长度的密钥");
    mac.update(guid.trim().to_ascii_lowercase().as_bytes());
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn machine_guid() -> Option<String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
    winreg::RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            r"SOFTWARE\Microsoft\Cryptography",
            KEY_READ | KEY_WOW64_64KEY,
        )
        .ok()?
        .get_value::<String, _>("MachineGuid")
        .ok()
        .filter(|guid| !guid.trim().is_empty())
}

/// 测试实例（NDM_DATA_DIR）与开发构建只在显式指定 NDM_TELEMETRY_URL 时启用，避免污染统计
fn endpoint() -> Option<String> {
    if cfg!(debug_assertions) || std::env::var_os("NDM_DATA_DIR").is_some() {
        return std::env::var("NDM_TELEMETRY_URL").ok();
    }
    (!ENDPOINT.is_empty()).then(|| ENDPOINT.to_string())
}

impl Telemetry {
    pub fn new(data_dir: PathBuf) -> Self {
        let path = data_dir.join("telemetry.json");
        let saved = std::fs::read(&path)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        Self {
            path,
            endpoint: endpoint(),
            saved: Mutex::new(saved),
            wake: Notify::new(),
        }
    }

    /// 先落盘再更新内存；写入失败时保持原状态
    fn change(&self, edit: impl FnOnce(&mut Saved)) -> Result<(), String> {
        let mut saved = self.saved.lock();
        let mut next = saved.clone();
        edit(&mut next);
        let data = serde_json::to_vec(&next).map_err(|e| e.to_string())?;
        std::fs::write(&self.path, data).map_err(|e| format!("无法保存统计设置：{e}"))?;
        *saved = next;
        Ok(())
    }

    fn status(&self) -> Status {
        let saved = self.saved.lock();
        Status {
            available: self.endpoint.is_some(),
            asked: saved.asked,
            consent: saved.consent,
        }
    }

    fn due(&self, today: u64) -> bool {
        let saved = self.saved.lock();
        saved.consent && saved.last_day != Some(today)
    }

    pub fn start(self: &Arc<Self>, mgr: Arc<Manager>) {
        let Some(endpoint) = self.endpoint.clone() else {
            return;
        };
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                let today = crate::model::now_ms() / DAY_MS;
                if me.due(today) && report(&endpoint, &mgr).await.is_some() {
                    let _ = me.change(|s| s.last_day = Some(today));
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(60 * 60)) => {},
                    _ = me.wake.notified() => {},
                }
            }
        });
    }
}

/// 上报失败时静默返回，由下一轮重试
async fn report(endpoint: &str, mgr: &Manager) -> Option<()> {
    let id = hash_id(&machine_guid()?);
    let client = crate::manager::build_client(&mgr.settings()).ok()?;
    let response = client
        .post(endpoint)
        // 覆盖默认的浏览器 UA，不透露系统与浏览器信息
        .header("User-Agent", "NDM")
        .header("Content-Type", "application/json")
        .timeout(Duration::from_secs(15))
        .body(serde_json::json!({ "id": id }).to_string())
        .send()
        .await
        .ok()?;
    response.status().is_success().then_some(())
}

#[tauri::command]
pub fn telemetry_status(t: State<Arc<Telemetry>>) -> Status {
    t.status()
}

/// 记录已经询问过；不改变同意状态
#[tauri::command]
pub fn telemetry_asked(t: State<Arc<Telemetry>>) -> Result<(), String> {
    t.change(|s| s.asked = true)
}

#[tauri::command]
pub fn set_telemetry(t: State<Arc<Telemetry>>, enabled: bool) -> Result<Status, String> {
    t.change(|s| {
        s.asked = true;
        s.consent = enabled;
    })?;
    if enabled {
        t.wake.notify_one();
    }
    Ok(t.status())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_is_a_stable_salted_hash_that_hides_the_guid() {
        let guid = "0F8FAD5B-D9CB-469F-A165-70867728950E";
        let id = hash_id(guid);
        assert_eq!(id.len(), 64);
        assert!(id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        assert_eq!(id, hash_id(&format!(" {} ", guid.to_lowercase())));
        assert_ne!(id, hash_id("0f8fad5b-d9cb-469f-a165-70867728950f"));
    }

    #[test]
    fn reports_only_after_consent_and_once_per_day() {
        let dir = std::env::temp_dir().join(format!("ndm-telemetry-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let t = Telemetry::new(dir.clone());
        assert!(!t.due(10), "默认不上报");
        t.change(|s| s.asked = true).unwrap();
        assert!(!t.due(10), "只询问、未作答时不上报");
        t.change(|s| s.consent = true).unwrap();
        assert!(t.due(10));
        t.change(|s| s.last_day = Some(10)).unwrap();
        assert!(!t.due(10));
        assert!(t.due(11));
        assert!(Telemetry::new(dir.clone()).due(11), "重启后保留选择");
        t.change(|s| s.consent = false).unwrap();
        assert!(!t.due(11), "关闭后立即停止");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
