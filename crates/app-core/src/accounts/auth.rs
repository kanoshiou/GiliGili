use std::{fmt, time::Instant};

use url::Url;

use super::{Buvid, Session};

#[derive(Clone)]
pub struct QrChallenge {
    url: Url,
    key: String,
    expires_at: Instant,
}

impl QrChallenge {
    pub fn new(url: Url, key: String, expires_at: Instant) -> Self {
        Self { url, key, expires_at }
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn expires_at(&self) -> Instant {
        self.expires_at
    }
}

pub enum QrPoll {
    WaitingForScan,
    WaitingForConfirmation,
    Expired,
    Confirmed(Session),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthError {
    InvalidCookie,
    Expired,
    MissingCsrf,
    AccountChanged,
    Network(crate::network::NetworkFailure),
    RiskControl,
    InvalidResponse,
    Http(u16),
    Rejected(i32),
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCookie => f.write_str("Cookie 格式无效或缺少 SESSDATA。"),
            Self::Expired => f.write_str("哔哩哔哩登录会话已失效，请重新登录。"),
            Self::MissingCsrf => f.write_str("平台注销需要 bili_jct，请重新登录或导入完整 Cookie。"),
            Self::AccountChanged => f.write_str("哔哩哔哩返回的账号与已保存的账号不一致。"),
            Self::Network(failure) => f.write_str(failure.explanation()),
            Self::Http(403) | Self::Rejected(-403) => f.write_str("当前账号没有操作权限。"),
            Self::RiskControl => f.write_str("哔哩哔哩限制了请求，请稍后重试。"),
            Self::InvalidResponse => f.write_str("哔哩哔哩返回的数据不完整或格式有误。"),
            Self::Http(status) => write!(f, "哔哩哔哩返回 HTTP {status}。"),
            Self::Rejected(code) => write!(f, "哔哩哔哩拒绝了请求（{code}）。"),
        }
    }
}

impl std::error::Error for AuthError {}

pub trait Authentication {
    fn begin_qr(&self) -> Result<QrChallenge, AuthError>;

    fn poll_qr(&self, challenge: &QrChallenge) -> Result<QrPoll, AuthError>;

    fn import_cookie(&self, cookie: &str) -> Result<Session, AuthError>;

    fn recheck_session(&self, session: &Session, buvid: Option<&Buvid>) -> Result<Session, AuthError>;

    fn logout_session(&self, session: &Session, buvid: Option<&Buvid>) -> Result<(), AuthError>;

    fn random_buvid(&self) -> Result<Buvid, AuthError>;
}

#[derive(Default)]
pub enum QrState<T> {
    #[default]
    Idle,
    Loading,
    Ready {
        content: T,
        expires_at: Instant,
        scanned: bool,
    },
    Expired(T),
}

pub enum QrProgress {
    Waiting,
    Expired,
    Confirmed(Session),
    Failed(AuthError),
}

impl<T> QrState<T> {
    pub fn ready(content: T, expires_at: Instant) -> Self {
        Self::Ready { content, expires_at, scanned: false }
    }

    pub fn advance(&mut self, result: Result<QrPoll, AuthError>) -> QrProgress {
        match result {
            Ok(QrPoll::WaitingForScan | QrPoll::WaitingForConfirmation) => {
                if let Self::Ready { scanned, .. } = self {
                    *scanned = matches!(result, Ok(QrPoll::WaitingForConfirmation));
                }
                QrProgress::Waiting
            }
            Ok(QrPoll::Expired) => {
                if let Self::Ready { content, .. } = std::mem::take(self) {
                    *self = Self::Expired(content);
                }
                QrProgress::Expired
            }
            Ok(QrPoll::Confirmed(session)) => {
                *self = Self::Idle;
                QrProgress::Confirmed(session)
            }
            Err(error) => {
                *self = Self::Idle;
                QrProgress::Failed(error)
            }
        }
    }
}
