//! 下载引擎：探测、多连接分段下载、动态分段、单流回退

use crate::manager::Manager;
use crate::model::{HttpIdentity, Segment};
use crate::util;
use futures_util::StreamExt;
use parking_lot::Mutex;
use reqwest::header::{
    ACCEPT_ENCODING, CONTENT_DISPOSITION, CONTENT_RANGE, CONTENT_TYPE, ETAG, IF_RANGE,
    LAST_MODIFIED, RANGE,
};
use reqwest::StatusCode;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

/// 分段最小尺寸
const MIN_SEGMENT: u64 = 1024 * 1024;
/// 速度未知时动态拆分每一半的最小尺寸：剩余 ≥ 2 × MIN_SPLIT 的分段才会被拆分
const MIN_SPLIT: u64 = 256 * 1024;
/// 已测得速度时拆分的最小粒度。收尾阶段慢连接剩下的几百 KB 也能被快连接分走
const MIN_SPLIT_FLOOR: u64 = 64 * 1024;
/// 新连接建立后还需的额外余量（毫秒），覆盖慢启动
const SPLIT_SLACK_MS: u64 = 300;
const MAX_RETRIES: u32 = 5;
/// 超频检查周期
const OVERCLOCK_TICK: Duration = Duration::from_millis(150);

fn atomic_try_update(
    atom: &AtomicU32,
    set_order: Ordering,
    load_order: Ordering,
    mut update: impl FnMut(u32) -> Option<u32>,
) -> Result<u32, u32> {
    let mut old = atom.load(load_order);
    loop {
        let Some(new) = update(old) else {
            return Err(old);
        };
        match atom.compare_exchange_weak(old, new, set_order, load_order) {
            Ok(_) => return Ok(old),
            Err(actual) => old = actual,
        }
    }
}

#[derive(Debug)]
pub enum DlError {
    Cancelled,
    /// 服务器不支持 Range 请求
    NoRange,
    Restart,
    Other(String),
}

impl std::fmt::Display for DlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DlError::Cancelled => write!(f, "已取消"),
            DlError::NoRange => write!(f, "服务器不支持分段下载"),
            DlError::Restart => write!(f, "正在应用 BT 代理并重新连接"),
            DlError::Other(s) => write!(f, "{s}"),
        }
    }
}

impl From<reqwest::Error> for DlError {
    fn from(e: reqwest::Error) -> Self {
        let msg = if e.is_timeout() {
            "连接超时".to_string()
        } else if e.is_connect() {
            "无法连接服务器".to_string()
        } else {
            // 拼接完整的错误链，便于定位 TLS/代理等底层问题
            let mut s = format!("网络错误：{e}");
            let mut src = std::error::Error::source(&e);
            while let Some(inner) = src {
                s.push_str(&format!(" ← {inner}"));
                src = inner.source();
            }
            s
        };
        DlError::Other(msg)
    }
}

impl From<std::io::Error> for DlError {
    fn from(e: std::io::Error) -> Self {
        DlError::Other(format!("文件错误：{e}"))
    }
}

/// 运行时分段状态，`end` 可能被动态拆分缩小
pub struct SegRt {
    pub start: u64,
    pub end: AtomicU64,
    pub pos: AtomicU64,
    pub assigned: AtomicBool,
    /// 该分段当前连接的速度（字节/秒，平滑后），未在传输时为 0
    pub rate: AtomicU64,
}

impl SegRt {
    fn new(start: u64, end: u64, pos: u64, assigned: bool) -> Self {
        Self {
            start,
            end: AtomicU64::new(end),
            pos: AtomicU64::new(pos),
            assigned: AtomicBool::new(assigned),
            rate: AtomicU64::new(0),
        }
    }
    fn remaining(&self) -> u64 {
        (self.end.load(Ordering::Acquire) + 1).saturating_sub(self.pos.load(Ordering::Acquire))
    }
    fn is_done(&self) -> bool {
        self.remaining() == 0
    }
    /// 按当前速度传完剩余部分的预计耗时（毫秒），速度未知时为 None
    fn eta_ms(&self) -> Option<u64> {
        let rate = self.rate.load(Ordering::Acquire);
        (rate > 0).then(|| self.remaining().saturating_mul(1000) / rate)
    }
    /// 是否值得拆给新连接：速度已知时按时间判断——后半段由原连接传完所需时间
    /// 要明显长于新连接建连的耗时，否则拆分只会白白断开连接；速度未知时按尺寸判断
    fn splittable(&self, latency_ms: u32) -> bool {
        let rem = self.remaining();
        match self.eta_ms() {
            Some(eta) => {
                rem >= MIN_SPLIT_FLOOR * 2 && eta / 2 > latency_ms as u64 * 2 + SPLIT_SLACK_MS
            }
            None => rem >= MIN_SPLIT * 2,
        }
    }
}

/// 一个正在运行的任务的共享状态
pub struct ActiveRt {
    pub cancel: CancellationToken,
    pub segs: Mutex<Vec<Arc<SegRt>>>,
    pub segmented: AtomicBool,
    pub single: AtomicU64,
    pub torrent_speed: AtomicU64,
    pub bt_details: Mutex<Option<crate::bt_config::Runtime>>,
    /// 已建立（连接中 + 传输中）的连接数
    pub conns: AtomicU32,
    /// 已收到响应、正在传输数据的连接数
    pub streaming: AtomicU32,
    /// 存活的下载协程数（含重试等待中的）
    pub workers: AtomicU32,
    /// 常规连接数（任务设置的连接数），超出部分为超频连接
    pub target: AtomicU32,
    /// 请求发出到收到响应的平均耗时（毫秒），0 表示尚未测得
    pub latency_ms: AtomicU32,
}

impl ActiveRt {
    pub fn new() -> Self {
        Self {
            cancel: CancellationToken::new(),
            segs: Mutex::new(Vec::new()),
            segmented: AtomicBool::new(false),
            single: AtomicU64::new(0),
            torrent_speed: AtomicU64::new(0),
            bt_details: Mutex::new(None),
            conns: AtomicU32::new(0),
            streaming: AtomicU32::new(0),
            workers: AtomicU32::new(0),
            target: AtomicU32::new(0),
            latency_ms: AtomicU32::new(0),
        }
    }

    /// 记录一次请求延迟（指数平滑）
    fn record_latency(&self, d: Duration) {
        let ms = (d.as_millis() as u32).max(1);
        let _ = atomic_try_update(
            &self.latency_ms,
            Ordering::AcqRel,
            Ordering::Acquire,
            |old| {
                Some(if old == 0 {
                    ms
                } else {
                    (old * 7 + ms * 3) / 10
                })
            },
        );
    }

    /// 当前超频连接数
    pub fn boost(&self) -> u32 {
        let target = self.target.load(Ordering::Acquire);
        if target == 0 {
            return 0;
        }
        self.workers.load(Ordering::Acquire).saturating_sub(target)
    }

    /// 还有可分给新连接的工作（未分配的分段，或足够大可拆分的分段）
    fn has_work(&self) -> bool {
        let latency = self.latency_ms.load(Ordering::Acquire);
        self.segs
            .lock()
            .iter()
            .any(|s| !s.is_done() && (!s.assigned.load(Ordering::Acquire) || s.splittable(latency)))
    }

    /// 一个延迟内就会传完、随后空闲的连接数
    fn finishing(&self, latency_ms: u32) -> u32 {
        // 留出一个检查周期的余量
        let horizon = latency_ms as u64 + OVERCLOCK_TICK.as_millis() as u64;
        self.segs
            .lock()
            .iter()
            .filter(|s| {
                let rate = s.rate.load(Ordering::Acquire);
                rate > 0 && !s.is_done() && s.remaining().saturating_mul(1000) / rate <= horizon
            })
            .count() as u32
    }

    /// 连接数超过常规值时让出一个名额（超频连接就位后，多出的连接传完当前分段即退出）
    fn retire(&self) -> bool {
        let target = self.target.load(Ordering::Acquire);
        atomic_try_update(&self.workers, Ordering::AcqRel, Ordering::Acquire, |w| {
            (w > target).then(|| w - 1)
        })
        .is_ok()
    }

    pub fn downloaded(&self) -> u64 {
        if self.segmented.load(Ordering::Acquire) {
            self.segs
                .lock()
                .iter()
                .map(|s| {
                    let end = s.end.load(Ordering::Acquire) + 1;
                    s.pos
                        .load(Ordering::Acquire)
                        .min(end)
                        .saturating_sub(s.start)
                })
                .sum()
        } else {
            self.single.load(Ordering::Acquire)
        }
    }

    pub fn segments(&self) -> Vec<Segment> {
        self.segs
            .lock()
            .iter()
            .map(|s| {
                let end = s.end.load(Ordering::Acquire);
                Segment {
                    start: s.start,
                    end,
                    pos: s.pos.load(Ordering::Acquire).min(end + 1),
                }
            })
            .collect()
    }

    /// 领取一个未分配的分段；没有时把预计最晚传完的分段一分为二（动态分段）
    fn take_segment(&self) -> Option<Arc<SegRt>> {
        let latency = self.latency_ms.load(Ordering::Acquire);
        let mut segs = self.segs.lock();
        for s in segs.iter() {
            if !s.assigned.load(Ordering::Acquire) && !s.is_done() {
                s.assigned.store(true, Ordering::Release);
                return Some(s.clone());
            }
        }
        let (idx, best) = segs
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.is_done() && s.splittable(latency))
            // 拖住收尾的是最慢传完的分段，不一定是剩余字节最多的
            .max_by_key(|(_, s)| (s.eta_ms().unwrap_or(0), s.remaining()))?;
        let rem = best.remaining();
        let pos = best.pos.load(Ordering::Acquire);
        let end = best.end.load(Ordering::Acquire);
        let mid = pos + rem / 2;
        best.end.store(mid - 1, Ordering::Release);
        let new = Arc::new(SegRt::new(mid, end, mid, true));
        segs.insert(idx + 1, new.clone());
        Some(new)
    }
}

struct ConnGuard<'a>(&'a AtomicU32);
impl<'a> ConnGuard<'a> {
    fn new(c: &'a AtomicU32) -> Self {
        c.fetch_add(1, Ordering::AcqRel);
        Self(c)
    }
}
impl Drop for ConnGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// 计算需要新开的超频连接数
///
/// - `streaming`：正在传输的连接，其中 `finishing` 个会在一个延迟内传完而空闲
/// - `connecting`：已发出请求、等待响应的连接，很快就会开始传输
/// - 重试等待中的连接（`workers - streaming - connecting`）视为掉速缺口
///
/// 有效连接不足常规连接数时补足，总数不超过 常规 + 超频上限
fn overclock_needed(
    target: u32,
    max_extra: u32,
    workers: u32,
    streaming: u32,
    connecting: u32,
    finishing: u32,
) -> u32 {
    let effective = streaming.saturating_sub(finishing) + connecting;
    let deficit = target.saturating_sub(effective);
    let room = (target + max_extra).saturating_sub(workers);
    deficit.min(room)
}

/// 每任务超频连接上限：连接数的一半
pub fn overclock_limit(connections: u32) -> u32 {
    connections / 2
}

/// 存活的下载协程计数，`retire` 成功后不再重复扣减
struct WorkerGuard {
    rt: Arc<ActiveRt>,
    retired: bool,
}
impl Drop for WorkerGuard {
    fn drop(&mut self) {
        if !self.retired {
            self.rt.workers.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// 分段传输期间：计入传输中的连接，结束时清零分段速度
struct StreamGuard<'a> {
    rt: &'a ActiveRt,
    seg: &'a SegRt,
}
impl<'a> StreamGuard<'a> {
    fn new(rt: &'a ActiveRt, seg: &'a SegRt) -> Self {
        rt.streaming.fetch_add(1, Ordering::AcqRel);
        Self { rt, seg }
    }
}
impl Drop for StreamGuard<'_> {
    fn drop(&mut self) {
        self.seg.rate.store(0, Ordering::Release);
        self.rt.streaming.fetch_sub(1, Ordering::AcqRel);
    }
}

/// 下载源：URL 与附加请求头（来自浏览器的 Cookie、Referer、User-Agent 等）
#[derive(Clone)]
struct Source {
    url: String,
    headers: Arc<Vec<(String, String)>>,
    identity: HttpIdentity,
    total: Option<u64>,
}

impl Source {
    fn from_task(task: &crate::model::Task) -> Self {
        Self {
            url: task.url.clone(),
            headers: Arc::new(task.headers.clone()),
            identity: task.http_identity.clone(),
            total: task.total,
        }
    }

    fn get(&self, client: &reqwest::Client) -> reqwest::RequestBuilder {
        let mut req = client.get(&self.url);
        for (k, v) in self.headers.iter() {
            if [
                "range",
                "if-range",
                "accept-encoding",
                "host",
                "content-length",
            ]
            .contains(&k.to_ascii_lowercase().as_str())
            {
                continue;
            }
            // 非法的头名称/值直接跳过，不影响下载
            if let (Ok(name), Ok(value)) = (
                reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                reqwest::header::HeaderValue::from_str(v),
            ) {
                req = req.header(name, value);
            }
        }
        req.header(ACCEPT_ENCODING, "identity")
    }
}

struct ProbeInfo {
    total: Option<u64>,
    file_name: Option<String>,
    mime: Option<String>,
    identity: HttpIdentity,
    // 设备导出的链接可能只能读取一次。完整响应直接交给单流写入，不重复 GET。
    response: reqwest::Response,
}

impl ProbeInfo {
    fn resumable(&self) -> bool {
        self.response.status() == StatusCode::PARTIAL_CONTENT
    }
}

fn parse_content_range(value: &str) -> Option<(u64, u64, Option<u64>)> {
    let (unit, range) = value.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (range, total) = range.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let start = start.parse().ok()?;
    let end = end.parse().ok()?;
    if end < start {
        return None;
    }
    let total = match total {
        "*" => None,
        value => Some(value.parse().ok()?),
    };
    if total.is_some_and(|len| end >= len) {
        return None;
    }
    Some((start, end, total))
}

fn response_range(resp: &reqwest::Response) -> Option<(u64, u64, Option<u64>)> {
    let range = parse_content_range(resp.headers().get(CONTENT_RANGE)?.to_str().ok()?)?;
    let len = (range.1 - range.0).checked_add(1)?;
    resp.content_length()
        .is_none_or(|n| n == len)
        .then_some(range)
}

/// 一些设备收到 Range 直接断开，不返回 HTTP 状态。连接、TLS 或超时错误不走此回退。
fn closed_before_headers(error: &reqwest::Error) -> bool {
    use std::io::ErrorKind;

    if !error.is_request() || error.is_connect() || error.is_timeout() {
        return false;
    }
    let mut cause = std::error::Error::source(error);
    while let Some(err) = cause {
        if err
            .downcast_ref::<hyper::Error>()
            .is_some_and(hyper::Error::is_incomplete_message)
            || err.downcast_ref::<std::io::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    ErrorKind::ConnectionReset
                        | ErrorKind::ConnectionAborted
                        | ErrorKind::UnexpectedEof
                )
            })
        {
            return true;
        }
        cause = err.source();
    }
    false
}

async fn probe(
    client: &reqwest::Client,
    src: &Source,
    rt: &ActiveRt,
    force_single: bool,
) -> Result<ProbeInfo, DlError> {
    let mut ranged = !force_single;
    let (resp, total) = loop {
        let mut req = src.get(client);
        if ranged {
            req = req.header(RANGE, "bytes=0-");
        }
        let t0 = Instant::now();
        let resp = tokio::select! {
            biased;
            _ = rt.cancel.cancelled() => return Err(DlError::Cancelled),
            r = req.send() => match r {
                Err(e) if ranged && closed_before_headers(&e) => {
                    ranged = false;
                    continue;
                }
                result => result?,
            },
        };
        rt.record_latency(t0.elapsed());
        match resp.status() {
            // 有些设备拒绝 Range，空文件也可能返回 416。只补发一次普通 GET。
            StatusCode::BAD_REQUEST
            | StatusCode::RANGE_NOT_SATISFIABLE
            | StatusCode::NOT_IMPLEMENTED
                if ranged => {}
            StatusCode::PARTIAL_CONTENT => {
                if !ranged {
                    return Err(DlError::Other("普通下载请求只返回了部分文件".into()));
                }
                if let Some((0, _, Some(total))) = response_range(&resp) {
                    break (resp, Some(total));
                }
                // 缺少可信的总大小，不能把这段响应保存成完整文件。
            }
            status if status.is_success() => {
                // 即便声明 Accept-Ranges，实际返回 200 也表示此次请求未分段。
                if !resp.headers().contains_key(CONTENT_RANGE) {
                    let total = resp.content_length();
                    break (resp, total);
                }
                // 非标准设备可能用 200 返回部分内容，必须确认从头到尾覆盖完整文件。
                if let Some((0, end, Some(total))) = response_range(&resp) {
                    if end + 1 == total {
                        break (resp, Some(total));
                    }
                }
                if !ranged {
                    return Err(DlError::Other("服务器返回的文件范围不完整".into()));
                }
            }
            status => {
                return Err(DlError::Other(format!(
                    "服务器返回 HTTP {}",
                    status.as_u16()
                )))
            }
        }
        ranged = false;
    };
    let headers = resp.headers();
    let header_str = |k| {
        headers.get(k).map(|v: &reqwest::header::HeaderValue| {
            String::from_utf8_lossy(v.as_bytes()).to_string()
        })
    };

    let file_name = header_str(CONTENT_DISPOSITION)
        .and_then(|v| util::filename_from_disposition(&v))
        .or_else(|| util::filename_from_url(resp.url().as_str()));
    let mime =
        header_str(CONTENT_TYPE).map(|v| v.split(';').next().unwrap_or("").trim().to_string());
    Ok(ProbeInfo {
        total,
        file_name,
        mime,
        identity: HttpIdentity {
            etag: header_str(ETAG),
            last_modified: header_str(LAST_MODIFIED),
        },
        response: resp,
    })
}

fn plan_segments(total: u64, conns: u32) -> Vec<Segment> {
    let n = (total / MIN_SEGMENT).clamp(1, conns.max(1) as u64);
    let size = total / n;
    (0..n)
        .map(|i| {
            let start = i * size;
            let end = if i == n - 1 {
                total - 1
            } else {
                start + size - 1
            };
            Segment {
                start,
                end,
                pos: start,
            }
        })
        .collect()
}

pub async fn refresh_link(
    client: &reqwest::Client,
    original: &crate::model::Task,
    url: &str,
    restart: bool,
) -> Result<crate::model::Task, String> {
    let target = reqwest::Url::parse(url.trim()).map_err(|_| "请输入有效的 HTTP(S) 下载链接")?;
    if !matches!(target.scheme(), "http" | "https")
        || target.host_str().is_none()
        || !target.username().is_empty()
        || target.password().is_some()
        || url.len() > 16384
    {
        return Err("请输入不含用户名密码的 HTTP(S) 下载链接".into());
    }
    let mut task = original.clone();
    task.url = target.to_string();
    if reqwest::Url::parse(&original.url)
        .ok()
        .is_none_or(|old| old.origin() != target.origin())
    {
        // Browser credentials are scoped to the old origin. Do not forward
        // cookies, authorization or referrers to a newly pasted host.
        task.headers.retain(|(name, _)| {
            ["user-agent", "accept", "accept-language"]
                .contains(&name.to_ascii_lowercase().as_str())
        });
    }
    let info = tokio::time::timeout(
        Duration::from_secs(20),
        probe(client, &Source::from_task(&task), &ActiveRt::new(), false),
    )
    .await
    .map_err(|_| "新链接验证超时，原任务未修改".to_string())?
    .map_err(|e| format!("新链接验证失败：{e}"))?;
    if !restart && original.downloaded > 0 {
        if !original.resumable || original.segments.is_empty() || !info.resumable() {
            return Err("新旧任务不支持分段续传；可勾选从头下载，原任务尚未修改".into());
        }
        if original.total.is_none() || info.total != original.total {
            return Err("新链接文件大小不同，无法沿用已有分段；原任务尚未修改".into());
        }
        if !original.http_identity.matches(&info.identity) {
            return Err("ETag / 修改时间不匹配或旧任务缺少文件标识，无法确认同一文件；可勾选从头下载，原任务尚未修改".into());
        }
    }
    if restart || original.downloaded == 0 {
        task.segments.clear();
        task.downloaded = 0;
        task.resumable = false;
        task.force_single = false;
    }
    task.total = info.total;
    task.mime = info.mime;
    task.http_identity = info.identity;
    task.status = crate::model::Status::Paused;
    task.error = None;
    task.finished_at = None;
    task.speed = 0;
    task.active_conns = 0;
    task.boost = 0;
    Ok(task)
}

/// 下载入口：分段模式失败于 NoRange 时自动降级为单连接
pub async fn run(mgr: Arc<Manager>, id: String, rt: Arc<ActiveRt>) -> Result<(), DlError> {
    if mgr.task(&id).is_some_and(|task| task.torrent.is_some()) {
        return crate::torrent::run(&mgr, &id, &rt).await;
    }
    if mgr.task(&id).is_some_and(|task| task.hls) {
        return crate::hls::run(&mgr, &id, &rt).await;
    }
    loop {
        match run_once(&mgr, &id, &rt).await {
            Err(DlError::NoRange) => {
                mgr.update_task(&id, |t| {
                    t.force_single = true;
                    t.resumable = false;
                    t.segments.clear();
                    t.downloaded = 0;
                });
                rt.segs.lock().clear();
                rt.segmented.store(false, Ordering::Release);
            }
            r => return r,
        }
    }
}

async fn run_once(mgr: &Arc<Manager>, id: &str, rt: &Arc<ActiveRt>) -> Result<(), DlError> {
    let client = mgr.client();
    let mut task = mgr.task(id).ok_or(DlError::Cancelled)?;
    let dir = PathBuf::from(&task.save_dir);
    std::fs::create_dir_all(&dir)?;

    // 恢复任务也重新探测一次，避免服务器文件或 Range 能力发生变化后继续写旧分段。
    let info = probe(&client, &Source::from_task(&task), rt, task.force_single).await?;
    if rt.cancel.is_cancelled() {
        return Err(DlError::Cancelled);
    }
    if task.resumable && !task.segments.is_empty() && task.downloaded > 0 {
        if !info.resumable()
            || info.total != task.total
            || (task.http_identity.validator().is_some()
                && !task.http_identity.matches(&info.identity))
        {
            return Err(DlError::Other(
                "服务器文件或分段能力已变化，已保留原有进度；请更新链接或重新下载".into(),
            ));
        }
    } else {
        task.resumable = info.resumable();
        if !task.name_locked {
            let raw = info.file_name.unwrap_or_else(|| task.file_name.clone());
            let clean = util::sanitize(&raw);
            task.file_name = mgr.reserve_task_name(id, &task.save_dir, &clean);
            task.name_locked = true;
        }
        task.total = info.total;
        task.mime = info.mime;
        task.http_identity = info.identity;
        task.segments = match (task.resumable, task.total) {
            (true, Some(total)) if total > 0 => plan_segments(total, task.connections),
            _ => Vec::new(),
        };
        task.downloaded = 0;
        let snapshot = task.clone();
        mgr.update_task(id, move |t| {
            t.file_name = snapshot.file_name;
            t.name_locked = true;
            t.total = snapshot.total;
            t.mime = snapshot.mime;
            t.http_identity = snapshot.http_identity;
            t.resumable = snapshot.resumable;
            t.segments = snapshot.segments;
            t.downloaded = 0;
        });
        mgr.emit_tasks();
    }

    let part = dir.join(format!("{}.part", task.file_name));

    if task.total == Some(0) {
        File::create(&part)?;
    } else if task.resumable {
        segmented(mgr, &task, &part, rt, info.response).await?;
    } else {
        single(mgr, &task, &part, rt, info.response).await?;
    }

    finalize(mgr, id, &dir, &part, &task.file_name)
}

pub(crate) fn finalize(
    mgr: &Arc<Manager>,
    id: &str,
    dir: &Path,
    part: &Path,
    name: &str,
) -> Result<(), DlError> {
    let mut final_name = name.to_string();
    if dir.join(&final_name).exists() {
        final_name = util::unique_name(dir, name, |_| false);
    }
    std::fs::rename(part, dir.join(&final_name))?;
    if final_name != name {
        mgr.update_task(id, |t| t.file_name = final_name);
    }
    Ok(())
}

async fn segmented(
    mgr: &Arc<Manager>,
    task: &crate::model::Task,
    part: &Path,
    rt: &Arc<ActiveRt>,
    probe_response: reqwest::Response,
) -> Result<(), DlError> {
    let total = task.total.unwrap_or(0);
    let existed = part.exists();
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(part)?;
    let size_matches = file.metadata()?.len() == total;
    if !size_matches {
        file.set_len(total)?;
    }
    let file = Arc::new(file);

    // .part 文件丢失时进度作废，从头开始
    let segments = if !existed || !size_matches {
        plan_segments(total, task.connections)
    } else {
        task.segments.clone()
    };
    {
        let mut segs = rt.segs.lock();
        *segs = segments
            .iter()
            .map(|s| Arc::new(SegRt::new(s.start, s.end, s.pos, false)))
            .collect();
    }
    rt.segmented.store(true, Ordering::Release);

    let worker_cancel = rt.cancel.child_token();
    let src = Source::from_task(task);
    // 首次 206 若已从头覆盖整个文件，直接用它写第一段。续传仍由各段发送 If-Range。
    let mut first = if task.downloaded == 0
        && response_range(&probe_response) == Some((0, total - 1, Some(total)))
    {
        rt.take_segment().map(|seg| (seg, probe_response))
    } else {
        drop(probe_response);
        None
    };
    // 本就只规划了一段的小文件不再启动额外连接拆段，避免重复使用一次性链接。
    let target = if first.is_some() && segments.len() == 1 {
        1
    } else {
        task.connections.max(1)
    };
    rt.target.store(target, Ordering::Release);
    let mut set = JoinSet::new();
    let mut spawn = |set: &mut JoinSet<Result<(), DlError>>| {
        rt.workers.fetch_add(1, Ordering::AcqRel);
        set.spawn(worker(
            mgr.clone(),
            src.clone(),
            file.clone(),
            rt.clone(),
            worker_cancel.clone(),
            first.take(),
        ));
    };
    for _ in 0..target {
        spawn(&mut set);
    }

    let mut first_err: Option<DlError> = None;
    let mut no_range = false;
    let mut tick = tokio::time::interval(OVERCLOCK_TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let res = tokio::select! {
            r = set.join_next() => match r {
                Some(r) => r,
                None => break,
            },
            _ = tick.tick() => {
                // 超频：预判即将空闲 / 正在重试的连接，提前补上新连接
                if !worker_cancel.is_cancelled() && mgr.settings().overclock {
                    let latency = rt.latency_ms.load(Ordering::Acquire);
                    let streaming = rt.streaming.load(Ordering::Acquire);
                    let connecting = rt.conns.load(Ordering::Acquire).saturating_sub(streaming);
                    let finishing = if latency > 0 { rt.finishing(latency) } else { 0 };
                    let need = overclock_needed(
                        target,
                        overclock_limit(target),
                        rt.workers.load(Ordering::Acquire),
                        streaming,
                        connecting,
                        finishing,
                    );
                    for _ in 0..need {
                        if !rt.has_work() {
                            break;
                        }
                        spawn(&mut set);
                    }
                }
                continue;
            }
        };
        match res {
            Ok(Ok(())) | Ok(Err(DlError::Cancelled)) => {}
            Ok(Err(DlError::NoRange)) => {
                no_range = true;
                worker_cancel.cancel();
            }
            Ok(Err(e)) => {
                first_err.get_or_insert(e);
            }
            Err(e) => {
                first_err.get_or_insert(DlError::Other(format!("内部错误：{e}")));
            }
        }
    }
    file.sync_all().ok();

    if rt.cancel.is_cancelled() {
        return Err(DlError::Cancelled);
    }
    if no_range {
        if task.downloaded > 0 {
            return Err(DlError::Other(
                "服务器不再支持分段下载，已保留原有进度；请更新链接或重新下载".into(),
            ));
        }
        return Err(DlError::NoRange);
    }
    let done = rt.segs.lock().iter().all(|s| s.is_done());
    if done {
        Ok(())
    } else {
        Err(first_err.unwrap_or_else(|| DlError::Other("下载未完成".into())))
    }
}

async fn worker(
    mgr: Arc<Manager>,
    src: Source,
    file: Arc<File>,
    rt: Arc<ActiveRt>,
    cancel: CancellationToken,
    mut first: Option<(Arc<SegRt>, reqwest::Response)>,
) -> Result<(), DlError> {
    let client = mgr.client();
    let mut guard = WorkerGuard {
        rt: rt.clone(),
        retired: false,
    };
    loop {
        if cancel.is_cancelled() {
            return Err(DlError::Cancelled);
        }
        // 连接数高于常规值（超频补上的连接已就位）时，传完当前分段就退出
        if first.is_none() && rt.retire() {
            guard.retired = true;
            return Ok(());
        }
        let (seg, mut response) = match first.take() {
            Some((seg, response)) => (seg, Some(response)),
            None => match rt.take_segment() {
                Some(seg) => (seg, None),
                None => return Ok(()),
            },
        };
        let mut attempt = 0u32;
        loop {
            let res = {
                let _guard = ConnGuard::new(&rt.conns);
                if let Some(resp) = response.take() {
                    write_segment(&mgr.limiter, resp, &file, &rt, &seg, &cancel).await
                } else {
                    fetch_segment(&mgr.limiter, &client, &src, &file, &rt, &seg, &cancel).await
                }
            };
            match res {
                Ok(()) => break,
                Err(DlError::Cancelled) => return Err(DlError::Cancelled),
                Err(DlError::NoRange) => return Err(DlError::NoRange),
                Err(e) => {
                    attempt += 1;
                    if attempt >= MAX_RETRIES {
                        // 释放分段，让其他连接有机会接手
                        seg.assigned.store(false, Ordering::Release);
                        return Err(e);
                    }
                    let backoff = Duration::from_millis(800 * 2u64.pow(attempt - 1));
                    tokio::select! {
                        _ = tokio::time::sleep(backoff) => {}
                        _ = cancel.cancelled() => return Err(DlError::Cancelled),
                    }
                }
            }
        }
    }
}

async fn fetch_segment(
    limiter: &crate::limiter::Limiter,
    client: &reqwest::Client,
    src: &Source,
    file: &File,
    rt: &ActiveRt,
    seg: &SegRt,
    cancel: &CancellationToken,
) -> Result<(), DlError> {
    let pos = seg.pos.load(Ordering::Acquire);
    let end = seg.end.load(Ordering::Acquire);
    if pos > end {
        return Ok(());
    }
    let t0 = Instant::now();
    let mut req = src.get(client).header(RANGE, format!("bytes={pos}-{end}"));
    if let Some(validator) = src.identity.validator() {
        req = req.header(IF_RANGE, validator);
    }
    let req = req.send();
    let resp = tokio::select! {
        r = req => r?,
        _ = cancel.cancelled() => return Err(DlError::Cancelled),
    };
    rt.record_latency(t0.elapsed());
    let status = resp.status();
    if status == StatusCode::OK {
        return Err(if src.identity.validator().is_some() {
            DlError::Other("文件标识或分段能力已变化，已停止续传".into())
        } else {
            DlError::NoRange
        });
    } else if status != StatusCode::PARTIAL_CONTENT {
        return Err(DlError::Other(format!(
            "服务器返回 HTTP {}",
            status.as_u16()
        )));
    } else {
        let range = response_range(&resp)
            .ok_or_else(|| DlError::Other("服务器返回无效的 Content-Range".into()))?;
        if range.0 != pos || range.1 > end || range.2 != src.total {
            return Err(DlError::Other(
                "服务器返回的 Content-Range 与请求不匹配".into(),
            ));
        }
    }

    if let Some(etag) = resp.headers().get(ETAG).and_then(|v| v.to_str().ok()) {
        if src.identity.etag.as_deref().is_some_and(|old| old != etag) {
            return Err(DlError::Other("服务器文件 ETag 已变化，已停止续传".into()));
        }
    }

    write_segment(limiter, resp, file, rt, seg, cancel).await
}

async fn write_segment(
    limiter: &crate::limiter::Limiter,
    resp: reqwest::Response,
    file: &File,
    rt: &ActiveRt,
    seg: &SegRt,
    cancel: &CancellationToken,
) -> Result<(), DlError> {
    let _streaming = StreamGuard::new(rt, seg);
    let mut stream = resp.bytes_stream();
    // 分段速度采样，用于预判何时传完
    let mut sample_t = Instant::now();
    let mut sample_pos = seg.pos.load(Ordering::Acquire);
    loop {
        let next = tokio::select! {
            c = stream.next() => c,
            _ = cancel.cancelled() => return Err(DlError::Cancelled),
        };
        let Some(chunk) = next else { break };
        let chunk = chunk?;
        let wait = limiter.reserve(chunk.len());
        if !wait.is_zero() {
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = cancel.cancelled() => return Err(DlError::Cancelled),
            }
        }
        let pos = seg.pos.load(Ordering::Acquire);
        let dt = sample_t.elapsed();
        if dt >= Duration::from_millis(300) {
            let inst = pos.saturating_sub(sample_pos) * 1000 / dt.as_millis().max(1) as u64;
            let old = seg.rate.load(Ordering::Acquire);
            seg.rate.store(
                if old == 0 {
                    inst
                } else {
                    (old * 6 + inst * 4) / 10
                },
                Ordering::Release,
            );
            sample_t = Instant::now();
            sample_pos = pos;
        }
        let end = seg.end.load(Ordering::Acquire);
        if pos > end {
            return Ok(());
        }
        // 分段可能已被拆分，只写到当前 end 为止
        let allowed = (chunk.len() as u64).min(end - pos + 1) as usize;
        util::write_at(file, &chunk[..allowed], pos)?;
        seg.pos.store(pos + allowed as u64, Ordering::Release);
        if seg.is_done() {
            return Ok(());
        }
    }
    if seg.is_done() {
        Ok(())
    } else {
        Err(DlError::Other("连接提前断开".into()))
    }
}

async fn single(
    mgr: &Arc<Manager>,
    task: &crate::model::Task,
    part: &Path,
    rt: &Arc<ActiveRt>,
    resp: reqwest::Response,
) -> Result<(), DlError> {
    rt.segmented.store(false, Ordering::Release);
    rt.single.store(0, Ordering::Release);
    let _guard = ConnGuard::new(&rt.conns);

    let mut writer = std::io::BufWriter::with_capacity(512 * 1024, File::create(part)?);
    let mut stream = resp.bytes_stream();
    let mut written = 0u64;
    loop {
        let next = tokio::select! {
            c = stream.next() => c,
            _ = rt.cancel.cancelled() => return Err(DlError::Cancelled),
        };
        let Some(chunk) = next else { break };
        let chunk = chunk?;
        let wait = mgr.limiter.reserve(chunk.len());
        if !wait.is_zero() {
            tokio::select! {
                _ = tokio::time::sleep(wait) => {}
                _ = rt.cancel.cancelled() => return Err(DlError::Cancelled),
            }
        }
        writer.write_all(&chunk)?;
        written += chunk.len() as u64;
        rt.single.store(written, Ordering::Release);
    }
    writer.flush()?;
    drop(writer);

    match task.total {
        Some(total) if total != written => Err(DlError::Other("下载不完整，连接提前断开".into())),
        Some(_) => Ok(()),
        None => {
            mgr.update_task(&task.id, |t| t.total = Some(written));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn partial_task(url: &str) -> crate::model::Task {
        serde_json::from_value(serde_json::json!({
            "id":"refresh-test", "url":url, "fileName":"kept.bin", "nameLocked":true,
            "saveDir":"unused", "total":16, "downloaded":8, "status":"error", "resumable":true,
            "connections":1, "createdAt":123, "finishedAt":null, "error":"HTTP 403", "mime":null,
            "segments":[{"start":0,"end":15,"pos":8}],
            "httpIdentity":{"etag":"\"content-v1\""},
            "headers":[["Cookie","old-secret"],["Authorization","Bearer old-secret"],["User-Agent","NDM-Test"],["Range","bytes=3-4"]]
        })).unwrap()
    }

    #[test]
    fn zero_download_counter_does_not_discard_saved_segments() {
        let mut task = partial_task("http://nas/file");
        task.downloaded = 0;
        task.segments[0].end = 9;
        task.segments.push(Segment {
            start: 10,
            end: 15,
            pos: 13,
        });
        task.restore_segment_progress();
        assert_eq!(task.downloaded, 11);
        task.restore_segment_progress();
        assert_eq!(task.downloaded, 11);
    }

    fn test_response(request: tiny_http::Request, total: u64, etag: Option<&str>, range: bool) {
        let mut response = tiny_http::Response::from_data(vec![0; total as usize]);
        if range {
            response = response.with_status_code(206).with_header(
                tiny_http::Header::from_bytes(
                    "Content-Range",
                    format!("bytes 0-{}/{total}", total - 1),
                )
                .unwrap(),
            );
        }
        if let Some(etag) = etag {
            response = response.with_header(tiny_http::Header::from_bytes("ETag", etag).unwrap());
        }
        request.respond(response).unwrap();
    }

    /// 模拟设备导出接口。每次导出只允许一次成功响应，重试时必须去掉 Range。
    async fn device_probe(
        force_single: bool,
        replies: Vec<(u16, Option<&'static str>)>,
    ) -> Result<ProbeInfo, DlError> {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/export", server.server_addr());
        let worker = std::thread::spawn(move || {
            for (index, (status, content_range)) in replies.into_iter().enumerate() {
                let req = server
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap()
                    .unwrap();
                let range = req.headers().iter().find(|h| h.field.equiv("Range"));
                assert_eq!(
                    range.map(|h| h.value.as_str()),
                    (!force_single && index == 0).then_some("bytes=0-")
                );
                assert!(req
                    .headers()
                    .iter()
                    .any(|h| h.field.equiv("User-Agent") && h.value.as_str() == "NDM-Test"));
                let mut reply = tiny_http::Response::from_data(b"logs".to_vec())
                    .with_status_code(status)
                    .with_header(tiny_http::Header::from_bytes("Accept-Ranges", "bytes").unwrap())
                    .with_header(tiny_http::Header::from_bytes("ETag", "\"config\"").unwrap());
                if let Some(value) = content_range {
                    reply = reply.with_header(
                        tiny_http::Header::from_bytes("Content-Range", value).unwrap(),
                    );
                }
                req.respond(reply).unwrap();
            }
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let src = Source::from_task(&partial_task(&url));
        let result = probe(&client, &src, &ActiveRt::new(), force_single).await;
        worker.join().unwrap();
        result
    }

    #[tokio::test]
    async fn device_exports_reuse_full_body_even_if_ranges_are_advertised() {
        for status in [200, 400, 416, 501] {
            let mut replies = vec![(status, None)];
            if status != 200 {
                replies.push((200, None));
            }
            let info = device_probe(false, replies).await.unwrap();
            assert!(!info.resumable());
            assert_eq!(info.total, Some(4));
            assert_eq!(info.identity.validator(), Some("\"config\""));
            assert_eq!(info.response.bytes().await.unwrap().as_ref(), b"logs");
        }
        let info = device_probe(true, vec![(200, None)]).await.unwrap();
        assert!(!info.resumable());
        for status in [401, 403, 404, 500] {
            let err = device_probe(false, vec![(status, None)])
                .await
                .err()
                .unwrap();
            assert!(err.to_string().contains(&format!("HTTP {status}")));
        }
        let err = device_probe(false, vec![(416, None), (416, None)])
            .await
            .err()
            .unwrap();
        assert!(err.to_string().contains("HTTP 416"));
    }

    #[tokio::test]
    async fn only_valid_ranges_enable_resume_and_partial_get_is_never_a_full_file() {
        let info = device_probe(false, vec![(206, Some("bytes 0-3/12"))])
            .await
            .unwrap();
        assert!(info.resumable());
        assert_eq!(info.total, Some(12));
        for range in [
            None,
            Some("bytes 0-3/*"),
            Some("bytes 1-4/12"),
            Some("bytes 0-7/12"),
        ] {
            let info = device_probe(false, vec![(206, range), (200, None)])
                .await
                .unwrap();
            assert!(!info.resumable());
            assert_eq!(info.total, Some(4));
        }
        for status in [200, 206] {
            assert!(
                device_probe(false, vec![(400, None), (status, Some("bytes 0-3/12"))])
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn refreshed_links_preserve_segments_only_for_the_same_resource() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let original = partial_task(&format!("{base}/expired"));
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let worker = std::thread::spawn(move || {
            for _ in 0..6 {
                let req = server
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
                    .unwrap();
                assert!(req.headers().iter().any(|h| h.field.equiv("Cookie")));
                match req.url() {
                    "/ok" => test_response(req, 16, Some("\"content-v1\""), true),
                    "/changed" => test_response(req, 16, Some("\"content-v2\""), true),
                    "/size" => test_response(req, 17, Some("\"content-v1\""), true),
                    "/no-range" => test_response(req, 16, Some("\"content-v1\""), false),
                    "/forbidden" => req.respond(tiny_http::Response::empty(403)).unwrap(),
                    _ => panic!("unexpected URL"),
                }
            }
        });
        let next = refresh_link(&client, &original, &format!("{base}/ok"), false)
            .await
            .unwrap();
        assert_eq!(next.downloaded, 8);
        assert_eq!(next.segments[0].pos, 8);
        assert_eq!(next.file_name, original.file_name);
        assert_eq!(next.save_dir, original.save_dir);
        assert_eq!(next.status, crate::model::Status::Paused);
        assert!(next.error.is_none());
        for path in ["changed", "size", "no-range", "forbidden"] {
            assert!(
                refresh_link(&client, &original, &format!("{base}/{path}"), false)
                    .await
                    .is_err(),
                "{path}"
            );
        }
        let restarted = refresh_link(&client, &original, &format!("{base}/changed"), true)
            .await
            .unwrap();
        assert_eq!(restarted.downloaded, 0);
        assert!(restarted.segments.is_empty());
        assert_eq!(original.downloaded, 8);
        worker.join().unwrap();
    }

    #[tokio::test]
    async fn refreshed_cross_origin_drops_credentials_and_requires_identity() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/fresh", server.server_addr());
        let original = partial_task("https://old.invalid/expired");
        let worker = std::thread::spawn(move || {
            for _ in 0..2 {
                let req = server
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
                    .unwrap();
                assert!(!req
                    .headers()
                    .iter()
                    .any(|h| h.field.equiv("Cookie") || h.field.equiv("Authorization")));
                assert!(req
                    .headers()
                    .iter()
                    .any(|h| h.field.equiv("User-Agent") && h.value.as_str() == "NDM-Test"));
                test_response(req, 16, Some("\"content-v1\""), true);
            }
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let next = refresh_link(&client, &original, &url, false).await.unwrap();
        assert_eq!(next.downloaded, 8);
        let mut legacy = original;
        legacy.http_identity = Default::default();
        assert!(refresh_link(&client, &legacy, &url, false).await.is_err());
        worker.join().unwrap();
    }

    #[tokio::test]
    async fn resumed_range_checks_if_range_and_never_writes_changed_content() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let worker = std::thread::spawn(move || {
            for _ in 0..2 {
                let req = server
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
                    .unwrap();
                assert!(req
                    .headers()
                    .iter()
                    .any(|h| h.field.equiv("If-Range") && h.value.as_str() == "\"content-v1\""));
                assert!(req
                    .headers()
                    .iter()
                    .any(|h| h.field.equiv("Range") && h.value.as_str() == "bytes=8-15"));
                if req.url() == "/changed" {
                    test_response(req, 16, Some("\"changed\""), false);
                } else {
                    req.respond(
                        tiny_http::Response::from_data(b"ijklmnop".to_vec())
                            .with_status_code(206)
                            .with_header(
                                tiny_http::Header::from_bytes("Content-Range", "bytes 8-15/16")
                                    .unwrap(),
                            )
                            .with_header(
                                tiny_http::Header::from_bytes("ETag", "\"content-v1\"").unwrap(),
                            ),
                    )
                    .unwrap();
                }
            }
        });
        let path = std::env::temp_dir().join(format!("ndm-refresh-{}.part", uuid::Uuid::new_v4()));
        std::fs::write(&path, b"abcdefgh00000000").unwrap();
        let file = OpenOptions::new().write(true).open(&path).unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let rt = ActiveRt::new();
        let cancel = CancellationToken::new();
        let seg = SegRt::new(0, 15, 8, false);
        let changed = Source::from_task(&partial_task(&format!("{base}/changed")));
        assert!(fetch_segment(
            &crate::limiter::Limiter::new(0),
            &client,
            &changed,
            &file,
            &rt,
            &seg,
            &cancel
        )
        .await
        .is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"abcdefgh00000000");
        let source = Source::from_task(&partial_task(&format!("{base}/ok")));
        fetch_segment(
            &crate::limiter::Limiter::new(0),
            &client,
            &source,
            &file,
            &rt,
            &seg,
            &cancel,
        )
        .await
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"abcdefghijklmnop");
        drop(file);
        std::fs::remove_file(path).unwrap();
        worker.join().unwrap();
    }

    fn rt_with(segs: &[(u64, u64, u64, bool)]) -> ActiveRt {
        let rt = ActiveRt::new();
        *rt.segs.lock() = segs
            .iter()
            .map(|&(s, e, p, a)| Arc::new(SegRt::new(s, e, p, a)))
            .collect();
        rt.segmented.store(true, Ordering::Release);
        rt
    }

    #[test]
    fn parses_content_range() {
        assert_eq!(
            parse_content_range("bytes 0-99/1000"),
            Some((0, 99, Some(1000)))
        );
        assert_eq!(
            parse_content_range("bytes 100-199/*"),
            Some((100, 199, None))
        );
        assert_eq!(parse_content_range("items 0-99/1000"), None);
        assert_eq!(parse_content_range("bytes 99-0/1000"), None);
        assert_eq!(parse_content_range("bytes 0-0/0"), None);
        assert_eq!(parse_content_range("bytes 0-10/10"), None);
        assert_eq!(parse_content_range("bytes 0-10/invalid"), None);
    }

    #[test]
    fn takes_unassigned_first() {
        let rt = rt_with(&[(0, 99, 0, true), (100, 199, 100, false)]);
        let s = rt.take_segment().unwrap();
        assert_eq!(s.start, 100);
    }

    #[test]
    fn splits_largest_remaining() {
        let mb = 1024 * 1024;
        // 模拟截图场景：其余分段已完成，只剩一段还差 1MB 的慢连接
        let rt = rt_with(&[
            (0, 3 * mb - 1, 3 * mb, true),
            (3 * mb, 6 * mb - 1, 5 * mb, true),
        ]);
        let new = rt.take_segment().expect("剩余 1MB 应该被拆分");
        let segs = rt.segs.lock();
        assert_eq!(segs.len(), 3);
        // 慢连接保留前半，新连接接手后半，两者首尾相接
        assert_eq!(segs[1].end.load(Ordering::Acquire) + 1, new.start);
        assert_eq!(new.end.load(Ordering::Acquire), 6 * mb - 1);
        assert_eq!(new.start, 5 * mb + mb / 2);
        drop(segs);
        // 下载量统计不受拆分影响
        assert_eq!(rt.downloaded(), 3 * mb + 2 * mb);
    }

    #[test]
    fn overclock_fills_finishing_connections() {
        // 8 连接全部在传输，其中 3 个即将传完：补 3 个
        assert_eq!(overclock_needed(8, 4, 8, 8, 0, 3), 3);
        // 已有 2 个在连接中，只需再补 1 个
        assert_eq!(overclock_needed(8, 4, 10, 8, 2, 3), 1);
        // 超频上限：最多 常规 + 一半
        assert_eq!(overclock_needed(8, 4, 12, 4, 0, 4), 0);
        assert_eq!(overclock_needed(8, 4, 8, 2, 0, 0), 4);
        // 初始阶段全部在连接中，不超频
        assert_eq!(overclock_needed(8, 4, 8, 0, 8, 0), 0);
        // 单连接任务没有超频名额
        assert_eq!(overclock_needed(1, overclock_limit(1), 1, 1, 0, 1), 0);
    }

    #[test]
    fn finishing_uses_latency() {
        let mb = 1024 * 1024;
        let rt = rt_with(&[(0, mb - 1, mb - 100_000, true), (mb, 2 * mb - 1, mb, true)]);
        {
            let segs = rt.segs.lock();
            segs[0].rate.store(1_000_000, Ordering::Release); // 剩 100KB，约 100ms 传完
            segs[1].rate.store(1_000_000, Ordering::Release); // 剩 1MB，约 1s
        }
        assert_eq!(rt.finishing(50), 1);
        assert_eq!(rt.finishing(2000), 2);
    }

    #[test]
    fn retire_only_above_target() {
        let rt = ActiveRt::new();
        rt.target.store(4, Ordering::Release);
        rt.workers.store(6, Ordering::Release);
        assert_eq!(rt.boost(), 2);
        assert!(rt.retire());
        assert!(rt.retire());
        assert!(!rt.retire());
        assert_eq!(rt.workers.load(Ordering::Acquire), 4);
    }

    /// 按限速分块读取，模拟一条慢连接
    struct Throttled {
        data: std::io::Cursor<Vec<u8>>,
        rate: u64,
    }
    impl std::io::Read for Throttled {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = buf.len().min(4096);
            std::thread::sleep(Duration::from_micros(n as u64 * 1_000_000 / self.rate));
            self.data.read(&mut buf[..n])
        }
    }

    /// 收尾耗时对比：第一条连接只有 100KB/s，其余不限速。
    /// 手动运行：cargo test --release slow_connection_tail -- --ignored --nocapture
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn slow_connection_tail() {
        const TOTAL: u64 = 16 * 1024 * 1024;
        let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
        let base = format!("http://{}/f", server.server_addr());
        let served = Arc::new(AtomicU32::new(0));
        for _ in 0..8 {
            let (server, served) = (server.clone(), served.clone());
            std::thread::spawn(move || {
                while let Ok(req) = server.recv() {
                    let range = req
                        .headers()
                        .iter()
                        .find(|h| h.field.equiv("Range"))
                        .map(|h| h.value.as_str().to_string())
                        .unwrap();
                    let (a, b) = range["bytes=".len()..].split_once('-').unwrap();
                    let (a, b): (u64, u64) = (a.parse().unwrap(), b.parse().unwrap());
                    let slow = served.fetch_add(1, Ordering::AcqRel) == 0;
                    let rate = if slow { 100 * 1024 } else { 1 << 40 };
                    let body = Throttled {
                        data: std::io::Cursor::new(vec![7; (b - a + 1) as usize]),
                        rate,
                    };
                    let header = tiny_http::Header::from_bytes(
                        "Content-Range",
                        format!("bytes {a}-{b}/{TOTAL}"),
                    )
                    .unwrap();
                    let _ = req.respond(tiny_http::Response::new(
                        206.into(),
                        vec![header],
                        body,
                        Some((b - a + 1) as usize),
                        None,
                    ));
                }
            });
        }
        let path = std::env::temp_dir().join(format!("ndm-tail-{}.part", uuid::Uuid::new_v4()));
        let file = Arc::new(
            OpenOptions::new()
                .create(true)
                .truncate(true)
                .read(true)
                .write(true)
                .open(&path)
                .unwrap(),
        );
        file.set_len(TOTAL).unwrap();
        let rt = Arc::new(ActiveRt::new());
        *rt.segs.lock() = plan_segments(TOTAL, 4)
            .iter()
            .map(|s| Arc::new(SegRt::new(s.start, s.end, s.pos, false)))
            .collect();
        rt.segmented.store(true, Ordering::Release);
        let mut task = partial_task(&base);
        task.total = Some(TOTAL);
        let src = Source::from_task(&task);
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let limiter = Arc::new(crate::limiter::Limiter::new(0));
        let started = Instant::now();
        let mut set = JoinSet::new();
        // 简化的工作协程：只领取 / 拆分分段并下载，空闲连接持续寻找可拆的工作
        for _ in 0..4 {
            let (rt, file, src, client, limiter) = (
                rt.clone(),
                file.clone(),
                src.clone(),
                client.clone(),
                limiter.clone(),
            );
            set.spawn(async move {
                let cancel = CancellationToken::new();
                while !rt.segs.lock().iter().all(|s| s.is_done()) {
                    match rt.take_segment() {
                        Some(seg) => {
                            let _ =
                                fetch_segment(&limiter, &client, &src, &file, &rt, &seg, &cancel)
                                    .await;
                        }
                        None => tokio::time::sleep(OVERCLOCK_TICK).await,
                    }
                }
            });
        }
        while set.join_next().await.is_some() {}
        let elapsed = started.elapsed();
        println!(
            "16MB, one 100KB/s connection: {elapsed:?}, segments {}",
            rt.segs.lock().len()
        );
        assert_eq!(rt.downloaded(), TOTAL);
        drop(file);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn slow_tail_is_split_by_time() {
        let kb = 1024;
        // 剩 400KB 的慢连接（50KB/s，约 8 秒）与剩 1MB 的快连接（10MB/s，约 0.1 秒）
        let rt = rt_with(&[
            (0, 999_999, 999_999 - 400 * kb, true),
            (1_000_000, 2_048_575, 1_000_000, true),
        ]);
        {
            let segs = rt.segs.lock();
            segs[0].rate.store(50 * kb, Ordering::Release);
            segs[1].rate.store(10 * 1024 * kb, Ordering::Release);
        }
        rt.latency_ms.store(100, Ordering::Release);
        assert!(rt.has_work());
        let new = rt.take_segment().expect("慢尾段应被拆分");
        assert!(new.start < 1_000_000, "应拆慢分段而非剩余更多的快分段");
        // 64KB 以下不再拆分
        let rt = rt_with(&[(0, 199_999, 199_999 - 100 * kb, true)]);
        rt.segs.lock()[0].rate.store(kb, Ordering::Release);
        assert!(rt.take_segment().is_none());
        // 很快就会传完的分段不值得拆
        let rt = rt_with(&[(0, 9_999_999, 9_999_999 - 2048 * kb, true)]);
        rt.segs.lock()[0]
            .rate
            .store(50 * 1024 * kb, Ordering::Release);
        rt.latency_ms.store(100, Ordering::Release);
        assert!(!rt.has_work());
    }

    #[test]
    fn no_split_below_threshold() {
        let rt = rt_with(&[(0, 999_999, 999_999 - 300 * 1024, true)]);
        assert!(rt.take_segment().is_none());
    }
}
