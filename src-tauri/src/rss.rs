//! RSS / Atom 订阅：定时刷新订阅源，按规则自动下载新条目，也可手动勾选下载。
//!
//! 订阅与下载记录单独存放在数据目录的 rss.json。下载记录按条目标识和种子 hash 保存，
//! 与任务列表无关：任务被删除、文件被移走后，同一条目也不会再次被自动下载。
use crate::manager::{AddOptions, Manager};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tauri::{Emitter, State};
use tokio::sync::Notify;

/// 订阅源内容的最大尺寸
const MAX_FEED: usize = 8 * 1024 * 1024;
/// 当前页以外，只保留最近的条目标识。下载记录不受此限制。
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
    /// 按订阅名称在保存目录下创建子目录，默认关闭。
    pub subfolder: bool,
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
    /// 第一次成功刷新可能返回空列表，不能仅凭 seen 是否为空判断。
    initialized: bool,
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
            subfolder: false,
            enabled: true,
            auto_download: false,
            include: String::new(),
            exclude: String::new(),
            regex: false,
            interval: 30,
            last_checked: None,
            last_error: None,
            initialized: false,
            seen: Vec::new(),
        }
    }
}

impl Feed {
    fn download_directory(&self, default: &str) -> Result<String, String> {
        let root = if self.save_dir.trim().is_empty() {
            default
        } else {
            &self.save_dir
        };
        if !self.subfolder {
            return Ok(root.into());
        }
        if self.name.trim().is_empty() {
            return Err("无法确定订阅文件夹名称，请编辑订阅填写名称".into());
        }
        let mut name = crate::util::sanitize(&self.name);
        // Windows 设备名不能用作目录名，加前缀后仍可按订阅名称归档。
        if crate::torrent::validate_relative(std::path::Path::new(&name)).is_err() {
            name = format!("_{name}");
        }
        Ok(std::path::Path::new(root)
            .join(name)
            .to_string_lossy()
            .into_owned())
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

#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase", default)]
struct Saved {
    feeds: Vec<Feed>,
    /// 条目标识与种子哈希分别记录来源，删除订阅时保留其他来源的记录。
    history_by_feed: BTreeMap<String, BTreeSet<String>>,
    /// v0.3.12 / v0.3.13 的扁平记录没有来源，无法反推的记录只用于升级时已有的订阅。
    #[serde(rename = "history", skip_serializing_if = "BTreeSet::is_empty")]
    legacy_history: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    legacy_feeds: BTreeSet<String>,
}

pub struct Rss {
    path: PathBuf,
    saved: Mutex<Saved>,
    items: Mutex<HashMap<String, Cached>>,
    /// 页面首次打开与后台定时刷新可能同时触发，等待同一个订阅的结果。
    refreshing: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    wake: Notify,
}

struct Cached {
    url: String,
    items: Vec<Item>,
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
fn parse(bytes: &[u8], base: &str) -> Result<(String, Vec<Item>), String> {
    let feed = feed_rs::parser::Builder::new()
        .base_uri(Some(base))
        // 缺少 GUID 时用下面选中的附件地址，避免解析器为同一附件生成随机 ID。
        .id_generator(|_, _, _| String::new())
        .build()
        .parse(bytes)
        .map_err(|e| format!("无法解析订阅内容：{e}"))?;
    let title = feed
        .title
        .map(|t| t.content.trim().to_string())
        .unwrap_or_default();
    let mut keys = HashSet::new();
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
                } else if page.is_none() && href.starts_with("https://") {
                    page = Some(href);
                }
            }
            candidates.retain(|(url, ..)| {
                reqwest::Url::parse(url)
                    .is_ok_and(|u| matches!(u.scheme(), "magnet" | "http" | "https"))
            });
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
                    .or_else(|| page.clone())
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
        .filter(|item| keys.insert(item.key.clone()))
        .collect();
    Ok((title, items))
}

impl Saved {
    fn current(&mut self, feed: &Feed) -> Result<&mut Feed, String> {
        self.feeds
            .iter_mut()
            .find(|f| f.id == feed.id && f.url == feed.url)
            .ok_or_else(|| "订阅已更改或删除".into())
    }

    // 保持与旧版相同的摘要算法，避免把可能带有访问凭据的链接写入下载历史。
    fn entry_key(feed: &Feed, key: &str) -> String {
        let mut hash = Sha256::new();
        hash.update(feed.url.as_bytes());
        hash.update([0]);
        hash.update(key.as_bytes());
        format!("entry:{:x}", hash.finalize())
    }

    fn migrate_history(&mut self) {
        if self.legacy_history.is_empty() || !self.legacy_feeds.is_empty() {
            return;
        }
        // seen 可用于找回一部分旧摘要的归属。更早的裸 GUID 可能属于多个源。
        let mut matched = BTreeSet::new();
        for feed in &self.feeds {
            for key in &feed.seen {
                let entry = Self::entry_key(feed, key);
                let raw = self.legacy_history.contains(key)
                    && !key.starts_with("btih:")
                    && !key.starts_with("entry:");
                if raw {
                    matched.insert(key.as_str());
                }
                if self.legacy_history.remove(&entry) || raw {
                    self.history_by_feed
                        .entry(feed.id.clone())
                        .or_default()
                        .insert(entry);
                }
            }
        }
        self.legacy_history
            .retain(|key| !matched.contains(key.as_str()));
        if self.feeds.is_empty() {
            self.legacy_history.clear();
        } else if !self.legacy_history.is_empty() {
            self.legacy_feeds = self.feeds.iter().map(|f| f.id.clone()).collect();
        }
    }

    fn forget(&mut self, id: &str) {
        self.history_by_feed.remove(id);
        self.legacy_feeds.remove(id);
        if self.legacy_feeds.is_empty() {
            self.legacy_history.clear();
        }
    }

    fn has_hash(&self, feed: &Feed, hash: &str) -> bool {
        self.history_by_feed
            .values()
            .any(|keys| keys.contains(hash))
            || (self.legacy_feeds.contains(&feed.id) && self.legacy_history.contains(hash))
    }

    fn downloaded(&self, feed: &Feed, item: &Item) -> bool {
        let entry = Self::entry_key(feed, &item.key);
        self.history_by_feed
            .get(&feed.id)
            .is_some_and(|keys| keys.contains(&entry))
            || (self.legacy_feeds.contains(&feed.id)
                && (self.legacy_history.contains(&entry)
                    || self.legacy_history.contains(&item.key)))
            || item
                .link
                .as_deref()
                .and_then(info_hash_key)
                .is_some_and(|k| self.has_hash(feed, &k))
    }

    fn remember(&mut self, feed: &Feed, item: &Item, hash: Option<String>) {
        let keys = self.history_by_feed.entry(feed.id.clone()).or_default();
        keys.insert(Self::entry_key(feed, &item.key));
        if let Some(k) = hash.or_else(|| item.link.as_deref().and_then(info_hash_key)) {
            keys.insert(k);
        }
    }

    // 种子解析期间订阅、保存目录和去重状态都可能变化，在入队前重新核对。
    fn submit(
        &mut self,
        feed: &Feed,
        item: &Item,
        hash: Option<String>,
        auto: bool,
        enqueue: impl FnOnce(&Feed) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let current = self.current(feed)?.clone();
        if auto
            && (!current.enabled
                || !current.auto_download
                || !Rule::new(&current)?.matches(&item.title))
        {
            return Ok(false);
        }
        if auto && self.downloaded(feed, item) {
            return Ok(false);
        }
        if auto && hash.as_ref().is_some_and(|k| self.has_hash(feed, k)) {
            // 同一种子以新 GUID 出现。记住该条目，避免反复获取种子文件。
            self.remember(feed, item, None);
            return Ok(false);
        }
        let added = enqueue(&current)?;
        self.remember(feed, item, hash);
        Ok(added)
    }

    fn remove_feed(&mut self, id: &str) -> Result<(), String> {
        let index = self
            .feeds
            .iter()
            .position(|f| f.id == id)
            .ok_or("订阅不存在")?;
        self.feeds.remove(index);
        self.forget(id);
        Ok(())
    }
}

impl Rss {
    pub fn new(data_dir: PathBuf) -> Self {
        let path = data_dir.join("rss.json");
        let mut saved: Saved = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        saved.migrate_history();
        Self {
            path,
            saved: Mutex::new(saved),
            items: Mutex::new(HashMap::new()),
            refreshing: Mutex::new(HashMap::new()),
            wake: Notify::new(),
        }
    }

    /// 串行写入，防止较早的刷新结果覆盖另一订阅刚保存的下载记录。
    fn change<T>(&self, edit: impl FnOnce(&mut Saved) -> Result<T, String>) -> Result<T, String> {
        let mut saved = self.saved.lock();
        let mut next = saved.clone();
        let result = edit(&mut next)?;
        let data = serde_json::to_vec(&next).map_err(|e| e.to_string())?;
        crate::storage::atomic_write(&self.path, &data)
            .map_err(|e| format!("无法保存订阅和下载记录：{e}"))?;
        *saved = next;
        Ok(result)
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

    /// 为条目补上「已下载」「符合规则」标记
    fn annotate(&self, feed: &Feed, items: &mut [Item]) {
        let rule = Rule::new(feed).ok();
        let saved = self.saved.lock();
        for item in items.iter_mut() {
            item.downloaded = saved.downloaded(feed, item);
            item.matched =
                item.link.is_some() && rule.as_ref().is_some_and(|r| r.matches(&item.title));
        }
    }

    fn cached(&self, feed: &Feed) -> Option<Vec<Item>> {
        let mut items = self
            .items
            .lock()
            .get(&feed.id)
            .filter(|cached| cached.url == feed.url)?
            .items
            .clone();
        self.annotate(feed, &mut items);
        Some(items)
    }

    fn emit(&self, mgr: &Manager) {
        let _ = mgr.app.emit("ndm://rss", self.feeds());
    }

    async fn fetch(mgr: &Manager, url: &str) -> Result<(String, Vec<u8>), String> {
        use futures_util::StreamExt;
        let resp = mgr
            .client()
            .get(url)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| format!("无法获取订阅：{}", e.without_url()))?;
        if !resp.status().is_success() {
            return Err(format!("订阅服务器返回 HTTP {}", resp.status().as_u16()));
        }
        let base = resp.url().to_string();
        let mut body = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            body.extend_from_slice(
                &chunk.map_err(|e| format!("无法获取订阅：{}", e.without_url()))?,
            );
            if body.len() > MAX_FEED {
                return Err("订阅内容过大".into());
            }
        }
        Ok((base, body))
    }

    /// 缓存未命中时，页面读取和定时刷新必须执行相同的追更逻辑。
    async fn refresh(
        &self,
        mgr: &Arc<Manager>,
        id: &str,
        force: bool,
    ) -> Result<Vec<Item>, String> {
        let lock = self.refreshing.lock().entry(id.into()).or_default().clone();
        let _guard = lock.lock().await;
        let feed = self.feed(id).ok_or("订阅不存在")?;
        if !force {
            if let Some(items) = self.cached(&feed) {
                return Ok(items);
            }
        }
        let fetched = match Self::fetch(mgr, &feed.url).await {
            Ok((base, bytes)) => parse(&bytes, &base),
            Err(e) => Err(e),
        };
        let now = crate::model::now_ms();
        let (title, mut items) = match fetched {
            Ok(v) => v,
            Err(error) => {
                self.change(|saved| {
                    let f = saved.current(&feed)?;
                    f.last_checked = Some(now);
                    f.last_error = Some(error.clone());
                    Ok(())
                })?;
                self.emit(mgr);
                return Err(error);
            }
        };
        // 首次订阅标题也用于默认的归档文件夹，必须在提交自动任务前确定。
        let needs_title = {
            let mut saved = self.saved.lock();
            let current = saved.current(&feed)?;
            current.subfolder && current.name.trim().is_empty()
        };
        if needs_title && !title.is_empty() {
            self.change(|saved| {
                let current = saved.current(&feed)?;
                if current.name.trim().is_empty() {
                    current.name.clone_from(&title);
                }
                Ok(())
            })?;
        }
        // 网络请求期间可能编辑了规则、关闭了自动下载或更换了订阅地址。
        let mut feed = self.saved.lock().current(&feed)?.clone();
        let fresh = observe(&mut feed, &items);
        self.annotate(&feed, &mut items);
        let mut last_error = None;
        if feed.enabled && feed.auto_download && !fresh.is_empty() {
            let fresh: HashSet<String> = fresh.into_iter().collect();
            let mut failed = HashSet::new();
            for item in items
                .iter()
                .filter(|i| i.matched && !i.downloaded && fresh.contains(&i.key))
            {
                if let Err(e) = self.download(mgr, &feed, item, true).await {
                    failed.insert(&item.key);
                    last_error = Some(format!("自动下载失败，下次刷新重试：{e}"));
                }
            }
            feed.seen.retain(|k| !failed.contains(k));
            self.annotate(&feed, &mut items);
        }
        self.change(|saved| {
            let f = saved.current(&feed)?;
            f.last_checked = Some(now);
            f.last_error = last_error;
            if f.name.trim().is_empty() && !title.is_empty() {
                f.name = title;
            }
            f.initialized = true;
            f.seen = std::mem::take(&mut feed.seen);
            Ok(())
        })?;
        // 删除或换地址可能紧接着上面的落盘发生，不能让旧结果重新填充缓存。
        {
            let mut saved = self.saved.lock();
            saved.current(&feed)?;
            self.items.lock().insert(
                id.to_string(),
                Cached {
                    url: feed.url,
                    items: items.clone(),
                },
            );
        }
        self.emit(mgr);
        Ok(items)
    }

    /// 只有自动追更跳过历史记录。手动提交也记录结果，避免下次刷新重复添加。
    async fn download(
        &self,
        mgr: &Arc<Manager>,
        feed: &Feed,
        item: &Item,
        auto: bool,
    ) -> Result<bool, String> {
        if auto && self.saved.lock().downloaded(feed, item) {
            return Ok(false);
        }
        let link = item.link.clone().ok_or("该条目没有下载链接")?;
        let mut options = AddOptions {
            save_dir: None,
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
            options.file_name = Some(name);
            let url = source.magnet_url();
            options.torrent = Some(source);
            url
        } else {
            link
        };
        self.change(|saved| {
            saved.submit(feed, item, hash_key, auto, |current| {
                options.save_dir = Some(current.download_directory(&mgr.settings().download_dir)?);
                mgr.add_rss_task(url, options, auto)
            })
        })
    }

    async fn fetch_torrent(mgr: &Manager, url: &str) -> Result<Vec<u8>, String> {
        use futures_util::StreamExt;
        let resp = mgr
            .client()
            .get(url)
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .map_err(|e| format!("无法下载种子：{}", e.without_url()))?;
        if !resp.status().is_success() {
            return Err(format!("种子服务器返回 HTTP {}", resp.status().as_u16()));
        }
        let mut body = Vec::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            body.extend_from_slice(
                &chunk.map_err(|e| format!("无法下载种子：{}", e.without_url()))?,
            );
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
    let first = !feed.initialized && feed.seen.is_empty();
    feed.initialized = true;
    let seen: HashSet<&String> = feed.seen.iter().collect();
    // 有些源先发布标题，稍后才补上种子。以首次出现下载链接的时间为准。
    let links = items
        .iter()
        .filter(|item| item.link.is_some())
        .map(|item| &item.key);
    let fresh: Vec<String> = links
        .clone()
        .filter(|key| !seen.contains(*key))
        .cloned()
        .collect();
    // 源本身超过上限时，不能让同一页的旧条目在下次刷新时被误认为新增。
    let current: HashSet<_> = links.clone().collect();
    feed.seen.retain(|key| !current.contains(key));
    feed.seen.splice(0..0, links.cloned());
    feed.seen.truncate(MAX_SEEN.max(current.len()));
    if first {
        Vec::new()
    } else {
        fresh
    }
}

fn validate(feed: &mut Feed) -> Result<(), String> {
    feed.url = feed.url.trim().to_string();
    feed.name = feed.name.trim().to_string();
    feed.save_dir = feed.save_dir.trim().to_string();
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
    rss.change(|saved| {
        if saved
            .feeds
            .iter()
            .any(|f| f.id != feed.id && f.url == feed.url)
        {
            return Err("该订阅已存在".into());
        }
        feed.initialized = false;
        feed.seen.clear();
        feed.last_checked = None;
        feed.last_error = None;
        if feed.id.is_empty() {
            feed.id = uuid::Uuid::new_v4().to_string();
            saved.feeds.push(feed.clone());
        } else {
            let index = saved
                .feeds
                .iter()
                .position(|f| f.id == feed.id)
                .ok_or("订阅不存在")?;
            let old = &mut saved.feeds[index];
            if old.url == feed.url {
                feed.initialized = old.initialized;
                feed.seen = std::mem::take(&mut old.seen);
                feed.last_checked = old.last_checked;
                feed.last_error = old.last_error.clone();
            } else {
                saved.forget(&feed.id);
            }
            saved.feeds[index] = feed.clone();
        }
        Ok(())
    })?;
    if feed.last_checked.is_none() {
        rss.items.lock().remove(&feed.id);
        rss.wake.notify_one();
    }
    rss.emit(&m);
    feed.seen = Vec::new();
    Ok(feed)
}

#[tauri::command]
pub fn rss_delete(rss: R, m: M, id: String) -> Result<(), String> {
    rss.change(|saved| saved.remove_feed(&id))?;
    rss.items.lock().remove(&id);
    rss.refreshing.lock().remove(&id);
    rss.emit(&m);
    Ok(())
}

/// 已缓存的条目；还没刷新过时立即刷新
#[tauri::command]
pub async fn rss_items(
    rss: R<'_>,
    m: M<'_>,
    id: String,
    cached_only: Option<bool>,
) -> Result<Option<Vec<Item>>, String> {
    if cached_only.unwrap_or(false) {
        let feed = rss.feed(&id).ok_or("订阅不存在")?;
        return Ok(rss.cached(&feed));
    }
    rss.inner().refresh(m.inner(), &id, false).await.map(Some)
}

#[tauri::command]
pub async fn rss_refresh(rss: R<'_>, m: M<'_>, id: String) -> Result<Vec<Item>, String> {
    rss.inner().refresh(m.inner(), &id, true).await
}

#[derive(Default, Serialize)]
pub struct DownloadReport {
    added: usize,
    failures: Vec<(String, String)>,
}

impl DownloadReport {
    fn record(&mut self, key: &str, result: Result<bool, String>) {
        match result {
            Ok(true) => self.added += 1,
            Ok(false) => {}
            Err(e) => self.failures.push((key.to_owned(), e)),
        }
    }
}

/// 手动下载勾选的条目，保留部分成功时每个失败条目的原因。
#[tauri::command]
pub async fn rss_download(
    rss: R<'_>,
    m: M<'_>,
    id: String,
    keys: Vec<String>,
) -> Result<DownloadReport, String> {
    let feed = rss.feed(&id).ok_or("订阅不存在")?;
    let mut keys: HashSet<_> = keys.into_iter().collect();
    let items: Vec<Item> = rss
        .items
        .lock()
        .get(&id)
        .filter(|cached| cached.url == feed.url)
        .map(|cached| {
            cached
                .items
                .iter()
                .filter(|i| keys.remove(&i.key))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut report = DownloadReport::default();
    for key in keys {
        report.record(&key, Err("条目已变更，请刷新后重新选择".into()));
    }
    for item in &items {
        report.record(&item.key, rss.download(m.inner(), &feed, item, false).await);
    }
    rss.emit(&m);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    const BASE: &str = "https://example.com/rss.xml";

    const RSS: &str = r#"<?xml version="1.0"?>
<rss version="2.0"><channel><title>Test Feed</title>
<item><title>Show S01E01 1080p</title><guid>a1</guid><link>https://example.com/view/1</link>
<enclosure url="https://example.com/1.torrent" length="1234" type="application/x-bittorrent"/></item>
<item><title>Show S01E02 720p</title><guid>a2</guid><link>magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567</link></item>
<item><title>Notes</title><guid>a3</guid><link>https://example.com/page</link></item>
</channel></rss>"#;

    #[test]
    fn parses_download_links() {
        let (title, items) = parse(RSS.as_bytes(), BASE).unwrap();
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
        let (_, items) = parse(atom.as_bytes(), BASE).unwrap();
        assert_eq!(items[0].link.as_deref(), Some("https://e.com/x.torrent"));
        assert!(items[0].published.is_some());
    }

    #[test]
    fn enclosures_without_guid_have_stable_keys_and_resolve_relative_urls() {
        let xml = br#"<rss version="2.0"><channel><title>Feed</title>
        <item><title>One</title><enclosure url="1.torrent" type="application/x-bittorrent"/></item>
        <item><title>Duplicate</title><enclosure url="1.torrent" type="application/x-bittorrent"/></item>
        <item><title>Two</title><enclosure url="https://example.com/2.bin" type="application/octet-stream"/></item>
        </channel></rss>"#;
        let (_, items) = parse(xml, BASE).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].key, "https://example.com/1.torrent");
        assert!(items[0].torrent);
        assert_eq!(items, parse(xml, BASE).unwrap().1);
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
        let (_, items) = parse(RSS.as_bytes(), BASE).unwrap();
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
        // 当前页本身大于缓存上限，重复刷新也不下载历史内容。
        let many: Vec<Item> = (0..MAX_SEEN + 50)
            .map(|n| Item {
                key: format!("k{n}"),
                ..items[0].clone()
            })
            .collect();
        assert_eq!(observe(&mut feed, &many).len(), MAX_SEEN + 50);
        assert!(observe(&mut feed, &many).is_empty());
        observe(&mut feed, &items);
        assert_eq!(feed.seen.len(), MAX_SEEN);
    }

    #[test]
    fn first_update_after_an_empty_feed_is_new_even_after_restart() {
        let mut feed = Feed::default();
        assert!(observe(&mut feed, &[]).is_empty());
        let mut loaded = serde_json::from_slice(&serde_json::to_vec(&feed).unwrap()).unwrap();
        let (_, items) = parse(RSS.as_bytes(), BASE).unwrap();
        assert_eq!(observe(&mut loaded, &items), ["a1", "a2"]);
    }

    #[test]
    fn late_enclosure_is_new_only_once_for_the_same_guid() {
        let (_, mut items) = parse(RSS.as_bytes(), BASE).unwrap();
        let mut feed = Feed::default();
        assert!(observe(&mut feed, &items).is_empty());
        items[2].link = Some("https://example.com/3.torrent".into());
        assert_eq!(observe(&mut feed, &items), ["a3"]);
        let link = items[2].link.take();
        assert!(observe(&mut feed, &items).is_empty());
        items[2].link = link;
        assert!(observe(&mut feed, &items).is_empty());
    }

    #[test]
    fn manual_batch_reports_failures_alongside_successes_and_skips_duplicates() {
        let mut report = DownloadReport::default();
        report.record("new", Ok(true));
        report.record("duplicate", Ok(false));
        report.record("unavailable", Err("HTTP 503".into()));
        assert_eq!(
            serde_json::to_value(report).unwrap(),
            serde_json::json!({"added": 1, "failures": [["unavailable", "HTTP 503"]]})
        );
    }

    #[test]
    fn failed_write_does_not_report_a_saved_subscription() {
        let rss = Rss::new(std::env::temp_dir().join(format!("ndm-rss-{}", uuid::Uuid::new_v4())));
        let result = rss.change(|saved| {
            saved.feeds.push(Feed::default());
            Ok(())
        });
        assert!(result.is_err());
        assert!(rss.feeds().is_empty());
    }

    #[test]
    fn subscription_folders_are_opt_in_and_use_current_settings() {
        let old: Feed =
            serde_json::from_str(r#"{"name":"Series_A","saveDir":"D:/Videos"}"#).unwrap();
        assert!(!old.subfolder);
        assert_eq!(old.download_directory("D:/Downloads").unwrap(), "D:/Videos");
        let mut feed = Feed {
            subfolder: true,
            ..old
        };
        assert_eq!(
            PathBuf::from(feed.download_directory("D:/Downloads").unwrap()),
            PathBuf::from("D:/Videos").join("Series_A")
        );
        feed.save_dir.clear();
        assert_eq!(
            PathBuf::from(feed.download_directory("D:/Downloads").unwrap()),
            PathBuf::from("D:/Downloads").join("Series_A")
        );
        feed.name = "../Series/B".into();
        let dir = PathBuf::from(feed.download_directory("D:/Downloads").unwrap());
        assert_eq!(dir.parent().unwrap(), std::path::Path::new("D:/Downloads"));
        feed.name = "CON".into();
        assert!(feed
            .download_directory("D:/Downloads")
            .unwrap()
            .ends_with("_CON"));

        let original = subscription("edited");
        let mut saved = Saved {
            feeds: vec![original.clone()],
            ..Default::default()
        };
        let (_, items) = parse(RSS.as_bytes(), BASE).unwrap();
        saved.feeds[0].name = "New name".into();
        saved.feeds[0].subfolder = true;
        saved
            .submit(&original, &items[0], None, false, |current| {
                assert_eq!(
                    PathBuf::from(current.download_directory("D:/Downloads").unwrap()),
                    PathBuf::from("D:/Downloads").join("New name")
                );
                Ok(true)
            })
            .unwrap();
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
        let (_, mut items) = parse(RSS.as_bytes(), BASE).unwrap();
        let original = Feed {
            id: "original".into(),
            url: BASE.into(),
            ..Default::default()
        };
        let other = Feed {
            id: "other".into(),
            url: "https://other.example.org/rss".into(),
            ..Default::default()
        };
        rss.change(|s| {
            s.remember(&original, &items[0], None);
            s.remember(&original, &items[1], None);
            Ok(())
        })
        .unwrap();
        // 重新加载后记录仍在；同一种子换了 guid 也算已下载
        let rss = Rss::new(dir.clone());
        rss.annotate(&original, &mut items);
        assert!(items[0].downloaded);
        items[1].key = "other-guid".into();
        rss.annotate(&other, &mut items);
        assert!(!items[0].downloaded);
        assert!(items[1].downloaded);
        assert!(items[0].matched && !items[2].matched);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn subscription(id: &str) -> Feed {
        Feed {
            id: id.into(),
            url: format!("https://example.com/{id}.xml"),
            auto_download: true,
            ..Default::default()
        }
    }

    #[test]
    fn manual_retry_ignores_entry_and_torrent_history_but_keeps_auto_deduplication() {
        let feed = subscription("first");
        let mut saved = Saved {
            feeds: vec![feed.clone()],
            ..Default::default()
        };
        let (_, mut items) = parse(RSS.as_bytes(), BASE).unwrap();
        items[2].link = Some("https://example.com/file.bin".into());
        for (item, hash) in [
            (&items[0], Some(format!("btih:{}", "a".repeat(64)))),
            (&items[1], None),
            (&items[2], None),
        ] {
            saved.remember(&feed, item, hash.clone());
            saved.feeds[0].save_dir = "D:/Archive".into();
            assert!(saved
                .submit(&feed, item, hash.clone(), false, |current| {
                    assert_eq!(current.download_directory("default").unwrap(), "D:/Archive");
                    Ok(true)
                })
                .unwrap());
            assert!(saved.downloaded(&feed, item));
            assert!(!saved
                .submit(&feed, item, hash.clone(), true, |_| panic!("duplicate"))
                .unwrap());
            if item.torrent {
                let changed = Item {
                    key: format!("new-{}", item.key),
                    ..item.clone()
                };
                assert!(!saved
                    .submit(&feed, &changed, hash.clone(), true, |_| panic!(
                        "same torrent"
                    ))
                    .unwrap());
                assert!(saved
                    .submit(&feed, &changed, hash, false, |_| Ok(true))
                    .unwrap());
            }
        }
    }

    #[test]
    fn failed_manual_retry_preserves_history_and_new_failures_remain_retryable() {
        let feed = subscription("feed");
        let mut saved = Saved {
            feeds: vec![feed.clone()],
            ..Default::default()
        };
        let (_, items) = parse(RSS.as_bytes(), BASE).unwrap();
        saved.remember(&feed, &items[0], None);
        let before = saved.history_by_feed.clone();
        for item in &items[..2] {
            let result = saved.submit(&feed, item, None, false, |_| Err("busy".into()));
            assert_eq!(result.unwrap_err(), "busy");
        }
        assert_eq!(saved.history_by_feed, before);
        assert!(!saved.downloaded(&feed, &items[1]));
    }

    #[test]
    fn deleting_one_source_forgets_its_items_but_retains_shared_torrent_owners() {
        let a = subscription("a");
        let b = subscription("b");
        let mut saved = Saved {
            feeds: vec![a.clone(), b.clone()],
            ..Default::default()
        };
        let (_, items) = parse(RSS.as_bytes(), BASE).unwrap();
        let hash = format!("btih:{}", "a".repeat(64));
        saved.remember(&a, &items[0], Some(hash.clone()));
        saved.remember(&a, &items[1], None);
        saved.remember(&b, &items[1], None);
        let preserved = saved.history_by_feed[&b.id].clone();
        saved.remove_feed(&a.id).unwrap();
        assert!(saved.current(&a).is_err());
        assert!(!saved.history_by_feed.contains_key(&a.id));
        assert_eq!(saved.history_by_feed[&b.id], preserved);
        assert!(!saved.has_hash(&b, &hash));
        let again = Feed {
            id: "new".into(),
            ..a.clone()
        };
        saved.feeds.push(again.clone());
        assert!(!saved.downloaded(&again, &items[0]));
        assert!(saved.downloaded(&again, &items[1]));
        saved.remove_feed(&b.id).unwrap();
        assert!(!saved.downloaded(&again, &items[1]));
        // 删除前启动的请求即便最后拿到种子，也不能添加任务或写回历史。
        for auto in [false, true] {
            assert!(saved
                .submit(&a, &items[0], Some(hash.clone()), auto, |_| panic!(
                    "deleted"
                ))
                .is_err());
        }
        assert!(saved.history_by_feed.is_empty());
    }

    #[test]
    fn upgrade_scopes_old_history_and_does_not_revive_it_after_delete_and_restart() {
        let dir = std::env::temp_dir().join(format!("ndm-rss-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (_, items) = parse(RSS.as_bytes(), BASE).unwrap();
        let mut a = subscription("a");
        let b = subscription("b");
        a.seen.push(items[0].key.clone());
        let key = Saved::entry_key(&a, &items[0].key);
        let hash = info_hash_key(items[1].link.as_deref().unwrap()).unwrap();
        let old = serde_json::json!({
            "feeds": [a,b],
            "history": [key,hash,items[2].key,Saved::entry_key(&b, &items[0].key)]
        });
        std::fs::write(dir.join("rss.json"), serde_json::to_vec(&old).unwrap()).unwrap();
        let rss = Rss::new(dir.clone());
        assert!(items.iter().all(|i| rss.saved.lock().downloaded(&a, i)));
        rss.change(|s| s.remove_feed(&a.id)).unwrap();
        let again = Feed {
            id: "again".into(),
            ..a.clone()
        };
        rss.change(|s| {
            s.feeds.push(again.clone());
            Ok(())
        })
        .unwrap();
        let rss = Rss::new(dir.clone());
        {
            let saved = rss.saved.lock();
            assert!(!saved.legacy_history.contains(&key));
            assert!(items.iter().all(|i| !saved.downloaded(&again, i)));
            assert!(items.iter().all(|i| saved.downloaded(&b, i)));
        }
        rss.change(|s| s.remove_feed(&b.id)).unwrap();
        let saved = Rss::new(dir.clone()).saved.into_inner();
        assert!(saved.legacy_history.is_empty() && saved.legacy_feeds.is_empty());
        assert_eq!(saved.feeds, vec![again]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_delete_keeps_both_subscription_and_history() {
        let rss = Rss::new(std::env::temp_dir().join(format!("ndm-rss-{}", uuid::Uuid::new_v4())));
        let feed = subscription("a");
        let (_, items) = parse(RSS.as_bytes(), BASE).unwrap();
        rss.saved.lock().feeds.push(feed.clone());
        rss.saved.lock().remember(&feed, &items[1], None);
        assert!(rss.change(|s| s.remove_feed(&feed.id)).is_err());
        assert_eq!(rss.feeds(), vec![feed.clone()]);
        assert!(rss.saved.lock().downloaded(&feed, &items[1]));
    }
}
