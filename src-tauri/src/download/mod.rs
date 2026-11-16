//! 离线下载：状态、Tauri 命令与单任务锁。

pub mod export;
mod playlist;
mod store;
mod worker;
pub use export::serve_local;
#[allow(unused_imports)]
pub use playlist::*;
pub use store::*;

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, State};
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
    /// 入队临界区锁：保证并发 `download_enqueue` 的去重判断与落盘原子。
    enqueue_lock: Mutex<()>,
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

    /// 当前是否有活动下载任务。
    pub(crate) fn is_busy(&self) -> bool {
        self.active.lock().unwrap().is_some()
    }

    /// 批量入队：同一视频同一集已 Completed / Queued / Downloading 则跳过，
    /// 否则写入 `Queued` manifest（带清晰度）。入队不受忙碌状态限制。
    ///
    /// @param video_id 视频 ID
    /// @param episodes 集数列表
    /// @param title 标题
    /// @param cover 封面
    /// @param quality 目标清晰度（`None` 表示由 worker 选择最高档）
    /// @param now 基准时间戳（毫秒）；第 i 个新任务的 `created_at` 为 `now + i`，保证队列顺序稳定
    pub(crate) fn enqueue_batch(
        &self,
        video_id: i64,
        episodes: &[u32],
        title: &str,
        cover: Option<&str>,
        quality: Option<&QualityInfo>,
        now: i64,
    ) -> Result<EnqueueReport, String> {
        let _guard = self.enqueue_lock.lock().unwrap();
        let root = self.root()?;
        let mut list = list_manifests(&root)?;
        let mut report = EnqueueReport {
            enqueued: Vec::new(),
            skipped: 0,
        };
        for &ep in episodes {
            if find_blocking(&list, video_id, ep).is_some() {
                report.skipped += 1;
                continue;
            }
            let created_at = now + report.enqueued.len() as i64;
            let manifest = DownloadManifest {
                task_id: make_task_id(video_id, ep),
                video_id,
                ep,
                title: title.to_string(),
                cover: cover.map(str::to_string),
                status: DownloadStatus::Queued,
                error: None,
                total_segments: 0,
                done_segments: 0,
                bytes_downloaded: 0,
                created_at,
                updated_at: created_at,
                quality: quality.cloned(),
            };
            write_manifest(&root, &manifest)?;
            report.enqueued.push(manifest.task_id.clone());
            list.push(manifest);
        }
        Ok(report)
    }

    /// 单线调度核心：空闲时取最早 `Queued`，占锁并置为 `Downloading`。
    ///
    /// @returns 被启动的 manifest 与取消信号；忙碌或无排队任务时为 `None`
    pub(crate) fn take_next(
        &self,
    ) -> Result<Option<(DownloadManifest, watch::Receiver<bool>)>, String> {
        if self.is_busy() {
            return Ok(None);
        }
        let root = self.root()?;
        let list = list_manifests(&root)?;
        let Some(next) = next_queued(&list) else {
            return Ok(None);
        };
        let mut m = next.clone();
        // 并发 pump 时 acquire 原子保证只有一个胜出，失败方视为无事可做。
        let Ok(rx) = self.acquire(&m.task_id) else {
            return Ok(None);
        };
        m.status = DownloadStatus::Downloading;
        m.error = None;
        m.updated_at = now_ms();
        if let Err(e) = write_manifest(&root, &m) {
            self.release(&m.task_id);
            return Err(e);
        }
        Ok(Some((m, rx)))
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

/// 批量入队结果。
#[derive(Debug, Serialize)]
pub struct EnqueueReport {
    /// 新建的排队任务 ID（按入队顺序）。
    pub enqueued: Vec<String>,
    /// 因已完成 / 排队中 / 下载中而跳过的集数。
    pub skipped: u32,
}

/// 查找同一视频同一集上“阻止重复入队”的记录：Completed / Queued / Downloading。
///
/// @param list 磁盘上全部 manifest
/// @param video_id 视频 ID
/// @param ep 集数
fn find_blocking(list: &[DownloadManifest], video_id: i64, ep: u32) -> Option<&DownloadManifest> {
    list.iter().find(|m| {
        m.video_id == video_id
            && m.ep == ep
            && matches!(
                m.status,
                DownloadStatus::Completed | DownloadStatus::Queued | DownloadStatus::Downloading
            )
    })
}

/// 取最早入队（`created_at` 最小，同刻按集数、task_id 稳定排序）的 `Queued` 任务。
///
/// @param list 磁盘上全部 manifest
fn next_queued(list: &[DownloadManifest]) -> Option<&DownloadManifest> {
    list.iter()
        .filter(|m| m.status == DownloadStatus::Queued)
        .min_by(|a, b| {
            (a.created_at, a.ep, &a.task_id).cmp(&(b.created_at, b.ep, &b.task_id))
        })
}

/// 启动 worker 并推送初始进度；worker 结束释放锁后会再次 `pump`。
fn spawn_worker(app: &AppHandle, m: &DownloadManifest, cancel_rx: watch::Receiver<bool>) {
    emit_progress(app, m);
    tauri::async_runtime::spawn(worker::run(app.clone(), m.task_id.clone(), cancel_rx));
}

/// 单线调度：无活动任务时，取最早 `Queued` → 占锁 → `Downloading` → 启动 worker。
///
/// 忙碌或队列为空时什么也不做；读写磁盘失败仅忽略（下次 pump 重试）。
pub(crate) fn pump(app: &AppHandle) {
    let state = app.state::<DownloadState>();
    if let Ok(Some((m, rx))) = state.take_next() {
        spawn_worker(app, &m, rx);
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

/// 查询某视频某集可选的清晰度档位；纯 media 播放列表返回单条「原画」。
///
/// @param video_id 视频 ID
/// @param ep 集数
#[tauri::command]
pub async fn download_qualities(
    api: State<'_, crate::api::Api>,
    video_id: i64,
    ep: u32,
) -> Result<Vec<VariantInfo>, String> {
    let info = crate::api::fetch_play_info(&api, video_id, ep).await?;
    let video_url = info
        .get("video_url")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "未获取到视频播放地址".to_string())?
        .to_string();
    let (_, bytes) = crate::net::fetch_bytes(&video_url).await?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(list_variants(&video_url, &text))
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

/// 批量入队：同视频同集已完成 / 排队 / 下载中则跳过，其余写入 `Queued`；随后触发 pump。
///
/// 入队从不因忙碌而被拒绝，单线并发由 `acquire` 保证。
#[tauri::command]
pub fn download_enqueue(
    app: AppHandle,
    state: State<'_, DownloadState>,
    video_id: i64,
    episodes: Vec<u32>,
    title: String,
    cover: Option<String>,
    quality: Option<QualityInfo>,
) -> Result<EnqueueReport, String> {
    let report = state.enqueue_batch(
        video_id,
        &episodes,
        &title,
        cover.as_deref(),
        quality.as_ref(),
        now_ms(),
    )?;
    for id in &report.enqueued {
        if let Ok(dir) = task_dir(&state.root()?, id) {
            if let Ok(m) = read_manifest(&dir) {
                emit_progress(&app, &m);
            }
        }
    }
    pump(&app);
    Ok(report)
}

/// 开始下载单集（兼容旧接口）：已完成直接返回；已在队列/下载中返回其 task_id；
/// 磁盘残留 `Downloading`（崩溃恢复）且空闲时同集续传；否则入队并 pump。
#[tauri::command]
pub async fn download_start(
    app: AppHandle,
    state: State<'_, DownloadState>,
    video_id: i64,
    ep: u32,
    title: String,
    cover: Option<String>,
) -> Result<StartResult, String> {
    let root = state.root()?;
    let list = list_manifests(&root)?;
    if let Some(existing) = find_blocking(&list, video_id, ep) {
        if existing.status == DownloadStatus::Completed {
            return Ok(StartResult {
                task_id: existing.task_id.clone(),
                already_completed: true,
            });
        }
        // 内存无活动任务却有磁盘 Downloading（崩溃恢复）：同集复用 task_id 续传。
        if existing.status == DownloadStatus::Downloading && !state.is_busy() {
            let mut resumed = existing.clone();
            if let Ok(rx) = state.acquire(&resumed.task_id) {
                resumed.error = None;
                resumed.updated_at = now_ms();
                let _ = write_manifest(&root, &resumed);
                spawn_worker(&app, &resumed, rx);
                return Ok(StartResult {
                    task_id: resumed.task_id,
                    already_completed: false,
                });
            }
        }
        let task_id = existing.task_id.clone();
        pump(&app);
        return Ok(StartResult {
            task_id,
            already_completed: false,
        });
    }

    let report = state.enqueue_batch(video_id, &[ep], &title, cover.as_deref(), None, now_ms())?;
    let task_id = report
        .enqueued
        .into_iter()
        .next()
        .ok_or_else(|| "入队失败".to_string())?;
    pump(&app);
    Ok(StartResult {
        task_id,
        already_completed: false,
    })
}

/// 取消下载：活动任务发送取消信号；排队中或残留 `Downloading` 的非活动任务直接置为 `Cancelled`。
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
        if matches!(m.status, DownloadStatus::Queued | DownloadStatus::Downloading) {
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

    /// 创建独立临时根目录与绑定该目录的 state。
    fn temp_state(tag: &str) -> (PathBuf, DownloadState) {
        let root = std::env::temp_dir().join(format!("hg-dl-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        (root.clone(), DownloadState::new_for_test(root))
    }

    #[test]
    fn enqueue_allowed_when_busy_but_second_acquire_blocked() {
        let (root, state) = temp_state("enq-busy");
        state.set_active_for_test(Some("t-busy".into()));
        let r = state.enqueue_batch(1, &[1, 2], "t", None, None, 100).unwrap();
        assert_eq!(r.enqueued.len(), 2);
        assert!(state.take_next().unwrap().is_none(), "busy: pump must not start");
        assert!(state.acquire("other").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn enqueue_skips_completed_queued_and_downloading_but_not_failed() {
        use DownloadStatus::*;
        let (root, state) = temp_state("enq-skip");
        for (id, ep, st) in [("c", 1, Completed), ("d", 2, Downloading), ("f", 3, Failed), ("x", 4, Cancelled)] {
            write_manifest(&root, &mf(id, 1, ep, st)).unwrap();
        }
        // ep1 完成、ep2 下载中 → 跳过；ep3 失败、ep4 取消、ep5 新增 → 入队；ep5 重复出现 → 跳过
        let q = QualityInfo {
            label: "720p".into(),
            bandwidth: 1_000_000,
            resolution: None,
        };
        let r = state
            .enqueue_batch(1, &[1, 2, 3, 4, 5, 5], "t", Some("c.jpg"), Some(&q), 10)
            .unwrap();
        assert_eq!(r.enqueued.len(), 3);
        assert_eq!(r.skipped, 3);
        // 再次入队同批：全部因 Queued/Completed/Downloading 跳过
        let again = state.enqueue_batch(1, &[1, 2, 3, 4, 5], "t", None, None, 20).unwrap();
        assert!(again.enqueued.is_empty());
        assert_eq!(again.skipped, 5);
        let list = list_manifests(&root).unwrap();
        let queued: Vec<_> = list.iter().filter(|m| m.status == Queued).collect();
        assert_eq!(queued.len(), 3);
        assert!(queued.iter().all(|m| m.quality.as_ref() == Some(&q)));
        assert!(queued.iter().all(|m| m.cover.as_deref() == Some("c.jpg")));
        // 其它视频同集不受影响
        let other = state.enqueue_batch(2, &[1], "t", None, None, 30).unwrap();
        assert_eq!(other.enqueued.len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn next_queued_picks_oldest_created_at() {
        use DownloadStatus::*;
        let mut a = mf("a", 1, 1, Queued);
        a.created_at = 5;
        let mut b = mf("b", 1, 2, Queued);
        b.created_at = 2;
        let mut c = mf("c", 1, 3, Downloading);
        c.created_at = 1;
        assert_eq!(next_queued(&[a.clone(), b, c]).unwrap().task_id, "b");
        assert!(next_queued(&[mf("d", 1, 1, Completed)]).is_none());
        // 同刻按集数稳定排序
        let mut e = mf("e", 1, 9, Queued);
        e.created_at = 5;
        assert_eq!(next_queued(&[e, a]).unwrap().task_id, "a");
    }

    #[test]
    fn take_next_starts_oldest_then_blocks_until_release() {
        let (root, state) = temp_state("take-next");
        let r = state.enqueue_batch(1, &[3, 1, 2], "t", None, None, 100).unwrap();
        // 入队顺序即 created_at 顺序：ep3, ep1, ep2
        let (m, _rx) = state.take_next().unwrap().expect("start first");
        assert_eq!(m.task_id, r.enqueued[0]);
        assert_eq!(m.status, DownloadStatus::Downloading);
        assert_eq!(
            read_manifest(&task_dir(&root, &m.task_id).unwrap()).unwrap().status,
            DownloadStatus::Downloading
        );
        assert!(state.take_next().unwrap().is_none(), "已有活动任务不得再启动");
        state.release(&m.task_id);
        let (m2, _rx2) = state.take_next().unwrap().expect("start second");
        assert_eq!(m2.task_id, r.enqueued[1]);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn mf(id: &str, video_id: i64, ep: u32, status: DownloadStatus) -> DownloadManifest {
        DownloadManifest {
            task_id: id.into(),
            video_id,
            ep,
            title: "t".into(),
            cover: None,
            status,
            error: None,
            total_segments: 0,
            done_segments: 0,
            bytes_downloaded: 0,
            created_at: 0,
            updated_at: 0,
            quality: None,
        }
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
