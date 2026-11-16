//! 把远端 HLS 改写成任务目录内的相对路径清单，并选出最高清 variant。

use crate::media::{absolutize, map_uri_attributes, hls_attributes};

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

/// 若文本是 master，返回带宽最高的 media playlist 绝对 URL；否则 `None`。
pub fn select_media_playlist_url(base: &str, text: &str) -> Option<String> {
    let lines: Vec<&str> = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .collect();
    let has_stream_inf = lines
        .iter()
        .any(|line| line.starts_with("#EXT-X-STREAM-INF"));
    if !has_stream_inf {
        return None;
    }

    let mut best_bw = 0u64;
    let mut best_uri: Option<String> = None;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.starts_with("#EXT-X-STREAM-INF") {
            let bw = parse_bandwidth(line).unwrap_or(0);
            i += 1;
            if i < lines.len() {
                let uri_line = lines[i];
                if !uri_line.is_empty() && !uri_line.starts_with('#') {
                    if bw >= best_bw {
                        best_bw = bw;
                        best_uri = Some(absolutize(base, uri_line));
                    }
                }
            }
        }
        i += 1;
    }
    best_uri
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
}