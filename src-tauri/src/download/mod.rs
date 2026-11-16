//! 离线下载：状态、Tauri 命令与单任务锁。

mod playlist;
mod store;
mod worker;
#[allow(unused_imports)] // Task 4 worker 将使用
pub use playlist::*;
pub use store::*;

use crate::api::Api;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, State};
use tokio::sync::watch;

/// 前端订阅的进度事件名。
pub const PROGRESS_EVENT: &str = "download://progress";
const BUSY_MSG: &str = "已有下载任务进行中，请等待完成或先取消";

/// 下载全局状态：下载根目录、当前活动任务、取消信号。
#[derive(Default)]
pub struct DownloadState {
    root: Mutex<Option<PathBuf>>,
    active: Mutex<Option<String>>,
    cancel: Mutex<Option<watch::Sender<bool>>>,
}

impl DownloadState {
    /// 绑定应用数据目录，创建 `app_data/downloads/`。
    ///
    /// @param app_data 应用数据目录
    pub fn bind(&self, app_data: &Path) {
        let root = app_data.join("downloads");
        let _ = std::fs::create_dir_all(&root);
        *self.root.lock().unwrap() = Some(root);
    }

    /// 返回下载根目录；尚未 `bind` 时报错。
    pub fn root(&self) -> Result<PathBuf, String> {
        self.root
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| "下载目录尚未初始化".to_string())
    }

    /// 检查是否允许开始新下载（已有活动任务时拒绝）。
    ///
    /// @param _video_id 视频 ID（预留）
    /// @param _ep 集数（预留）
    pub fn ensure_can_start(&self, _video_id: i64, _ep: u32) -> Result<(), String> {
        if self.active.lock().unwrap().is_some() {
            return Err(BUSY_MSG.into());
        }
        Ok(())
    }

    /// 原子地占用单任务锁并登记取消信号；已有活动任务时返回错误。
    fn acquire(&self, task_id: &str) -> Result<watch::Receiver<bool>, String> {
        let mut active = self.active.lock().unwrap();
        if active.is_some() {
            return Err(BUSY_MSG.into());
        }
        let (tx, rx) = watch::channel(false);
        *active = Some(task_id.to_string());
        *self.cancel.lock().unwrap() = Some(tx);
        Ok(rx)
    }

    /// 释放单任务锁（仅当活动任务为 `task_id` 时）。
    pub(crate) fn release(&self, task_id: &str) {
        let mut active = self.active.lock().unwrap();
        if active.as_deref() == Some(task_id) {
            *active = None;
            *self.cancel.lock().unwrap() = None;
        }
    }

    /// 若 `task_id` 为活动任务则发送取消信号，返回是否命中。
    fn signal_cancel(&self, task_id: &str) -> bool {
        let active = self.active.lock().unwrap();
        if active.as_deref() != Some(task_id) {
            return false;
        }
        if let Some(tx) = self.cancel.lock().unwrap().as_ref() {
            let _ = tx.send(true);
        }
        true
    }

    #[cfg(test)]
    pub fn new_for_test(root: PathBuf) -> Self {
        let s = Self::default();
        *s.root.lock().unwrap() = Some(root);
        s
    }

    #[cfg(test)]
    pub fn set_active_for_test(&self, id: Option<String>) {
        *self.active.lock().unwrap() = id;
    }
}

/// `download_start` 返回值。
#[derive(Debug, Serialize)]
pub struct StartResult {
    pub task_id: String,
    pub already_completed: bool,
}

/// 推送给前端的下载进度事件。
#[derive(Debug, Clone, Serialize)]
pub struct DownloadProgressEvent {
    pub task_id: String,
    pub status: DownloadStatus,
    pub done_segments: u32,
    pub total_segments: u32,
    pub bytes_downloaded: u64,
    pub error: Option<String>,
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

/// 根据 manifest 推送 `download://progress` 事件。
pub(crate) fn emit_progress(app: &AppHandle, m: &DownloadManifest) {
    let ev = DownloadProgressEvent {
        task_id: m.task_id.clone(),
        status: m.status.clone(),
        done_segments: m.done_segments,
        total_segments: m.total_segments,
        bytes_downloaded: m.bytes_downloaded,
        error: m.error.clone(),
    };
    let _ = app.emit(PROGRESS_EVENT, ev);
}

/// 列出全部下载任务（按更新时间降序）。
#[tauri::command]
pub fn download_list(state: State<'_, DownloadState>) -> Result<Vec<DownloadManifest>, String> {
    list_manifests(&state.root()?)
}

/// 查找某视频某集的下载记录：优先已完成，否则取最近更新的一条。
#[tauri::command]
pub fn download_find(
    state: State<'_, DownloadState>,
    video_id: i64,
    ep: u32,
) -> Result<Option<DownloadManifest>, String> {
    let list = list_manifests(&state.root()?)?;
    let mut matched = list.into_iter().filter(|m| m.video_id == video_id && m.ep == ep);
    let first = matched.next();
    if first.as_ref().is_some_and(|m| m.status == DownloadStatus::Completed) {
        return Ok(first);
    }
    Ok(matched
        .find(|m| m.status == DownloadStatus::Completed)
        .or(first))
}

/// 开始下载：已完成则直接返回；否则创建任务目录与 manifest、占用单任务锁并启动 worker。
#[tauri::command]
pub async fn download_start(
    app: AppHandle,
    state: State<'_, DownloadState>,
    _api: State<'_, Api>,
    video_id: i64,
    ep: u32,
    title: String,
    cover: Option<String>,
) -> Result<StartResult, String> {
    let root = state.root()?;
    if let Some(done) = list_manifests(&root)?
        .into_iter()
        .find(|m| m.video_id == video_id && m.ep == ep && m.status == DownloadStatus::Completed)
    {
        return Ok(StartResult {
            task_id: done.task_id,
            already_completed: true,
        });
    }
    state.ensure_can_start(video_id, ep)?;

    let task_id = make_task_id(video_id, ep);
    let now = now_ms();
    let manifest = DownloadManifest {
        task_id: task_id.clone(),
        video_id,
        ep,
        title,
        cover,
        status: DownloadStatus::Downloading,
        error: None,
        total_segments: 0,
        done_segments: 0,
        bytes_downloaded: 0,
        created_at: now,
        updated_at: now,
    };
    write_manifest(&root, &manifest)?;
    let cancel_rx = match state.acquire(&task_id) {
        Ok(rx) => rx,
        Err(e) => {
            let _ = std::fs::remove_dir_all(task_dir(&root, &task_id)?);
            return Err(e);
        }
    };
    emit_progress(&app, &manifest);
    tauri::async_runtime::spawn(worker::run(app, task_id.clone(), cancel_rx));
    Ok(StartResult {
        task_id,
        already_completed: false,
    })
}

/// 取消下载：活动任务发送取消信号；非活动但仍标记为下载中的残留任务直接置为 `Cancelled`。
#[tauri::command]
pub fn download_cancel(
    app: AppHandle,
    state: State<'_, DownloadState>,
    task_id: String,
) -> Result<(), String> {
    validate_task_id(&task_id)?;
    if state.signal_cancel(&task_id) {
        return Ok(());
    }
    let root = state.root()?;
    let dir = task_dir(&root, &task_id)?;
    if let Ok(mut m) = read_manifest(&dir) {
        if m.status == DownloadStatus::Downloading {
            m.status = DownloadStatus::Cancelled;
            m.updated_at = now_ms();
            write_manifest(&root, &m)?;
            emit_progress(&app, &m);
        }
    }
    Ok(())
}

/// 删除下载：若为活动任务先取消并释放锁，再删除任务目录。
#[tauri::command]
pub fn download_delete(state: State<'_, DownloadState>, task_id: String) -> Result<(), String> {
    let dir = task_dir(&state.root()?, &task_id)?;
    if state.signal_cancel(&task_id) {
        state.release(&task_id);
    }
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_second_active_download() {
        let root = std::env::temp_dir().join(format!("hg-dl-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let state = DownloadState::new_for_test(root.clone());
        state.set_active_for_test(Some("t-busy".into()));
        let err = state.ensure_can_start(1, 1).expect_err("must reject");
        assert!(err.contains("等待") || err.contains("下载"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn acquire_is_exclusive_and_release_frees() {
        let state = DownloadState::default();
        let _rx = state.acquire("a").unwrap();
        assert!(state.acquire("b").is_err());
        state.release("b");
        assert!(state.acquire("b").is_err());
        state.release("a");
        assert!(state.acquire("b").is_ok());
    }
}
