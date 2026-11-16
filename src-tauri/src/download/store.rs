use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

const MANIFEST_FILE: &str = "manifest.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DownloadStatus {
    Queued,
    Downloading,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct QualityInfo {
    pub label: String,
    pub bandwidth: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DownloadManifest {
    pub task_id: String,
    pub video_id: i64,
    pub ep: u32,
    pub title: String,
    pub cover: Option<String>,
    pub status: DownloadStatus,
    pub error: Option<String>,
    pub total_segments: u32,
    pub done_segments: u32,
    pub bytes_downloaded: u64,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<QualityInfo>,
}

/// 任务 ID 仅允许 `[A-Za-z0-9_-]`，长度 1–80。
pub fn validate_task_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > 80 {
        return Err("invalid task id".into());
    }
    if id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Ok(())
    } else {
        Err("invalid task id".into())
    }
}

/// 任务目录内允许的相对文件名：`index.m3u8`、`key.bin`、`seg_XXXX.ts`。
pub fn validate_local_file(name: &str) -> Result<(), String> {
    if name == "index.m3u8" || name == "key.bin" {
        return Ok(());
    }
    let b = name.as_bytes();
    const PREFIX: &[u8] = b"seg_";
    const SUFFIX: &[u8] = b".ts";
    if b.len() == PREFIX.len() + 4 + SUFFIX.len()
        && b.starts_with(PREFIX)
        && b.ends_with(SUFFIX)
    {
        let digits = &b[PREFIX.len()..b.len() - SUFFIX.len()];
        if digits.len() == 4 && digits.iter().all(u8::is_ascii_digit) {
            return Ok(());
        }
    }
    Err("invalid local file name".into())
}

/// 校验任务 ID 后返回 `root/<task_id>`。
pub fn task_dir(root: &Path, task_id: &str) -> Result<PathBuf, String> {
    validate_task_id(task_id)?;
    Ok(root.join(task_id))
}

/// 原子写入：目录固定为 `task_dir(root, &m.task_id)`，先写临时文件再 `rename` 为 `manifest.json`。
pub fn write_manifest(root: &Path, m: &DownloadManifest) -> Result<(), String> {
    let dir = task_dir(root, &m.task_id)?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(MANIFEST_FILE);
    let tmp = dir.join(format!("{MANIFEST_FILE}.tmp"));
    let json = serde_json::to_string_pretty(m).map_err(|e| e.to_string())?;
    fs::write(&tmp, &json).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn read_manifest(task_dir: &Path) -> Result<DownloadManifest, String> {
    let path = task_dir.join(MANIFEST_FILE);
    let data = fs::read_to_string(&path).map_err(|e| e.to_string())?;
    serde_json::from_str(&data).map_err(|e| e.to_string())
}

/// 扫描根目录下各子目录的 manifest，跳过无效项，按 `updated_at` 降序。
pub fn list_manifests(root: &Path) -> Result<Vec<DownloadManifest>, String> {
    let mut out = Vec::new();
    let entries = fs::read_dir(root).map_err(|e| e.to_string())?;
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name_ok = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| validate_task_id(n).is_ok());
        if !name_ok {
            continue;
        }
        if let Ok(manifest) = read_manifest(&path) {
            out.push(manifest);
        }
    }
    out.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(out)
}

pub fn make_task_id(video_id: i64, ep: u32) -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    format!("{video_id}-ep{ep}-{ms}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn task_id_rejects_path_traversal() {
        assert!(validate_task_id("abc-123").is_ok());
        assert!(validate_task_id("../x").is_err());
        assert!(validate_task_id("a/b").is_err());
        assert!(validate_task_id("").is_err());
    }

    #[test]
    fn safe_file_name_only_allows_known_patterns() {
        assert!(validate_local_file("index.m3u8").is_ok());
        assert!(validate_local_file("key.bin").is_ok());
        assert!(validate_local_file("seg_0001.ts").is_ok());
        assert!(validate_local_file("../index.m3u8").is_err());
        assert!(validate_local_file("seg_1.ts").is_err());
    }

    #[test]
    fn manifest_roundtrip_in_temp_dir() {
        let dir = std::env::temp_dir().join(format!("hg-dl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mut m = DownloadManifest {
            task_id: "t1".into(),
            video_id: 1,
            ep: 2,
            title: "demo".into(),
            cover: None,
            status: DownloadStatus::Downloading,
            error: None,
            total_segments: 10,
            done_segments: 3,
            bytes_downloaded: 100,
            created_at: 1,
            updated_at: 2,
            quality: None,
        };
        write_manifest(&dir, &m).unwrap();
        m.done_segments = 4;
        write_manifest(&dir, &m).unwrap();
        let loaded = read_manifest(&dir.join("t1")).unwrap();
        assert_eq!(list_manifests(&dir).unwrap().len(), 1);
        assert_eq!(loaded.done_segments, 4);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn manifest_deserializes_without_quality_as_none() {
        let raw = r#"{"task_id":"t1","video_id":1,"ep":1,"title":"x","cover":null,"status":"completed","error":null,"total_segments":0,"done_segments":0,"bytes_downloaded":0,"created_at":1,"updated_at":1}"#;
        let m: DownloadManifest = serde_json::from_str(raw).unwrap();
        assert!(m.quality.is_none());
        assert_eq!(m.status, DownloadStatus::Completed);
    }

    #[test]
    fn queued_status_roundtrips() {
        let m = DownloadManifest {
            task_id: "q1".into(),
            video_id: 1,
            ep: 1,
            title: "x".into(),
            cover: None,
            status: DownloadStatus::Queued,
            error: None,
            total_segments: 0,
            done_segments: 0,
            bytes_downloaded: 0,
            created_at: 1,
            updated_at: 1,
            quality: Some(QualityInfo {
                label: "1080p".into(),
                bandwidth: 3_000_000,
                resolution: Some("1920x1080".into()),
            }),
        };
        let t = serde_json::to_string(&m).unwrap();
        let back: DownloadManifest = serde_json::from_str(&t).unwrap();
        assert_eq!(back.status, DownloadStatus::Queued);
        assert_eq!(back.quality, m.quality);
    }
}