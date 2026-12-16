//! 把网页和脚本的 Aria2 参数转换为 NDM 任务，不启动外部下载程序。
use super::rpc::{error, invalid, RpcResult};
use crate::{
    manager::{AddOptions, Manager},
    model::{Status, Task},
    torrent,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use reqwest::header::{HeaderName, HeaderValue};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc};

// GID 只用于 RPC，对同一个已持久化的 NDM 任务保持稳定。
fn gid(id: &str) -> String {
    let bytes = Sha256::digest(id.as_bytes());
    format!(
        "{:016x}",
        u64::from_be_bytes(bytes[..8].try_into().unwrap())
    )
}

fn stats(tasks: &[Task]) -> Value {
    let mut active = 0;
    let mut waiting = 0;
    let mut stopped = 0;
    let mut speed = 0u64;
    for task in tasks {
        match task.status {
            Status::Active => {
                active += 1;
                speed = speed.saturating_add(task.speed);
            }
            Status::Waiting | Status::Paused => waiting += 1,
            Status::Completed | Status::Error => stopped += 1,
        }
    }
    json!({
        "downloadSpeed": speed.to_string(), "uploadSpeed": "0",
        "numActive": active.to_string(), "numWaiting": waiting.to_string(),
        "numStopped": stopped.to_string(), "numStoppedTotal": stopped.to_string()
    })
}

fn tell_status(tasks: &[Task], args: &[Value]) -> RpcResult {
    let id = args.first().and_then(Value::as_str).ok_or_else(invalid)?;
    if id.len() != 16 || args.len() > 2 {
        return Err(invalid());
    }
    let task = tasks
        .iter()
        .find(|t| gid(&t.id) == id)
        .ok_or_else(|| error(1, "GID not found"))?;
    let status = match task.status {
        Status::Active => "active",
        Status::Waiting => "waiting",
        Status::Paused => "paused",
        Status::Completed => "complete",
        Status::Error => "error",
    };
    // 不把任务对象、原始下载地址、路径或请求头传给调用方。
    let mut result = json!({
        "gid": id, "status": status, "totalLength": task.total.unwrap_or(0).to_string(),
        "completedLength": task.downloaded.to_string(), "downloadSpeed": task.speed.to_string(),
        "connections": task.active_conns.to_string(),
        "errorCode": if task.status == Status::Error { "1" } else { "0" },
    });
    if let Some(keys) = args.get(1) {
        let keys = keys.as_array().ok_or_else(invalid)?;
        result
            .as_object_mut()
            .unwrap()
            .retain(|key, _| keys.iter().any(|v| v == key));
    }
    Ok(result)
}

fn headers(options: &Value) -> Result<Vec<(String, String)>, Value> {
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut add = |name: &str, value: &str| -> Result<(), Value> {
        let name = HeaderName::from_bytes(name.trim().as_bytes()).map_err(|_| invalid())?;
        let value = value.trim();
        HeaderValue::from_str(value).map_err(|_| invalid())?;
        // 分段、代理和 HTTP 报文边界由 NDM 控制。
        if matches!(
            name.as_str(),
            "host"
                | "connection"
                | "content-length"
                | "transfer-encoding"
                | "accept-encoding"
                | "range"
                | "if-range"
                | "upgrade"
                | "te"
                | "trailer"
                | "proxy-authorization"
                | "proxy-connection"
                | "expect"
        ) {
            return Ok(());
        }
        headers.retain(|(key, _)| !key.eq_ignore_ascii_case(name.as_str()));
        headers.push((name.to_string(), value.to_owned()));
        Ok(())
    };
    for key in ["referer", "user-agent"] {
        if let Some(value) = options
            .get(key)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        {
            add(key, value)?;
        }
    }
    if let Some(raw) = options.get("header") {
        let entries = match raw {
            Value::Array(values) => values.as_slice(),
            Value::String(_) => std::slice::from_ref(raw),
            _ => return Err(invalid()),
        };
        if entries.len() > 128 {
            return Err(invalid());
        }
        for entry in entries {
            let line = entry.as_str().ok_or_else(invalid)?;
            if line.trim().is_empty() {
                continue;
            }
            let (name, value) = line.split_once(':').ok_or_else(invalid)?;
            add(name, value)?;
        }
    }
    Ok(headers)
}

/// 调用方可在默认目录下分类保存，不能指定其他位置、跟随目录联接或覆盖已有文件。
fn destination(root: &Path, options: &Value) -> Result<(String, Option<String>), Value> {
    let bad_path = || error(-32602, "请使用 NDM 默认下载目录或其子目录");
    if !root.is_absolute() {
        return Err(bad_path());
    }
    let dir = Path::new(options["dir"].as_str().unwrap_or_default().trim());
    let mut relative = if dir.is_absolute() {
        dir.strip_prefix(root)
            .map_err(|_| bad_path())?
            .to_path_buf()
    } else {
        dir.to_path_buf()
    };
    let out = options["out"].as_str().unwrap_or_default().trim();
    let name = if out.is_empty() {
        None
    } else {
        let path = Path::new(out);
        if path.has_root() || out.ends_with(['/', '\\']) {
            return Err(bad_path());
        }
        if let Some(parent) = path.parent() {
            relative.push(parent);
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(bad_path)?;
        let name = crate::util::sanitize(name);
        torrent::validate_relative(Path::new(&name)).map_err(|_| bad_path())?;
        Some(name)
    };
    if relative.as_os_str().is_empty() || relative == Path::new(".") {
        return Ok((root.to_string_lossy().into_owned(), name));
    }
    torrent::validate_relative(&relative).map_err(|_| bad_path())?;
    torrent::validate_output(root, &[relative.to_string_lossy().into_owned()])
        .map_err(|_| bad_path())?;
    Ok((root.join(relative).to_string_lossy().into_owned(), name))
}

fn options(root: &Path, raw: Option<&Value>) -> Result<AddOptions, Value> {
    let raw = raw.unwrap_or(&Value::Null);
    if !raw.is_null() && !raw.is_object() {
        return Err(invalid());
    }
    let (save_dir, file_name) = destination(root, raw)?;
    let connections = ["split", "max-connection-per-server"]
        .into_iter()
        .filter_map(|key| raw.get(key))
        .filter_map(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
        .min()
        .map(|n| n.clamp(1, 32) as u32);
    Ok(AddOptions {
        save_dir: Some(save_dir),
        file_name,
        file_names: None,
        connections,
        start: !(raw["pause"] == true || raw["pause"] == "true"),
        headers: headers(raw)?,
        hls: false,
        torrent: None,
        scheduled_at: None,
    })
}

fn add_uri(root: &Path, args: &[Value]) -> Result<(String, AddOptions), Value> {
    let uris = args.first().and_then(Value::as_array).ok_or_else(invalid)?;
    if args.len() > 3 || args.get(2).is_some_and(|v| !v.is_u64()) {
        return Err(invalid());
    }
    // 同一次 addUri 中的多个地址是同一个文件的镜像，只创建一个任务。
    let url = uris
        .first()
        .and_then(Value::as_str)
        .ok_or_else(invalid)?
        .trim();
    for uri in uris {
        let url =
            reqwest::Url::parse(uri.as_str().ok_or_else(invalid)?.trim()).map_err(|_| invalid())?;
        match url.scheme() {
            "http" | "https" if url.username().is_empty() && url.password().is_none() => {}
            "magnet" if uris.len() == 1 => {}
            _ => return Err(error(-32602, "仅支持 HTTP(S) 链接或单条磁力链接")),
        }
    }
    Ok((url.to_owned(), options(root, args.get(1))?))
}

fn add_torrent(root: &Path, args: &[Value]) -> Result<(String, AddOptions), Value> {
    let encoded = args.first().and_then(Value::as_str).ok_or_else(invalid)?;
    if args.len() > 4
        || args.get(1).is_some_and(|v| !v.is_array())
        || args.get(3).is_some_and(|v| !v.is_u64())
    {
        return Err(invalid());
    }
    let mut opts = options(root, args.get(2))?;
    let bytes = STANDARD.decode(encoded).map_err(|_| invalid())?;
    let (source, name, _) = torrent::parse_metainfo(&bytes).map_err(|e| error(1, &e))?;
    let url = source.magnet_url();
    opts.torrent = Some(source);
    opts.file_name.get_or_insert(name);
    Ok((url, opts))
}

pub(super) fn handle(mgr: &Arc<Manager>, method: &str, args: &[Value]) -> RpcResult {
    match method {
        "aria2.getVersion" => Ok(json!({
            "version": env!("CARGO_PKG_VERSION"), "enabledFeatures": ["BitTorrent", "HTTPS"]
        })),
        "aria2.getGlobalStat" => Ok(mgr.read_tasks(stats)),
        "aria2.getGlobalOption" => {
            let s = mgr.settings();
            Ok(json!({
                "split": s.connections.to_string(),
                "max-connection-per-server": s.connections.to_string(),
                "max-concurrent-downloads": s.max_concurrent.to_string(),
                "max-overall-download-limit": s.speed_limit.saturating_mul(1024).to_string(),
            }))
        }
        "aria2.tellStatus" => mgr.read_tasks(|tasks| tell_status(tasks, args)),
        "aria2.addUri" | "aria2.addTorrent" => {
            let root = mgr.settings().download_dir;
            let (url, options) = if method == "aria2.addUri" {
                add_uri(Path::new(&root), args)?
            } else {
                add_torrent(Path::new(&root), args)?
            };
            let tasks = mgr
                .add_tasks(vec![url], options)
                .map_err(|e| error(1, &e))?;
            Ok(json!(gid(&tasks[0].id)))
        }
        _ => Err(error(-32601, "Method not found")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_mirrors_headers_and_queue_options() {
        let root = std::env::temp_dir().join("ndm-aria2-downloads");
        let (url, opts) = add_uri(&root, &[
            json!(["https://example.com/file","https://mirror.example.com/file"]),
            json!({"dir":"shows", "out":"S1/Ep 1.mp4", "pause":"true", "split":"12",
                "max-connection-per-server":8, "referer":"https://example.com/",
                "user-agent":"default","header":["Cookie: sample=1","User-Agent: NDM","Range: bytes=0-9","Host: mirror.example.com"]}),
            json!(0),
        ]).unwrap();
        assert_eq!(url, "https://example.com/file");
        assert_eq!(
            Path::new(opts.save_dir.as_ref().unwrap()),
            root.join("shows/S1")
        );
        assert_eq!(opts.file_name.as_deref(), Some("Ep 1.mp4"));
        assert!(!opts.start);
        assert_eq!(opts.connections, Some(8));
        assert_eq!(
            opts.headers,
            vec![
                ("referer".into(), "https://example.com/".into()),
                ("cookie".into(), "sample=1".into()),
                ("user-agent".into(), "NDM".into()),
            ]
        );
        let (_, opts) = add_uri(&root, &[json!(["https://example.com/file"])]).unwrap();
        assert_eq!(opts.save_dir, Some(root.to_string_lossy().into_owned()));
        assert!(opts.start);
        assert!(opts.connections.is_none());
        assert_eq!(headers(&json!({"header":"Accept: */*"})).unwrap().len(), 1);
    }

    #[test]
    fn rejects_unknown_protocols_bad_headers_and_paths_outside_downloads() {
        let root = std::env::temp_dir().join("ndm-aria2-downloads");
        for uris in [
            json!([]),
            json!(["file:///empty"]),
            json!(["ftp://example.com/file"]),
            json!(["https://example.com", "magnet:?xt=x"]),
        ] {
            assert!(add_uri(&root, &[uris]).is_err());
        }
        for opts in [
            json!({"dir":"../other"}),
            json!({"dir":root.parent().unwrap()}),
            json!({"out":"../../other.txt"}),
            json!({"out":"NUL.txt"}),
            json!({"out":root.join("file.txt")}),
            json!({"dir":"C:relative"}),
            json!({"header":["Cookie: a=b\r\nMore: invalid"]}),
            json!({"header":true}),
        ] {
            assert!(options(&root, Some(&opts)).is_err(), "{opts}");
        }
        assert!(options(&root, Some(&json!({"dir":root.join("sub")}))).is_ok());
    }

    #[test]
    fn accepts_magnets_and_native_torrent_uploads() {
        let root = std::env::temp_dir();
        let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";
        assert_eq!(add_uri(&root, &[json!([magnet])]).unwrap().0, magnet);
        let data = include_bytes!("../../tests/fixtures/bt/v2.torrent");
        let (url, opts) = add_torrent(
            &root,
            &[
                json!(STANDARD.encode(data)),
                json!([]),
                json!({"pause":true}),
            ],
        )
        .unwrap();
        assert!(url.starts_with("magnet:?xt=urn:btmh:1220"));
        assert_eq!(opts.torrent.unwrap().metainfo, data);
        assert!(!opts.start);
        assert!(add_torrent(&root, &[json!("bad base64!")]).is_err());
    }

    #[test]
    fn gid_and_progress_do_not_expose_private_task_fields() {
        let task: Task = serde_json::from_value(json!({
            "id":"sample","url":"https://example.com/private","fileName":"private","saveDir":"private",
            "total":100,"downloaded":22,"status":"paused","connections":4,"createdAt":1,
            "headers":[["Cookie","private"]]
        })).unwrap();
        let id = gid("sample");
        assert_eq!(id.len(), 16);
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
        let tasks = [task];
        let info = tell_status(&tasks, &[json!(id)]).unwrap();
        assert_eq!(info["status"], "paused");
        assert_eq!(info["completedLength"], "22");
        assert!(!info.to_string().contains("private"));
        assert_eq!(stats(&tasks)["numWaiting"], "1");
        assert_eq!(
            tell_status(&tasks, &[json!(id), json!(["status"])]).unwrap(),
            json!({"status":"paused"})
        );
        assert!(tell_status(&tasks, &[json!("0000000000000000")]).is_err());
    }
}
