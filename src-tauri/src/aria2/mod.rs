//! 可选的本机 Aria2 RPC 接入。和浏览器扩展桥接分开监听，密钥不随任务备份迁移。
mod download;
mod rpc;

use crate::manager::Manager;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use tauri::{State, WebviewWindow};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio::task::{JoinHandle, JoinSet};

// 16 MiB 的种子经 Base64 编码后约 21.4 MiB。
const MAX_BODY: usize = 24 * 1024 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Serialize, Deserialize)]
pub struct Config {
    enabled: bool,
    port: u16,
    secret: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 6800,
            secret: uuid::Uuid::new_v4().simple().to_string(),
        }
    }
}

impl Config {
    fn validate(&self) -> Result<(), String> {
        if self.port == 0 {
            return Err("端口应为 1–65535".into());
        }
        if self.secret.trim().is_empty()
            || self.secret.trim() != self.secret
            || self.secret.chars().any(char::is_control)
            || self.secret.chars().count() > 256
        {
            return Err("请填写 1–256 个字符的 RPC 密钥，首尾不能有空格".into());
        }
        Ok(())
    }
}

#[derive(Serialize)]
pub struct Status {
    config: Config,
    running: bool,
    error: Option<String>,
}

struct Listener {
    secret: Arc<RwLock<Option<String>>>,
    task: JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        *self.secret.write() = None;
        self.task.abort();
    }
}

struct Server {
    path: PathBuf,
    handle: Arc<rpc::Handler>,
    config: Config,
    listener: Option<Listener>,
    error: Option<String>,
}

impl Server {
    async fn open(path: PathBuf, handle: Arc<rpc::Handler>) -> Self {
        let mut server = Self {
            path,
            handle,
            config: Config::default(),
            listener: None,
            error: None,
        };
        match std::fs::read(&server.path) {
            Ok(bytes) => match serde_json::from_slice::<Config>(&bytes) {
                Ok(config) if config.validate().is_ok() => {
                    server.config = config.clone();
                    server.error = server.apply(config, false).await.err();
                }
                _ => server.error = Some("RPC 配置无效，请重新设置".into()),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => server.error = Some("无法读取 RPC 配置".into()),
        }
        server
    }

    fn running(&self) -> bool {
        self.listener
            .as_ref()
            .is_some_and(|l| !l.task.is_finished())
    }

    fn status(&self) -> Status {
        Status {
            config: self.config.clone(),
            running: self.running(),
            error: self.error.clone(),
        }
    }

    async fn apply(&mut self, next: Config, persist: bool) -> Result<Status, String> {
        next.validate()?;
        // 先试绑新端口并落盘，任一步失败都保留原监听与密钥。
        let socket = if next.enabled && (!self.running() || next.port != self.config.port) {
            Some(
                TcpListener::bind((Ipv4Addr::LOCALHOST, next.port))
                    .await
                    .map_err(|e| {
                        format!(
                            "无法监听 127.0.0.1:{}，端口可能被占用或被系统保留（{e}）",
                            next.port
                        )
                    })?,
            )
        } else {
            None
        };
        if persist {
            let data = serde_json::to_vec(&next).map_err(|e| e.to_string())?;
            crate::storage::atomic_write(&self.path, &data)
                .map_err(|e| format!("保存 RPC 配置失败：{e}"))?;
        }
        if !next.enabled || socket.is_some() {
            if let Some(mut old) = self.listener.take() {
                *old.secret.write() = None;
                old.task.abort();
                let _ = (&mut old.task).await;
            }
        }
        if let Some(socket) = socket {
            let secret = Arc::new(RwLock::new(Some(next.secret.clone())));
            let task = tokio::spawn(serve(socket, secret.clone(), self.handle.clone()));
            self.listener = Some(Listener { secret, task });
        } else if let Some(listener) = &self.listener {
            *listener.secret.write() = Some(next.secret.clone());
        }
        self.error = None;
        self.config = next;
        Ok(self.status())
    }
}

async fn serve(
    socket: TcpListener,
    secret: Arc<RwLock<Option<String>>>,
    handle: Arc<rpc::Handler>,
) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            _ = clients.join_next(), if !clients.is_empty() => {}
            connection = socket.accept(), if clients.len() < 8 => {
                let Ok((stream, _)) = connection else {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let (secret, handle) = (secret.clone(), handle.clone());
                clients.spawn(async move {
                    let service = service_fn(move |req| {
                        let (secret, handle) = (secret.clone(), handle.clone());
                        async move { Ok::<_, Infallible>(respond(req, secret, handle).await) }
                    });
                    let _ = http1::Builder::new()
                        .timer(TokioTimer::new())
                        .header_read_timeout(READ_TIMEOUT)
                        .keep_alive(false)
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        }
    }
}

fn reply(status: StatusCode, body: impl Into<Bytes>) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json; charset=utf-8")
        .header("Cache-Control", "no-store")
        .header("Access-Control-Allow-Origin", "*")
        .header("Access-Control-Allow-Methods", "POST, OPTIONS")
        .header(
            "Access-Control-Allow-Headers",
            "Content-Type, X-Requested-With",
        )
        .header("Access-Control-Allow-Private-Network", "true")
        .body(Full::new(body.into()))
        .expect("固定响应头合法")
}

async fn respond(
    req: Request<Incoming>,
    secret: Arc<RwLock<Option<String>>>,
    handle: Arc<rpc::Handler>,
) -> Response<Full<Bytes>> {
    if !matches!(req.uri().path(), "/jsonrpc" | "/jsonrpc/") {
        return reply(StatusCode::NOT_FOUND, "");
    }
    match *req.method() {
        Method::OPTIONS => return reply(StatusCode::NO_CONTENT, ""),
        Method::POST => {}
        _ => return reply(StatusCode::METHOD_NOT_ALLOWED, ""),
    }
    let body = Limited::new(req.into_body(), MAX_BODY);
    let bytes = match tokio::time::timeout(READ_TIMEOUT, body.collect()).await {
        Ok(Ok(data)) => data.to_bytes(),
        Ok(Err(_)) => return reply(StatusCode::PAYLOAD_TOO_LARGE, ""),
        Err(_) => return reply(StatusCode::REQUEST_TIMEOUT, ""),
    };
    // 解析种子和写入 SQLite 会阻塞，不能占用下载引擎的异步线程。
    let result = tokio::task::spawn_blocking(move || {
        let authorized = |token: &str| {
            secret.read().as_ref().is_some_and(|key| {
                !key.is_empty() && bool::from(key.as_bytes().ct_eq(token.as_bytes()))
            })
        };
        rpc::dispatch(&bytes, &authorized, &*handle)
    })
    .await;
    match result {
        Ok(Some(value)) => reply(StatusCode::OK, value.to_string()),
        Ok(None) => reply(StatusCode::NO_CONTENT, ""),
        Err(_) => reply(StatusCode::INTERNAL_SERVER_ERROR, ""),
    }
}

pub struct Aria2(Mutex<Server>);

impl Aria2 {
    pub async fn new(mgr: &Arc<Manager>) -> Self {
        let path = mgr.data_dir.join("aria2.json");
        let weak = Arc::downgrade(mgr);
        let handle = Arc::new(move |method: &str, args: &[serde_json::Value]| {
            let mgr = weak.upgrade().ok_or_else(|| rpc::error(1, "NDM 已退出"))?;
            download::handle(&mgr, method, args)
        });
        Self(Mutex::new(Server::open(path, handle).await))
    }
}

#[tauri::command]
pub async fn aria2_settings(
    window: WebviewWindow,
    rpc: State<'_, Aria2>,
) -> Result<Status, String> {
    if window.label() != "main" {
        return Err("仅主窗口可查看 RPC 密钥".into());
    }
    Ok(rpc.0.lock().await.status())
}

#[tauri::command]
pub async fn set_aria2(
    window: WebviewWindow,
    rpc: State<'_, Aria2>,
    config: Config,
) -> Result<Status, String> {
    if window.label() != "main" {
        return Err("仅主窗口可修改 RPC 设置".into());
    }
    rpc.0.lock().await.apply(config, true).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn handler() -> Arc<rpc::Handler> {
        Arc::new(|method, _| {
            assert_eq!(method, "aria2.getVersion");
            Ok(json!({"version":"test"}))
        })
    }

    async fn free_port() -> u16 {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    async fn check(client: &reqwest::Client, port: u16, key: &str) -> Value {
        let body = json!({"jsonrpc":"2.0", "id":"web", "method":"aria2.getVersion", "params":[format!("token:{key}")]});
        let res = client
            .post(format!("http://127.0.0.1:{port}/jsonrpc"))
            .header("Origin", "https://example.com")
            .body(body.to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()["access-control-allow-origin"], "*");
        let text = res.text().await.unwrap();
        assert!(!text.contains(key));
        serde_json::from_str(&text).unwrap()
    }

    #[tokio::test]
    async fn local_listener_preflight_rotation_port_conflict_restart_and_disable() {
        let path = std::env::temp_dir().join(format!("ndm-rpc-{}.json", uuid::Uuid::new_v4()));
        let mut server = Server::open(path.clone(), handler()).await;
        assert!(!server.running() && !server.config.enabled && !path.exists());
        assert_eq!(server.config.port, 6800);
        assert!(!server.config.secret.is_empty());
        let mut config = Config {
            enabled: true,
            port: free_port().await,
            secret: "key-one".to_owned(),
        };
        let port = config.port;
        assert!(server.apply(config.clone(), true).await.unwrap().running);
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let url = format!("http://127.0.0.1:{port}/jsonrpc");
        let preflight = client
            .request(reqwest::Method::OPTIONS, &url)
            .header("Origin", "https://example.com")
            .header("Access-Control-Request-Method", "POST")
            .send()
            .await
            .unwrap();
        assert_eq!(preflight.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            preflight.headers()["access-control-allow-private-network"],
            "true"
        );
        assert_eq!(
            client.get(&url).send().await.unwrap().status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            client
                .post(format!("http://127.0.0.1:{port}/ping"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            check(&client, port, "key-one").await["result"]["version"],
            "test"
        );
        config.secret = "key-two".into();
        server.apply(config.clone(), true).await.unwrap();
        assert_eq!(
            check(&client, port, "key-one").await["error"]["message"],
            "Unauthorized"
        );
        let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        config.port = occupied.local_addr().unwrap().port();
        assert!(server.apply(config.clone(), true).await.is_err());
        assert_eq!(
            check(&client, port, "key-two").await["result"]["version"],
            "test"
        );
        let saved: Config = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved.port, port);
        // 启动遇到端口冲突时保留用户配置并显示错误，用户可以直接换端口。
        let second = Server::open(path.clone(), handler()).await;
        assert!(second.status().error.is_some() && !second.running());
        config.port = free_port().await;
        server.apply(config.clone(), true).await.unwrap();
        let _released = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        assert_eq!(
            check(&client, config.port, "key-two").await["result"]["version"],
            "test"
        );
        config.enabled = false;
        assert!(!server.apply(config.clone(), true).await.unwrap().running);
        let restarted = Server::open(path.clone(), handler()).await;
        assert!(!restarted.running());
        assert_eq!(restarted.config.secret, "key-two");
        let _released = TcpListener::bind((Ipv4Addr::LOCALHOST, config.port))
            .await
            .unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn invalid_or_unsaved_configuration_never_starts_a_listener() {
        let path = std::env::temp_dir()
            .join(uuid::Uuid::new_v4().to_string())
            .join("aria2.json");
        let mut server = Server::open(path, handler()).await;
        let mut next = Config {
            enabled: true,
            port: free_port().await,
            ..Config::default()
        };
        assert!(server.apply(next.clone(), true).await.is_err());
        assert!(!server.running());
        next.secret = "   ".into();
        assert!(next.validate().is_err());
        next.secret = "ok".into();
        next.port = 0;
        assert!(next.validate().is_err());
    }
}
