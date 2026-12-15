use std::{num::NonZeroU64, sync::Arc};

use app_core::{NetworkPrefs, Remote, cache::ResponseCache, links::Bvid};
use reqwest::{ResponseBuilderExt, blocking::Response};
use serde_json::json;
use url::Url;

use super::{Api, network::HttpError};

pub fn connect(
    prefs: &NetworkPrefs,
    cache: Arc<dyn ResponseCache>,
) -> Result<impl Remote + use<>, String> {
    let mut api = Api::with_network(prefs, cache)?;
    api.transport.replay = true;
    Ok(api)
}

pub(super) fn response(url: &Url) -> Result<(Response, Arc<[u8]>), HttpError> {
    let body: Arc<[u8]> = payload(url).ok_or(HttpError::InvalidResponse)?.into();
    let response = http::Response::builder()
        .url(url.clone())
        .body(hyper::body::Bytes::from_owner(body.clone()))
        .map_err(|_| HttpError::InvalidResponse)?;
    Ok((response.into(), body))
}

fn payload(url: &Url) -> Option<Vec<u8>> {
    let number = |key: &str| url.query_pairs().find(|(k, _)| k == key)?.1.parse::<u64>().ok();
    let data = match url.path() {
        "/pbp/data" => return Some(br#"{"modules":[]}"#.to_vec()),
        "/x/web-interface/nav" => json!({"wbi_img": {
            "img_url": "https://i0.hdslb.com/0123456789abcdef0123456789abcdef.png",
            "sub_url": "https://i0.hdslb.com/abcdef0123456789abcdef0123456789.png"
        }}),
        "/x/web-interface/wbi/index/top/feed/rcmd" => {
            let start = 1 + number("fresh_idx")? * 40;
            let cards = (start..start + 40)
                .map(|id| {
                    json!({
                        "aid": id, "cid": id, "title": format!("封面 {id}"),
                        "pic": format!("https://i0.hdslb.com/bfs/archive/{id}.jpg"),
                        "owner": {"mid": 1, "name": "测试"}, "duration": 3,
                    })
                })
                .collect::<Vec<_>>();
            json!({"item": cards})
        }
        path if path.starts_with("/bfs/archive/") => {
            let id = path.rsplit_once('/')?.1.split_once('.')?.0.parse::<u32>().ok()?;
            let pixels = image::RgbImage::from_fn(384, 216, |x, y| {
                image::Rgb([(x + id) as u8, (y + id / 256) as u8, (id + x + y) as u8])
            });
            let mut bytes = Vec::new();
            image::codecs::jpeg::JpegEncoder::new(&mut bytes)
                .encode_image(&pixels)
                .ok()?;
            return Some(bytes);
        }
        "/x/web-interface/view" => {
            let id = NonZeroU64::new(number("aid")?)?;
            json!({
                "aid": id, "bvid": Bvid::from_aid(id)?.as_str(), "cid": id,
                "title": format!("视频 {id}"), "owner": {"name": "测试", "mid": 1},
                "pages": [{"cid": id, "page": 1, "duration": 3}]
            })
        }
        "/x/player/wbi/playurl" | "/x/player/playurl" => json!({
            "quality": 64, "format": "mp4", "timelength": 3000,
            "durl": [{"url": format!("https://media.invalid/{}.mp4", number("cid")?), "length": 3000}]
        }),
        "/x/v2/dm/web/view" => return Some(super::danmaku::sample_index()),
        "/x/v2/dm/web/seg.so" => return Some(super::danmaku::sample_segment(number("oid")?)),
        "/x/article/viewinfo" => json!({"title": "评论列表", "mid": 1}),
        "/x/v2/reply/wbi/main" => {
            let oid = number("oid")?;
            let replies = (1..=128)
                .map(|i| {
                    json!({
                        "rpid": i, "mid": 1, "ctime": 1700000000,
                        "member": {"mid": "1", "uname": "测试"},
                        "content": {"message": format!("评论 {oid} / {i}")}
                    })
                })
                .collect::<Vec<_>>();
            json!({"cursor": {"all_count": replies.len(), "is_end": true}, "replies": replies})
        }
        "/x/polymer/web-dynamic/v1/feed/space" => {
            let uid = number("host_mid")?;
            let items = (1..=128)
                .map(|i| {
                    json!({
                        "id_str": i.to_string(), "type": "DYNAMIC_TYPE_WORD",
                        "modules": {
                            "module_author": {"mid": uid, "name": "测试", "pub_ts": 1700000000},
                            "module_dynamic": {"desc": {"text": format!("动态 {uid} / {i}")}}
                        }
                    })
                })
                .collect::<Vec<_>>();
            json!({"items": items, "has_more": false})
        }
        "/x/web-interface/archive/related" | "/x/tag/archive/tags" => json!([]),
        "/x/player/online/total" => json!({"total":"1"}),
        _ => json!({}),
    };
    serde_json::to_vec(&json!({"code": 0, "data": data})).ok()
}
