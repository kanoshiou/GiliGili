mod preview;
pub(crate) use app_core::links::*;

use url::Url;

use super::{Api, RequestError, http_error};

impl LinkResolver for Api {
    fn web_preview(&self, url: &Url) -> Option<WebPreview> {
        preview::fetch(url)
    }

    fn resolve_short_link(&self, input: &Url) -> Result<LinkTarget, RequestError> {
        let unavailable = || RequestError::Unavailable("短链接没有指向可识别的哔哩哔哩内容。".into());
        let Some(LinkTarget::Short(mut short)) = LinkTarget::from_web(input.as_str()) else {
            return Err(unavailable());
        };
        for _ in 0..4 {
            let response = self
                .transport
                .get(short.as_str())
                .no_redirect()
                .call()
                .map_err(http_error)?;
            if !response.status().is_redirection() {
                return Err(unavailable());
            }
            let location = response
                .headers()
                .get("location")
                .and_then(|location| location.to_str().ok())
                .ok_or_else(unavailable)?;
            match redirect_target(&short, location).ok_or_else(unavailable)? {
                LinkTarget::Short(next) if next != short => short = next,
                LinkTarget::Short(_) => break,
                target => return Ok(target),
            }
        }
        Err(unavailable())
    }
}

fn redirect_target(short: &Url, location: &str) -> Option<LinkTarget> {
    if location.is_empty()
        || location
            .bytes()
            .any(|byte| byte.is_ascii_control() || matches!(byte, b' ' | b'\\'))
    {
        return None;
    }
    let inherited;
    let location = if !location.contains('#')
        && let Some(fragment) = short.fragment()
    {
        inherited = format!("{location}#{fragment}");
        inherited.as_str()
    } else {
        location
    };
    if location.starts_with("//") {
        return LinkTarget::from_web(location);
    }
    if let Some((scheme, _)) = location.split_once(':')
        && !scheme.contains(['/', '?', '#'])
    {
        return if scheme.eq_ignore_ascii_case("bilibili") {
            LinkTarget::parse_app_url(location)
        } else if scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http") {
            LinkTarget::from_web(location)
        } else {
            None
        };
    }
    LinkTarget::from_web(short.join(location).ok()?.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_alias_hops_and_keeps_the_comment_anchor_in_app_links() {
        let short = Url::parse("https://b23.tv/example").unwrap();
        let alias = Url::parse("https://bili2233.cn/another").unwrap();
        assert_eq!(
            redirect_target(&short, "//bili2233.cn/another"),
            Some(LinkTarget::Short(alias.clone()))
        );
        assert!(matches!(
            redirect_target(&alias, "bilibili://video/117002878394204?comment_on=1&comment_root_id=308080147073"),
            Some(LinkTarget::VideoComment(video, anchor))
                if matches!(video.id, VideoId::Av(id) if id.get() == 117002878394204)
                    && anchor.id.get() == 308080147073
                    && anchor.root == Some(anchor.id)
        ));
    }

    #[test]
    fn leaves_non_content_redirects_to_the_browser() {
        let short = Url::parse("https://b23.tv/example").unwrap();
        for location in [
            "https://www.bilibili.com/blackboard/era/example.html",
            "https://example.com/video/av170001",
            "bilibili://unrecognized/170001",
        ] {
            assert_eq!(redirect_target(&short, location), None, "{location}");
        }
    }

    #[test]
    fn redirects_inherit_the_comment_fragment_until_a_location_overrides_it() {
        let short = Url::parse("https://b23.tv/example#reply123").unwrap();
        let Some(LinkTarget::Short(next)) = redirect_target(&short, "//bili2233.cn/next") else {
            panic!("expected a short link")
        };
        assert_eq!(next.fragment(), Some("reply123"));
        let video = "https://www.bilibili.com/video/av170001";
        assert!(matches!(
            redirect_target(&next, video),
            Some(LinkTarget::VideoComment(_, anchor)) if anchor.id.get() == 123
        ));
        assert!(matches!(
            redirect_target(&next, &format!("{video}#reply456")),
            Some(LinkTarget::VideoComment(_, anchor)) if anchor.id.get() == 456
        ));
        assert!(matches!(
            redirect_target(&next, &format!("{video}#")),
            Some(LinkTarget::Video(_))
        ));
    }
}
