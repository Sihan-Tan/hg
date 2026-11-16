//! 下载 worker（Task 3 仅为占位：立即把任务标记为失败，真实 HLS 下载在 Task 4 实现）。

use super::{emit_progress, now_ms, read_manifest, task_dir, write_manifest, DownloadState, DownloadStatus};
use tauri::{AppHandle, Manager};

/// 占位 worker：将任务写为 `Failed`、推送进度事件并释放单任务锁。
///
/// @param app Tauri 应用句柄
/// @param task_id 任务 ID
/// @param _cancel 取消信号（Task 4 接入）
pub async fn run(app: AppHandle, task_id: String, _cancel: tokio::sync::watch::Receiver<bool>) {
    let state = app.state::<DownloadState>();
    if let Ok(root) = state.root() {
        if let Ok(dir) = task_dir(&root, &task_id) {
            if let Ok(mut m) = read_manifest(&dir) {
                m.status = DownloadStatus::Failed;
                m.error = Some("下载功能尚未实现".into());
                m.updated_at = now_ms();
                let _ = write_manifest(&root, &m);
                emit_progress(&app, &m);
            }
        }
    }
    state.release(&task_id);
}
