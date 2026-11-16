# 清晰度选择与多选集单线下载 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 播放控制条可选 HLS 清晰度；选集面板可多选并以统一清晰度入队；下载改为单线队列（queued → downloading）。

**Architecture:** 扩展 `download/playlist.rs` 解析全部 variant；`DownloadManifest` 增加 `queued` 与 `quality`；`download_enqueue` + `pump` 串行调度；worker 按 bandwidth 匹配档位（失败降级最高）；前端控制条清晰度菜单 + `EpisodesPanel` 多选下载栏。

**Tech Stack:** Tauri 2、Rust、React、hls.js（现有）

**Spec:** `docs/superpowers/specs/2026-11-17-quality-and-batch-download-design.md`

---

## File map

| 路径 | 职责 |
|------|------|
| `src-tauri/src/download/playlist.rs` | `list_variants` / `pick_variant` / label；保留 `select_media_playlist_url` 作最高档快捷方式 |
| `src-tauri/src/download/store.rs` | `Queued`、`QualityInfo`、旧 manifest 兼容 |
| `src-tauri/src/download/mod.rs` | `download_enqueue`、`pump`、取消 queued；调整 start |
| `src-tauri/src/download/worker.rs` | 按 quality 选档 |
| `src-tauri/src/lib.rs` | 注册新命令（若有 `download_list_qualities`） |
| `src/downloads.ts` | 类型、`enqueue`、qualities API |
| `src/hlsVariants.ts`（新建）或放 `downloads.ts` | 前端也可用 Rust 命令拿档位；优先 Rust 解析避免双份逻辑 |
| `src/components/PlayerControls.tsx` | 清晰度菜单 |
| `src/components/Feed.tsx` | 档位加载、切换 src、当前档、下载默认档 |
| `src/components/Panels.tsx` | `EpisodesPanel` 多选 + 下载栏 |
| `src/pages/Downloads.tsx` | queued 展示、清晰度标签 |
| `docs/security.md` | 一句补充（若有行为变化） |

---

### Task 1: Variant 列表与按清晰度选择

**Files:**
- Modify: `src-tauri/src/download/playlist.rs`
- Test: same file `#[cfg(test)]`

- [ ] **Step 1: 写失败测试**

```rust
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantInfo {
    pub label: String,
    pub bandwidth: u64,
    pub resolution: Option<String>, // "1920x1080"
    pub url: String,
}

#[test]
fn list_variants_parses_master_and_labels_height() {
    let base = "https://cdn.example/master.m3u8";
    let text = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360
low.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1920x1080
hi.m3u8
";
    let v = list_variants(base, text);
    assert_eq!(v.len(), 2);
    assert_eq!(v[1].label, "1080p");
    assert_eq!(v[1].bandwidth, 3_000_000);
    assert_eq!(v[1].url, "https://cdn.example/hi.m3u8");
}

#[test]
fn pick_variant_by_bandwidth_falls_back_to_highest() {
    let variants = list_variants("https://cdn.example/m.m3u8", "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360
a.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1920x1080
b.m3u8
");
    let hit = pick_variant(&variants, Some(800_000), None).unwrap();
    assert_eq!(hit.bandwidth, 800_000);
    let miss = pick_variant(&variants, Some(1), None).unwrap();
    assert_eq!(miss.bandwidth, 3_000_000);
}

#[test]
fn list_variants_media_playlist_is_single_original() {
    let v = list_variants("https://cdn.example/a.m3u8", "#EXTM3U\n#EXTINF:1,\nx.ts\n");
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].label, "原画");
    assert_eq!(v[0].url, "https://cdn.example/a.m3u8");
}
```

- [ ] **Step 2: 运行确认失败**

`cargo test --locked --manifest-path src-tauri/Cargo.toml --lib download::playlist -- --nocapture`

- [ ] **Step 3: 实现**

- `list_variants(base, text) -> Vec<VariantInfo>`：有 STREAM-INF 则解析；否则单元素原画（url=base）。
- `label_from_resolution("1920x1080") -> "1080p"`；无 resolution 时用 `format!("{}k", bandwidth/1000)` 或 `高清`。
- `pick_variant(variants, bandwidth: Option<u64>, resolution: Option<&str>)`：先精确 bandwidth，再 resolution，再最高 bandwidth。
- 重构 `select_media_playlist_url` 为调用 `list_variants` 后取最高，保持旧测试通过。

- [ ] **Step 4: 测试通过**
- [ ] **Step 5: Commit**

```powershell
git add src-tauri/src/download/playlist.rs
git commit -m @"
feat(download): 解析 HLS 清晰度列表并按带宽选择

"@
```

---

### Task 2: Manifest 增加 Queued 与 QualityInfo

**Files:**
- Modify: `src-tauri/src/download/store.rs`
- Update any tests constructing `DownloadManifest`

- [ ] **Step 1: 测试**

```rust
#[test]
fn manifest_deserializes_without_quality_as_none() {
    let raw = r#"{"task_id":"t1","video_id":1,"ep":1,"title":"x","cover":null,"status":"completed","error":null,"total_segments":0,"done_segments":0,"bytes_downloaded":0,"created_at":1,"updated_at":1}"#;
    let m: DownloadManifest = serde_json::from_str(raw).unwrap();
    assert!(m.quality.is_none());
    assert_eq!(m.status, DownloadStatus::Completed);
}

#[test]
fn queued_status_roundtrips() {
    let m = DownloadManifest { /* … status: Queued, quality: Some(...) */ };
    let t = serde_json::to_string(&m).unwrap();
    let back: DownloadManifest = serde_json::from_str(&t).unwrap();
    assert_eq!(back.status, DownloadStatus::Queued);
}
```

- [ ] **Step 2: 实现**

```rust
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

// DownloadManifest 增加:
#[serde(default, skip_serializing_if = "Option::is_none")]
pub quality: Option<QualityInfo>,
```

所有构造 `DownloadManifest` 的位点补上 `quality: None` 或实际值。

- [ ] **Step 3: `cargo test --lib download` 通过**
- [ ] **Step 4: Commit**

```powershell
git add src-tauri/src/download
git commit -m @"
feat(download): manifest 支持排队状态与清晰度字段

"@
```

---

### Task 3: enqueue + pump 单线队列

**Files:**
- Modify: `src-tauri/src/download/mod.rs`
- Modify: `src-tauri/src/lib.rs`（注册命令）

- [ ] **Step 1: 测试**

```rust
#[test]
fn pump_starts_oldest_queued_when_idle() {
    // temp root; write two manifests Queued with created_at 1 then 2;
    // state.new_for_test; pump_next_for_test that only flips status+returns task_id without spawning
    // assert first is Downloading or returned id is older
}
```

（若完整 spawn 难测，抽出 `fn next_queued(root) -> Option<DownloadManifest>` 与 `fn mark_downloading` 做纯测。）

- [ ] **Step 2: 实现行为**

```rust
#[derive(Serialize)]
pub struct EnqueueReport {
    pub enqueued: Vec<String>, // task_ids
    pub skipped: u32,
}

#[tauri::command]
pub async fn download_enqueue(
    app: AppHandle,
    state: State<'_, DownloadState>,
    api: State<'_, Api>,
    video_id: i64,
    episodes: Vec<u32>,
    title: String,
    cover: Option<String>,
    quality: Option<QualityInfo>,
) -> Result<EnqueueReport, String> {
    // for each ep:
    //   if completed | queued | downloading for same video_id+ep -> skipped++
    //   else create task_id, manifest status=Queued, quality=quality.clone()
    // pump(&app, &state, &api).await?;
    // Ok(report)
}

pub(crate) fn pump(app: &AppHandle, state: &DownloadState, api: &Api) {
    // if active.is_some() return
    // find oldest Queued by created_at
    // acquire + set Downloading + spawn worker::run
}

// download_start: 改为构造 quality=None 或传入的单集 enqueue；或保留并内部调 enqueue(vec![ep])
// download_cancel: if Queued -> cancel/delete without worker; if active -> existing
// worker release 之后调用 pump
```

删除/改写 `BUSY_MSG` 直接拒绝新人队的路径：入队永远允许（同集去重）；仅 `acquire` 保证单 active。

崩溃恢复：磁盘 `Downloading` 无内存 active 时，同集续传逻辑保留；`pump` 在 idle 时继续消化 `Queued`。

- [ ] **Step 3: 测试 + check**
- [ ] **Step 4: Commit**

```powershell
git add src-tauri/src/download src-tauri/src/lib.rs
git commit -m @"
feat(download): 批量入队与单线 pump 调度

"@
```

---

### Task 4: Worker 按 quality 选档 + 列出清晰度命令

**Files:**
- Modify: `src-tauri/src/download/worker.rs`
- Modify: `src-tauri/src/download/mod.rs` 或 `export` — 增加 `download_qualities`

- [ ] **Step 1: Worker**

在拉到 master/media 文本后：

```rust
let variants = list_variants(&video_url, &text);
let chosen = match &manifest.quality {
    Some(q) => pick_variant(&variants, Some(q.bandwidth), q.resolution.as_deref()),
    None => pick_variant(&variants, None, None), // highest
};
// 若 chosen.url 需要再 fetch media（当 text 是 master），再 rewrite_for_local
// 写回 manifest.quality = Some(QualityInfo from chosen) 若发生降级
```

- [ ] **Step 2: 命令 `download_qualities`**

```rust
#[tauri::command]
pub async fn download_qualities(
    api: State<'_, Api>,
    video_id: i64,
    ep: u32,
) -> Result<Vec<VariantInfo>, String> {
    let info = crate::api::fetch_play_info(&api, video_id, ep).await?;
    let url = /* video_url */;
    let (_, bytes) = crate::net::fetch_bytes(&url).await?;
    let text = std::str::from_utf8(&bytes).map_err(...)?;
    Ok(list_variants(&url, text))
}
```

`VariantInfo` 需 `Serialize`。注册到 `lib.rs`。

- [ ] **Step 3: 单测 pick 路径；`cargo test --lib download`**
- [ ] **Step 4: Commit**

```powershell
git add src-tauri/src/download src-tauri/src/lib.rs
git commit -m @"
feat(download): worker 按清晰度选档并提供档位查询

"@
```

---

### Task 5: 前端 downloads API 扩展

**Files:**
- Modify: `src/downloads.ts`

- [ ] **Step 1: 类型与 API**

```typescript
export type QualityInfo = {
  label: string;
  bandwidth: number;
  resolution?: string | null;
};

export type DownloadStatus =
  | "queued"
  | "downloading"
  | "completed"
  | "failed"
  | "cancelled";

// DownloadManifest 增加 quality?: QualityInfo | null

export const downloadsApi = {
  // existing…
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
  qualities: (videoId: number, ep: number) =>
    invoke<QualityInfo & { url?: string }[]>("download_qualities", { videoId, ep }),
};
```

（`VariantInfo` 含 `url` 字段时前端类型一并声明；播放切换需要 url。）

若 Rust `VariantInfo` 含 `url`，播放用该 url 经 `playlist(url)` 重载。

- [ ] **Step 2: `pnpm exec tsc --noEmit`**
- [ ] **Step 3: Commit**

```powershell
git add src/downloads.ts
git commit -m @"
feat(download): 前端 enqueue 与清晰度 API

"@
```

---

### Task 6: 播放控制条清晰度菜单

**Files:**
- Modify: `src/components/PlayerControls.tsx`
- Modify: `src/components/Feed.tsx`

- [ ] **Step 1: PlayerControls**

增加 props：

```tsx
qualities?: { label: string; bandwidth: number }[];
qualityLabel?: string;
onQuality?: (bandwidth: number) => void;
```

在倍速旁渲染菜单（复用 speed 菜单样式）。无 `qualities` 或 length<=1 时不渲染。

- [ ] **Step 2: Feed**

- 在拿到 `video_url` 后（非离线）调用 `downloadsApi.qualities(curId, curEp)`（或专用名）缓存档位。
- 状态：`selectedBandwidth` / `qualityLabel`；默认最高 bandwidth。
- `onQuality`：用对应 variant `url` 经 `playlist()` 写入 `playUrls[playKey]`（可先清该 key 再设），尽量 `videoRef.seek` 恢复时间。
- 下载当前集：`enqueue([curEp], quality)` 替代仅 `start`（或 start 内部已走 enqueue）。

- [ ] **Step 3: tsc**
- [ ] **Step 4: Commit**

```powershell
git add src/components/PlayerControls.tsx src/components/Feed.tsx
git commit -m @"
feat(play): 控制条清晰度选择

"@
```

---

### Task 7: 选集多选下载栏

**Files:**
- Modify: `src/components/Panels.tsx`（`EpisodesPanel`）
- Modify: `src/components/Feed.tsx`（传入 qualities / enqueue / toast）

- [ ] **Step 1: EpisodesPanel API**

```tsx
export function EpisodesPanel({
  …,
  downloadable?: boolean,
  qualities?: QualityInfo[],
  completedEps?: Set<number>, // or number[]
  onDownloadSelected?: (eps: number[], quality: QualityInfo) => void,
})
```

- 多选 checkbox；「全选」「下载所选」。
- 清晰度 `<select>` 默认最高。
- `completedEps` 显示已下载标记；选中已完成集时入队由后端 skip。

- [ ] **Step 2: Feed 接线**

`onDownloadSelected` → `downloadsApi.enqueue(...)` → toast 入队/跳过数量；`push({ kind: "downloads" })` 可选。

仅桌面 + `kind===\"video\"` 时 `downloadable`。

- [ ] **Step 3: tsc**
- [ ] **Step 4: Commit**

```powershell
git add src/components/Panels.tsx src/components/Feed.tsx
git commit -m @"
feat(download): 选集多选批量入队

"@
```

---

### Task 8: 已下载页排队与清晰度展示

**Files:**
- Modify: `src/pages/Downloads.tsx`

- [ ] **Step 1:** 状态文案增加「排队中」；展示 `quality.label`；queued 显示取消（调用 cancel/delete）。
- [ ] **Step 2: tsc**
- [ ] **Step 3: Commit**

```powershell
git add src/pages/Downloads.tsx
git commit -m @"
feat(download): 列表展示排队与清晰度

"@
```

---

### Task 9: 文档与回归

**Files:**
- Modify: `docs/superpowers/specs/2026-11-17-quality-and-batch-download-design.md` 状态 → 已实现
- Modify: `docs/security.md` 若需一句队列说明（通常不必）

- [ ] **Step 1: 跑**

```powershell
cargo test --locked --manifest-path src-tauri/Cargo.toml --lib
pnpm exec tsc --noEmit
pnpm exec tsc --project tsconfig.tests.json
```

- [ ] **Step 2: Commit docs**
- [ ] **Step 3: 手工清单（PR/完成说明）**

1. 有 master 的片：控制条切换清晰度  
2. 多选 3 集入队：同时仅 1 个 downloading，其余 queued  
3. 取消排队不影响当前下  
4. 离线播/导出仍可用  

---

## Spec coverage

| Spec | Task |
|------|------|
| HLS 清晰度列表 | 1, 4 |
| 播放控制条 | 6 |
| 选集多选统一清晰度 | 7 |
| 单线队列 | 3, 4 |
| manifest quality/queued | 2, 8 |
| 跳过已完成/已在队 | 3 |
| 匹配失败降级 | 1, 4 |
| 不做 hevc/并行/设置页 | 不实现 |

## 实现注意

- 前端 Tauri 参数一律 **camelCase**（`videoId`、`episodes`、`taskId`）。
- `dist/` 需存在才能 `cargo test`（勿提交）。
- Windows 提交用 PowerShell here-string，不用 bash HEREDOC。
