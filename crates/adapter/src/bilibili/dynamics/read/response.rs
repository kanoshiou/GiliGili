use std::{num::NonZeroU64, time::Duration};

use app_core::{
    comments::Source as CommentSource,
    dynamics::{AttachmentKind, MediaKind, Reservation, ReservationControl, ReservationToggle, Source},
    links::{CommentAnchor, LinkTarget},
};
use chrono::{DateTime, Local};
use serde_json::{Value, json};
use url::Url;

use super::super::{DynamicId, FeedItem, FeedPage, Media, Person, Post, Segment, Stats, Topic, TopicSort};
use crate::bilibili::{
    RequestError, SITE,
    comments::{Picture, Subject, subject_kind},
    image_url,
    links::Bvid,
};

const GOODS_NODE: &str = "RICH_TEXT_NODE_TYPE_GOODS";

pub(super) fn missing_post() -> RequestError {
    RequestError::Retryable("哔哩哔哩未返回此动态的正文。".into())
}

fn matches_source(source: Source, entry: &Value) -> bool {
    let kind = entry["type"].as_str();
    match source {
        Source::TextAndImage => matches!(kind, Some("DYNAMIC_TYPE_WORD" | "DYNAMIC_TYPE_DRAW")),
        Source::Forward => kind == Some("DYNAMIC_TYPE_FORWARD"),
        Source::Video => matches!(kind, Some("DYNAMIC_TYPE_AV" | "DYNAMIC_TYPE_UGC_SEASON")),
        Source::Pgc => kind == Some("DYNAMIC_TYPE_PGC"),
        _ => true,
    }
}

pub(in crate::bilibili) fn feed_page(data: &Value, offset: Option<&str>, source: Source) -> FeedPage {
    let topic_feed = matches!(source, Source::Topic { .. } | Source::FoldedTopic { .. });
    let data = if topic_feed {
        &data["topic_card_list"]
    } else {
        data
    };
    let entries = array(&data["items"]);
    let items = entries
        .iter()
        .filter_map(|entry| {
            if topic_feed {
                if let Some(description) = text(&entry["fold_card_item"]["fold_desc"]) {
                    return Some(FeedItem::Folded(description.into()));
                }
                return post(&entry["dynamic_card_item"]).map(Box::new).map(FeedItem::Post);
            }
            if entry["visible"] == false || !matches_source(source, entry) {
                return None;
            }
            post(entry).map(Box::new).map(FeedItem::Post)
        })
        .collect();
    let sort = &data["topic_sort_by_conf"];
    FeedPage {
        items,
        next: match source {
            Source::FoldedTopic { .. } => None,
            _ => next(data, offset),
        },
        update_baseline: text(&data["update_baseline"]).map(str::to_owned),
        sorts: array(&sort["all_sort_by"])
            .iter()
            .filter_map(|sort| {
                Some(TopicSort {
                    id: sort["sort_by"].as_i64()?.try_into().ok()?,
                    label: text(&sort["sort_name"])?.into(),
                })
            })
            .collect(),
        default_sort: sort["show_sort_by"]
            .as_i64()
            .or_else(|| sort["default_sort_by"].as_i64())
            .and_then(|id| id.try_into().ok()),
    }
}

pub(super) fn next(data: &Value, previous: Option<&str>) -> Option<String> {
    let offset = text(&data["offset"])?;
    (flag(&data["has_more"]) && Some(offset) != previous).then(|| offset.into())
}

pub(super) fn post(item: &Value) -> Option<Post> {
    let id = DynamicId(ident(&item["id_str"])?);
    let modules = &item["modules"];
    let author = &modules["module_author"];
    let content = &modules["module_dynamic"];
    let major = &content["major"];
    let opus = &major["opus"];
    let extra = &content["additional"];
    let desc = &content["desc"];
    let (description, caption) = if opus["summary"].is_object() {
        (&opus["summary"], text(&desc["text"]))
    } else {
        (desc, None)
    };
    let nodes = array(&description["rich_text_nodes"]);
    let vote_node = nodes.iter().find(|node| node["type"] == "RICH_TEXT_NODE_TYPE_VOTE");
    let mut body: Vec<_> = nodes.iter().filter_map(segment).collect();
    if nodes.is_empty()
        && let Some(summary) = text(&description["text"])
    {
        body.push(Segment::Text(summary.into()));
    }
    let pictures = array(&opus["pics"])
        .iter()
        .chain(array(&major["draw"]["items"]))
        .chain(nodes.iter().flat_map(|node| array(&node["pics"])))
        .filter_map(picture)
        .collect();
    let stat = &modules["module_stat"];
    let fold = &modules["module_fold"];
    let folded_ids: Vec<_> = array(&fold["ids"])
        .iter()
        .filter_map(ident)
        .map(DynamicId)
        .filter(|child| *child != id)
        .collect();
    let folded = text(&fold["statement"])
        .map(str::to_owned)
        .or_else(|| (!folded_ids.is_empty()).then(|| format!("展开 {} 条动态", folded_ids.len())));
    let basic = &item["basic"];
    let published = text(&author["pub_time"])
        .map(str::to_owned)
        .or_else(|| {
            Some(
                DateTime::from_timestamp(number(&author["pub_ts"])?.try_into().ok()?, 0)?
                    .with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string(),
            )
        })
        .unwrap_or_default();
    let creator = person(author);
    let media = media(major, extra, creator.as_ref()).or_else(|| original_media(item, id));
    Some(Post {
        id,
        author: creator,
        published,
        published_action: text(&author["pub_action"]).map(str::to_owned),
        title: text(&opus["title"]).unwrap_or_default().into(),
        body,
        caption: caption.map(str::to_owned),
        commercial: extra["type"] == "ADDITIONAL_TYPE_GOODS"
            || nodes
                .iter()
                .chain(array(&desc["rich_text_nodes"]))
                .any(|node| node["type"] == GOODS_NODE),
        pictures,
        topic: topic(&content["topic"]),
        original: post(&item["orig"]).map(Box::new),
        media,
        stats: Stats {
            likes: number(&stat["like"]["count"]).unwrap_or_default(),
            liked: flag(&stat["like"]["status"]) || stat["like"]["status"] == "STATE_LIKE",
            comments: number(&stat["comment"]["count"]).unwrap_or_default(),
            forwards: number(&stat["forward"]["count"]).unwrap_or_default(),
        },
        pinned: flag(&author["is_top"]) || modules["module_tag"]["text"] == "置顶",
        private: author["icon_badge"]["text"] == "仅自己可见" || flag(&basic["private_pub"]),
        vote: ident(&extra["vote"]["vote_id"]).or_else(|| ident(&vote_node?["rid"])),
        vote_title: vote_node
            .and_then(|node| first_text(&[&node["orig_text"], &node["text"]]))
            .or_else(|| first_text(&[&extra["vote"]["title"], &extra["vote"]["desc"]]))
            .map(str::to_owned),
        reservation: reservation(&extra["reserve"]),
        comment_subject: comment_subject(basic),
        folded,
        folded_ids,
        full_text_in_opus: array(&opus["fold_action"]).iter().any(|action| action == "全文"),
        comments_closed: flag(&stat["comment"]["forbidden"]) || flag(&basic["close_comment"]),
        comments_selected: flag(&basic["up_choose_comment"]),
    })
}

fn reservation(card: &Value) -> Option<Reservation> {
    let id = ident(&card["rid"])?;
    let button = &card["button"];
    let button_number = |key: &str| number(&button[key]).and_then(|value| u32::try_from(value).ok());
    let control = if let Some(url) =
        first_text(&[&button["jump_url"], &card["jump_url"]]).and_then(content_url)
    {
        ReservationControl::Link {
            url,
            label: text(&button["jump_style"]["text"]).unwrap_or("查看直播").into(),
        }
    } else if card["state"] == -1 || card["state"] == "-1" {
        ReservationControl::Unavailable("预约已结束".into())
    } else if flag(&button["uncheck"]["disable"]) {
        ReservationControl::Unavailable(text(&button["uncheck"]["text"]).unwrap_or("暂不可预约").into())
    } else if let (Some(status), Some(checked_status)) = (button_number("status"), button_number("type"))
    {
        ReservationControl::Toggle(ReservationToggle {
            status,
            checked_status,
            check_label: text(&button["check"]["text"]).unwrap_or("已预约").into(),
            uncheck_label: text(&button["uncheck"]["text"]).unwrap_or("预约").into(),
        })
    } else {
        ReservationControl::Unavailable("暂不可预约".into())
    };
    Some(Reservation {
        id,
        title: text(&card["title"]).unwrap_or("直播预约").into(),
        time: text(&card["desc1"]["text"]).map(str::to_owned),
        participation: text(&card["desc2"]["text"]).map(str::to_owned),
        total: number(&card["reserve_total"]),
        control,
    })
}

pub(in crate::bilibili) fn comment_subject(basic: &Value) -> Option<Subject> {
    ident(&basic["comment_id_str"])
        .or_else(|| ident(&basic["comment_id"]))
        .zip(
            number(&basic["comment_type"])
                .and_then(|kind| u32::try_from(kind).ok())
                .filter(|kind| *kind != 0),
        )
        .map(|(oid, kind)| Subject { kind: subject_kind(kind), oid })
}

pub(in crate::bilibili) fn matching_item(item: Value, id: DynamicId) -> Result<Value, RequestError> {
    if ident(&item["id_str"]).or_else(|| ident(&item["id"])) != Some(id.0) {
        return Err(missing_post());
    }
    Ok(item)
}

fn opus_module<'a>(item: &'a Value, name: &str) -> Option<&'a Value> {
    array(&item["modules"])
        .iter()
        .filter_map(|module| module.get(name))
        .find(|value| !value.is_null())
}

pub(super) fn private_opus(item: &Value) -> bool {
    opus_module(item, "module_author").is_some_and(|author| author["icon_badge"]["text"] == "仅自己可见")
        || flag(&item["basic"]["private_pub"])
}

pub(super) fn post_from_opus(item: &Value) -> Result<Post, RequestError> {
    let id = ident(&item["id_str"])
        .or_else(|| ident(&item["id"]))
        .ok_or_else(missing_post)?;
    let mut post = post(&json!({
        "id_str": id.get(),
        "basic": item["basic"],
        "modules": {
            "module_author": opus_module(item, "module_author"),
            "module_stat": opus_module(item, "module_stat"),
            "module_dynamic": {"topic": opus_module(item, "module_topic")}
        }
    }))
    .ok_or_else(missing_post)?;
    apply_opus(&mut post, item)?;
    Ok(post)
}

pub(super) fn apply_opus(post: &mut Post, item: &Value) -> Result<(), RequestError> {
    let modules = array(&item["modules"]);
    let mut body = Vec::new();
    let mut pictures = Vec::new();
    for module in modules {
        if let Some(title) = text(&module["module_title"]["text"]) {
            post.title = title.into();
        }
        for paragraph in array(&module["module_content"]["paragraphs"]) {
            for node in array(&paragraph["text"]["nodes"]) {
                let rich = &node["rich"];
                post.commercial |= rich["type"] == GOODS_NODE;
                if post.vote.is_none() && rich["type"] == "RICH_TEXT_NODE_TYPE_VOTE" {
                    post.vote = ident(&rich["rid"]);
                    post.vote_title =
                        first_text(&[&rich["orig_text"], &rich["text"]]).map(str::to_owned);
                }
            }
            opus_paragraph(paragraph, &mut body, &mut pictures);
        }
        pictures.extend(
            array(&module["module_top"]["display"]["album"]["pics"])
                .iter()
                .filter_map(picture),
        );
    }
    if body.is_empty() && pictures.is_empty() && post.vote.is_none() {
        return Err(missing_post());
    }
    if !body.is_empty() {
        post.body = body;
    }
    for picture in pictures {
        if !post.pictures.iter().any(|old| old.url == picture.url) {
            post.pictures.push(picture);
        }
    }
    post.full_text_in_opus = false;
    Ok(())
}

fn opus_paragraph(paragraph: &Value, body: &mut Vec<Segment>, pictures: &mut Vec<Picture>) {
    for section in [&paragraph["text"], &paragraph["heading"]]
        .into_iter()
        .chain(array(&paragraph["list"]["items"]))
    {
        let nodes = array(&section["nodes"]).iter().filter_map(|node| {
            first_text(&[&node["word"]["words"], &node["formula"]["latex_content"]])
                .map(|text| Segment::Text(text.into()))
                .or_else(|| segment(&node["rich"]))
        });
        append_paragraph(body, nodes);
    }
    append_paragraph(
        body,
        text(&paragraph["code"]["content"]).map(|code| Segment::Text(code.into())),
    );
    pictures.extend(array(&paragraph["pic"]["pics"]).iter().filter_map(picture));
    for child in array(&paragraph["blockquote"]["children"]).iter().chain(
        array(&paragraph["list"]["children"])
            .iter()
            .flat_map(|section| array(&section["children"])),
    ) {
        opus_paragraph(child, body, pictures);
    }
}

fn append_paragraph(body: &mut Vec<Segment>, paragraph: impl IntoIterator<Item = Segment>) {
    let mut paragraph = paragraph.into_iter();
    if let Some(first) = paragraph.next() {
        if !body.is_empty() {
            body.push(Segment::Text("\n\n".into()));
        }
        body.push(first);
        body.extend(paragraph);
    }
}

fn segment(node: &Value) -> Option<Segment> {
    let kind = node["type"].as_str().unwrap_or_default();
    if kind == "RICH_TEXT_NODE_TYPE_TEXT" {
        return node["text"]
            .as_str()
            .or_else(|| node["orig_text"].as_str())
            .filter(|text| !text.is_empty())
            .map(|text| Segment::Text(text.into()));
    }
    let label = first_text(&[&node["text"], &node["orig_text"]])?;
    let id = ident(&node["rid"]);
    let url = text(&node["jump_url"]).and_then(content_url);
    match kind {
        "RICH_TEXT_NODE_TYPE_VOTE" => None,
        "RICH_TEXT_NODE_TYPE_LOTTERY" => Some(Segment::Lottery { label: label.into(), url }),
        "RICH_TEXT_NODE_TYPE_EMOJI" => {
            let emoji = &node["emoji"];
            Some(Segment::Emoji {
                token: text(&node["orig_text"]).unwrap_or(label).into(),
                url: asset(&emoji["webp_url"])
                    .or_else(|| asset(&emoji["gif_url"]))
                    .or_else(|| asset(&emoji["icon_url"])),
            })
        }
        "RICH_TEXT_NODE_TYPE_AT" if id.is_some() => Some(Segment::Mention(Person {
            id: id?,
            name: label.trim().trim_start_matches('@').into(),
            avatar: None,
        })),
        "RICH_TEXT_NODE_TYPE_TOPIC" => {
            let id = id.or_else(|| {
                url.as_ref()?
                    .query_pairs()
                    .find_map(|(key, value)| (key == "topic_id").then(|| value.parse().ok()).flatten())
            });
            id.map(|id| Segment::Topic(Topic { id, name: label.trim().trim_matches('#').into() }))
                .or_else(|| Some(Segment::Text(text(&node["orig_text"]).unwrap_or(label).into())))
        }
        "RICH_TEXT_NODE_TYPE_BV" | "RICH_TEXT_NODE_TYPE_AV" => {
            link(label, url.or_else(|| video_url(&node["rid"], &node["rid"])))
        }
        _ => link(label, url.or_else(|| content_url(label))),
    }
}

fn link(label: &str, url: Option<Url>) -> Option<Segment> {
    Some(match url {
        Some(url) => Segment::Link { label: label.into(), url },
        None => Segment::Text(label.into()),
    })
}

fn media(major: &Value, extra: &Value, author: Option<&Person>) -> Option<Media> {
    for kind in [
        "archive",
        "ugc_season",
        "pgc",
        "courses",
        "live",
        "article",
        "music",
        "common",
        "upower_common",
        "medialist",
        "blocked",
        "none",
    ] {
        let card = &major[kind];
        if !card.is_object() {
            continue;
        }
        let fallback = match kind {
            "archive" | "ugc_season" => video_url(&card["bvid"], &card["aid"]),
            "pgc" => ident(&card["epid"]).and_then(|id| web_url(&format!("{SITE}bangumi/play/ep{id}"))),
            "live" => live_url(&card["id"]),
            "article" => ident(&card["id"]).and_then(|id| web_url(&format!("{SITE}read/cv{id}"))),
            "music" => ident(&card["id"]).and_then(|id| web_url(&format!("{SITE}audio/au{id}"))),
            _ => None,
        };
        if let Some(mut media) = media_card(card, fallback) {
            if kind == "archive" {
                media.owner = author.cloned();
            }
            if matches!(kind, "archive" | "ugc_season" | "pgc") {
                media.kind = video_kind(card);
            }
            return Some(media);
        }
    }
    if let Some(live) = first_text(&[
        &major["live_rcmd"]["content"],
        &major["subscription_new"]["live_rcmd"]["content"],
    ])
    .and_then(|content| serde_json::from_str::<Value>(content).ok())
    .and_then(|content| {
        media_card(&content["live_play_info"], live_url(&content["live_play_info"]["room_id"]))
    }) {
        return Some(live);
    }
    additional_media(extra)
}

fn additional_media(extra: &Value) -> Option<Media> {
    if let Some(mut media) = media_card(&extra["ugc"], None) {
        media.kind = video_kind(&extra["ugc"]);
        return Some(media);
    }
    if let Some(mut media) = media_card(&extra["common"], None) {
        media.kind = MediaKind::Attachment(match media.kind {
            MediaKind::GameShare => AttachmentKind::Game,
            _ => AttachmentKind::Common,
        });
        return Some(media);
    }
    if let Some(media) = media_card(&extra["match"]["match_info"], None) {
        return Some(media);
    }
    if let Some(mut media) = media_card(&extra["upower_lottery"], None) {
        media.kind = MediaKind::Attachment(AttachmentKind::SupporterLottery);
        return Some(media);
    }
    if let Some(media) = media_card(&extra["vote"], None) {
        return Some(media);
    }
    if let Some(mut media) = array(&extra["goods"]["items"])
        .iter()
        .find_map(|card| media_card(card, None))
    {
        media.kind = MediaKind::Attachment(AttachmentKind::Product);
        return Some(media);
    }
    None
}

fn original_media(item: &Value, id: DynamicId) -> Option<Media> {
    let url = text(&item["basic"]["jump_url"]).and_then(content_url)?;
    if matches!(
        item["type"].as_str(),
        Some("DYNAMIC_TYPE_DRAW" | "DYNAMIC_TYPE_WORD" | "DYNAMIC_TYPE_FORWARD")
    ) && url.port().is_none()
        && CommentSource::from_url(&url) == Some(CommentSource::Dynamic(id.0))
        && CommentAnchor::parse(&url).is_none()
    {
        return None;
    }
    Some(Media {
        owner: None,
        label: "查看内容".into(),
        target: Some(url),
        cover: None,
        kind: MediaKind::Other,
    })
}

fn media_card(card: &Value, fallback: Option<Url>) -> Option<Media> {
    let label = first_text(&[
        &card["title"],
        &card["name"],
        &card["tips"],
        &card["hint_message"],
        &card["desc"],
    ])?;
    let url = first_text(&[&card["jump_url"], &card["button"]["jump_url"]])
        .and_then(content_url)
        .or(fallback);
    let game = card["desc1"] == "游戏"
        || url
            .as_ref()
            .and_then(Url::host_str)
            .is_some_and(|host| host == "biligame.com" || host.ends_with(".biligame.com"));
    Some(Media {
        owner: None,
        label: label.into(),
        target: url,
        cover: asset(&card["cover"]).or_else(|| array(&card["covers"]).iter().find_map(asset)),
        kind: if game {
            MediaKind::GameShare
        } else {
            MediaKind::Other
        },
    })
}

fn video_kind(card: &Value) -> MediaKind {
    let count = |value| {
        text(value)
            .map(str::to_owned)
            .or_else(|| number(value).map(|n| n.to_string()))
    };
    let duration = number(&card["duration"])
        .or_else(|| clock_seconds(text(&card["duration_text"])?))
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs);
    MediaKind::Video {
        duration,
        views: count(&card["stat"]["play"]),
        danmaku: count(&card["stat"]["danmaku"]),
    }
}

fn clock_seconds(clock: &str) -> Option<u64> {
    let parts = clock.split(':').map(str::parse).collect::<Result<Vec<u64>, _>>().ok()?;
    match parts.as_slice() {
        [minutes, seconds] if *seconds < 60 => minutes.checked_mul(60)?.checked_add(*seconds),
        [hours, minutes, seconds] if *minutes < 60 && *seconds < 60 => {
            hours.checked_mul(3600)?.checked_add(minutes * 60 + seconds)
        }
        _ => None,
    }
}

fn picture(item: &Value) -> Option<Picture> {
    Some(Picture {
        url: asset(&item["url"]).or_else(|| asset(&item["src"]))?,
        width: number(&item["width"])
            .and_then(|size| u32::try_from(size).ok())
            .unwrap_or_default(),
        height: number(&item["height"])
            .and_then(|size| u32::try_from(size).ok())
            .unwrap_or_default(),
        motion: first_text(&[&item["live_url"], &item["live_video_url"]]).and_then(image_url),
    })
}

pub(super) fn topic(item: &Value) -> Option<Topic> {
    let name = text(&item["name"])?.trim().trim_matches(['#', '＃']).trim();
    if name.is_empty() {
        return None;
    }
    Some(Topic { id: ident(&item["id"])?, name: name.into() })
}

pub(in crate::bilibili) fn person(item: &Value) -> Option<Person> {
    let id = ident(&item["mid"]).or_else(|| ident(&item["uid"]))?;
    Some(Person {
        id,
        name: first_text(&[&item["name"], &item["uname"]])
            .map(str::to_owned)
            .unwrap_or_else(|| id.to_string()),
        avatar: asset(&item["face"]),
    })
}

fn live_url(id: &Value) -> Option<Url> {
    web_url(&format!("https://live.bilibili.com/{}", ident(id)?))
}

fn video_url(bvid: &Value, aid: &Value) -> Option<Url> {
    if let Some(bvid) = text(bvid).and_then(Bvid::parse) {
        return web_url(&format!("{SITE}video/{bvid}"));
    }
    web_url(&format!("{SITE}video/av{}", ident(aid)?))
}

fn content_url(raw: &str) -> Option<Url> {
    if let Some(url) = web_url(raw) {
        return Some(url);
    }
    if let Some(LinkTarget::Short(url)) = LinkTarget::from_web(raw) {
        return Some(url);
    }
    LinkTarget::parse_app_url(raw)?;
    Url::parse(raw).ok()
}

fn web_url(raw: &str) -> Option<Url> {
    let url = if raw.starts_with('/') {
        Url::parse(SITE).ok()?.join(raw).ok()?
    } else {
        Url::parse(raw).ok()?
    };
    (matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

pub(in crate::bilibili) fn asset(value: &Value) -> Option<String> {
    image_url(text(value)?).map(Into::into)
}

pub(in crate::bilibili) fn number(value: &Value) -> Option<u64> {
    value.as_u64().or_else(|| value.as_str()?.parse().ok())
}

pub(in crate::bilibili) fn ident(value: &Value) -> Option<NonZeroU64> {
    NonZeroU64::new(number(value)?)
}

pub(in crate::bilibili) fn flag(value: &Value) -> bool {
    value == true || number(value) == Some(1)
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.trim().is_empty())
}

pub(in crate::bilibili) fn first_text<'a>(values: &[&'a Value]) -> Option<&'a str> {
    values.iter().find_map(|value| text(value))
}

pub(in crate::bilibili) fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_classify_only_the_outer_publication() {
        let data = json!({"items": [
            {"id_str": "1", "type": "DYNAMIC_TYPE_AV"},
            {"id_str": "2", "type": "DYNAMIC_TYPE_UGC_SEASON"},
            {"id_str": "3", "type": "DYNAMIC_TYPE_WORD", "modules": {
                "module_dynamic": {"additional": {"type": "ADDITIONAL_TYPE_UGC", "ugc": {"title": "视频"}}}
            }},
            {"id_str": "4", "type": "DYNAMIC_TYPE_DRAW"},
            {"id_str": "5", "type": "DYNAMIC_TYPE_FORWARD",
                "orig": {"id_str": "1", "type": "DYNAMIC_TYPE_AV"}},
            {"id_str": "6", "type": "DYNAMIC_TYPE_FORWARD", "orig": null},
            {"id_str": "7", "type": "DYNAMIC_TYPE_PGC"},
            {"id_str": "8", "type": "DYNAMIC_TYPE_ARTICLE"},
            {"id_str": "9", "type": "DYNAMIC_TYPE_WORD", "visible": false}
        ]});
        let ids = |source| {
            feed_page(&data, None, source)
                .items
                .into_iter()
                .map(|item| match item {
                    FeedItem::Post(post) => post.id.0.get(),
                    FeedItem::Folded(_) => unreachable!(),
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(Source::All), [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(ids(Source::Video), [1, 2]);
        assert_eq!(ids(Source::TextAndImage), [3, 4]);
        assert_eq!(ids(Source::Forward), [5, 6]);
        assert_eq!(ids(Source::Pgc), [7]);
    }

    #[test]
    fn filtered_pages_preserve_the_cursor_and_baseline_without_matches() {
        let data = json!({
            "items": [{"id_str": "1", "type": "DYNAMIC_TYPE_AV"}],
            "has_more": true, "offset": "next", "update_baseline": "123"
        });
        for source in [Source::TextAndImage, Source::Forward] {
            assert_eq!(super::super::feed_type(source), Some("all"));
            let page = feed_page(&data, None, source);
            assert!(page.items.is_empty());
            assert_eq!(page.next.as_deref(), Some("next"));
            assert_eq!(page.update_baseline.as_deref(), Some("123"));
        }
    }

    #[test]
    fn feed_keeps_only_a_nonblank_update_baseline() {
        let data = json!({"update_baseline": "1277816349013311539"});
        assert_eq!(
            feed_page(&data, None, Source::All).update_baseline.as_deref(),
            Some("1277816349013311539"),
        );
        for data in [json!({}), json!({"update_baseline": " "})] {
            assert_eq!(feed_page(&data, None, Source::All).update_baseline, None);
        }
    }

    #[test]
    fn feed_hides_invisible_items() {
        let data = json!({"items": [
            {"id_str": "1", "modules": {"module_fold": {"ids": ["2"], "statement": "展开"}}},
            {"id_str": "2", "visible": false},
            {"id_str": "3", "visible": false},
            {"id_str": "4"},
        ], "has_more": true, "offset": "same"});
        let page = feed_page(&data, Some("same"), Source::All);
        let [FeedItem::Post(fold), FeedItem::Post(other)] = page.items.as_slice() else {
            panic!("expected only the visible items");
        };
        assert_eq!(fold.folded_ids[0].0.get(), 2);
        assert_eq!(other.id.0.get(), 4);
        assert!(!other.private);
        assert_eq!(page.next, None);
    }

    #[test]
    fn distinguishes_optional_cards_from_primary_and_interactive_content() {
        let attachment = |extra| {
            let card = media(&Value::Null, &extra, None).unwrap();
            match card.kind {
                MediaKind::Attachment(kind) => Some(kind),
                _ => None,
            }
        };
        for (common, expected) in [
            (json!({"title":"游戏名", "desc1":"游戏"}), AttachmentKind::Game),
            (
                json!({"title":"游戏名", "button":{"jump_url":"//www.biligame.com/game"}}),
                AttachmentKind::Game,
            ),
            (
                json!({"title":"网页", "jump_url":"https://notbiligame.com"}),
                AttachmentKind::Common,
            ),
        ] {
            assert_eq!(attachment(json!({"common": common})), Some(expected));
        }
        assert_eq!(
            attachment(json!({"goods":{"items":[{"name":"周边"}]}})),
            Some(AttachmentKind::Product)
        );
        assert_eq!(
            attachment(json!({"upower_lottery":{"title":"充电抽奖"}})),
            Some(AttachmentKind::SupporterLottery)
        );
        for extra in [
            json!({"match":{"match_info":{"title":"比赛"}}}),
            json!({"vote":{"title":"投票"}}),
            json!({"ugc":{"title":"关联视频"}}),
        ] {
            assert_eq!(attachment(extra), None);
        }
        let major = json!({"common":{"title":"分享", "jump_url":"https://www.biligame.com"}});
        let extra = json!({"common":{"title":"推广", "desc1":"游戏"}});
        let primary = media(&major, &extra, None).unwrap();
        assert_eq!(primary.label, "分享");
        assert!(matches!(primary.kind, MediaKind::GameShare));
    }

    #[test]
    fn keeps_post_text_and_detects_commercial_attachments() {
        let forwarded = post(&json!({
            "id_str": "1",
            "modules": {"module_dynamic": {
                "desc": {"text": "配文"},
                "major": {"opus": {"title": "文章标题", "summary": {"text": "文章摘要"}}},
                "additional": {"type": "ADDITIONAL_TYPE_VOTE"}
            }},
            "orig": {
                "id_str": "2",
                "modules": {"module_dynamic": {
                    "additional": {"type": "ADDITIONAL_TYPE_GOODS"}
                }},
                "orig": {
                    "id_str": "3",
                    "modules": {"module_dynamic": {
                        "desc": {"rich_text_nodes": [{
                            "text": "商品",
                            "type": "RICH_TEXT_NODE_TYPE_GOODS"
                        }]}
                    }}
                }
            }
        }))
        .unwrap();
        assert_eq!(forwarded.title, "文章标题");
        assert_eq!(forwarded.caption.as_deref(), Some("配文"));
        assert_eq!(forwarded.body[0].text(), "文章摘要");
        assert!(!forwarded.commercial);
        let original = forwarded.original.unwrap();
        assert!(original.commercial);
        assert!(original.original.unwrap().commercial);
    }

    #[test]
    fn preserves_supported_app_jump_urls_in_rich_content() {
        let app = "bilibili://video/123?p=2&t=37";
        let node = |url| {
            json!({
                "type": "RICH_TEXT_NODE_TYPE_WEB",
                "text": "相关视频",
                "jump_url": url,
            })
        };
        assert!(matches!(
            segment(&node(app)),
            Some(Segment::Link { url, .. }) if url.as_str() == app
        ));
        assert!(matches!(segment(&node("bilibili://unsupported/123")), Some(Segment::Text(_))));
    }

    #[test]
    fn omits_redundant_dynamic_jump_cards() {
        let id = DynamicId(NonZeroU64::new(1277816349013311539).unwrap());
        let jump_url = "//www.bilibili.com/opus/1277816349013311539?from=dynamic#content";
        let media = |kind, jump_url| {
            post(&json!({
                "id_str": id.0.to_string(),
                "type": kind,
                "basic": {"jump_url": jump_url},
                "modules": {"module_dynamic": {"major": {"opus": {"title": "作品标题"}}}}
            }))
            .unwrap()
            .media
        };

        for kind in ["DYNAMIC_TYPE_DRAW", "DYNAMIC_TYPE_WORD", "DYNAMIC_TYPE_FORWARD"] {
            assert!(media(kind, jump_url).is_none());
        }
        let target = |kind, url| media(kind, url).unwrap().target;
        assert_eq!(
            target("DYNAMIC_TYPE_ARTICLE", jump_url),
            Some(Url::parse(&format!("https:{jump_url}")).unwrap())
        );

        for url in [
            "https://www.bilibili.com/opus/123",
            "https://www.bilibili.com/opus/1277816349013311539#reply123",
            "https://www.bilibili.com:8443/opus/1277816349013311539",
        ] {
            assert_eq!(target("DYNAMIC_TYPE_DRAW", url), Some(Url::parse(url).unwrap()));
        }
    }

    #[test]
    fn opus_expansion_keeps_interactions_and_heading() {
        let mut preview = post(&json!({"id_str": "1", "modules": {"module_stat": {"like": {"count": 3, "status": "STATE_LIKE"}}}})).unwrap();
        apply_opus(
            &mut preview,
            &json!({"id_str": "1", "modules": [
                {"module_title": {"text": "标题"}},
                {"module_content": {"paragraphs": [
                    {"text": null, "heading": {"nodes": [{"word": {"words": "一级标题"}}]}},
                    {"text": {"nodes": [{"word": {"words": "全文"}}]}},
                ]}},
            ]}),
        )
        .unwrap();
        assert_eq!(preview.title, "标题");
        assert_eq!(preview.body.iter().map(Segment::text).collect::<String>(), "一级标题\n\n全文");
        assert_eq!(preview.stats.likes, 3);
        assert!(preview.stats.liked);
    }
}
