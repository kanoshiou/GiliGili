use std::{io::Read, net::IpAddr, sync::Arc, time::Duration};

use app_core::links::{PreviewBlock, WebPreview};
use encoding_rs::{Encoding, UTF_8};
use html5ever::{parse_document, tendril::TendrilSink};
use markup5ever_rcdom::{NodeData, RcDom};
use reqwest::{
    blocking::{Client, Response},
    dns::{Addrs, Name, Resolve, Resolving},
    header::CONTENT_TYPE,
    redirect::Policy,
};
use url::{Host, Url};

struct PublicDns {
    https_only: bool,
}

impl Resolve for PublicDns {
    fn resolve(&self, name: Name) -> Resolving {
        let https_only = self.https_only;
        Box::pin(async move {
            let addresses = tokio::net::lookup_host((name.as_str().to_owned(), 0)).await?;
            Ok(Box::new(addresses.filter(move |addr| {
                let virtual_proxy =
                    matches!(addr.ip(), IpAddr::V4(ip) if matches!(ip.octets(), [198, 18, ..]));
                public(addr.ip()) || (https_only && virtual_proxy)
            })) as Addrs)
        })
    }
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_documentation()
                && !matches!(
                    ip.octets(),
                    [0 | 224.., ..]
                        | [100, 64..=127, ..]
                        | [192, 0, 0, _]
                        | [192, 88, 99, _]
                        | [198, 18..=19, ..]
                )
        }
        IpAddr::V6(ip) => {
            matches!(ip.segments()[0], 0x2000..=0x3fff)
                && !matches!(
                    ip.segments(),
                    [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, ..]
                )
        }
    }
}

fn allowed(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && match url.host() {
            Some(Host::Domain(host)) => {
                host.trim_end_matches('.').contains('.')
                    && !host.trim_end_matches('.').ends_with(".local")
            }
            Some(Host::Ipv4(ip)) => public(ip.into()),
            Some(Host::Ipv6(ip)) => public(ip.into()),
            None => false,
        }
}

fn get(url: &Url) -> Option<Response> {
    if !allowed(url) {
        return None;
    }
    let https_only = url.scheme() == "https";
    let client = Client::builder()
        .https_only(https_only)
        .no_proxy()
        .referer(false)
        .dns_resolver(Arc::new(PublicDns { https_only }))
        .redirect(Policy::custom(|attempt| {
            if attempt.previous().len() <= 3 && allowed(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let response = client.get(url.clone()).send().ok()?;
    response.status().is_success().then_some(response)
}

fn encoding(content_type: &str) -> &'static Encoding {
    content_type
        .split(';')
        .skip(1)
        .find_map(|param| {
            let (key, value) = param.split_once('=')?;
            if !key.trim().eq_ignore_ascii_case("charset") {
                return None;
            }
            Encoding::for_label(value.trim().trim_matches('"').as_bytes())
        })
        .unwrap_or(UTF_8)
}

fn bytes(response: Response, limit: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    response.take(limit).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn image(response: Response) -> Option<Vec<u8>> {
    const LIMIT: u64 = 4 * 1024 * 1024;
    if !response
        .headers()
        .get(CONTENT_TYPE)?
        .to_str()
        .ok()?
        .starts_with("image/")
        || response.content_length().is_some_and(|size| size > LIMIT)
    {
        return None;
    }
    let body = bytes(response, LIMIT + 1)?;
    (body.len() as u64 <= LIMIT).then_some(body)
}

#[derive(Default)]
struct WebPage {
    blocks: Vec<PreviewBlock>,
    title: Option<String>,
    description: Option<String>,
    detail: Option<String>,
    cover: Option<Url>,
}

pub(super) fn fetch(url: &Url) -> Option<WebPreview> {
    static REQUESTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let _permit = REQUESTS.try_acquire().ok()?;
    let response = get(url)?;
    let destination = response.url().clone();
    let content_type = response.headers().get(CONTENT_TYPE)?.to_str().ok()?;
    let mime = content_type.split(';').next()?.trim().to_ascii_lowercase();
    if mime.starts_with("image/") {
        return Some(WebPreview {
            blocks: Vec::new(),
            title: None,
            description: None,
            detail: None,
            destination,
            cover: Some(image(response)?),
        });
    }
    if !matches!(mime.as_str(), "text/html" | "application/xhtml+xml") {
        return None;
    }
    let charset = encoding(content_type);
    let body = bytes(response, 512 * 1024)?;
    let html = charset.decode(&body).0;
    let page = shop(&destination, &html).unwrap_or_else(|| metadata(&destination, &html));
    let cover = page
        .cover
        .filter(|url| {
            *url != destination && (destination.scheme() != "https" || url.scheme() == "https")
        })
        .and_then(|url| image(get(&url)?));
    if page.blocks.is_empty() && page.title.is_none() && page.description.is_none() && cover.is_none() {
        return None;
    }
    Some(WebPreview {
        destination,
        blocks: page.blocks,
        title: page.title,
        description: page.description,
        detail: page.detail,
        cover,
    })
}

fn shop(destination: &Url, html: &str) -> Option<WebPage> {
    let host = destination.domain()?;
    if !host.ends_with(".taobao.com") || !matches!(destination.path(), "/" | "/index.htm") {
        return None;
    }
    let (_, config) = html.split_once("window.g_config")?;
    let json = config.trim_start().strip_prefix('=')?;
    let data = serde_json::Deserializer::from_str(json)
        .into_iter::<serde_json::Value>()
        .next()?
        .ok()?;
    let seller = &data["seller"];
    let name = seller["shopName"].as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let mut details = vec!["淘宝店铺"];
    if let Some(duration) = seller["shopDuration"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        details.push(duration);
    }
    let cover = seller["shopIcon"]
        .as_str()
        .and_then(|url| destination.join(url).ok())
        .filter(allowed);
    let scores = seller["evaluates"]
        .as_array()
        .into_iter()
        .flatten()
        .take(3)
        .filter_map(|score| {
            let label = score["title"].as_str()?.trim();
            let value = score["score"].as_str()?.parse::<f32>().ok()?;
            (!label.is_empty() && label.chars().count() < 12 && (0.0..=5.0).contains(&value))
                .then(|| format!("{label} {value:.1}"))
        })
        .collect::<Vec<_>>();
    Some(WebPage {
        blocks: Vec::new(),
        title: Some(name.chars().take(120).collect()),
        description: Some(details.join(" · ").chars().take(80).collect()),
        detail: (!scores.is_empty()).then(|| scores.join("    ")),
        cover,
    })
}

fn excerpt(node: &markup5ever_rcdom::Handle) -> String {
    let mut parts = String::new();
    let mut nodes = vec![node.clone()];
    while let Some(node) = nodes.pop() {
        match &node.data {
            NodeData::Text { contents } => {
                parts.push_str(&contents.borrow());
                if parts.len() >= 1200 {
                    break;
                }
            }
            NodeData::Element { name, .. }
                if matches!(name.local.as_ref(), "script" | "style" | "noscript") =>
            {
                continue;
            }
            _ => nodes.extend(node.children.borrow().iter().rev().cloned()),
        }
    }
    parts
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect()
}

fn metadata(destination: &Url, html: &str) -> WebPage {
    let dom = parse_document(RcDom::default(), Default::default()).one(html);
    let mut titles = [None, None, None];
    let mut descriptions = [None, None, None];
    let mut covers = [None, None];
    let mut heading = None;
    let mut paragraph = None;
    let mut author = None;
    let mut published = None;
    let mut article = None;
    let mut main = None;
    let mut body = None;
    let mut nodes = vec![dom.document.clone()];
    while let Some(node) = nodes.pop() {
        if let NodeData::Element { name, attrs, .. } = &node.data {
            match name.local.as_ref() {
                "script" | "style" | "nav" | "footer" | "aside" | "form" | "template" | "noscript"
                | "svg" | "iframe" => continue,
                "body" => body = Some(node.clone()),
                "main" if main.is_none() => main = Some(node.clone()),
                "article" if article.is_none() => article = Some(node.clone()),
                "h1" if heading.is_none() => {
                    let text = excerpt(&node);
                    if !text.is_empty() {
                        heading = Some(text);
                    }
                }
                "p" if paragraph.is_none() => {
                    let text = excerpt(&node);
                    if text.chars().count() >= 20 {
                        paragraph = Some(text);
                    }
                }
                "title" => {
                    if let Some(NodeData::Text { contents }) =
                        node.children.borrow().first().map(|child| &child.data)
                    {
                        titles[2] = Some(contents.borrow().to_string());
                    }
                    continue;
                }
                "meta" => {
                    let attrs = attrs.borrow();
                    let attr = |key: &str| {
                        attrs
                            .iter()
                            .find(|a| a.name.local.as_ref() == key)
                            .map(|a| a.value.trim())
                    };
                    let Some(value) = attr("content").filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    let key = attr("property").or_else(|| attr("name")).unwrap_or_default();
                    let field = match key.to_ascii_lowercase().as_str() {
                        "author" | "article:author" if !value.contains("://") => &mut author,
                        "article:published_time" | "date" => &mut published,
                        "og:title" => &mut titles[0],
                        "twitter:title" => &mut titles[1],
                        "og:description" => &mut descriptions[0],
                        "twitter:description" => &mut descriptions[1],
                        "description" => &mut descriptions[2],
                        "og:image" | "og:image:url" => &mut covers[0],
                        "twitter:image" => &mut covers[1],
                        _ => continue,
                    };
                    field.get_or_insert_with(|| value.to_owned());
                    continue;
                }
                _ => (),
            }
        }
        nodes.extend(node.children.borrow().iter().rev().cloned());
    }
    let text = |fields: [Option<String>; 3]| {
        fields
            .into_iter()
            .flatten()
            .map(|s| {
                s.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(300)
                    .collect::<String>()
            })
            .find(|s| !s.is_empty())
    };
    let fallback = if heading.is_some() && paragraph.is_some() {
        body
    } else {
        None
    };
    let title = text(titles)
        .filter(|s| s != destination.as_str() && Some(s.as_str()) != destination.host_str())
        .or(heading);
    let mut page = WebPage {
        title,
        description: text(descriptions).filter(|s| s != "PC店铺").or(paragraph),
        cover: covers
            .into_iter()
            .flatten()
            .find_map(|s| destination.join(&s).ok().filter(allowed)),
        ..Default::default()
    };
    if page.description == page.title {
        page.description = None;
    }
    if let Some(root) = article.or(main).or(fallback) {
        sample(&root, destination, &mut page);
    }
    if !page.blocks.is_empty() {
        let date = published
            .and_then(|value| chrono::NaiveDate::parse_from_str(value.get(..10)?, "%Y-%m-%d").ok())
            .map(|date| date.to_string());
        let line = author
            .filter(|name| name.chars().count() <= 48)
            .into_iter()
            .chain(date)
            .collect::<Vec<_>>()
            .join(" · ");
        page.detail = (!line.is_empty()).then_some(line);
    }
    page
}

fn sample(root: &markup5ever_rcdom::Handle, base: &Url, page: &mut WebPage) {
    let mut nodes = vec![(root.clone(), false)];
    let mut picture = None;
    let mut has_text = false;
    while let Some((node, mut nested)) = nodes.pop() {
        if page.blocks.len() >= 7 {
            break;
        }
        let NodeData::Element { name, attrs, .. } = &node.data else {
            continue;
        };
        if nested && picture.is_some() {
            continue;
        }
        let attrs = attrs.borrow();
        let attr = |key: &str| {
            attrs
                .iter()
                .find(|a| a.name.local.as_ref() == key)
                .map(|a| a.value.trim())
        };
        if attr("hidden").is_some() || attr("aria-hidden") == Some("true") {
            continue;
        }
        match name.local.as_ref() {
            "script" | "style" | "nav" | "footer" | "aside" | "form" | "template" | "noscript"
            | "svg" | "iframe" => continue,
            "img" if picture.is_none() => {
                if ["width", "height"]
                    .iter()
                    .any(|key| attr(key).and_then(|v| v.parse::<u32>().ok()).is_some_and(|n| n < 80))
                {
                    continue;
                }
                picture = ["data-src", "src"]
                    .iter()
                    .filter_map(|key| attr(key))
                    .filter(|s| !s.is_empty())
                    .find_map(|s| base.join(s).ok().filter(allowed));
                if picture.is_some() {
                    page.blocks.push(PreviewBlock::Image);
                }
            }
            "h1" | "h2" | "h3" | "h4" | "p" | "blockquote" | "li" if !nested => {
                let text = excerpt(&node);
                if !text.is_empty() && page.title.as_ref() != Some(&text) {
                    let block = match name.local.as_ref() {
                        "h1" | "h2" | "h3" | "h4" => PreviewBlock::Heading(text),
                        "blockquote" => PreviewBlock::Quote(text),
                        "li" => PreviewBlock::Paragraph(format!("• {text}")),
                        _ => PreviewBlock::Paragraph(text),
                    };
                    has_text = true;
                    page.blocks.push(block);
                }
                nested = true;
            }
            _ => (),
        }
        if !nested || picture.is_none() {
            nodes.extend(
                node.children
                    .borrow()
                    .iter()
                    .rev()
                    .cloned()
                    .map(|child| (child, nested)),
            );
        }
    }
    if let Some(image) = picture {
        page.cover = Some(image);
    }
    if !has_text {
        page.blocks.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_prefers_social_fields_and_resolves_relative_images() {
        let page = metadata(
            &Url::parse("https://example.com/post/1").unwrap(),
            r#"<title>fallback</title><meta name="twitter:title" content="second">
            <meta property="og:title" content="A &amp; B"><meta name="description" content=" A   summary ">
            <meta property="og:image" content="../cover.png">"#,
        );
        assert_eq!(page.title.as_deref(), Some("A & B"));
        assert_eq!(page.description.as_deref(), Some("A summary"));
        assert_eq!(page.cover.unwrap().as_str(), "https://example.com/cover.png");
    }

    #[test]
    fn shop_preview_uses_the_public_store_profile_only_on_shop_pages() {
        let html = r#"<title>首页-琴谱-淘宝网</title><meta name="description" content="PC店铺">
        <script>window.g_config = {"seller":{"shopName":"琴谱","shopDuration":"9年老店","shopIcon":"//img.alicdn.com/logo.jpg"}};</script>"#;
        let page = shop(&Url::parse("https://music.taobao.com/").unwrap(), html).unwrap();
        assert_eq!(page.title.as_deref(), Some("琴谱"));
        assert_eq!(page.description.as_deref(), Some("淘宝店铺 · 9年老店"));
        assert_eq!(page.cover.unwrap().as_str(), "https://img.alicdn.com/logo.jpg");
        let page = metadata(&Url::parse("https://example.org/").unwrap(), html);
        assert_eq!(page.title.as_deref(), Some("首页-琴谱-淘宝网"));
        assert!(page.description.is_none() && page.cover.is_none());
    }

    #[test]
    fn extracts_a_short_preview_when_the_page_has_no_social_metadata() {
        let url = Url::parse("https://example.org/blog/post").unwrap();
        let page = metadata(
            &url,
            r#"<nav><p>ignore navigation text and links</p></nav>
            <main><h1>钢琴曲</h1><p>钢琴作品的<strong>简短介绍</strong>以及对应的演奏技巧和乐谱。</p>
            <img width="1" src="/pixel"><img src="../score.jpg"></main>"#,
        );
        assert_eq!(page.title.as_deref(), Some("钢琴曲"));
        assert_eq!(
            page.description.as_deref(),
            Some("钢琴作品的简短介绍以及对应的演奏技巧和乐谱。")
        );
        assert_eq!(page.cover.unwrap().as_str(), "https://example.org/score.jpg");
    }

    #[test]
    fn thumbnail_preserves_article_order_and_skips_navigation() {
        let url = Url::parse("https://example.org/blog/post").unwrap();
        let page = metadata(
            &url,
            r#"<meta name="author" content="作者"><meta property="article:published_time" content="2026-12-01T12:00:00Z">
        <main><p>广告</p><article><h1>标题</h1><nav><p>导航</p></nav><p>开头</p><img src="a.jpg"><img src="b.jpg"><h2>小节</h2><blockquote>引用</blockquote>
        <p aria-hidden="true">隐藏</p></article></main>"#,
        );
        assert_eq!(page.detail.as_deref(), Some("作者 · 2026-12-01"));
        assert_eq!(page.cover.unwrap().as_str(), "https://example.org/blog/a.jpg");
        assert!(
            matches!(page.blocks.as_slice(), [PreviewBlock::Paragraph(p),PreviewBlock::Image,PreviewBlock::Heading(h),PreviewBlock::Quote(q)] if p=="开头" && h=="小节" && q=="引用")
        );
    }

    #[test]
    fn plain_page_limits_text_and_includes_a_linked_image_once() {
        let html = format!(
            r#"<h1>示例</h1><p><a href="/full"><img src="/picture.jpg"></a></p>{}"#,
            "<p>One paragraph with enough content for a preview.</p>".repeat(20)
        );
        let page = metadata(&Url::parse("https://example.org").unwrap(), &html);
        assert_eq!(page.blocks.len(), 7);
        assert!(matches!(page.blocks[0], PreviewBlock::Image));
        assert_eq!(page.cover.unwrap().path(), "/picture.jpg");
    }

    #[test]
    fn decodes_legacy_chinese_shop_titles() {
        let charset = encoding("text/html; Charset=\"GBK\"");
        assert_eq!(charset.decode(&[0xca, 0xd7, 0xd2, 0xb3]).0, "首页");
    }

    #[test]
    fn network_boundary_applies_to_pages_redirects_and_images() {
        for address in [
            "http://127.1",
            "http://[::ffff:127.0.0.1]",
            "http://169.254.169.254",
            "https://10.1.2.3",
            "http://[fc00::1]",
            "https://user@example.org",
            "file:///etc",
            "http://example.org:8080",
        ] {
            assert!(!allowed(&Url::parse(address).unwrap()));
        }
        assert!(allowed(&Url::parse("https://animenz.taobao.com/").unwrap()));
    }
}
