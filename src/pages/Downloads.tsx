import { useCallback, useEffect, useRef, useState } from "react";
import { useStore } from "../store";
import { Empty, Img } from "../components/ui";
import { downloadsApi, subscribeDownloadProgress, type DownloadManifest } from "../downloads";
import { IBack, IDownload } from "../icons";

/** 字节数格式化为 KB / MB / GB。 */
function fmtBytes(n: number): string {
  if (n < 1024 * 1024) return `${Math.max(0, Math.round(n / 1024))} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

/** 计算 0-100 的进度百分比。 */
function pctOf(m: DownloadManifest): number {
  if (m.status === "completed") return 100;
  if (!m.total_segments) return 0;
  return Math.min(100, Math.round((m.done_segments / m.total_segments) * 100));
}

/** 状态文案。 */
function statusText(m: DownloadManifest): string {
  switch (m.status) {
    case "queued": return "排队中";
    case "downloading": return `下载中 ${pctOf(m)}% · ${fmtBytes(m.bytes_downloaded)}`;
    case "completed": return `已完成 · ${fmtBytes(m.bytes_downloaded)}`;
    case "failed": return `失败${m.error ? `：${m.error}` : ""}`;
    case "cancelled": return "已取消";
    default: return "";
  }
}

/** 「已下载」页：本地离线下载任务列表；入口为桌面侧栏「已下载」。 */
export default function Downloads({ onBack, wide }: { onBack: () => void; wide: boolean }) {
  const { push, toast } = useStore();
  const [items, setItems] = useState<DownloadManifest[]>([]);
  const [loading, setLoading] = useState(true);
  /** 当前列表中已知的 task_id，供进度事件判断是否为新任务 */
  const knownRef = useRef<Set<string>>(new Set());
  knownRef.current = new Set(items.map((x) => x.task_id));

  const reload = useCallback(() => {
    return downloadsApi.list()
      .then((list) => setItems(list || []))
      .catch((e) => { setItems([]); toast((e as Error).message || "加载下载列表失败", "info"); })
      .finally(() => setLoading(false));
  }, [toast]);

  useEffect(() => {
    let alive = true;
    let unlisten: (() => void) | undefined;
    void reload();
    subscribeDownloadProgress((ev) => {
      if (!alive) return;
      // 新任务：列表里还没有，重新拉取完整清单
      if (!knownRef.current.has(ev.task_id)) { void reload(); return; }
      setItems((prev) => prev.map((x) => x.task_id === ev.task_id
        ? {
          ...x,
          status: ev.status,
          done_segments: ev.done_segments,
          total_segments: ev.total_segments,
          bytes_downloaded: ev.bytes_downloaded,
          error: ev.error ?? null,
        }
        : x));
    }).then((fn) => { if (alive) unlisten = fn; else fn(); }).catch(() => {});
    return () => { alive = false; unlisten?.(); };
  }, [reload]);

  const play = (m: DownloadManifest) => {
    push({ kind: "feed", videoIds: [m.video_id], index: 0, title: m.title, source: "downloads", startEp: m.ep });
  };

  const exportMp4 = async (m: DownloadManifest) => {
    try {
      const path = await downloadsApi.exportMp4(m.task_id);
      toast(path ? `已导出：${path}` : "已导出", "ok");
    } catch (e) {
      toast((e as Error).message || "导出失败", "info");
    }
  };

  const cancel = async (m: DownloadManifest) => {
    try {
      await downloadsApi.cancel(m.task_id);
      toast("已取消下载", "info");
      await reload();
    } catch (e) {
      toast((e as Error).message || "取消失败", "info");
    }
  };

  const remove = async (m: DownloadManifest) => {
    if (!window.confirm(`确定删除「${m.title} EP${m.ep}」的下载吗？`)) return;
    try {
      await downloadsApi.delete(m.task_id);
      setItems((prev) => prev.filter((x) => x.task_id !== m.task_id));
      toast("已删除", "ok");
    } catch (e) {
      toast((e as Error).message || "删除失败", "info");
    }
  };

  const btn = "h-7 px-3 rounded-(--r-ctl) text-[11px] font-semibold pressable";

  return (
    <div className="absolute inset-0 bg-bg flex flex-col">
      <div className="shrink-0 relative overflow-hidden bg-s1" style={{ paddingTop: "var(--sat, 0px)" }}>
        <div className="absolute inset-0 pointer-events-none" style={{ background: "radial-gradient(90% 120% at 100% 0%, var(--p-pc) 0%, transparent 60%)", opacity: 0.32 }} />
        <div className="relative px-3 pt-2 pb-4">
          <button onClick={onBack} aria-label="返回" className="w-10 h-10 rounded-full flex items-center justify-center text-on hover:bg-s3 pressable"><IBack size={20} /></button>
          <div className="px-2 mt-1 flex items-end justify-between">
            <div>
              <div className="flex items-center gap-2">
                <span className="w-9 h-9 rounded-(--r-sm) bg-pc text-on-pc flex items-center justify-center"><IDownload size={20} strokeWidth={1.7} /></span>
                <span className="text-[24px] font-bold tracking-wide text-on">已下载</span>
              </div>
              <div className="text-[11px] text-mut mt-1">离线观看 · 导出 MP4</div>
            </div>
          </div>
        </div>
      </div>

      <div className="flex-1 scroll-y px-3.5 pt-3 pb-8">
        <div className={wide ? "max-w-[720px] mx-auto" : ""}>
          {loading ? (
            <div className="flex justify-center py-12"><div className="w-8 h-8 spinner" /></div>
          ) : items.length ? (
            items.map((m) => (
              <div key={m.task_id} className="w-full flex items-center gap-3 p-2.5 rounded-(--r-md) mb-2 bg-s2 a-rise">
                <div className="relative w-[52px] h-[68px] rounded-lg overflow-hidden bg-s3 shrink-0">
                  <Img src={m.cover || ""} />
                </div>
                <div className="flex-1 min-w-0">
                  <div className="text-[12.5px] font-medium text-on clamp-2 leading-snug">{m.title}</div>
                  <div className="text-[10px] text-mut mt-1">EP {m.ep}{m.quality?.label ? ` · ${m.quality.label}` : ""}</div>
                  <div className="mt-1.5 h-[3px] rounded-full bg-s4 overflow-hidden">
                    <div className="h-full rounded-full bg-primary" style={{ width: `${pctOf(m)}%` }} />
                  </div>
                  <div className="text-[10px] text-mut mt-1 truncate">{statusText(m)}</div>
                  <div className="flex items-center gap-2 mt-2">
                    {m.status === "completed" && (
                      <>
                        <button onClick={() => play(m)} className={`${btn} bg-primary text-on-primary`}>播放</button>
                        <button onClick={() => void exportMp4(m)} className={`${btn} tonal`}>导出</button>
                      </>
                    )}
                    {(m.status === "downloading" || m.status === "queued") && (
                      <button onClick={() => void cancel(m)} className={`${btn} tonal`}>取消</button>
                    )}
                    <button onClick={() => void remove(m)} className={`${btn} text-mut hover:bg-s3`}>删除</button>
                  </div>
                </div>
              </div>
            ))
          ) : (
            <Empty icon={<IDownload size={26} />} title="还没有下载" sub="在播放页点下载" />
          )}
        </div>
      </div>
    </div>
  );
}
