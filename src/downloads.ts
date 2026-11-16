import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { LOCAL } from "./api";

/** 清晰度档位信息 */
export type QualityInfo = {
  label: string;
  bandwidth: number;
  resolution?: string | null;
};

/** 后端返回的清晰度变体，含可直接播放的子播放列表 url */
export type VariantInfo = QualityInfo & { url: string };

export type DownloadStatus =
  | "queued"
  | "downloading"
  | "completed"
  | "failed"
  | "cancelled";

export type DownloadManifest = {
  task_id: string;
  video_id: number;
  ep: number;
  title: string;
  cover?: string | null;
  status: DownloadStatus;
  quality?: QualityInfo | null;
  error?: string | null;
  total_segments: number;
  done_segments: number;
  bytes_downloaded: number;
  created_at: number;
  updated_at: number;
};

export type DownloadProgressEvent = {
  task_id: string;
  status: DownloadStatus;
  done_segments: number;
  total_segments: number;
  bytes_downloaded: number;
  error?: string | null;
};

export const downloadsApi = {
  list: () => invoke<DownloadManifest[]>("download_list"),
  find: (videoId: number, ep: number) =>
    invoke<DownloadManifest | null>("download_find", { videoId, ep }),
  start: (videoId: number, ep: number, title: string, cover?: string | null) =>
    invoke<{ task_id: string; already_completed: boolean }>("download_start", {
      videoId, ep, title, cover: cover ?? null,
    }),
  /**
   * 批量入队下载（单线顺序执行）。
   * @param quality 目标清晰度，null 表示后端默认选档
   */
  enqueue: (
    videoId: number,
    episodes: number[],
    title: string,
    cover: string | null | undefined,
    quality: QualityInfo | null,
  ) =>
    invoke<{ enqueued: string[]; skipped: number }>("download_enqueue", {
      videoId, episodes, title, cover: cover ?? null, quality,
    }),
  /** 查询某集可用清晰度（含 url，播放切换用） */
  qualities: (videoId: number, ep: number) =>
    invoke<VariantInfo[]>("download_qualities", { videoId, ep }),
  cancel: (taskId: string) => invoke<void>("download_cancel", { taskId }),
  delete: (taskId: string) => invoke<void>("download_delete", { taskId }),
  exportMp4: (taskId: string) => invoke<string>("download_export_mp4", { taskId }),
};

export const localDownloadSrc = (taskId: string) =>
  `${LOCAL}/dl/${encodeURIComponent(taskId)}/index.m3u8`;

export function subscribeDownloadProgress(
  cb: (ev: DownloadProgressEvent) => void,
): Promise<UnlistenFn> {
  return listen<DownloadProgressEvent>("download://progress", (e) => cb(e.payload));
}