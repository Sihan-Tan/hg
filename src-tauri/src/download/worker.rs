//! 下载 worker：取播放地址、拉 m3u8、并发拉分片、写进度、响应取消。
//!
//! 所有网络请求都走 `net::fetch_bytes`（遵守 network_policy）。
//! 取消通过 `watch::Receiver` 驱动：`select!` 丢弃下载 future 即中止所有在途请求。

use super::{
    emit_progress, now_ms, read_manifest, rewrite_for_local, select_media_playlist_url, task_dir,
    write_manifest, DownloadManifest, DownloadState, DownloadStatus,
};
use crate::api::{fetch_play_info, Api};
use crate::net::fetch_bytes;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, Manager};
use tokio::sync::{watch, Semaphore};
use tokio::task::JoinSet;

/// 分片并发数。
const SEGMENT_CONCURRENCY: usize = 3;
/// 单个分片的应用层最大尝试次数（`fetch_bytes` 自身另有网络层重试）。
const SEGMENT_ATTEMPTS: u32 = 3;

/// 下载流程的非成功结局。
#[derive(Debug)]
enum Stop {
    /// 用户取消（或任务被释放/删除）。
    Cancelled,
    /// 失败，携带可展示的错误信息。
    Failed(String),
}

/// 返回文件长度（文件不存在或不是普通文件时为 `None`）。
fn existing_len(dir: &Path, name: &str) -> Option<u64> {
    let meta = std::fs::metadata(dir.join(name)).ok()?;
    meta.is_file().then(|| meta.len())
}

/// 分片文件是否已存在且长度不小于 `min_bytes`（断点续传时跳过）。
///
/// @param dir 任务目录
/// @param name 分片文件名，如 `seg_0000.ts`
/// @param min_bytes 视为完整的最小字节数
fn segment_already_ok(dir: &Path, name: &str, min_bytes: u64) -> bool {
    existing_len(dir, name).is_some_and(|len| len >= min_bytes)
}

/// 原子写文件：先写 `.part` 临时文件再重命名，避免残缺文件被误判为已完成。
///
/// @param dir 任务目录（不存在时直接报错，不会重建）
/// @param name 目标文件名
/// @param data 文件内容
fn write_atomic(dir: &Path, name: &str, data: &[u8]) -> Result<(), String> {
    if !dir.is_dir() {
        return Err("任务目录已不存在".into());
    }
    let tmp = dir.join(format!("{name}.part"));
    std::fs::write(&tmp, data).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join(name)).map_err(|e| e.to_string())
}

/// 阻塞直到收到取消信号；发送端被释放（任务被删除/释放）也视为取消。
async fn wait_cancel(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            return;
        }
    }
}

/// 仅当任务目录仍存在时写入 manifest（避免 `write_manifest` 在删除后重建目录）。
///
/// @returns 目录仍存在且写入成功时为 `true`
fn save_manifest(root: &Path, dir: &Path, m: &DownloadManifest) -> bool {
    dir.is_dir() && write_manifest(root, m).is_ok()
}

/// 拉取一个分片，带应用层重试；成功时返回字节数。
async fn fetch_segment(url: String, dir: PathBuf, name: String) -> Result<u64, String> {
    let mut last_err = String::new();
    for _ in 0..SEGMENT_ATTEMPTS {
        if !dir.is_dir() {
            return Err("任务目录已不存在".into());
        }
        match fetch_bytes(&url).await {
            Ok((_, bytes)) => {
                if bytes.is_empty() {
                    last_err = "分片内容为空".into();
                    continue;
                }
                write_atomic(&dir, &name, &bytes)?;
                return Ok(bytes.len() as u64);
            }
            Err(e) => last_err = e,
        }
    }
    Err(format!("分片 {name} 下载失败：{last_err}"))
}

/// 完整下载流程（不处理取消；由调用方 `select!` 丢弃 future 实现取消）。
///
/// @param app Tauri 应用句柄
/// @param root 下载根目录
/// @param dir 任务目录
/// @param m 当前 manifest（会被原地更新）
async fn download(
    app: &AppHandle,
    root: &Path,
    dir: &Path,
    m: &mut DownloadManifest,
) -> Result<(), Stop> {
    let fail = |e: String| Stop::Failed(e);

    let info = {
        let api = app.state::<Api>();
        fetch_play_info(&api, m.video_id, m.ep).await.map_err(fail)?
    };
    let video_url = info
        .get("video_url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Stop::Failed("未获取到视频播放地址".into()))?
        .to_string();

    let (_, master) = fetch_bytes(&video_url).await.map_err(fail)?;
    let master_text = String::from_utf8_lossy(&master).into_owned();
    let (base, text) = match select_media_playlist_url(&video_url, &master_text) {
        Some(media_url) => {
            let (_, bytes) = fetch_bytes(&media_url).await.map_err(fail)?;
            (media_url, String::from_utf8_lossy(&bytes).into_owned())
        }
        None => (video_url, master_text),
    };

    let (local_text, plan) = rewrite_for_local(&base, &text).map_err(fail)?;
    if plan.segments.is_empty() {
        return Err(Stop::Failed("播放列表中没有分片".into()));
    }

    if let Some(key_url) = &plan.key {
        if !segment_already_ok(dir, "key.bin", 1) {
            let (_, key) = fetch_bytes(key_url).await.map_err(fail)?;
            write_atomic(dir, "key.bin", &key).map_err(fail)?;
        }
    }

    m.total_segments = plan.segments.len() as u32;
    m.done_segments = 0;
    m.bytes_downloaded = 0;
    m.updated_at = now_ms();
    if !save_manifest(root, dir, m) {
        return Err(Stop::Cancelled);
    }
    emit_progress(app, m);

    let sem = Arc::new(Semaphore::new(SEGMENT_CONCURRENCY));
    let mut set: JoinSet<Result<u64, String>> = JoinSet::new();
    for seg in &plan.segments {
        // 已存在的分片直接计入进度，不再占用并发名额。
        if segment_already_ok(dir, &seg.file_name, 1) {
            let len = existing_len(dir, &seg.file_name).unwrap_or(0);
            m.done_segments += 1;
            m.bytes_downloaded += len;
            continue;
        }
        let (sem, url, dir, name) = (
            sem.clone(),
            seg.url.clone(),
            dir.to_path_buf(),
            seg.file_name.clone(),
        );
        set.spawn(async move {
            let _permit = sem.acquire_owned().await.map_err(|e| e.to_string())?;
            fetch_segment(url, dir, name).await
        });
    }
    if m.done_segments > 0 {
        m.updated_at = now_ms();
        if !save_manifest(root, dir, m) {
            return Err(Stop::Cancelled);
        }
        emit_progress(app, m);
    }

    // 返回即丢弃 JoinSet，会中止尚未完成的分片任务；已落盘的分片保留以便续传。
    while let Some(joined) = set.join_next().await {
        let len = joined
            .map_err(|e| Stop::Failed(e.to_string()))?
            .map_err(|e| {
                if dir.is_dir() {
                    Stop::Failed(e)
                } else {
                    Stop::Cancelled
                }
            })?;
        m.done_segments += 1;
        m.bytes_downloaded += len;
        m.updated_at = now_ms();
        if !save_manifest(root, dir, m) {
            return Err(Stop::Cancelled);
        }
        emit_progress(app, m);
    }

    write_atomic(dir, "index.m3u8", local_text.as_bytes()).map_err(fail)?;
    Ok(())
}

/// 下载 worker 入口：运行下载、响应取消、落盘最终状态、推送事件并释放单任务锁。
///
/// 任务目录已被删除时静默结束（不写 manifest、不推送事件）。
///
/// @param app Tauri 应用句柄
/// @param task_id 任务 ID
/// @param cancel 取消信号
pub async fn run(app: AppHandle, task_id: String, mut cancel: watch::Receiver<bool>) {
    let state = app.state::<DownloadState>();
    run_inner(&app, &state, &task_id, &mut cancel).await;
    state.release(&task_id);
}

async fn run_inner(
    app: &AppHandle,
    state: &DownloadState,
    task_id: &str,
    cancel: &mut watch::Receiver<bool>,
) {
    let Ok(root) = state.root() else { return };
    let Ok(dir) = task_dir(&root, task_id) else { return };
    let Ok(mut m) = read_manifest(&dir) else { return };

    let outcome = tokio::select! {
        biased;
        _ = wait_cancel(cancel) => Err(Stop::Cancelled),
        r = download(app, &root, &dir, &mut m) => r,
    };

    // 目录已被删除：静默结束，避免重建目录或推送过期事件。
    if !dir.is_dir() {
        return;
    }
    match outcome {
        Ok(()) => {
            m.status = DownloadStatus::Completed;
            m.error = None;
            m.done_segments = m.total_segments;
        }
        Err(Stop::Cancelled) => {
            m.status = DownloadStatus::Cancelled;
            m.error = None;
        }
        Err(Stop::Failed(e)) => {
            m.status = DownloadStatus::Failed;
            m.error = Some(e);
        }
    }
    m.updated_at = now_ms();
    if save_manifest(&root, &dir, &m) {
        emit_progress(app, &m);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_existing_segment_files() {
        let dir = std::env::temp_dir().join(format!("hg-dl-skip-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("seg_0000.ts"), b"abc").unwrap();
        assert!(segment_already_ok(&dir, "seg_0000.ts", 3));
        assert!(!segment_already_ok(&dir, "seg_0001.ts", 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_refuses_missing_dir_and_leaves_no_part() {
        let dir = std::env::temp_dir().join(format!("hg-dl-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(write_atomic(&dir, "seg_0000.ts", b"x").is_err());
        assert!(!dir.exists());
        std::fs::create_dir_all(&dir).unwrap();
        write_atomic(&dir, "seg_0000.ts", b"xyz").unwrap();
        assert!(segment_already_ok(&dir, "seg_0000.ts", 3));
        assert!(!dir.join("seg_0000.ts.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn wait_cancel_fires_on_signal_and_on_sender_drop() {
        let (tx, mut rx) = watch::channel(false);
        tx.send(true).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(1), wait_cancel(&mut rx))
            .await
            .expect("signal");

        let (tx, mut rx) = watch::channel(false);
        drop(tx);
        tokio::time::timeout(std::time::Duration::from_secs(1), wait_cancel(&mut rx))
            .await
            .expect("drop");
    }
}
