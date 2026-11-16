import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { LOCAL } from "./api";

export type DownloadStatus = "downloading" | "completed" | "failed" | "cancelled";

export type DownloadManifest = {
  task_id: string;
  video_id: number;
  ep: number;
  title: string;
  cover?: string | null;
  status: DownloadStatus;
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