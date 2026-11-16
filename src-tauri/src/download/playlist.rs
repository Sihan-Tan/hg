//! 把远端 HLS 改写成任务目录内的相对路径清单，并选出最高清 variant。

use super::QualityInfo;
use crate::media::{absolutize, hls_attributes, map_uri_attributes};
use serde::Serialize;

#[derive(Debug, Clone)]
pub struct LocalPlan {
    pub key: Option<String>,
    pub segments: Vec<SegmentRef>,
}

#[derive(Debug, Clone)]
pub struct SegmentRef {
    pub url: String,
    pub file_name: String, // seg_0000.ts
}

/// HLS master 中的一路清晰度档位。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VariantInfo {
    pub label: String,
    pub bandwidth: u64,
    pub resolution: Option<String>,
    pub url: String,
}

fn parse_bandwidth(line: &str) -> Option<u64> {
    let (_, attributes) = hls_attributes(line)?;
    for attribute in attributes {
        if let Some((key, value)) = attribute.split_once('=') {
            if key.trim() == "BANDWIDTH" {
                return value.trim().parse().ok();
            }
        }
    }
    None
}

fn parse_resolution(line: &str) -> Option<String> {
    let (_, attributes) = hls_attributes(line)?;
    for attribute in attributes {
        if let Some((key, value)) = attribute.split_once('=') {
            if key.trim() == "RESOLUTION" {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

/// 从 `1920x1080` 等形式生成展示标签（如 `1080p`）。
fn label_from_resolution(resolution: &str) -> String {
    if let Some((_w, h)) = resolution.split_once('x') {
        if let Ok(height) = h.trim().parse::<u32>() {
            return format!("{height}p");
        }
    }
    "高清".to_string()
}

fn variant_label(bandwidth: u64, resolution: Option<&str>) -> String {
    match resolution {
        Some(r) => label_from_resolution(r),
        None => format!("{}k", bandwidth / 1000),
    }
}

/// 解析 master 或 media 播放列表中的全部 variant；纯 media 时返回单条「原画」。
pub fn list_variants(base: &str, text: &str) -> Vec<VariantInfo> {
    let lines: Vec<&str> = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .collect();
    let has_stream_inf = lines
        .iter()
        .any(|line| line.starts_with("#EXT-X-STREAM-INF"));
    if !has_stream_inf {
        return vec![VariantInfo {
            label: "原画".to_string(),
            bandwidth: 0,
            resolution: None,
            url: base.to_string(),
        }];
    }

    let mut variants = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.starts_with("#EXT-X-STREAM-INF") {
            let bw = parse_bandwidth(line).unwrap_or(0);
            let resolution = parse_resolution(line);
            i += 1;
            if i < lines.len() {
                let uri_line = lines[i];
                if !uri_line.is_empty() && !uri_line.starts_with('#') {
                    let label = variant_label(bw, resolution.as_deref());
                    variants.push(VariantInfo {
                        label,
                        bandwidth: bw,
                        resolution,
                        url: absolutize(base, uri_line),
                    });
                }
            }
        }
        i += 1;
    }
    variants
}

/// 按带宽或分辨率选择档位；带宽未命中时降级为最高带宽。
pub fn pick_variant<'a>(
    variants: &'a [VariantInfo],
    bandwidth: Option<u64>,
    resolution: Option<&str>,
) -> Option<&'a VariantInfo> {
    if variants.is_empty() {
        return None;
    }
    if let Some(bw) = bandwidth {
        if let Some(v) = variants.iter().find(|v| v.bandwidth == bw) {
            return Some(v);
        }
        return variants.iter().max_by_key(|v| v.bandwidth);
    }
    if let Some(res) = resolution {
        if let Some(v) = variants.iter().find(|v| v.resolution.as_deref() == Some(res)) {
            return Some(v);
        }
        return variants.iter().max_by_key(|v| v.bandwidth);
    }
    variants.iter().max_by_key(|v| v.bandwidth)
}

/// 若文本是 master，返回带宽最高的 media playlist 绝对 URL；否则 `None`。
#[allow(dead_code)]
pub fn select_media_playlist_url(base: &str, text: &str) -> Option<String> {
    let variants = list_variants(base, text);
    if variants.len() == 1 && variants[0].label == "原画" {
        return None;
    }
    pick_variant(&variants, None, None).map(|v| v.url.clone())
}

/// 文本是否为 HLS master（含 `#EXT-X-STREAM-INF`）。
pub fn is_master_playlist(text: &str) -> bool {
    text.trim_start_matches('\u{feff}')
        .lines()
        .any(|line| line.trim().starts_with("#EXT-X-STREAM-INF"))
}

/// 档位选择结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantChoice {
    /// 需要二次拉取的子清单 URL；输入本身是 media playlist 时为 `None`。
    pub media_url: Option<String>,
    /// 需要写回 manifest 的实际清晰度（目标档位不可用而降级，或未指定目标时选定了档位）。
    pub actual: Option<QualityInfo>,
}

impl From<&VariantInfo> for QualityInfo {
    fn from(v: &VariantInfo) -> Self {
        QualityInfo {
            label: v.label.clone(),
            bandwidth: v.bandwidth,
            resolution: v.resolution.clone(),
        }
    }
}

/// 按目标清晰度从播放列表中选档。
///
/// - master：按 `quality` 带宽匹配，未命中降级为最高带宽；`actual` 在与目标不一致（含未指定目标）时给出。
/// - media：`media_url` 为 `None`；若指定了目标清晰度则降级为「原画」并写回。
///
/// @param base 播放列表自身的绝对 URL
/// @param text 播放列表文本
/// @param quality manifest 中记录的目标清晰度
pub fn choose_variant(base: &str, text: &str, quality: Option<&QualityInfo>) -> VariantChoice {
    let variants = list_variants(base, text);
    if !is_master_playlist(text) {
        let actual = quality
            .is_some()
            .then(|| variants.first().map(QualityInfo::from))
            .flatten();
        return VariantChoice {
            media_url: None,
            actual,
        };
    }
    let picked = pick_variant(
        &variants,
        quality.map(|q| q.bandwidth),
        quality.and_then(|q| q.resolution.as_deref()),
    );
    match picked {
        Some(v) => {
            let actual = QualityInfo::from(v);
            VariantChoice {
                media_url: Some(v.url.clone()),
                actual: (quality != Some(&actual)).then_some(actual),
            }
        }
        None => VariantChoice {
            media_url: None,
            actual: None,
        },
    }
}

/// 将 media playlist 改为相对 key/分片文件名，并返回下载计划。
pub fn rewrite_for_local(base: &str, text: &str) -> Result<(String, LocalPlan), String> {
    let text = text.trim_start_matches('\u{feff}');
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("#EXT-X-STREAM-INF") {
            return Err("master 播放列表需先经 select_media_playlist_url 选定子清单".into());
        }
    }

    let mut plan = LocalPlan {
        key: None,
        segments: Vec::new(),
    };
    let mut out = String::with_capacity(text.len());
    let mut seg_idx = 0usize;

    for raw in text.lines() {
        let line = raw.trim_end();
        if line.is_empty() {
            out.push('\n');
            continue;
        }
        if line.starts_with('#') {
            if line.starts_with("#EXT-X-KEY") && line.contains("URI=\"") {
                let mut key_url = None;
                let rewritten = map_uri_attributes(line, |uri| {
                    key_url = Some(absolutize(base, uri));
                    "key.bin".to_string()
                });
                plan.key = key_url;
                out.push_str(&rewritten);
            } else {
                out.push_str(line);
            }
        } else {
            let url = absolutize(base, line.trim());
            let file_name = format!("seg_{:04}.ts", seg_idx);
            plan.segments.push(SegmentRef {
                url,
                file_name: file_name.clone(),
            });
            out.push_str(&file_name);
            seg_idx += 1;
        }
        out.push('\n');
    }

    if out.contains("https://") || out.contains("http://") {
        return Err("改写后的播放列表不得残留绝对 URL".into());
    }

    Ok((out, plan))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrite_media_playlist_uses_relative_segments_and_key() {
        let remote = "https://cdn.example/v/list.m3u8?auth_key=1";
        let text = "\
#EXTM3U
#EXT-X-KEY:METHOD=AES-128,URI=\"https://cdn.example/v/key.bin?auth_key=1\",IV=0x1
#EXTINF:4,
https://cdn.example/v/a.ts?auth_key=1
#EXTINF:4,
seg-b.ts?auth_key=1
";
        let (out, plan) = rewrite_for_local(remote, text).expect("ok");
        assert!(out.contains("URI=\"key.bin\""));
        assert!(out.contains("seg_0000.ts"));
        assert!(out.contains("seg_0001.ts"));
        assert!(!out.contains("https://"));
        assert_eq!(plan.key.as_deref(), Some("https://cdn.example/v/key.bin?auth_key=1"));
        assert_eq!(plan.segments.len(), 2);
        assert_eq!(plan.segments[0].file_name, "seg_0000.ts");
        assert!(plan.segments[1].url.contains("seg-b.ts"));
    }

    #[test]
    fn pick_highest_bandwidth_variant_from_master() {
        let remote = "https://cdn.example/master.m3u8";
        let text = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360
low.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1920x1080
hi.m3u8
";
        let url = select_media_playlist_url(remote, text).expect("variant");
        assert_eq!(url, "https://cdn.example/hi.m3u8");
    }

    #[test]
    fn media_playlist_without_stream_inf_returns_none_for_select() {
        let text = "#EXTM3U\n#EXTINF:1,\na.ts\n";
        assert!(select_media_playlist_url("https://cdn.example/a.m3u8", text).is_none());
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
        let variants = list_variants(
            "https://cdn.example/m.m3u8",
            "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360
a.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1920x1080
b.m3u8
",
        );
        let hit = pick_variant(&variants, Some(800_000), None).unwrap();
        assert_eq!(hit.bandwidth, 800_000);
        let miss = pick_variant(&variants, Some(1), None).unwrap();
        assert_eq!(miss.bandwidth, 3_000_000);
    }

    const MASTER: &str = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360
low.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1920x1080
hi.m3u8
";

    fn q(label: &str, bandwidth: u64, resolution: Option<&str>) -> QualityInfo {
        QualityInfo {
            label: label.into(),
            bandwidth,
            resolution: resolution.map(str::to_string),
        }
    }

    #[test]
    fn choose_variant_hits_requested_quality_without_write_back() {
        let want = q("360p", 800_000, Some("640x360"));
        let c = choose_variant("https://cdn.example/m.m3u8", MASTER, Some(&want));
        assert_eq!(c.media_url.as_deref(), Some("https://cdn.example/low.m3u8"));
        assert!(c.actual.is_none());
    }

    #[test]
    fn choose_variant_degrades_to_highest_and_reports_actual() {
        let want = q("720p", 1_500_000, Some("1280x720"));
        let c = choose_variant("https://cdn.example/m.m3u8", MASTER, Some(&want));
        assert_eq!(c.media_url.as_deref(), Some("https://cdn.example/hi.m3u8"));
        assert_eq!(c.actual, Some(q("1080p", 3_000_000, Some("1920x1080"))));
    }

    #[test]
    fn choose_variant_without_target_picks_highest() {
        let c = choose_variant("https://cdn.example/m.m3u8", MASTER, None);
        assert_eq!(c.media_url.as_deref(), Some("https://cdn.example/hi.m3u8"));
        assert_eq!(c.actual.map(|a| a.label), Some("1080p".to_string()));
    }

    #[test]
    fn choose_variant_media_playlist_has_no_sub_url() {
        let text = "#EXTM3U\n#EXTINF:1,\nx.ts\n";
        let none = choose_variant("https://cdn.example/a.m3u8", text, None);
        assert_eq!(none, VariantChoice { media_url: None, actual: None });
        let want = q("720p", 1_500_000, None);
        let degraded = choose_variant("https://cdn.example/a.m3u8", text, Some(&want));
        assert!(degraded.media_url.is_none());
        assert_eq!(degraded.actual.map(|a| a.label), Some("原画".to_string()));
    }

    #[test]
    fn list_variants_media_playlist_is_single_original() {
        let v = list_variants("https://cdn.example/a.m3u8", "#EXTM3U\n#EXTINF:1,\nx.ts\n");
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].label, "原画");
        assert_eq!(v[0].url, "https://cdn.example/a.m3u8");
    }
}