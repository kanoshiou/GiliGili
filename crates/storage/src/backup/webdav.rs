use std::time::Duration;

use app_core::{
    backup::{BackupTransfer, WebDavPrefs},
    network::ProxyEnvironment,
};
use http::{Method, StatusCode, header};
use reqwest::{
    Proxy,
    blocking::{Client, Response},
    redirect::Policy,
};
use url::Url;

use super::{Format, MAX_JSON_BYTES, read_bounded};

const PROPFIND_BODY: &str = r#"<propfind xmlns="DAV:"><prop><resourcetype/></prop></propfind>"#;
const MAX_PROPFIND_BYTES: usize = 64 * 1024;
const INVALID_ADDRESS: &str = WebDavPrefs::INVALID_ADDRESS;

pub struct WebDav;

impl BackupTransfer for WebDav {
    fn check(&self, prefs: &WebDavPrefs) -> Result<(), String> {
        let directory = prefs.directory_url()?;
        let method = Method::from_bytes(b"PROPFIND")
            .map_err(|error| format!("无法构建 WebDAV 目录查询请求。{error}"))?;
        let response = request(
            prefs,
            method,
            &directory,
            Some("application/xml; charset=utf-8"),
            PROPFIND_BODY.as_bytes(),
        )?;
        if response.status() != StatusCode::MULTI_STATUS {
            return Err("服务器未返回 WebDAV 目录信息。".to_owned());
        }
        let bytes = read_bounded(response, MAX_PROPFIND_BYTES)?;
        if !is_collection(&bytes) {
            return Err("WebDAV 路径不是可访问的目录。".to_owned());
        }
        Ok(())
    }

    fn upload(&self, prefs: &WebDavPrefs, bytes: &[u8]) -> Result<(), String> {
        let destination = backup_url(prefs)?;
        request(prefs, Method::PUT, &destination, Some("application/json"), bytes)?;
        Ok(())
    }

    fn download(&self, prefs: &WebDavPrefs) -> Result<Vec<u8>, String> {
        let destination = backup_url(prefs)?;
        let response = request(prefs, Method::GET, &destination, None, &[])?;
        read_bounded(response, MAX_JSON_BYTES)
    }
}

fn backup_url(prefs: &WebDavPrefs) -> Result<Url, String> {
    prefs
        .directory_url()?
        .join(Format::Settings.filename())
        .map_err(|_| INVALID_ADDRESS.to_owned())
}

fn request(
    prefs: &WebDavPrefs,
    method: Method,
    url: &Url,
    content_type: Option<&str>,
    body: &[u8],
) -> Result<Response, String> {
    let mut client = Client::builder()
        .tls_backend_native()
        .http1_only()
        .no_proxy()
        .redirect(Policy::none())
        .referer(false)
        .retry(reqwest::retry::never());
    if let Some(proxy) = ProxyEnvironment::resolve(|name| std::env::var(name).ok()) {
        client = client.proxy(Proxy::custom(move |url| proxy.for_target(url)));
    }
    let client = client.build().map_err(|_| "无法连接 WebDAV 服务器。")?;
    let depth = method.as_str() == "PROPFIND";
    let mut request = client.request(method, url.clone()).timeout(Duration::from_secs(15));
    if depth {
        request = request.header("depth", "0");
    }
    if let Some(content_type) = content_type {
        request = request.header(header::CONTENT_TYPE, content_type);
    }

    if !prefs.username.is_empty() || !prefs.password.is_empty() {
        if prefs.username.contains(':')
            || prefs
                .username
                .chars()
                .chain(prefs.password.chars())
                .any(char::is_control)
        {
            return Err("WebDAV 用户名或密码含无效字符。".to_owned());
        }
        request = request.basic_auth(&prefs.username, Some(&prefs.password));
    }
    let request = request.body(body.to_vec()).build().map_err(|_| INVALID_ADDRESS)?;
    let response = client.execute(request).map_err(|_| "无法连接 WebDAV 服务器。")?;
    let status = response.status();
    if !status.is_success() {
        return Err(match status {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                "WebDAV 拒绝访问，请检查账号或目录权限。".to_owned()
            }
            StatusCode::NOT_FOUND => "WebDAV 未找到指定的目录或文件。".to_owned(),
            status if status.is_redirection() => {
                "WebDAV 地址发生重定向，请输入服务器的最终地址。".to_owned()
            }
            status => format!("WebDAV 请求失败（HTTP {}）。", status.as_u16()),
        });
    }
    Ok(response)
}

fn is_collection(bytes: &[u8]) -> bool {
    let Some(document) = std::str::from_utf8(bytes)
        .ok()
        .and_then(|xml| roxmltree::Document::parse(xml).ok())
    else {
        return false;
    };
    let root = document.root_element();
    root.has_tag_name(("DAV:", "multistatus"))
        && root
            .children()
            .filter(|node| node.has_tag_name(("DAV:", "response")))
            .flat_map(|node| node.children().filter(|node| node.has_tag_name(("DAV:", "propstat"))))
            .any(|node| {
                let status = node
                    .children()
                    .find(|node| node.has_tag_name(("DAV:", "status")))
                    .and_then(|node| node.text())
                    .and_then(|status| status.split_ascii_whitespace().nth(1))
                    .and_then(|code| code.parse::<u16>().ok());
                status.is_some_and(|code| (200..300).contains(&code))
                    && node
                        .children()
                        .filter(|node| node.has_tag_name(("DAV:", "prop")))
                        .flat_map(|node| {
                            node.children()
                                .filter(|node| node.has_tag_name(("DAV:", "resourcetype")))
                        })
                        .any(|node| {
                            node.children().any(|node| node.has_tag_name(("DAV:", "collection")))
                        })
            })
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
    };

    use super::*;

    #[test]
    fn propfind_and_backup_requests_keep_credentials_on_the_configured_endpoint() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let prefs = WebDavPrefs {
            address: format!("http://ignored:password@{}/dav", listener.local_addr().unwrap()),
            username: "user".into(),
            password: "pw".into(),
            directory: "my files".into(),
        };
        let server = thread::spawn(move || {
            let collection = r#"<d:multistatus xmlns:d="DAV:"><d:response><d:propstat><d:status>HTTP/1.1 200 OK</d:status><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop></d:propstat></d:response></d:multistatus>"#;
            let backup = r#"{"fixture":true}"#;
            for (method, status, extra_header, output) in [
                ("PROPFIND", "207 Multi-Status", "", collection),
                ("PUT", "204 No Content", "", ""),
                ("GET", "200 OK", "", backup),
                ("GET", "302 Found", "Location: /not-the-backup\r\n", ""),
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut reader = BufReader::new(&socket);
                let mut start = String::new();
                reader.read_line(&mut start).unwrap();
                let mut headers = http::HeaderMap::new();
                loop {
                    let mut line = String::new();
                    assert!(reader.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    let (key, value) = line.split_once(':').unwrap();
                    headers
                        .append(key.parse::<http::HeaderName>().unwrap(), value.trim().parse().unwrap());
                }
                assert_eq!(headers[header::AUTHORIZATION], "Basic dXNlcjpwdw==");
                let length = headers
                    .get(header::CONTENT_LENGTH)
                    .and_then(|value| value.to_str().ok()?.parse::<usize>().ok())
                    .unwrap_or(0);
                let mut input = vec![0; length];
                reader.read_exact(&mut input).unwrap();
                let path = "/dav/my%20files/";
                if method == "PROPFIND" {
                    assert_eq!(start, format!("{method} {path} HTTP/1.1\r\n"));
                    assert_eq!(headers["depth"], "0");
                    assert_eq!(input, PROPFIND_BODY.as_bytes());
                } else {
                    assert_eq!(
                        start,
                        format!("{method} {path}{} HTTP/1.1\r\n", Format::Settings.filename())
                    );
                    assert_eq!(input, if method == "PUT" { backup.as_bytes() } else { b"" });
                }
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\n{extra_header}Content-Length: {}\r\nConnection: close\r\n\r\n{output}",
                    output.len()
                )
                .unwrap();
            }
        });
        WebDav.check(&prefs).unwrap();
        WebDav.upload(&prefs, br#"{"fixture":true}"#).unwrap();
        assert_eq!(WebDav.download(&prefs).unwrap(), br#"{"fixture":true}"#);
        assert_eq!(
            WebDav.download(&prefs).unwrap_err(),
            "WebDAV 地址发生重定向，请输入服务器的最终地址。"
        );
        server.join().unwrap();
    }
}
