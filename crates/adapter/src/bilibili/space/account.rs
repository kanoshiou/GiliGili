use app_core::{accounts::auth::Authentication, image_url, space::account::*};

use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
};

use chrono::{DateTime, Local, NaiveDate};
use image::{ImageFormat, ImageReader, Limits};
use reqwest::{
    blocking::multipart::{Form, Part},
    header,
};
use serde::Deserialize;
use serde_json::Value;

use super::{SpaceClient, checked, endpoint_url};
use crate::bilibili::network::ResponseRead;
use crate::bilibili::{Envelope, RequestError, SITE, api_error, http_error, signing::sign_app_query};

const ACCOUNT_SETTINGS: &str = "https://account.bilibili.com/account/setting";
const LOGIN_DEVICES: &str = "https://passport.bilibili.com/x/safecenter/user_login_devices";

pub struct OwnSpace(SpaceClient);

impl OwnSpace {
    pub(in crate::bilibili) fn new(client: SpaceClient) -> Self {
        Self(client)
    }

    fn log<T: serde::de::DeserializeOwned + Into<D>, D>(
        &self,
        path: &str,
    ) -> Result<Vec<D>, RequestError> {
        #[derive(Deserialize)]
        struct Records<T> {
            list: Option<Vec<T>>,
        }
        let records: Records<T> =
            self.0
                .get_for(path, ACCOUNT_SETTINGS, &[("jsonp", "jsonp"), ("web_location", "333.33")])?;
        Ok(records.list.unwrap_or_default().into_iter().map(Into::into).collect())
    }

    fn post_account<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        form: &[(&str, &str)],
    ) -> Result<Envelope<T>, RequestError> {
        let (cookie, csrf) = self.0.write_credentials()?;
        self.0
            .api
            .transport
            .post(endpoint_url(path))
            .header(header::COOKIE, cookie)
            .header(header::ORIGIN, "https://account.bilibili.com")
            .header(header::REFERER, ACCOUNT_SETTINGS)
            .header(header::ACCEPT, "application/json")
            .send_form(form.iter().copied().chain([("csrf", csrf)]))
            .map_err(http_error)?
            .read_json()
            .map_err(http_error)
    }
}

#[derive(Deserialize)]
struct ProfileUpdate {
    #[serde(default)]
    code: i32,
    message: Option<String>,
    #[serde(default)]
    name_list: Vec<String>,
}

fn invalid(message: &str) -> RequestError {
    RequestError::Unavailable(message.into())
}

fn avatar_image(path: &Path) -> Result<Vec<u8>, RequestError> {
    const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
    const AVATAR_SIZE: u32 = 512;
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| invalid("无法读取所选图片。"))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(invalid("头像图片须小于 16 MB。"));
    }
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| invalid("无法识别所选图片。"))?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let avatar = reader
        .decode()
        .map_err(|_| invalid("请选择可读取的 PNG、JPEG 或 WebP 图片。"))?;
    let size = avatar.width().min(avatar.height());
    let x = (avatar.width() - size) / 2;
    let y = (avatar.height() - size) / 2;
    let output_size = size.min(AVATAR_SIZE);
    let mut output = Cursor::new(Vec::new());
    avatar
        .crop_imm(x, y, size, size)
        .thumbnail_exact(output_size, output_size)
        .write_to(&mut output, ImageFormat::Png)
        .map_err(|_| invalid("无法处理所选头像。"))?;
    Ok(output.into_inner())
}

fn privacy_spec(value: PrivacyKey) -> (&'static str, bool) {
    match value {
        PrivacyKey::Favorites => ("fav_video", false),
        PrivacyKey::Bangumi => ("bangumi", false),
        PrivacyKey::Comic => ("comic", false),
        PrivacyKey::Coins => ("coins_video", false),
        PrivacyKey::Likes => ("likes_video", false),
        PrivacyKey::Games => ("played_game", false),
        PrivacyKey::DressUp => ("dress_up", false),
        PrivacyKey::Following => ("disable_following", true),
        PrivacyKey::Fans => ("disable_show_fans", true),
        PrivacyKey::Medal => ("close_space_medal", true),
        PrivacyKey::MedalWall => ("only_show_wearing", true),
        PrivacyKey::School => ("disable_show_school", true),
        PrivacyKey::LiveReplay => ("live_playback", false),
        PrivacyKey::ChargeVideo => ("charge_video", false),
        PrivacyKey::LessonVideo => ("lesson_video", false),
    }
}

#[derive(Default, Deserialize)]
struct WireMembership {
    #[serde(alias = "vipType", alias = "type")]
    tier: Option<u8>,
    #[serde(alias = "vipStatus")]
    status: Option<u8>,
    #[serde(alias = "vipDueDate", alias = "due_date")]
    due: Option<i64>,
}

impl WireMembership {
    fn resolve(self, legacy: Self) -> Membership {
        let tier = self.tier.or(legacy.tier);
        match self.status.or(legacy.status) {
            Some(1) => Membership::Active {
                tier: match tier {
                    Some(1) => MembershipTier::Monthly,
                    Some(2) => MembershipTier::Annual,
                    _ => MembershipTier::Other,
                },
                expires_at: self
                    .due
                    .or(legacy.due)
                    .filter(|&due| due > 0)
                    .and_then(DateTime::from_timestamp_millis),
            },
            Some(0) if matches!(tier, Some(1 | 2)) => Membership::Expired,
            Some(0) => Membership::Inactive,
            _ => Membership::Unknown,
        }
    }
}

impl OwnSpaceSession for OwnSpace {
    fn summary(&self) -> Result<ProfileSummary, RequestError> {
        #[derive(Deserialize)]
        struct Summary {
            #[serde(rename = "isLogin")]
            is_login: bool,
            mid: Option<u64>,
            face: Option<String>,
            level_info: Option<Level>,
            money: Option<f64>,
            wallet: Option<Wallet>,
            vip: Option<WireMembership>,
            #[serde(rename = "vipType")]
            vip_type: Option<u8>,
            #[serde(rename = "vipStatus")]
            vip_status: Option<u8>,
            #[serde(rename = "vipDueDate")]
            vip_due: Option<i64>,
        }

        #[derive(Deserialize)]
        struct Level {
            current_level: Option<u8>,
        }

        #[derive(Deserialize)]
        struct Wallet {
            bcoin_balance: Option<f64>,
        }

        let owner = self.0.auth()?.account().mid;
        let summary: Summary = self.0.get_for("/x/web-interface/nav", SITE, &[])?;
        if !summary.is_login {
            return Err(RequestError::SignIn("请重新登录此账号。".into()));
        }
        if summary.mid != Some(owner.get()) {
            return Err(RequestError::InvalidResponse("返回的资料与账号不匹配。".into()));
        }
        let avatar = summary
            .face
            .filter(|face| !face.trim().is_empty())
            .map(|face| {
                image_url(&face)
                    .map(|url| url.to_string())
                    .ok_or_else(|| RequestError::InvalidResponse("头像地址无效。".into()))
            })
            .transpose()?;
        Ok(ProfileSummary {
            membership: summary.vip.unwrap_or_default().resolve(WireMembership {
                tier: summary.vip_type,
                status: summary.vip_status,
                due: summary.vip_due,
            }),
            avatar,
            level: summary.level_info.and_then(|level| level.current_level),
            bcoin_balance: summary
                .wallet
                .and_then(|wallet| wallet.bcoin_balance)
                .and_then(app_core::space::account::CoinBalance::new),
            coin_balance: summary.money.and_then(app_core::space::account::CoinBalance::new),
        })
    }

    fn profile(&self) -> Result<Profile, RequestError> {
        self.0
            .get_for::<WireProfile>("/x/member/web/account", ACCOUNT_SETTINGS, &[])
            .map(Into::into)
    }

    fn save_profile(&self, fields: &ProfileFields) -> Result<(), RequestError> {
        if fields.uname.trim().is_empty() || fields.uname.chars().count() > 16 {
            return Err(invalid("昵称须为 1 到 16 个字符。"));
        }
        let mut form = vec![
            ("uname", fields.uname.as_str()),
            ("usersign", fields.sign.as_deref().unwrap_or_default()),
            ("sex", fields.sex.label()),
            ("source", "profile_web"),
        ];
        if let Some(date) = fields.birthday.as_deref().filter(|date| !date.is_empty()) {
            let parsed = NaiveDate::parse_from_str(date, "%Y-%m-%d")
                .ok()
                .filter(|parsed| parsed.format("%Y-%m-%d").to_string() == date);
            if parsed.is_none_or(|date| date > Local::now().date_naive()) {
                return Err(invalid("请输入有效的出生日期，格式为 YYYY-MM-DD。"));
            }
            form.push(("birthday", date));
        }

        let response: Envelope<ProfileUpdate> = self.post_account("/x/member/web/update", &form)?;
        if let Some(update) = checked(response)? {
            if update.code == 40014 && !update.name_list.is_empty() {
                return Err(invalid(&format!(
                    "该昵称暂不可用。可选昵称：{}",
                    update.name_list.join("、")
                )));
            }
            if update.code != 0 {
                return Err(api_error(update.code, update.message));
            }
        }
        Ok(())
    }

    fn upload_avatar(&self, path: &Path) -> Result<(), RequestError> {
        let (cookie, csrf) = self.0.write_credentials()?;
        let avatar = avatar_image(path)?;
        let part = Part::bytes(avatar)
            .file_name("avatar.png")
            .mime_str("image/png")
            .map_err(|error| http_error(error.into()))?;
        let form = Form::new()
            .text("dopost", "save")
            .text("DisplayRank", "10000")
            .part("face", part);
        let response: Envelope<Value> = self
            .0
            .api
            .transport
            .post(endpoint_url("/x/member/web/face/update"))
            .header(header::COOKIE, cookie)
            .header(header::ORIGIN, "https://account.bilibili.com")
            .header(header::REFERER, ACCOUNT_SETTINGS)
            .header(header::ACCEPT, "application/json")
            .query("csrf", csrf)
            .send_multipart(form)
            .map_err(http_error)?
            .read_json()
            .map_err(http_error)?;
        checked(response).map(drop)
    }

    fn privacy(&self) -> Result<Vec<PrivacySetting>, RequestError> {
        #[derive(Deserialize)]
        struct Settings {
            privacy: serde_json::Map<String, Value>,
        }

        let uid = self.0.auth()?.account().mid.to_string();
        let settings: Settings = self.0.get("/x/space/setting/app", &[("mid", &uid)])?;
        Ok(PrivacyKey::ALL
            .into_iter()
            .filter_map(|key| {
                let (field, inverted) = privacy_spec(key);
                let flag = settings.privacy.get(field)?.as_u64()?;
                if flag > 1 {
                    return None;
                }
                Some(PrivacySetting { key, enabled: (flag == 1) != inverted })
            })
            .collect())
    }

    fn save_privacy(&self, settings: &[PrivacySetting]) -> Result<(), RequestError> {
        let (cookie, csrf) = self.0.write_credentials()?;
        let space = format!("{}/{}", super::SPACE, self.0.auth()?.account().mid);
        let fields = settings.iter().map(|setting| {
            let (field, inverted) = privacy_spec(setting.key);
            let enabled = setting.enabled != inverted;
            (field, if enabled { "1" } else { "0" })
        });
        let response: Envelope<Value> = self
            .0
            .api
            .transport
            .post(endpoint_url("/x/space/privacy/batch/modify"))
            .header(header::COOKIE, cookie)
            .header(header::ORIGIN, super::SPACE)
            .header(header::REFERER, space.as_str())
            .header(header::ACCEPT, "application/json")
            .query("csrf", csrf)
            .send_form(fields)
            .map_err(http_error)?
            .read_json()
            .map_err(http_error)?;
        checked(response).map(drop)
    }

    fn devices(&self) -> Result<Vec<LoginDevice>, RequestError> {
        #[derive(Deserialize)]
        struct Devices {
            devices: Option<Vec<WireLoginDevice>>,
        }
        let session = self.0.auth()?;
        let access_key = session
            .access_key()
            .ok_or_else(|| invalid("查看登录设备需要哔哩哔哩 App 登录凭据，请使用扫码登录。"))?;
        let csrf = self.0.csrf()?;
        let buvid = match &self.0.buvid {
            Some(id) => id.clone(),
            None => self
                .0
                .api
                .random_buvid()
                .map_err(|error| RequestError::Retryable(format!("无法获取设备标识。{error}")))?,
        };
        let signed = sign_app_query([
            ("access_key", access_key),
            ("local_id", buvid.as_str()),
            ("buvid", buvid.as_str()),
            ("device_name", "android"),
            ("device_platform", "android"),
            ("csrf", csrf),
            ("mobi_app", "android_hd"),
            ("platform", "android"),
            ("statistics", r#"{"appId":5,"platform":3,"version":"2.0.1","abtest":""}"#),
        ])?;
        let query: Vec<_> = signed.iter().map(|(&key, value)| (key, value.as_str())).collect();
        let mut response: Envelope<Devices> =
            self.0.get_response(LOGIN_DEVICES, ACCOUNT_SETTINGS, &query, true)?;
        response.message = None;
        Ok(super::response_data(response)?
            .devices
            .unwrap_or_default()
            .into_iter()
            .map(Into::into)
            .collect())
    }

    fn login_history(&self) -> Result<Vec<LoginRecord>, RequestError> {
        self.log::<WireLoginRecord, _>("/x/member/web/login/log")
    }

    fn coin_history(&self) -> Result<Vec<BalanceRecord>, RequestError> {
        self.log::<WireBalanceRecord, _>("/x/member/web/coin/log")
    }

    fn experience_history(&self) -> Result<Vec<BalanceRecord>, RequestError> {
        self.log::<WireBalanceRecord, _>("/x/member/web/exp/log")
    }
}

#[derive(Deserialize)]
struct WireProfile {
    #[serde(flatten)]
    fields: WireProfileFields,
    face: Option<String>,
}
impl From<WireProfile> for Profile {
    fn from(value: WireProfile) -> Self {
        Self { fields: value.fields.into(), face: value.face }
    }
}

#[derive(Clone, Deserialize, Eq, PartialEq)]
struct WireProfileFields {
    uname: String,
    sign: Option<String>,
    birthday: Option<String>,
    #[serde(default)]
    sex: WireSex,
}
impl From<WireProfileFields> for ProfileFields {
    fn from(value: WireProfileFields) -> Self {
        Self {
            uname: value.uname,
            sign: value.sign,
            birthday: value.birthday,
            sex: value.sex.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
enum WireSex {
    #[serde(rename = "男")]
    Male,
    #[serde(rename = "女")]
    Female,
    #[serde(other)]
    #[default]
    Private,
}
impl From<WireSex> for Sex {
    fn from(value: WireSex) -> Self {
        match value {
            WireSex::Male => Self::Male,
            WireSex::Female => Self::Female,
            WireSex::Private => Self::Private,
        }
    }
}

#[derive(Deserialize)]
struct WireLoginDevice {
    device_name: Option<String>,
    is_current_device: Option<bool>,
    latest_login_at: Option<String>,
    source: Option<String>,
}
impl From<WireLoginDevice> for LoginDevice {
    fn from(value: WireLoginDevice) -> Self {
        Self {
            device_name: value.device_name,
            is_current_device: value.is_current_device,
            latest_login_at: value.latest_login_at,
            source: value.source,
        }
    }
}

#[derive(Deserialize)]
struct WireLoginRecord {
    ip: Option<String>,
    time_at: Option<String>,
    geo: Option<String>,
}
impl From<WireLoginRecord> for LoginRecord {
    fn from(value: WireLoginRecord) -> Self {
        Self {
            ip: value.ip,
            time_at: value.time_at,
            geo: value.geo,
        }
    }
}

#[derive(Deserialize)]
struct WireBalanceRecord {
    time: String,
    delta: serde_json::Number,
    reason: String,
}
impl From<WireBalanceRecord> for BalanceRecord {
    fn from(value: WireBalanceRecord) -> Self {
        Self {
            time: value.time,
            delta: value.delta.to_string(),
            reason: value.reason,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nav_membership_preserves_known_tiers_without_inventing_dates_or_status() {
        let decode = |value| {
            serde_json::from_value::<WireMembership>(value)
                .unwrap()
                .resolve(WireMembership::default())
        };
        assert_eq!(
            decode(serde_json::json!({"type": 2, "status": 1, "due_date": 1900000000000_i64})),
            Membership::Active {
                tier: MembershipTier::Annual,
                expires_at: DateTime::from_timestamp_millis(1900000000000),
            }
        );
        assert_eq!(decode(serde_json::json!({"type": 1, "status": 0})), Membership::Expired);
        assert_eq!(decode(serde_json::json!({"type": 0, "status": 0})), Membership::Inactive);
        assert_eq!(decode(serde_json::json!({"type": 2})), Membership::Unknown);
        assert_eq!(
            decode(serde_json::json!({"type": 1, "status": 1, "due_date": -1})),
            Membership::Active { tier: MembershipTier::Monthly, expires_at: None }
        );
    }
}
