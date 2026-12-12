//! RSS / Atom 订阅：定时刷新订阅源，按规则自动下载新条目，也可手动勾选下载。
//!
//! 订阅与下载记录单独存放在数据目录的 rss.json。下载记录按条目标识和种子 hash 保存，
//! 与任务列表无关：任务被删除、文件被移走后，同一条目也不会再次被自动下载。
use crate::manager::{AddOptions, Manager};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tauri::{Emitter, State};
use tokio::sync::Notify;

/// 订阅源内容的最大尺寸
const MAX_FEED: usize = 8 * 1024 * 1024;
/// 每个订阅记住的最近条目数，用于判断哪些是新条目
const MAX_SEEN: usize = 1000;
const MIN_INTERVAL: u32 = 5;
const MAX_INTERVAL: u32 = 24 * 60;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Feed {
    pub id: String,
    pub name: String,
    pub url: String,
    /// 为空时使用全局下载目录
    pub save_dir: String,
    pub enabled: bool,
    pub auto_download: bool,
    /// 包含规则：关键词模式下以空格分隔、需全部出现；正则模式下为一个正则。为空表示全部
    pub include: String,
    /// 排除规则：关键词模式下出现任意一个即排除
    pub exclude: String,
    pub regex: bool,
    /// 刷新间隔（分钟）
    pub interval: u32,
    pub last_checked: Option<u64>,
    pub last_error: Option<String>,
    /// 已见过的条目，只对之后出现的新条目自动下载
    #[serde(skip_serializing_if = "Vec::is_empty")]
    seen: Vec<String>,
}

impl Default for Feed {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            url: String::new(),
            save_dir: String::new(),
            enabled: true,
            auto_download: false,
            include: String::new(),
            exclude: String::new(),
            regex: false,
            interval: 30,
            last_checked: None,
            last_error: None,
            seen: Vec::new(),
        }
    }
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub key: String,
    pub title: String,
    /// 下载链接（磁力、种子或其他文件），没有时无法下载
    pub link: Option<String>,
    /// 条目网页
    pub page: Option<String>,
    pub published: Option<u64>,
    pub size: Option<u64>,
    pub torrent: bool,
    pub downloaded: bool,
    pub matched: bool,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Saved {
    feeds: Vec<Feed>,
    /// 已下载条目的标识与种子 hash（btih:xxx）
    history: Vec<String>,
}

pub struct Rss {
    path: PathBuf,
    saved: Mutex<Saved>,
    history: Mutex<HashSet<String>>,
    items: Mutex<HashMap<String, Vec<Item>>>,
    /// 正在刷新的订阅，避免并发刷新同一个订阅
    busy: Mutex<HashSet<String>>,
    wake: Notify,
}

/// 编译后的匹配规则
pub struct Rule {
    include: Matcher,
    exclude: Matcher,
}

enum Matcher {
    Any,
    Words(Vec<String>),
    Regex(regex::Regex),
}

impl Rule {
    pub fn new(feed: &Feed) -> Result<Self, String> {
        let build = |text: &str, label: &str| -> Result<Matcher, String> {
            let text = text.trim();
            if text.is_empty() {
                Ok(Matcher::Any)
            } else if feed.regex {
                regex::RegexBuilder::new(text)
                    .case_insensitive(true)
                    .size_limit(1 << 20)
                    .build()
                    .map(Matcher::Regex)
                    .map_err(|e| format!("{label}正则无效：{e}"))
            } else {
                Ok(Matcher::Words(
                    text.split_whitespace().map(|w| w.to_lowercase()).collect(),
                ))
            }
        };
        Ok(Self {
            include: build(&feed.include, "包含规则")?,
            exclude: build(&feed.exclude, "排除规则")?,
        })
    }

    pub fn matches(&self, title: &str) -> bool {
        let lower = title.to_lowercase();
        let include = match &self.include {
            Matcher::Any => true,
            Matcher::Words(words) => words.iter().all(|w| lower.contains(w)),
            Matcher::Regex(re) => re.is_match(title),
        };
        let exclude = match &self.exclude {
            Matcher::Any => false,
            Matcher::Words(words) => words.iter().any(|w| lower.contains(w)),
            Matcher::Regex(re) => re.is_match(title),
        };
        include && !exclude
    }
}

fn is_magnet(url: &str) -> bool {
    url.get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("magnet:"))
}

fn is_torrent_url(url: &str, mime: Option<&str>) -> bool {
    mime.is_some_and(|m| m.eq_ignore_ascii_case("application/x-bittorrent"))
        || reqwest::Url::parse(url)
            .map(|u| u.path().to_ascii_lowercase().ends_with(".torrent"))
            .unwrap_or(false)
}

fn info_hash_key(url: &str) -> Option<String> {
    is_magnet(url)
        .then(|| crate::torrent::magnet_source(url).ok())
        .flatten()
        .map(|(source, _)| format!("btih:{}", source.info_hash))
}

/// 解析订阅内容。下载链接优先取磁力 / 种子，其次是附件；普通网页链接只作为条目页面
pub fn parse(bytes: &[u8]) -> Result<(String, Vec<Item>), String> {
    let feed = feed_rs::parser::parse(bytes).map_err(|e| format!("无法解析订阅内容：{e}"))?;
    let title = feed
        .title
        .map(|t| t.content.trim().to_string())
        .unwrap_or_default();
    let items = feed
        .entries
        .into_iter()
        .map(|entry| {
            let mut candidates: Vec<(String, Option<String>, Option<u64>)> = Vec::new();
            for media in &entry.media {
                for content in &media.content {
                    if let Some(url) = &content.url {
                        candidates.push((
                            url.to_string(),
                            content.content_type.as_ref().map(|m| m.to_string()),
                            content.size,
                        ));
                    }
                }
            }
            let mut page = None;
            for link in &entry.links {
                let href = link.href.trim().to_string();
                if is_magnet(&href)
                    || is_torrent_url(&href, link.media_type.as_deref())
                    || link.rel.as_deref() == Some("enclosure")
                {
                    candidates.push((href, link.media_type.clone(), link.length));
                } else if page.is_none() && href.starts_with("http") {
                    page = Some(href);
                }
            }
            let best = candidates
                .iter()
                .find(|(url, ..)| is_magnet(url))
                .or_else(|| {
                    candidates
                        .iter()
                        .find(|(url, mime, _)| is_torrent_url(url, mime.as_deref()))
                })
                .or_else(|| candidates.first())
                .cloned();
            let torrent = best.as_ref().is_some_and(|(url, mime, _)| {
                is_magnet(url) || is_torrent_url(url, mime.as_deref())
            });
            let title = entry
                .title
                .map(|t| t.content.trim().to_string())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "(无标题)".into());
            let key = if entry.id.trim().is_empty() {
                best.as_ref()
                    .map(|b| b.0.clone())
                    .unwrap_or_else(|| title.clone())
            } else {
                entry.id.trim().to_string()
            };
            Item {
                key,
                title,
                size: best.as_ref().and_then(|b| b.2).filter(|s| *s > 0),
                link: best.map(|b| b.0),
                page,
                published: entry
                    .published
                    .or(entry.updated)
                    .map(|d| d.timestamp().as_millisecond().max(0) as u64),
                torrent,
                downloaded: false,
                matched: false,
            }
        })
        .collect();
    Ok((title, items))
}

impl Rss {
    pub fn new(data_dir: PathBuf) -> Self {
        let path = data_dir.join("rss.json");
        let saved: Saved = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let history = saved.history.iter().cloned().collect();
        Self {
            path,
            saved: Mutex::new(saved),
            history: Mutex::new(history),
            items: Mutex::new(HashMap::new()),
            busy: Mutex::new(HashSet::new()),
            wake: Notify::new(),
        }
    }

    fn save(&self) {
        let data = {
            let mut saved = self.saved.lock();
            saved.history = self.history.lock().iter().cloned().collect();
            saved.history.sort();
            serde_json::to_vec_pretty(&*saved)
        };
        match data {
            Ok(data) => {
                if let Err(e) = crate::storage::atomic_write(&self.path, &data) {
                    eprintln!("Cannot save rss.json: {e}");
                }
            }
            Err(e) => eprintln!("Cannot serialize rss.json: {e}"),
        }
    }

    fn feed(&self, id: &str) -> Option<Feed> {
        self.saved.lock().feeds.iter().find(|f| f.id == id).cloned()
    }

    fn feeds(&self) -> Vec<Feed> {
        self.saved
            .lock()
            .feeds
            .iter()
            .map(|f| Feed {
                seen: Vec::new(),
                ..f.clone()
            })
            .collect()
    }

    fn is_downloaded(&self, item: &Item) -> bool {
        let history = self.history.lock();
        history.contains(&item.key)
            || item
                .link
                .as_deref()
                .and_then(info_hash_key)
                .is_some_and(|k| history.contains(&k))
    }

    /// 为条目补上「已下载」「符合规则」标记
    fn annotate(&self, feed: &Feed, items: &mut [Item]) {
        let rule = Rule::new(feed).ok();
        for item in items.iter_mut() {
            item.downloaded = self.is_downloaded(item);
            item.matched =
                item.link.is_some() && rule.as_ref().is_some_and(|r| r.matches(&item.title));
        }
    }

    fn cached(&self, feed: &Feed) -> Option<Vec<Item>> {
        let mut items = self.items.lock().get(&feed.id).cloned()?;
        self.annotate(feed, &mut items);
        Some(items)
    }

    fn emit(&self, mgr: &Manager) {
        let _ = mgr.app.emit("ndm://rss", self.feeds());
    }

    async fn fetch(mgr: &Manager, url: &str) -> Result<Vec<u8>, String> {
        use futures_util::StreamExt;
        let resp = mgr
            .client()
            .get(url)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| format!("无法获取订阅：{e}"))?;
        if !resp.status().is_success() {
            return Err(format!("订阅服务器返回 HTTP {}", resp.status().as_u16()));
        }
        let mut body = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            body.extend_from_slice(&chunk.map_err(|e| format!("无法获取订阅：{e}"))?);
            if body.len() > MAX_FEED {
                return Err("订阅内容过大".into());
            }
        }
        Ok(body)
    }

    /// 刷新一个订阅；`auto` 为真时按规则下载新出现的条目
    async fn refresh(
        self: &Arc<Self>,
        mgr: &Arc<Manager>,
        id: &str,
        auto: bool,
    ) -> Result<Vec<Item>, String> {
        if !self.busy.lock().insert(id.to_string()) {
            return Err("订阅正在刷新".into());
        }
        let result = self.refresh_inner(mgr, id, auto).await;
        self.busy.lock().remove(id);
        result
    }

    async fn refresh_inner(
        self: &Arc<Self>,
        mgr: &Arc<Manager>,
        id: &str,
        auto: bool,
    ) -> Result<Vec<Item>, String> {
        let feed = self.feed(id).ok_or("订阅不存在")?;
        let fetched = match Self::fetch(mgr, &feed.url).await {
            Ok(bytes) => parse(&bytes),
            Err(e) => Err(e),
        };
        let now = crate::model::now_ms();
        let (title, mut items) = match fetched {
            Ok(v) => v,
            Err(error) => {
                if let Some(f) = self.saved.lock().feeds.iter_mut().find(|f| f.id == id) {
                    f.last_checked = Some(now);
                    f.last_error = Some(error.clone());
                }
                self.save();
                self.emit(mgr);
                return Err(error);
            }
        };
        let fresh: Vec<String> = {
            let mut saved = self.saved.lock();
            let Some(f) = saved.feeds.iter_mut().find(|f| f.id == id) else {
                return Err("订阅不存在".into());
            };
            f.last_checked = Some(now);
            f.last_error = None;
            if f.name.trim().is_empty() && !title.is_empty() {
                f.name = title;
            }
            observe(f, &items)
        };
        let feed = self.feed(id).ok_or("订阅不存在")?;
        self.annotate(&feed, &mut items);
        self.items.lock().insert(id.to_string(), items.clone());
        self.save();
        if auto && feed.auto_download {
            let fresh: HashSet<String> = fresh.into_iter().collect();
            let wanted: Vec<Item> = items
                .iter()
                .filter(|i| i.matched && !i.downloaded && fresh.contains(&i.key))
                .cloned()
                .collect();
            for item in &wanted {
                if let Err(e) = self.download(mgr, &feed, item).await {
                    eprintln!("RSS auto download failed: {e}");
                }
            }
            if !wanted.is_empty() {
                self.annotate(&feed, &mut items);
                self.items.lock().insert(id.to_string(), items.clone());
            }
        }
        self.emit(mgr);
        Ok(items)
    }

    fn remember(&self, item: &Item, extra: Option<String>) {
        let mut history = self.history.lock();
        history.insert(item.key.clone());
        if let Some(k) = item.link.as_deref().and_then(info_hash_key) {
            history.insert(k);
        }
        if let Some(k) = extra {
            history.insert(k);
        }
    }

    /// 把条目加入下载队列，成功后记入下载记录
    async fn download(&self, mgr: &Arc<Manager>, feed: &Feed, item: &Item) -> Result<(), String> {
        let link = item.link.clone().ok_or("该条目没有下载链接")?;
        let save_dir = Some(feed.save_dir.clone()).filter(|d| !d.trim().is_empty());
        let mut options = AddOptions {
            save_dir,
            file_name: None,
            file_names: None,
            connections: None,
            start: true,
            headers: vec![],
            hls: false,
            torrent: None,
            scheduled_at: None,
        };
        let mut hash_key = None;
        let url = if !is_magnet(&link) && item.torrent {
            let bytes = Self::fetch_torrent(mgr, &link).await?;
            let (source, name, _) = crate::torrent::parse_metainfo(&bytes)?;
            hash_key = Some(format!("btih:{}", source.info_hash));
            if hash_key
                .as_ref()
                .is_some_and(|k| self.history.lock().contains(k))
            {
                self.remember(item, None);
                return Ok(());
            }
            options.file_name = Some(name);
            let url = source.magnet_url();
            options.torrent = Some(source);
            url
        } else {
            link
        };
        match mgr.add_tasks(vec![url], options) {
            Ok(_) => {}
            // 同一种子已在任务列表中，视为已下载
            Err(e) if e.contains("已在任务列表中") => {}
            Err(e) => return Err(e),
        }
        self.remember(item, hash_key);
        self.save();
        Ok(())
    }

    async fn fetch_torrent(mgr: &Manager, url: &str) -> Result<Vec<u8>, String> {
        use futures_util::StreamExt;
        let resp = mgr
            .client()
            .get(url)
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .map_err(|e| format!("无法下载种子：{e}"))?;
        if !resp.status().is_success() {
            return Err(format!("种子服务器返回 HTTP {}", resp.status().as_u16()));
        }
        let mut body = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            body.extend_from_slice(&chunk.map_err(|e| format!("无法下载种子：{e}"))?);
            if body.len() > crate::torrent::MAX_META {
                return Err("种子文件过大".into());
            }
        }
        Ok(body)
    }

    pub fn start(self: &Arc<Self>, mgr: Arc<Manager>) {
        let me = self.clone();
        tauri::async_runtime::spawn(async move {
            // 启动后稍等，避免与任务恢复抢网络
            tokio::time::sleep(Duration::from_secs(20)).await;
            loop {
                let now = crate::model::now_ms();
                let due: Vec<String> = me
                    .saved
                    .lock()
                    .feeds
                    .iter()
                    .filter(|f| {
                        f.enabled
                            && f.last_checked
                                .is_none_or(|t| now.saturating_sub(t) >= f.interval as u64 * 60_000)
                    })
                    .map(|f| f.id.clone())
                    .collect();
                for id in due {
                    let _ = me.refresh(&mgr, &id, true).await;
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                    _ = me.wake.notified() => {}
                }
            }
        });
    }
}

/// 记录本次见到的条目，返回可以自动下载的新条目。
/// 第一次刷新只记录已有条目，不自动下载，避免一次性下载整个订阅的历史内容
fn observe(feed: &mut Feed, items: &[Item]) -> Vec<String> {
    let first = feed.seen.is_empty();
    let seen: HashSet<&String> = feed.seen.iter().collect();
    let fresh: Vec<String> = items
        .iter()
        .filter(|i| !seen.contains(&i.key))
        .map(|i| i.key.clone())
        .collect();
    feed.seen.splice(0..0, fresh.iter().cloned());
    feed.seen.truncate(MAX_SEEN);
    if first {
        Vec::new()
    } else {
        fresh
    }
}

fn validate(feed: &mut Feed) -> Result<(), String> {
    feed.url = feed.url.trim().to_string();
    feed.name = feed.name.trim().to_string();
    let url = reqwest::Url::parse(&feed.url).map_err(|_| "订阅地址无效")?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("订阅地址需以 http:// 或 https:// 开头".into());
    }
    feed.interval = feed.interval.clamp(MIN_INTERVAL, MAX_INTERVAL);
    Rule::new(feed)?;
    Ok(())
}

type R<'a> = State<'a, Arc<Rss>>;
type M<'a> = State<'a, Arc<Manager>>;

#[tauri::command]
pub fn rss_feeds(rss: R) -> Vec<Feed> {
    rss.feeds()
}

#[tauri::command]
pub fn rss_save(rss: R, m: M, mut feed: Feed) -> Result<Feed, String> {
    validate(&mut feed)?;
    {
        let mut saved = rss.saved.lock();
        if feed.id.is_empty() {
            if saved.feeds.iter().any(|f| f.url == feed.url) {
                return Err("该订阅已存在".into());
            }
            feed.id = uuid::Uuid::new_v4().to_string();
            feed.last_checked = None;
            feed.last_error = None;
            feed.seen = Vec::new();
            saved.feeds.push(feed.clone());
        } else {
            let old = saved
                .feeds
                .iter_mut()
                .find(|f| f.id == feed.id)
                .ok_or("订阅不存在")?;
            let url_changed = old.url != feed.url;
            feed.seen = if url_changed {
                Vec::new()
            } else {
                std::mem::take(&mut old.seen)
            };
            if url_changed {
                feed.last_checked = None;
                feed.last_error = None;
            } else {
                feed.last_checked = old.last_checked;
                feed.last_error = old.last_error.clone();
            }
            *old = feed.clone();
        }
    }
    if feed.last_checked.is_none() {
        rss.items.lock().remove(&feed.id);
        rss.wake.notify_one();
    }
    rss.save();
    rss.emit(&m);
    feed.seen = Vec::new();
    Ok(feed)
}

#[tauri::command]
pub fn rss_delete(rss: R, m: M, id: String) {
    rss.saved.lock().feeds.retain(|f| f.id != id);
    rss.items.lock().remove(&id);
    rss.save();
    rss.emit(&m);
}

/// 已缓存的条目；还没刷新过时立即刷新
#[tauri::command]
pub async fn rss_items(rss: R<'_>, m: M<'_>, id: String) -> Result<Vec<Item>, String> {
    let feed = rss.feed(&id).ok_or("订阅不存在")?;
    if let Some(items) = rss.cached(&feed) {
        return Ok(items);
    }
    rss.inner().refresh(m.inner(), &id, false).await
}

#[tauri::command]
pub async fn rss_refresh(rss: R<'_>, m: M<'_>, id: String) -> Result<Vec<Item>, String> {
    rss.inner().refresh(m.inner(), &id, true).await
}

/// 手动下载勾选的条目，返回成功加入的数量
#[tauri::command]
pub async fn rss_download(
    rss: R<'_>,
    m: M<'_>,
    id: String,
    keys: Vec<String>,
) -> Result<usize, String> {
    let feed = rss.feed(&id).ok_or("订阅不存在")?;
    let items: Vec<Item> = rss
        .items
        .lock()
        .get(&id)
        .map(|items| {
            items
                .iter()
                .filter(|i| keys.contains(&i.key))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut added = 0;
    let mut errors = Vec::new();
    for item in &items {
        match rss.download(m.inner(), &feed, item).await {
            Ok(()) => added += 1,
            Err(e) => errors.push(format!("{}：{e}", item.title)),
        }
    }
    rss.emit(&m);
    if added == 0 && !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RSS: &str = r#"<?xml version="1.0"?>
<rss version="2.0"><channel><title>Test Feed</title>
<item><title>Show S01E01 1080p</title><guid>a1</guid><link>https://example.com/view/1</link>
<enclosure url="https://example.com/1.torrent" length="1234" type="application/x-bittorrent"/></item>
<item><title>Show S01E02 720p</title><guid>a2</guid><link>magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567</link></item>
<item><title>Notes</title><guid>a3</guid><link>https://example.com/page</link></item>
</channel></rss>"#;

    #[test]
    fn parses_download_links() {
        let (title, items) = parse(RSS.as_bytes()).unwrap();
        assert_eq!(title, "Test Feed");
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].key, "a1");
        assert_eq!(
            items[0].link.as_deref(),
            Some("https://example.com/1.torrent")
        );
        assert_eq!(items[0].page.as_deref(), Some("https://example.com/view/1"));
        assert_eq!(items[0].size, Some(1234));
        assert!(items[0].torrent);
        assert!(items[1].link.as_deref().unwrap().starts_with("magnet:"));
        assert!(items[1].torrent);
        // 普通网页链接不会被当作下载链接
        assert_eq!(items[2].link, None);
        assert_eq!(items[2].page.as_deref(), Some("https://example.com/page"));
    }

    #[test]
    fn parses_atom() {
        let atom = r#"<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom"><title>A</title>
<entry><id>x</id><title>Ep 1</title><updated>2026-01-01T00:00:00Z</updated>
<link rel="enclosure" type="application/x-bittorrent" href="https://e.com/x.torrent"/></entry></feed>"#;
        let (_, items) = parse(atom.as_bytes()).unwrap();
        assert_eq!(items[0].link.as_deref(), Some("https://e.com/x.torrent"));
        assert!(items[0].published.is_some());
    }

    #[test]
    fn keyword_and_regex_rules() {
        let mut feed = Feed {
            include: "show 1080P".into(),
            exclude: "hevc".into(),
            ..Default::default()
        };
        let rule = Rule::new(&feed).unwrap();
        assert!(rule.matches("Show S01E01 1080p"));
        assert!(!rule.matches("Show S01E02 720p"));
        assert!(!rule.matches("Show S01E03 1080p HEVC"));
        feed.regex = true;
        feed.include = r"S01E0[12]\b".into();
        feed.exclude = String::new();
        let rule = Rule::new(&feed).unwrap();
        assert!(rule.matches("Show s01e02 720p"));
        assert!(!rule.matches("Show S01E03"));
        feed.include = "(".into();
        assert!(Rule::new(&feed).is_err());
        // 空规则匹配全部
        assert!(Rule::new(&Feed::default()).unwrap().matches("anything"));
    }

    #[test]
    fn only_items_after_first_refresh_are_new() {
        let (_, items) = parse(RSS.as_bytes()).unwrap();
        let mut feed = Feed::default();
        assert!(observe(&mut feed, &items).is_empty(), "首次刷新不自动下载");
        assert!(observe(&mut feed, &items).is_empty(), "没有新条目");
        let mut next = items.clone();
        next.insert(
            0,
            Item {
                key: "a4".into(),
                ..items[0].clone()
            },
        );
        assert_eq!(observe(&mut feed, &next), vec!["a4".to_string()]);
        assert!(observe(&mut feed, &next).is_empty());
        // 记住的条目有上限
        let many: Vec<Item> = (0..MAX_SEEN + 50)
            .map(|n| Item {
                key: format!("k{n}"),
                ..items[0].clone()
            })
            .collect();
        assert_eq!(observe(&mut feed, &many).len(), MAX_SEEN + 50);
        assert_eq!(feed.seen.len(), MAX_SEEN);
    }

    #[test]
    fn validates_feed() {
        let mut feed = Feed {
            url: " https://example.com/rss ".into(),
            interval: 1,
            ..Default::default()
        };
        validate(&mut feed).unwrap();
        assert_eq!(feed.url, "https://example.com/rss");
        assert_eq!(feed.interval, MIN_INTERVAL);
        feed.url = "ftp://x".into();
        assert!(validate(&mut feed).is_err());
    }

    #[test]
    fn history_marks_downloaded_by_key_and_hash() {
        let dir = std::env::temp_dir().join(format!("ndm-rss-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let rss = Rss::new(dir.clone());
        let (_, mut items) = parse(RSS.as_bytes()).unwrap();
        rss.remember(&items[1], None);
        rss.save();
        // 重新加载后记录仍在；同一种子换了 guid 也算已下载
        let rss = Rss::new(dir.clone());
        items[1].key = "other-guid".into();
        rss.annotate(&Feed::default(), &mut items);
        assert!(!items[0].downloaded);
        assert!(items[1].downloaded);
        assert!(items[0].matched && !items[2].matched);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
