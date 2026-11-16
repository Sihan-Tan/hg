//! 本地 `/dl/{task_id}/{file}` 协议服务与 ffmpeg 导出 MP4。

use super::{read_manifest, task_dir, validate_local_file, validate_task_id, DownloadState, DownloadStatus};
use std::path::{Path, PathBuf};
use tauri::http::{Response, StatusCode};
use tauri::State;

const FFMPEG_MISSING: &str = "未找到 ffmpeg，请安装并加入 PATH 后重试";
const SAVE_CANCELLED: &str = "已取消保存";

/// 解析并校验 `/dl/{task_id}/{file}`，返回 `(task_id, file)`。
///
/// 必须恰好两段非空路径，且分别通过 `validate_task_id` 与 `validate_local_file`。
///
/// @param path 请求路径（不含 query）
pub fn parse_dl_path(path: &str) -> Result<(String, String), String> {
    let rest = path.strip_prefix("/dl/").ok_or("invalid dl path")?;
    let mut parts = rest.split('/');
    let (task_id, file) = match (parts.next(), parts.next(), parts.next()) {
        (Some(t), Some(f), None) => (t, f),
        _ => return Err("invalid dl path".into()),
    };
    validate_task_id(task_id)?;
    validate_local_file(file)?;
    Ok((task_id.to_string(), file.to_string()))
}

/// 按文件名返回 Content-Type。
fn content_type(file: &str) -> &'static str {
    if file.ends_with(".m3u8") {
        "application/vnd.apple.mpegurl"
    } else if file.ends_with(".ts") {
        "video/mp2t"
    } else {
        "application/octet-stream"
    }
}

fn local_response(status: StatusCode, ctype: &str, body: Vec<u8>) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header("Content-Type", ctype)
        .header("Content-Length", body.len().to_string())
        .header("X-Content-Type-Options", "nosniff")
        .header(
            "Access-Control-Expose-Headers",
            "Content-Length, Content-Type",
        )
        .header("Cache-Control", "no-store")
        .body(body)
        .unwrap_or_else(|_| Response::new(Vec::new()))
}

/// 服务本地下载文件：`/dl/{task_id}/{file}` → `root/task_id/file`。
///
/// @param path 请求路径
/// @param root 下载根目录
pub fn serve_local(path: &str, root: &Path) -> Response<Vec<u8>> {
    let (task_id, file) = match parse_dl_path(path) {
        Ok(v) => v,
        Err(e) => return local_response(StatusCode::BAD_REQUEST, "text/plain", e.into_bytes()),
    };
    let full = match task_dir(root, &task_id) {
        Ok(d) => d.join(&file),
        Err(e) => return local_response(StatusCode::BAD_REQUEST, "text/plain", e.into_bytes()),
    };
    match std::fs::read(&full) {
        Ok(bytes) => local_response(StatusCode::OK, content_type(&file), bytes),
        Err(_) => local_response(StatusCode::NOT_FOUND, "text/plain", b"not found".to_vec()),
    }
}

/// 校验任务目录完整：存在 `index.m3u8`，且其引用的分片与 key 文件均存在。
///
/// @param dir 任务目录
fn check_complete(dir: &Path) -> Result<(), String> {
    let index = dir.join("index.m3u8");
    let text = std::fs::read_to_string(&index).map_err(|_| "缺少 index.m3u8，无法导出".to_string())?;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let name = if let Some(tag) = line.strip_prefix('#') {
            match tag.find("URI=\"") {
                Some(i) if tag.starts_with("EXT-X-KEY") => {
                    let v = &tag[i + 5..];
                    v.split('"').next().unwrap_or("")
                }
                _ => continue,
            }
        } else {
            line
        };
        validate_local_file(name).map_err(|_| format!("index.m3u8 含非法引用：{name}"))?;
        if !dir.join(name).is_file() {
            return Err(format!("下载文件不完整，缺少 {name}"));
        }
    }
    Ok(())
}

/// 生成默认保存文件名，去除 Windows 非法字符。
fn default_file_name(title: &str, ep: u32) -> String {
    let clean: String = title
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) || c.is_control() { '_' } else { c })
        .collect();
    let clean = clean.trim().trim_end_matches('.');
    let clean = if clean.is_empty() { "video" } else { clean };
    format!("{clean}-第{ep}集.mp4")
}

/// 探测 ffmpeg 是否可用。
async fn ensure_ffmpeg() -> Result<(), String> {
    let mut cmd = tokio::process::Command::new("ffmpeg");
    cmd.arg("-version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    match cmd.status().await {
        Ok(s) if s.success() => Ok(()),
        Ok(_) => Err("ffmpeg 无法正常运行，请检查安装".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(FFMPEG_MISSING.into()),
        Err(e) => Err(format!("无法启动 ffmpeg：{e}")),
    }
}

/// 弹出保存对话框（阻塞线程中执行）；取消返回 `None`。
#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn pick_save_path(default_name: String) -> Result<Option<PathBuf>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_file_name(default_name)
            .add_filter("MP4 视频", &["mp4"])
            .save_file()
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(any(target_os = "android", target_os = "ios"))]
async fn pick_save_path(_default_name: String) -> Result<Option<PathBuf>, String> {
    Err("当前平台暂不支持导出 MP4".into())
}

/// 将已完成任务用 `ffmpeg -c copy` 导出为 MP4，返回保存路径。
#[tauri::command]
pub async fn download_export_mp4(
    state: State<'_, DownloadState>,
    task_id: String,
) -> Result<String, String> {
    let dir = task_dir(&state.root()?, &task_id)?;
    let manifest = read_manifest(&dir).map_err(|_| "下载任务不存在".to_string())?;
    if manifest.status != DownloadStatus::Completed {
        return Err("仅已完成的下载可导出".into());
    }
    check_complete(&dir)?;
    ensure_ffmpeg().await?;

    let mut out = pick_save_path(default_file_name(&manifest.title, manifest.ep))
        .await?
        .ok_or_else(|| SAVE_CANCELLED.to_string())?;
    if out.extension().is_none() {
        out.set_extension("mp4");
    }

    let mut cmd = tokio::process::Command::new("ffmpeg");
    cmd.current_dir(&dir)
        .args(["-y", "-allowed_extensions", "ALL", "-i", "index.m3u8", "-c", "copy"])
        .arg(&out)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let output = cmd.output().await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            FFMPEG_MISSING.to_string()
        } else {
            format!("无法启动 ffmpeg：{e}")
        }
    })?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let tail: Vec<&str> = err.lines().rev().take(3).collect();
        let tail = tail.into_iter().rev().collect::<Vec<_>>().join(" | ");
        let _ = std::fs::remove_file(&out);
        return Err(format!("ffmpeg 导出失败：{tail}"));
    }
    Ok(out.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serve_local_rejects_bad_paths() {
        assert!(parse_dl_path("/dl/../x/index.m3u8").is_err());
        assert!(parse_dl_path("/dl/good/seg_0000.ts").is_ok());
        assert!(parse_dl_path("/dl/good/../evil").is_err());
        assert!(parse_dl_path("/dl/good/../evil/index.m3u8").is_err());
        assert!(parse_dl_path("/dl//index.m3u8").is_err());
        assert!(parse_dl_path("/dl/good/").is_err());
        assert!(parse_dl_path("/dl/good").is_err());
        assert!(parse_dl_path("/dl/good/a/index.m3u8").is_err());
        assert!(parse_dl_path("/dl/good/manifest.json").is_err());
        assert!(parse_dl_path("/dl/a%2Fb/index.m3u8").is_err());
        assert!(parse_dl_path("/seg/good/index.m3u8").is_err());
    }

    #[test]
    fn serve_local_reads_files_with_content_type() {
        let root = std::env::temp_dir().join(format!("hg-dl-serve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("t1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("index.m3u8"), b"#EXTM3U").unwrap();
        std::fs::write(dir.join("seg_0000.ts"), b"ts").unwrap();
        std::fs::write(dir.join("key.bin"), b"k").unwrap();

        let r = serve_local("/dl/t1/index.m3u8", &root);
        assert_eq!(r.status(), 200);
        assert_eq!(r.headers()["Content-Type"], "application/vnd.apple.mpegurl");
        assert_eq!(r.body(), b"#EXTM3U");
        let r = serve_local("/dl/t1/seg_0000.ts", &root);
        assert_eq!(r.headers()["Content-Type"], "video/mp2t");
        let r = serve_local("/dl/t1/key.bin", &root);
        assert_eq!(r.headers()["Content-Type"], "application/octet-stream");
        assert_eq!(serve_local("/dl/t1/seg_0001.ts", &root).status(), 404);
        assert_eq!(serve_local("/dl/../x/index.m3u8", &root).status(), 400);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn check_complete_detects_missing_segments() {
        let dir = std::env::temp_dir().join(format!("hg-dl-complete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(check_complete(&dir).is_err());
        std::fs::write(
            dir.join("index.m3u8"),
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXTINF:1,\nseg_0000.ts\n#EXT-X-ENDLIST\n",
        )
        .unwrap();
        assert!(check_complete(&dir).unwrap_err().contains("key.bin"));
        std::fs::write(dir.join("key.bin"), b"k").unwrap();
        assert!(check_complete(&dir).unwrap_err().contains("seg_0000.ts"));
        std::fs::write(dir.join("seg_0000.ts"), b"x").unwrap();
        assert!(check_complete(&dir).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_name_strips_illegal_chars() {
        assert_eq!(default_file_name("a/b:c?", 3), "a_b_c_-第3集.mp4");
        assert_eq!(default_file_name("  ", 1), "video-第1集.mp4");
    }
}
