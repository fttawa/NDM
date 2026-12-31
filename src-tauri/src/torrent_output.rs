//! BT 文件布局与归属记录。新任务直接写入保存目录，旧任务保持原路径续传。
use crate::{model::Task, torrent};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Output {
    pub hash: String,
    pub directory: PathBuf,
    pub files: Vec<String>,
}

fn state_dir(data_dir: &Path, id: &str) -> Result<PathBuf, String> {
    let uuid = uuid::Uuid::parse_str(id).map_err(|_| "BT 文件归属编号无效")?;
    if uuid.to_string() != id {
        return Err("BT 文件归属编号格式无效".into());
    }
    Ok(data_dir.join("bt").join(uuid.to_string()))
}

pub(crate) fn metadata_dir(data_dir: &Path, id: &str) -> Result<PathBuf, String> {
    let state = state_dir(data_dir, id)?;
    torrent::validate_output(data_dir, &[format!("bt/{id}/metadata")])?;
    Ok(state.join("metadata"))
}

fn file_paths(name: &str, files: &[String]) -> Result<Vec<String>, String> {
    torrent::validate_relative(Path::new(name))?;
    if Path::new(name).components().count() != 1 || files.is_empty() {
        return Err("BT 保存名称无效".into());
    }
    for path in files {
        torrent::validate_relative(Path::new(path))?;
    }
    if files.len() == 1 {
        return Ok(vec![name.to_string()]);
    }
    // 多文件种子保留内部结构，任务目录取代种子自身共同的顶层目录。
    let first = Path::new(&files[0]).components().next();
    let common_root = files.iter().all(|file| {
        let path = Path::new(file);
        path.components().count() > 1 && path.components().next() == first
    });
    Ok(files
        .iter()
        .map(|file| {
            let path = if common_root {
                Path::new(file).components().skip(1).collect::<PathBuf>()
            } else {
                PathBuf::from(file)
            };
            Path::new(name)
                .join(path)
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect())
}

impl Output {
    /// 始终从原始种子重新计算可写入的文件列表，忽略备份中可被改动的 files 字段。
    pub fn for_task(task: &Task) -> Result<Self, String> {
        let source = task.torrent.as_ref().ok_or("缺少 BT 元数据")?;
        let (verified, _, _) = crate::libtorrent::inspect_for(&source.metainfo, source.version)?;
        if verified.info_hash != source.info_hash {
            return Err("BT 元数据哈希不匹配".into());
        }
        let directory = Path::new(&task.save_dir)
            .canonicalize()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            hash: source.info_hash.clone(),
            directory,
            files: file_paths(&task.file_name, &verified.files)?,
        })
    }

    pub fn validate(&self) -> Result<(), String> {
        torrent::validate_output(&self.directory, &self.files)
    }

    fn check_owner(&self, marker: &Path) -> Result<(), String> {
        let bytes = std::fs::read(marker).map_err(|e| format!("无法读取 BT 文件归属记录：{e}"))?;
        let saved: Self = serde_json::from_slice(&bytes).map_err(|_| "BT 文件归属记录无效")?;
        if saved != *self {
            return Err("BT 保存位置与文件归属记录不一致，已阻止覆盖或删除".into());
        }
        self.validate()
    }

    pub fn prepare(&self, data_dir: &Path, id: &str, name: &str) -> Result<PathBuf, String> {
        let state = state_dir(data_dir, id)?;
        // 也校验元数据文件，避免通过目录联接替换其他任务的归属记录。
        torrent::validate_output(data_dir, &[format!("bt/{id}/output.json")])?;
        let marker = state.join("output.json");
        self.validate()?;
        if marker.exists() {
            self.check_owner(&marker)?;
        } else {
            match std::fs::symlink_metadata(self.directory.join(name)) {
                Ok(_) => {
                    return Err("BT 保存位置已存在且不属于此任务，请重新下载以分配新名称".into())
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
            std::fs::create_dir_all(&state).map_err(|e| e.to_string())?;
            let data = serde_json::to_vec(self).map_err(|e| e.to_string())?;
            crate::storage::atomic_write(&marker, &data).map_err(|e| e.to_string())?;
        }
        Ok(marker)
    }

    pub fn delete(&self, data_dir: &Path, id: &str) -> Result<(), String> {
        torrent::validate_output(data_dir, &[format!("bt/{id}/output.json")])?;
        self.check_owner(&state_dir(data_dir, id)?.join("output.json"))?;
        for relative in &self.files {
            let path = self.directory.join(relative);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.to_string()),
            }
            let mut parent = path.parent();
            while let Some(dir) = parent {
                if dir == self.directory {
                    break;
                }
                // 仅移除空目录，保留用户自己放入的文件。
                let _ = std::fs::remove_dir(dir);
                parent = dir.parent();
            }
        }
        Ok(())
    }
}

/// 在下载协程退出后清理。仅移除归属记录和空的元数据目录，不递归删除用户内容。
pub(crate) fn cleanup(data_dir: &Path, source: &torrent::Source) {
    let Some(id) = &source.output_id else { return };
    let Ok(state) = state_dir(data_dir, id) else {
        return;
    };
    if torrent::validate_output(data_dir, &[format!("bt/{id}/metadata/.ndm-torrent")]).is_err() {
        return;
    }
    let _ = std::fs::remove_file(state.join("output.json"));
    let _ = std::fs::remove_file(state.join("metadata/.ndm-torrent"));
    let _ = std::fs::remove_dir(state.join("metadata"));
    let _ = std::fs::remove_dir(state);
}

pub(crate) fn delete_task_files(data_dir: &Path, task: &Task) -> Result<(), String> {
    let source = task.torrent.as_ref().ok_or("缺少 BT 元数据")?;
    if let Some(id) = &source.output_id {
        if !source.metainfo.is_empty() && state_dir(data_dir, id)?.join("output.json").exists() {
            Output::for_task(task)?.delete(data_dir, id)?;
        }
    } else {
        torrent::delete_files(&task.save_dir, &task.file_name, source)?;
    }
    cleanup(data_dir, source);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_single_files_and_original_multifile_structure() {
        assert_eq!(
            file_paths("Episode.mp4", &["Season/Episode.mp4".into()]).unwrap(),
            ["Episode.mp4"]
        );
        assert_eq!(
            file_paths("Season", &["pack/a.bin".into(), "pack/sub/b.bin".into()]).unwrap(),
            ["Season/a.bin", "Season/sub/b.bin"]
        );
        assert!(file_paths("../outside", &["Episode.mp4".into()]).is_err());
        assert!(file_paths("Season", &["../outside".into(), "other".into()]).is_err());
    }

    #[test]
    fn output_ownership_survives_restart_and_limits_deletion() {
        let temp = std::env::temp_dir().join(format!("ndm-owned-{}", uuid::Uuid::new_v4()));
        let save = temp.join("download");
        std::fs::create_dir_all(&save).unwrap();
        let output = Output {
            hash: "a".repeat(40),
            directory: save,
            files: vec!["Episode.mp4".into()],
        };
        let id = uuid::Uuid::new_v4().to_string();
        let data = temp.join("data");
        output.prepare(&data, &id, "Episode.mp4").unwrap();
        std::fs::write(output.directory.join("Episode.mp4"), b"partial").unwrap();
        std::fs::write(output.directory.join("keep.txt"), b"keep").unwrap();
        output.prepare(&data, &id, "Episode.mp4").unwrap();
        let wrong = Output {
            hash: "b".repeat(40),
            ..output.clone()
        };
        assert!(wrong.delete(&data, &id).is_err());
        assert!(output
            .prepare(&data, &uuid::Uuid::new_v4().to_string(), "Episode.mp4")
            .is_err());
        output.delete(&data, &id).unwrap();
        assert!(!output.directory.join("Episode.mp4").exists());
        assert_eq!(
            std::fs::read(output.directory.join("keep.txt")).unwrap(),
            b"keep"
        );
        let mut source = torrent::magnet_source(&format!("magnet:?xt=urn:btih:{}", "a".repeat(40)))
            .unwrap()
            .0;
        source.output_id = Some(id.clone());
        cleanup(&data, &source);
        assert!(!state_dir(&data, &id).unwrap().exists());
        assert!(output.directory.join("keep.txt").exists());
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn owned_task_deletion_revalidates_metainfo_and_requires_a_record() {
        let temp = std::env::temp_dir().join(format!("ndm-owned-{}", uuid::Uuid::new_v4()));
        let save = temp.join("download");
        let data = temp.join("data");
        std::fs::create_dir_all(&save).unwrap();
        let mut source = torrent::parse_metainfo(include_bytes!("../tests/fixtures/bt/v2.torrent"))
            .unwrap()
            .0;
        source.output_id = Some(uuid::Uuid::new_v4().to_string());
        // A serialized file list is never authority to delete unrelated content.
        source.files = vec!["keep.txt".into()];
        let task: Task = serde_json::from_value(serde_json::json!({
            "id": "test", "url": source.magnet_url(), "torrent": source,
            "fileName": "Series", "saveDir": save, "total": null, "downloaded": 0,
            "status": "paused", "connections": 80, "createdAt": 0
        }))
        .unwrap();
        let source = task.torrent.as_ref().unwrap();
        let id = source.output_id.as_deref().unwrap();
        let output = Output::for_task(&task).unwrap();
        assert_eq!(output.files, ["Series/a.bin", "Series/b.bin"]);
        output.prepare(&data, id, "Series").unwrap();
        std::fs::create_dir_all(save.join("Series")).unwrap();
        for path in &output.files {
            std::fs::write(save.join(path), b"partial").unwrap();
        }
        std::fs::write(save.join("Series/keep.txt"), b"keep").unwrap();
        delete_task_files(&data, &task).unwrap();
        assert!(!save.join("Series/a.bin").exists());
        assert!(!save.join("Series/b.bin").exists());
        assert_eq!(
            std::fs::read(save.join("Series/keep.txt")).unwrap(),
            b"keep"
        );
        assert!(!state_dir(&data, id).unwrap().exists());

        // A failed or imported task with no local record cannot claim existing files.
        std::fs::write(save.join("Series/a.bin"), b"unowned").unwrap();
        delete_task_files(&data, &task).unwrap();
        assert_eq!(
            std::fs::read(save.join("Series/a.bin")).unwrap(),
            b"unowned"
        );
        assert!(state_dir(&data, "../outside").is_err());
        assert!(state_dir(&data, "AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA").is_err());
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn record_only_cleanup_preserves_all_downloaded_content() {
        let temp = std::env::temp_dir().join(format!("ndm-owned-{}", uuid::Uuid::new_v4()));
        let save = temp.join("download");
        let data = temp.join("data");
        std::fs::create_dir_all(&save).unwrap();
        let mut source = torrent::magnet_source(&format!("magnet:?xt=urn:btih:{}", "a".repeat(40)))
            .unwrap()
            .0;
        source.output_id = Some(uuid::Uuid::new_v4().to_string());
        let id = source.output_id.as_deref().unwrap();
        let output = Output {
            hash: source.info_hash.clone(),
            directory: save.clone(),
            files: vec!["Episode.bin".into()],
        };
        output.prepare(&data, id, "Episode.bin").unwrap();
        std::fs::write(save.join("Episode.bin"), b"downloaded").unwrap();
        let metadata = metadata_dir(&data, id).unwrap();
        torrent::prepare_output(&metadata, &source.info_hash).unwrap();
        cleanup(&data, &source);
        assert_eq!(
            std::fs::read(save.join("Episode.bin")).unwrap(),
            b"downloaded"
        );
        assert!(!state_dir(&data, id).unwrap().exists());
        std::fs::remove_dir_all(temp).unwrap();
    }
}
