import { useEffect, useMemo, useRef, useState } from "react";
import { api, fmt, cover as imageCover } from "../api";
import { handleArticleClick, sanitizeHtml } from "../html";
import type { Comment, CommentPage, Episode } from "../types";
import { useStore } from "../store";
import { Avatar, Empty } from "./ui";
import { ICheck, IClose, IHeart, ISendF } from "../icons";
import type { QualityInfo } from "../downloads";

/* ================= 选集 ================= */
/**
 * 选集面板。`downloadable` 时每集带复选框，底部出现清晰度选择与「下载所选」。
 */
export function EpisodesPanel({
  videoId, episodes, current, onPick, onClose, bare = false,
  downloadable = false, qualities = [], completedEps, onDownloadSelected,
}: {
  videoId: number; episodes: Episode[]; current: number; onPick: (ep: number) => void; onClose: () => void;
  /** 嵌在双栏抽屉里时，隐藏自带的标题栏与底注 */
  bare?: boolean;
  /** 是否开启多选下载（仅桌面 + 视频） */
  downloadable?: boolean;
  /** 可选清晰度（按带宽从高到低），默认选中第一项（最高） */
  qualities?: QualityInfo[];
  /** 已下载完成的集数，用于展示标记 */
  completedEps?: Set<number> | number[];
  /** 点击「下载所选」；无可用档位时 quality 为 null */
  onDownloadSelected?: (eps: number[], quality: QualityInfo | null) => void;
}) {
  const [asc, setAsc] = useState(true);
  const [selected, setSelected] = useState<Set<number>>(new Set());
  const [qBw, setQBw] = useState<number | null>(null);
  const list = asc ? episodes : [...episodes].reverse();
  const done = useMemo(() => new Set(completedEps ?? []), [completedEps]);
  const quality = qualities.find((q) => q.bandwidth === qBw) ?? qualities[0] ?? null;
  const allSelected = episodes.length > 0 && episodes.every((e) => selected.has(e.ep_num));
  const toggle = (ep: number) => setSelected((s) => {
    const n = new Set(s);
    if (n.has(ep)) n.delete(ep); else n.add(ep);
    return n;
  });
  const toggleAll = () => setSelected(allSelected ? new Set() : new Set(episodes.map((e) => e.ep_num)));
  const submit = () => {
    const eps = episodes.map((e) => e.ep_num).filter((n) => selected.has(n));
    if (!eps.length) return;
    onDownloadSelected?.(eps, quality);
    setSelected(new Set());
  };
  return (
    <div className="flex flex-col h-full">
      {bare ? (
        <div className="shrink-0 flex items-center gap-2 px-4 pb-2">
          <span className="text-[10.5px] text-mut">共 {episodes.length} 集</span>
          <button onClick={() => setAsc((v) => !v)} className="ml-auto text-[11px] text-primary pressable">{asc ? "倒序" : "正序"}</button>
        </div>
      ) : (
        <div className="shrink-0 flex items-center gap-2 px-4 h-12">
          <span className="text-[13.5px] font-bold text-on">选集</span>
          <span className="text-[10.5px] text-mut">共 {episodes.length} 集</span>
          <button onClick={() => setAsc((v) => !v)} className="ml-auto text-[11px] text-primary pressable">{asc ? "倒序" : "正序"}</button>
          <button onClick={onClose} aria-label="关闭" className="w-7 h-7 rounded-full bg-s3 flex items-center justify-center text-mut pressable">
            <IClose size={13} />
          </button>
        </div>
      )}
      <div className="flex-1 scroll-y px-4 pb-4">
        <div className="grid grid-cols-4 gap-2">
          {list.map((e) => (
            <div key={e.ep_num} className="relative">
              <button onClick={() => onPick(e.ep_num)}
                className={`w-full h-10 rounded-(--r-sm) text-[12px] font-semibold pressable ${e.ep_num === current ? "bg-primary text-on-primary" : "bg-s3 text-on/80"}`}>
                {e.ep_num}
              </button>
              {downloadable && (
                <input type="checkbox" aria-label={`选择第 ${e.ep_num} 集下载`} checked={selected.has(e.ep_num)}
                  onChange={() => toggle(e.ep_num)} onClick={(ev) => ev.stopPropagation()}
                  className="absolute top-1 left-1 w-3.5 h-3.5 cursor-pointer accent-(--p-primary)" />
              )}
              {downloadable && done.has(e.ep_num) && (
                <span className="absolute top-1 right-1 text-amber pointer-events-none" title="已下载"><ICheck size={11} /></span>
              )}
            </div>
          ))}
        </div>
        {!episodes.length && <div className="text-center text-[11.5px] text-dim py-8">暂无剧集</div>}
      </div>
      {downloadable && (
        <div className="shrink-0 flex items-center gap-2 px-4 py-2.5 bg-s2/60">
          <label className="flex items-center gap-1.5 text-[11.5px] text-mut cursor-pointer">
            <input type="checkbox" checked={allSelected} onChange={toggleAll} className="w-3.5 h-3.5 accent-(--p-primary)" />
            全选
          </label>
          {qualities.length > 0 && (
            <select aria-label="下载清晰度" value={quality?.bandwidth ?? ""} onChange={(ev) => setQBw(Number(ev.target.value))}
              className="ml-auto h-8 rounded-(--r-ctl) bg-s3 text-on text-[11.5px] px-2">
              {qualities.map((q) => <option key={q.bandwidth} value={q.bandwidth}>{q.label}</option>)}
            </select>
          )}
          <button onClick={submit} disabled={!selected.size}
            className={`${qualities.length > 0 ? "" : "ml-auto"} h-8 px-3 rounded-(--r-ctl) text-[12px] font-semibold pressable bg-primary text-on-primary disabled:opacity-40`}>
            下载所选{selected.size ? ` (${selected.size})` : ""}
          </button>
        </div>
      )}
      {!bare && <div className="shrink-0 px-4 py-2.5 text-[10.5px] text-dim bg-s2/60">剧集 ID {videoId} · 点选即切换播放</div>}
    </div>
  );
}

/* ================= 评论 ================= */
export function CommentsPanel({ videoId, ep, total, kind = "video", onClose }: {
  videoId: number; ep: number; total: number; kind?: "video" | "post"; onClose: () => void;
}) {
  const { user, setLoginOpen, toast } = useStore();
  const [items, setItems] = useState<Comment[]>([]);
  const [page, setPage] = useState(0);
  const [pages, setPages] = useState(1);
  const [loading, setLoading] = useState(false);
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);

  const load = async (p: number) => {
    setLoading(true);
    try {
      const res: CommentPage | null = kind === "post"
        ? await api.postComments(videoId, p, 20)
        : await api.comments(videoId, ep, p, 20);
      setItems((prev) => {
        const base = p === 1 ? [] : prev;
        const seen = new Set(base.map((x) => x.id));
        return [...base, ...(res?.items || []).filter((x) => !seen.has(x.id))];
      });
      setPage(p);
      setPages(res?.pagination?.pages || 1);
    } catch {
      if (p === 1) setItems([]);
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => { load(1); /* eslint-disable-next-line */ }, [videoId, ep, kind]);

  const send = async () => {
    const t = text.trim();
    if (!t) return;
    if (!user) { setLoginOpen(true); return; }
    setSending(true);
    try {
      await api.commentSend(videoId, ep, t);
      setText("");
      toast("评论已提交，审核通过后展示", "ok");
      load(1);
    } catch (e) {
      toast((e as Error).message || "评论失败", "info");
    } finally {
      setSending(false);
    }
  };

  return (
    <div className="flex flex-col h-full">
      <div className="shrink-0 flex items-center gap-2 px-4 h-12">
        <span className="text-[13.5px] font-bold text-on">评论</span>
        <span className="text-[10.5px] text-mut">{fmt(total)} · 第 {ep} 集</span>
        <button onClick={onClose} aria-label="关闭" className="ml-auto w-7 h-7 rounded-full bg-s3 flex items-center justify-center text-mut pressable">
          <IClose size={13} />
        </button>
      </div>

      <div className="flex-1 scroll-y px-4">
        {items.length ? items.map((c) => (
          <div key={c.id} className="flex gap-2.5 py-3 border-b border-s3 last:border-0">
            <Avatar size={32} name={c.nickname} hue={(c.user_id * 37) % 360} />
            <div className="flex-1 min-w-0">
              <div className="flex items-center gap-1.5">
                <span className="text-[11.5px] font-semibold text-on/90">{c.nickname}</span>
                <span className="text-[10px] text-dim">{c.time}</span>
              </div>
              <p className="text-[12.5px] text-on/80 mt-1 leading-relaxed whitespace-pre-wrap">{c.text}</p>
              <div className="flex items-center gap-3 mt-1.5 text-[10.5px] text-dim">
                <span className="flex items-center gap-1"><IHeart size={11} />{c.like_count || 0}</span>
                {c.reply_count > 0 && <span>{c.reply_count} 条回复</span>}
              </div>
            </div>
          </div>
        )) : loading ? (
          <div className="flex justify-center py-10"><div className="w-7 h-7 spinner" /></div>
        ) : (
          <Empty icon={<IHeart size={22} />} title="还没有评论" sub="来抢第一个沙发" />
        )}
        {items.length > 0 && (
          <div className="flex justify-center py-4">
            {loading ? <div className="w-5 h-5 spinner" />
              : page < pages ? (
                <button onClick={() => load(page + 1)} className="px-4 h-8 rounded-(--r-ctl) bg-s3 text-[11.5px] text-on/80 pressable">查看更多</button>
              ) : <span className="text-[10.5px] text-dim">— 到底啦 —</span>}
          </div>
        )}
      </div>

      <form className="shrink-0 flex items-center gap-2 px-3 py-2.5 bg-s2/70" onSubmit={(e) => { e.preventDefault(); send(); }}>
        <Avatar size={30} name={user?.nickname || "我"} hue={322} />
        <input ref={inputRef} value={text} onChange={(e) => setText(e.target.value)}
          onFocus={() => { if (!user) setLoginOpen(true); }}
          placeholder={user ? "说点什么…" : "登录后参与评论"}
          className="flex-1 min-w-0 h-9 rounded-(--r-ctl) bg-s4 px-3.5 text-[12.5px] text-on placeholder-dim outline-none focus:bg-s3" />
        <button type="submit" disabled={!text.trim() || sending}
          className={`w-9 h-9 rounded-full flex items-center justify-center pressable ${text.trim() ? "brand-grad glow-neon" : "bg-s3 text-dim"}`}>
          {sending ? <span className="w-4 h-4 spinner" /> : <ISendF size={16} />}
        </button>
      </form>
    </div>
  );
}
/* ================= 图文正文（吃瓜） ================= */
export function ArticlePanel({ title, html, cover, hot, onClose }: {
  title: string; html: string; cover?: string; hot?: number; onClose: () => void;
}) {
  const { toast, strictSecurity } = useStore();
  const safeHtml = useMemo(() => sanitizeHtml(html), [html, strictSecurity]);
  const openSafeLink = (url: string) => {
    api.openUrl(url).catch(() => {
      navigator.clipboard?.writeText(url).then(() => toast("链接已复制", "ok")).catch(() => {});
    });
  };
  return (
    <div className="flex flex-col h-full">
      <div className="shrink-0 flex items-center gap-2 px-4 h-12">
        <span className="text-[13.5px] font-bold text-on">图文详情</span>
        {hot ? <span className="text-[10.5px] text-mut">{fmt(hot)} 热度</span> : null}
        <button onClick={onClose} aria-label="关闭" className="ml-auto w-7 h-7 rounded-full bg-s3 flex items-center justify-center text-mut pressable">
          <IClose size={13} />
        </button>
      </div>
      <div className="flex-1 scroll-y px-4 pb-6">
        {cover && <img src={imageCover(cover)} alt="" className="w-full rounded-(--r-md) mb-3 object-cover" />}
        <h2 className="text-[16px] font-bold text-on leading-snug">{title}</h2>
        <div className="article-body mt-3" onClick={(e) => handleArticleClick(e, openSafeLink)} dangerouslySetInnerHTML={{ __html: safeHtml }} />
        {!safeHtml && <p className="text-[12px] text-dim mt-4">这篇内容没有正文，可能只有图片或视频。</p>}
      </div>
    </div>
  );
}
