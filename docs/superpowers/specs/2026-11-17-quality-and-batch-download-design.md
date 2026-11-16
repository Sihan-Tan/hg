# 播放/下载清晰度选择与多选集下载（单线队列）设计

日期：2026-11-17  
状态：已对齐需求，待实现计划

## 目标

1. **播放与下载**均可选择 HLS master 中的分辨率/带宽档（清晰度）。
2. 在现有**选集面板**中多选剧集，统一清晰度后批量加入下载。
3. 下载仍为**单线**：同时最多一个 `downloading`，其余 `queued` 串行。

## 非目标

- `streams.main` / `hevc` 编码切换
- 多任务并行下载
- 全局默认清晰度设置页
- 为 Failed/Cancelled 任务自动复用旧目录（沿用一期 MVP）
- 扩展移动端下载能力（若一期未开放下载入口，批量下载仍跟桌面下载能力走；播放清晰度可在有控制条处提供）

## 背景（一期现状）

- 下载固定：`video_url`（main）→ 若为 master 则选 **BANDWIDTH 最大** 的 media playlist。
- 同时仅允许一个活跃下载；第二任务直接拒绝。
- 播放不暴露清晰度菜单。

## 方案选型

采用：**控制条选清晰度 + 选集多选下载 + 轻量单线队列**。

不采用「仅下载可选清晰度」或「独立下载向导页」（与已确认的交互不符）。

## 架构

在现有 `download` 模块与播放取流路径上扩展：

```
api_play → video_url (main)
        → 解析 master variants（label / bandwidth / resolution / url）
              ├─ 播放：控制条菜单选档 → 重载 VideoSurface
              └─ 下载：manifest.quality → worker 按档匹配（失败则降级最高）

EpisodesPanel 多选 → download_enqueue(episodes[], quality)
        → 任务 queued → pump → downloading（单 active）→ 完成后再 pump
```

### 清晰度模型

- 输入：play 接口的 `video_url`（规范化后的 main）。
- 拉 playlist；若含 `#EXT-X-STREAM-INF`，解析每档：
  - `bandwidth`（必选比较键）
  - `resolution`（若有，用于展示，如 `1920x1080` → `1080p`）
  - `url`（绝对化后的 media playlist）
  - `label`：优先分辨率高度（`1080p`），否则用带宽友好文案
- 若已是 media playlist：单一档「原画」。
- 播放与下载共用同一解析；可对同一 play URL 短缓存档位列表。

### 队列模型

- `DownloadStatus` 增加 `queued`。
- 内存：一个 `active` task_id；磁盘上可有多个 `queued`。
- `pump`：无 active 时，按 `created_at`（或显式队列序）取最早 `queued` → `downloading` → spawn worker。
- Worker 终态（completed / failed / cancelled）后 `release` + `pump`。

## 界面与交互

### 播放控制条

- 倍速旁增加清晰度按钮（展示当前档，如 `1080p`）。
- 菜单列出可用档；点选后用该 media URL 重载播放，尽量保留进度。
- 仅一档或无 master：不显示菜单，或灰显「原画」。
- 当前档仅会话内记忆（本片/本集），不进设置页。

### 控制条下载（当前集）

- 一键下载当前集；默认清晰度 = 当前播放档，若无则最高档。

### 选集面板

- 支持多选勾选。
- 已 `completed`（同集；清晰度策略见数据流）可标记「已下载」，入队时跳过。
- 底部：已选 N 集 | 清晰度下拉（默认最高）|「下载所选」。
- 入队后 toast：「已加入下载队列（N 集）」；可提示前往「已下载」。

### 已下载页

- 展示 `queued` / `downloading` / 终态；显示清晰度标签。
- 排队中可取消出队；下载中取消保持现有语义。

## 数据流

### 解析档位

1. `api_play` → `video_url`。
2. 拉并解析 variants（或单档原画）。
3. 结果供播放菜单与下载选择器使用。

### 播放切换

4. 用户选档 → 前端设置对应 media URL（经现有本地代理）→ `VideoSurface` 重载并尽量 seek 回原进度。

### 入队

5. 命令大致为 `download_enqueue({ video_id, episodes: u32[], quality, title/cover 元数据 })`（命名以实现为准；前端用 camelCase）。
6. 对每一集：
   - 已存在同 `video_id`+`ep` 且 `completed`（建议：同清晰度或任意已完成——**实现定为：同 video_id+ep 且 completed 即跳过**，避免重复占盘）→ 跳过；
   - 已 `queued`/`downloading` 同集 → 跳过；
   - 否则创建任务：`status=queued`，写入 `quality`（label + bandwidth，可选 resolution）。
7. 调用 `pump`：若无 active，启动队首。

### Worker

8. 取流后按 `manifest.quality.bandwidth`（及 resolution）匹配 variant；匹配失败 → 降级最高档，并在 manifest 记录实际档 / 可选 warning。
9. 其余落盘、进度、取消、导出行为与一期一致。

## Manifest 扩展

在现有 `DownloadManifest` 上增加例如：

```json
"quality": {
  "label": "1080p",
  "bandwidth": 3000000,
  "resolution": "1920x1080"
}
```

`status` 增加 `queued`。旧任务无 `quality` 时列表显示「未知」或「最高」。

## 错误处理

| 场景 | 行为 |
|------|------|
| 档位解析失败 | 播放保持现有自动；下载默认最高并 toast |
| 批量部分已下载/已在队 | 跳过；toast 汇总入队 N、跳过 M |
| 取消排队任务 | 出队（删目录或标 cancelled） |
| 取消下载中 | 现有 cancelled 语义 + pump 下一任务 |
| 清晰度匹配失败 | 降级最高档继续；列表显示实际档 |
| 网络/严格模式拒绝 | 与在线一致 |

## 安全

- Variant URL 与分片仍走 `network_policy` / `fetch_bytes`。
- `/dl` 路径规则不变。
- 不把未校验的远端 URL 交给 ffmpeg。

## 测试要点

- Variant 解析与 label 生成（夹具 master）。
- 按 bandwidth 匹配 / 匹配失败降级。
- 入队跳过已完成与已在队；pump 串行。
- 取消 queued 不影响 active；active 结束后启动下一 queued。
- 前端：清晰度菜单切换；选集多选入队（可 mock 命令）。

## 成功标准

1. 播放控制条可选 HLS 清晰度并切换成功（有 master 时）。
2. 选集可多选并以统一清晰度入队。
3. 任意时刻最多一个 downloading；队列自动串行。
4. 已下载页可见排队状态与清晰度。
5. 一期离线播 / 导出行为不回退。
