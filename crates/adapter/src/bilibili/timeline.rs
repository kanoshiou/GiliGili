use http::HeaderValue;
use std::{num::NonZeroU64, sync::Arc};

use app_core::timeline::{Chapter, Heatmap, SpriteGrid, Storyboard, Timeline};
use serde::Deserialize;
use serde_json::Value;
use url::Url;

use super::{Api, RequestError, SITE, cache::Kind, http_error, https_url, links::Bvid};
use crate::bilibili::network::{HttpError, ResponseRead};

impl Timeline for Api {
    fn video_heat(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        aid: NonZeroU64,
    ) -> Result<Option<Heatmap>, RequestError> {
        let map_error = |error: HttpError| {
            eprintln!("读取哔哩哔哩 PBP 失败（CID {cid}）：{}", error.diagnostic());
            http_error(error)
        };
        let response: WireHeatResponse = self
            .transport
            .get("https://bvc.bilivideo.com/pbp/data")
            .query_pairs([
                ("aid", aid.to_string()),
                ("bvid", bvid.to_string()),
                ("cid", cid.to_string()),
                ("r", "loader".into()),
            ])
            .header("Origin", "https://www.bilibili.com")
            .header("Referer", format!("{SITE}video/{bvid}/"))
            .call()
            .map_err(&map_error)?
            .read_json_limited(256 * 1024)
            .map_err(&map_error)?;
        response.into_heatmap().map_err(map_error)
    }

    fn video_chapters(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<Chapter>, RequestError> {
        let data: Value = self.get(
            "/x/player/v2",
            &format!("{SITE}video/{bvid}/"),
            &[("bvid", bvid.as_str()), ("cid", &cid.to_string())],
            cookie,
        )?;
        Ok(chapters(&data))
    }

    fn video_storyboard(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Option<Storyboard> {
        let shot: VideoShot = self
            .get(
                "/x/player/videoshot",
                &format!("{SITE}video/{bvid}/"),
                &[("bvid", bvid.as_str()), ("cid", &cid.to_string())],
                cookie,
            )
            .ok()?;
        let source = timeline_asset_url(&shot.pvdata)?;
        let index = self.fetch_asset(source, 128 * 1024, Kind::Network).ok()?;
        shot.into_storyboard(&index)
    }

    fn sprite_image(&self, sheet: &Url) -> Result<Arc<[u8]>, RequestError> {
        self.fetch_asset(sheet.clone(), 8 * 1024 * 1024, Kind::Image)
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WireHeatResponse {
    Modular { modules: Vec<WireHeatModule> },
    Flat(WireHeatData),
}

#[derive(Deserialize)]
struct WireHeatModule {
    name: Option<String>,
    params: Option<Value>,
}

#[derive(Deserialize)]
struct WireHeatParams {
    data: WireHeatData,
}

#[derive(Deserialize)]
struct WireHeatData {
    step_sec: f64,
    events: WireHeatEvents,
}

#[derive(Deserialize)]
struct WireHeatEvents {
    default: Option<Vec<f64>>,
}

impl WireHeatResponse {
    fn into_heatmap(self) -> Result<Option<Heatmap>, HttpError> {
        let data = match self {
            Self::Modular { modules } => {
                let allow_unnamed = modules.len() == 1;
                let Some(module) = modules.into_iter().find(|module| match module.name.as_deref() {
                    Some("pbp") => true,
                    None => allow_unnamed,
                    _ => false,
                }) else {
                    return Ok(None);
                };
                let params: WireHeatParams =
                    serde_json::from_value(module.params.ok_or(HttpError::InvalidResponse)?)?;
                params.data
            }
            Self::Flat(data) => data,
        };

        let values = match data.events.default {
            Some(values) => values,
            None if data.step_sec == 0. => return Ok(None),
            None => return Err(HttpError::InvalidResponse),
        };
        if values.len() > 4096 {
            return Err(HttpError::InvalidResponse);
        }
        Heatmap::normalize(data.step_sec, values).map_err(|_| HttpError::InvalidResponse)
    }
}

fn chapters(data: &Value) -> Vec<Chapter> {
    let mut chapters: Vec<_> = data["view_points"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|point| {
            let start = point["from"].as_f64()?;
            let end = point["to"].as_f64()?;
            let title = point["content"].as_str()?.trim();
            (point["type"].as_u64() == Some(2) && start >= 0. && end > start && !title.is_empty())
                .then(|| Chapter { start, end, title: title.to_owned() })
        })
        .take(128)
        .collect();
    chapters.sort_by(|left, right| left.start.total_cmp(&right.start));
    chapters
}

#[derive(Deserialize)]
struct VideoShot {
    img_x_len: u32,
    img_y_len: u32,
    img_x_size: u32,
    img_y_size: u32,
    image: Vec<String>,
    pvdata: String,
}

impl VideoShot {
    fn into_storyboard(self, index: &[u8]) -> Option<Storyboard> {
        let grid = SpriteGrid {
            columns: self.img_x_len,
            rows: self.img_y_len,
            width: self.img_x_size,
            height: self.img_y_size,
        };
        let width = grid.columns.checked_mul(grid.width)?;
        let height = grid.rows.checked_mul(grid.height)?;
        if !(1..=20).contains(&grid.columns)
            || !(1..=20).contains(&grid.rows)
            || !(1..=8192).contains(&width)
            || !(1..=8192).contains(&height)
            || u64::from(width) * u64::from(height) > 32_000_000
            || !(1..=128).contains(&self.image.len())
        {
            return None;
        }

        let (entries, []) = index.as_chunks::<2>() else {
            return None;
        };
        let times: Vec<_> = entries
            .iter()
            .skip(1)
            .take(self.image.len() * (grid.columns * grid.rows) as usize)
            .map(|time| u16::from_be_bytes(*time))
            .collect();
        if times.is_empty() || !times.is_sorted() {
            return None;
        }
        let sheets = self.image.iter().map(|url| timeline_asset_url(url)).collect();
        Some(Storyboard::new(sheets, times, grid))
    }
}

fn timeline_asset_url(url: &str) -> Option<Url> {
    let url = if url.starts_with("//") {
        https_url(&format!("https:{url}"))?
    } else if let Some(path) = url.strip_prefix("http://") {
        https_url(&format!("https://{path}"))?
    } else {
        https_url(url)?
    };
    let host = url.host_str()?;
    (url.port().is_none() && (host == "hdslb.com" || host.ends_with(".hdslb.com"))).then_some(url)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::{Heatmap, HttpError, VideoShot, WireHeatResponse, chapters};

    fn read_heat(value: Value) -> Result<Option<Heatmap>, HttpError> {
        serde_json::from_value::<WireHeatResponse>(value)?.into_heatmap()
    }

    #[test]
    fn reads_heat_in_both_player_response_shapes() {
        let data = json!({
            "step_sec": 3,
            "events": { "default": [0, 36, 18, 9] }
        });
        let flat = read_heat(data.clone()).unwrap().unwrap();
        let grouped = read_heat(json!({
            "modules": [
                { "params": { "data": "ignored" } },
                { "name": "unrelated", "params": { "data": "ignored" } },
                { "name": "pbp", "params": { "data": data } }
            ]
        }))
        .unwrap()
        .unwrap();

        assert_eq!(grouped, flat);
        assert_eq!(
            read_heat(json!({ "modules": [{ "params": { "data": data } }] }))
                .unwrap()
                .unwrap(),
            flat
        );
        assert_eq!(flat.interval(), 3.);
        assert_eq!(flat, Heatmap::normalize(3., vec![0., 36., 18., 9.]).unwrap().unwrap());
    }

    #[test]
    fn treats_absent_pbp_modules_and_empty_pbp_samples_as_no_heat() {
        assert!(
            read_heat(json!({ "modules": [{ "name": "unrelated" }] }))
                .unwrap()
                .is_none()
        );
        assert!(read_heat(json!({
            "modules": [
                { "name": "pbp", "params": { "data": { "step_sec": 0, "events": { "default": [] } } } }
            ]
        }))
        .unwrap()
        .is_none());
    }

    #[test]
    fn reads_unavailable_pbp_as_no_heat() {
        let heat = read_heat(json!({
            "modules": [{
                "name": "pbp",
                "params": { "data": { "step_sec": 0, "events": {} } }
            }]
        }));
        assert!(heat.unwrap().is_none());
    }

    #[test]
    fn rejects_malformed_pbp_responses() {
        for data in [
            json!({ "wrong": [] }),
            json!({ "modules": [{ "name": "pbp" }] }),
            json!({ "step_sec": 2, "events": {} }),
            json!({ "step_sec": 2, "events": { "default": [0, "36"] } }),
            json!({ "step_sec": 0, "events": { "default": [0, 36] } }),
        ] {
            assert!(read_heat(data).is_err());
        }
    }

    #[test]
    fn keeps_valid_chapters_when_other_entries_are_invalid() {
        let data = json!({
            "view_points": [
                { "type": 2, "from": 30, "to": 49, "content": "稿件要求" },
                { "type": 2, "from": 49, "to": 30, "content": "倒序" },
                { "type": 1, "from": 15, "to": 18, "content": "空降" },
                { "type": 2, "from": 0, "to": 30, "content": " 分段章节介绍 " }
            ]
        });
        let chapters = chapters(&data);
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[0].title, "分段章节介绍");
        assert_eq!(chapters[1].start, 30.);
        assert_eq!(chapters[1].end, 49.);
    }

    #[test]
    fn accepts_storyboard_metadata_without_inline_timestamps() {
        let data = json!({
            "img_x_len": 10,
            "img_y_len": 10,
            "img_x_size": 480,
            "img_y_size": 270,
            "image": ["//bimp.hdslb.com/videoshotpvhdboss/427178148_7d212b-0001.jpg"],
            "pvdata": "//boss.hdslb.com/videoshotpvhdboss/427178148_7d212b.bin"
        });
        let shot: VideoShot = serde_json::from_value(data).unwrap();
        let storyboard = shot.into_storyboard(&[0, 0, 0, 0, 0, 5]).unwrap();
        assert_eq!(storyboard.frame_at(5.).unwrap().column, 1);
    }

    #[test]
    fn keeps_sprite_timing_across_rows_and_sheets() {
        let shot: VideoShot = serde_json::from_value(json!({
            "img_x_len": 2,
            "img_y_len": 3,
            "img_x_size": 160,
            "img_y_size": 90,
            "image": ["//bimp.hdslb.com/first.jpg", "http://i0.hdslb.com/second.jpg"],
            "pvdata": "//bimp.hdslb.com/index.bin"
        }))
        .unwrap();
        let index: Vec<_> = [0_u16, 0, 5, 9, 15, 20, 26, 30, 35]
            .into_iter()
            .flat_map(u16::to_be_bytes)
            .collect();
        let storyboard = shot.into_storyboard(&index).unwrap();
        let before = storyboard.frame_at(29.9).unwrap();
        assert_eq!(before.sheet.as_str(), "https://bimp.hdslb.com/first.jpg");
        assert_eq!((before.column, before.row), (1, 2));
        let at = storyboard.frame_at(30.).unwrap();
        assert_eq!(at.sheet.as_str(), "https://i0.hdslb.com/second.jpg");
        assert_eq!((at.column, at.row), (0, 0));
        let end = storyboard.frame_at(67.).unwrap();
        assert_eq!((end.column, end.row), (1, 0));
    }
}
