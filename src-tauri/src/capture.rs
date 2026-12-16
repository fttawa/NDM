//! 下载确认小卡片（类似 IDM 的“下载文件信息”对话框）
//!
//! 浏览器扩展转交下载时，单独弹出小窗口，置顶由用户设置控制。
//! 每个下载一个窗口，标签为 `capture-<id>`，前端按 id 取回下载信息。

use crate::bridge::{BatchPayload, CapturePayload};
use crate::manager::Manager;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{
    AppHandle, LogicalSize, Manager as _, PhysicalPosition, PhysicalRect, PhysicalSize, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder, Window,
};

pub const LABEL_PREFIX: &str = "capture-";
const WIDTH: f64 = 460.0;
const HEIGHT: f64 = 268.0;

/// 批量下载卡片尺寸（含文件列表）
const BATCH_WIDTH: f64 = 560.0;
const BATCH_HEIGHT: f64 = 540.0;

/// 等待确认的下载（单个 / 批量）
#[derive(Default)]
pub struct Captures {
    single: Mutex<HashMap<String, CapturePayload>>,
    batch: Mutex<HashMap<String, BatchPayload>>,
}

pub fn is_capture_window(label: &str) -> bool {
    label.starts_with(LABEL_PREFIX)
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

fn fit_position(
    pos: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    area: &PhysicalRect<i32, u32>,
) -> PhysicalPosition<i32> {
    let min = area.position;
    let x = min.x + area.size.width.saturating_sub(size.width) as i32;
    let y = min.y + area.size.height.saturating_sub(size.height) as i32;
    PhysicalPosition::new(pos.x.clamp(min.x, x), pos.y.clamp(min.y, y))
}

/// 单个下载的确认卡片
pub fn open(app: &AppHandle, payload: CapturePayload) -> Result<(), String> {
    let id = new_id();
    app.state::<Captures>()
        .single
        .lock()
        .insert(id.clone(), payload);
    if let Err(e) = open_window(
        app,
        &id,
        &format!("capture/{id}"),
        "NDM - 新的下载",
        WIDTH,
        HEIGHT,
    ) {
        app.state::<Captures>().single.lock().remove(&id);
        return Err(e);
    }
    Ok(())
}

/// 批量下载卡片（如 OpenList 当前文件夹）
pub fn open_batch(app: &AppHandle, payload: BatchPayload) -> Result<(), String> {
    let id = new_id();
    app.state::<Captures>()
        .batch
        .lock()
        .insert(id.clone(), payload);
    if let Err(e) = open_window(
        app,
        &id,
        &format!("batch/{id}"),
        "NDM - 批量下载",
        BATCH_WIDTH,
        BATCH_HEIGHT,
    ) {
        app.state::<Captures>().batch.lock().remove(&id);
        return Err(e);
    }
    Ok(())
}

/// 清理被系统关闭的确认窗口，避免待确认数据留在内存中。
pub fn cleanup_window(window: &Window) {
    let Some(id) = window.label().strip_prefix(LABEL_PREFIX) else {
        return;
    };
    let state = window.app_handle().state::<Captures>();
    state.single.lock().remove(id);
    state.batch.lock().remove(id);
}

fn open_window(
    app: &AppHandle,
    id: &str,
    route: &str,
    title: &str,
    width: f64,
    height: f64,
) -> Result<(), String> {
    // 已打开的卡片数，用于错开叠放
    let stacked = app
        .webview_windows()
        .keys()
        .filter(|l| is_capture_window(l))
        .count();

    let window = WebviewWindowBuilder::new(
        app,
        format!("{LABEL_PREFIX}{id}"),
        WebviewUrl::App(format!("index.html#{route}").into()),
    )
    .title(title)
    .inner_size(width, height)
    .prevent_overflow()
    .resizable(false)
    .maximizable(false)
    .minimizable(true)
    .decorations(false)
    .transparent(true)
    .shadow(true)
    .always_on_top(app.state::<Arc<Manager>>().settings().capture_on_top)
    .center()
    // 前端渲染完成后再显示，避免白屏闪烁
    .visible(false)
    .build()
    .map_err(|e| format!("无法打开下载确认窗口：{e}"))?;

    if let (Ok(pos), Ok(size), Ok(Some(monitor))) = (
        window.outer_position(),
        window.outer_size(),
        window.current_monitor(),
    ) {
        let offset = (stacked as i32 % 8) * 28;
        let desired = PhysicalPosition::new(pos.x + offset, pos.y + offset);
        let fitted = fit_position(desired, size, monitor.work_area());
        if fitted != pos {
            let _ = window.set_position(fitted);
        }
    }

    let glass = app.state::<Arc<Manager>>().settings().glass;
    crate::commands::apply_glass(&window, &glass);

    // 兜底：前端未能主动显示时，稍后强制显示
    let w = window.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        if !w.is_visible().unwrap_or(true) {
            show(&w);
        }
    });
    Ok(())
}

/// 显示并请求焦点，保留用户选择的置顶状态。
pub fn show(window: &WebviewWindow) {
    let _ = window.show();
    let _ = window.set_focus();
}

#[tauri::command]
pub fn get_capture(state: tauri::State<'_, Captures>, id: String) -> Option<CapturePayload> {
    state.single.lock().get(&id).cloned()
}

#[tauri::command]
pub fn get_batch(state: tauri::State<'_, Captures>, id: String) -> Option<BatchPayload> {
    state.batch.lock().get(&id).cloned()
}

/// 前端渲染完成后调用：显示卡片窗口
#[tauri::command]
pub fn capture_ready(window: WebviewWindow) {
    show(&window);
}

/// 以缓动动画向下展开，屏幕底部空间不足时先上移窗口。
/// 在后端线程中逐帧设置尺寸，避免前端每帧一次 IPC 往返导致卡顿。
#[tauri::command]
pub fn animate_height(window: WebviewWindow, height: f64, duration: u64) {
    std::thread::spawn(move || {
        let scale = window.scale_factor().unwrap_or(1.0);
        let Ok(size) = window.inner_size() else {
            return;
        };
        let width = size.width as f64 / scale;
        let from = size.height as f64 / scale;
        let mut height = height;
        if let (Ok(pos), Ok(Some(monitor))) = (window.outer_position(), window.current_monitor()) {
            let area = monitor.work_area();
            height = height.min(area.size.height as f64 / scale);
            let target = LogicalSize::new(width, height).to_physical(scale);
            let fitted = fit_position(pos, target, area);
            if fitted != pos {
                let _ = window.set_position(fitted);
            }
        }
        let total = Duration::from_millis(duration.max(1)).as_secs_f64();
        let start = Instant::now();
        loop {
            let t = (start.elapsed().as_secs_f64() / total).min(1.0);
            let eased = 1.0 - (1.0 - t).powi(3);
            let _ = window.set_size(LogicalSize::new(width, from + (height - from) * eased));
            if t >= 1.0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(7));
        }
    });
}

/// 确认或取消后关闭卡片，并清理待确认数据
#[tauri::command]
pub fn close_capture(window: WebviewWindow, state: tauri::State<'_, Captures>, id: String) {
    state.single.lock().remove(&id);
    state.batch.lock().remove(&id);
    let _ = window.close();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_stacked_and_expanded_cards_inside_monitor_work_area() {
        let area = PhysicalRect {
            position: PhysicalPosition::new(-1366, 24),
            size: PhysicalSize::new(1366, 720),
        };
        let pos = PhysicalPosition::new(-1120, 180);
        assert_eq!(fit_position(pos, PhysicalSize::new(690, 477), &area), pos);
        assert_eq!(
            fit_position(
                PhysicalPosition::new(-610, 320),
                PhysicalSize::new(690, 477),
                &area
            ),
            PhysicalPosition::new(-690, 267)
        );
        assert_eq!(
            fit_position(pos, PhysicalSize::new(840, 810), &area),
            PhysicalPosition::new(pos.x, 24)
        );
    }
}
