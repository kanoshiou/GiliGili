mod writes;

use app_core::space::SpaceSession;
pub(super) use app_core::space::relations::*;

use std::{collections::BTreeSet, num::NonZeroU64, thread};

use http::header;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::json;
use url::Url;

use super::{SPACE, SpaceClient, checked, endpoint_url};
use crate::bilibili::network::{CooldownReason, ResponseRead};
use crate::bilibili::{Envelope, RequestError, cover_url, links::LinkTarget};
use writes::{WriteError, enqueue, run_batch};

const PAGE_SIZE: u32 = 20;
const DEVICE: &str = r#"{"platform":"web","device":"pc","spmid":"333.1387"}"#;
const SPACE_LOCATION: &str = "333.1387";

const PROFILE_SCOPE: &str = "只能操作当前主账号的关注关系。";

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
enum WireLive {
    /// 旧版：0/1 标志位。
    Flag(u8),
    /// 新版：直播状态对象，如 {"live_status": 1, "jump_url": "..."}。
    Details {
        live_status: u8,
        #[serde(default)]
        jump_url: String,
    },
}

impl WireLive {
    fn is_live(&self) -> bool {
        match self {
            Self::Flag(flag) => *flag == 1,
            Self::Details { live_status, .. } => *live_status == 1,
        }
    }
}

#[derive(Deserialize)]
struct RawUser {
    mid: Option<u64>,
    uname: Option<String>,
    face: Option<String>,
    sign: Option<String>,
    live: Option<WireLive>,
    #[serde(flatten)]
    relationship: WireRelationship,
}

#[derive(Default, Deserialize)]
struct RawPage {
    list: Option<Vec<RawUser>>,
    total: Option<u64>,
}

impl RawPage {
    fn paginate(mut self, page: NonZeroU64) -> Self {
        if let Some(users) = self.list.take() {
            self.total = Some(users.len() as u64);
            let start = (page.get() - 1).saturating_mul(u64::from(PAGE_SIZE));
            self.list = Some(
                users
                    .into_iter()
                    .skip(usize::try_from(start).unwrap_or(usize::MAX))
                    .take(PAGE_SIZE as usize)
                    .collect(),
            );
        }
        self
    }

    fn into_page(self, page: NonZeroU64, limit: Option<u64>, target: &RelationList) -> RelationPage {
        let raw = self.list.unwrap_or_default();
        let read = page.get().saturating_mul(u64::from(PAGE_SIZE));
        let has_more = !raw.is_empty()
            && limit.is_none_or(|limit| read < limit)
            && self.total.map_or(raw.len() >= PAGE_SIZE as usize, |total| read < total);
        let users = raw
            .into_iter()
            .filter_map(|user| {
                let uid = NonZeroU64::new(user.mid?)?;
                let mut relationship = Relationship::from(user.relationship);
                match target {
                    RelationList::MutualFans(_) => relationship.state = FollowState::Mutual,
                    RelationList::Fans(_) if relationship.state == FollowState::Following => {
                        relationship.state = FollowState::Mutual;
                    }
                    RelationList::QuietFollowing(_) => relationship.state = FollowState::Quiet,
                    RelationList::Group { group, .. } if *group == GroupId::SPECIAL => {
                        relationship.special = true;
                    }
                    _ => {}
                }
                if relationship.state == FollowState::None
                    && matches!(
                        target,
                        RelationList::Following { .. }
                            | RelationList::Group { .. }
                            | RelationList::SearchFollowing { .. }
                    )
                {
                    relationship.state = FollowState::Following;
                }
                Some(RelationUser {
                    uid,
                    name: user
                        .uname
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or_else(|| format!("UID {uid}")),
                    avatar: user.face.as_deref().and_then(cover_url).map(Into::into),
                    signature: user.sign.filter(|signature| !signature.trim().is_empty()),
                    relationship,
                    live: user.live.as_ref().is_some_and(WireLive::is_live),
                })
            })
            .collect();
        RelationPage { users, has_more }
    }
}

impl SpaceClient {
    pub fn relationship(
        &self,
        owner: NonZeroU64,
        target: NonZeroU64,
    ) -> Result<Relationship, RequestError> {
        self.require_other(owner, target)?;
        self.get_for::<WireRelationship>(
            "/x/relation",
            LinkTarget::user_home(target).as_str(),
            &[("fid", &target.to_string()), ("web_location", SPACE_LOCATION)],
        )
        .map(Into::into)
    }

    pub fn followed_by(&self, owner: NonZeroU64, target: NonZeroU64) -> Result<bool, RequestError> {
        self.require_other(owner, target)?;
        #[derive(Deserialize)]
        struct Directions {
            be_relation: WireRelationship,
        }
        let directions: Directions = self.get_wbi(
            "/x/space/wbi/acc/relation",
            LinkTarget::user_home(target).as_str(),
            [("mid", target.to_string()), ("web_location", SPACE_LOCATION.into())],
        )?;
        Ok(matches!(directions.be_relation.attribute, 2 | 6))
    }

    pub fn relation_list(
        &self,
        target: &RelationList,
        page: NonZeroU64,
    ) -> Result<RelationPage, RequestError> {
        let pn = page.to_string();
        let ps = PAGE_SIZE.to_string();
        let raw: RawPage = match target {
            RelationList::Following { uid, order } => {
                if *order == FollowOrder::Frequent {
                    self.require_owner(*uid)?;
                }
                self.get_for(
                    "/x/relation/followings",
                    LinkTarget::user_home(*uid).as_str(),
                    &[
                        ("vmid", &uid.to_string()),
                        ("pn", &pn),
                        ("ps", &ps),
                        ("order", "desc"),
                        ("order_type", follow_order(*order)),
                        ("gaia_source", "main_web"),
                        ("web_location", SPACE_LOCATION),
                    ],
                )?
            }
            RelationList::Fans(uid) => self.get_for(
                "/x/relation/fans",
                LinkTarget::user_home(*uid).as_str(),
                &[
                    ("vmid", &uid.to_string()),
                    ("pn", &pn),
                    ("ps", &ps),
                    ("order", "desc"),
                    ("gaia_source", "main_web"),
                    ("web_location", SPACE_LOCATION),
                ],
            )?,
            RelationList::MutualFans(owner) | RelationList::QuietFollowing(owner) => {
                self.require_owner(*owner)?;
                let endpoint = if matches!(target, RelationList::MutualFans(_)) {
                    "/x/relation/friends"
                } else {
                    "/x/relation/whispers"
                };
                self.get_for::<RawPage>(endpoint, LinkTarget::user_home(*owner).as_str(), &[])?
                    .paginate(page)
            }
            RelationList::Mutual(uid) => {
                let owner = self.auth()?.account().mid;
                self.require_other(owner, *uid)?;
                self.get_for(
                    "/x/relation/same/followings",
                    LinkTarget::user_home(*uid).as_str(),
                    &[
                        ("vmid", &uid.to_string()),
                        ("pn", &pn),
                        ("csrf", self.csrf()?),
                        ("web_location", "333.789"),
                        ("x-bili-device-req-json", DEVICE),
                    ],
                )?
            }
            RelationList::Blacklist => self.get(
                "/x/relation/blacks",
                &[("pn", &pn), ("ps", &ps), ("re_version", "0"), ("csrf", self.csrf()?)],
            )?,
            RelationList::Group { owner, group, order } => {
                self.require_owner(*owner)?;
                let response: Envelope<Vec<RawUser>> = self.get_response(
                    "/x/relation/tag",
                    LinkTarget::user_home(*owner).as_str(),
                    &[
                        ("mid", &owner.to_string()),
                        ("tagid", &group.0.to_string()),
                        ("pn", &pn),
                        ("ps", &ps),
                        ("order_type", follow_order(*order)),
                    ],
                    false,
                )?;
                RawPage { list: checked(response)?, total: None }
            }
            RelationList::SearchFollowing { owner, name } => {
                self.require_owner(*owner)?;
                self.get_wbi(
                    "/x/relation/followings/search",
                    LinkTarget::user_home(*owner).as_str(),
                    [
                        ("vmid", owner.to_string()),
                        ("pn", pn),
                        ("ps", ps),
                        ("order", "desc".into()),
                        ("order_type", follow_order(FollowOrder::Frequent).into()),
                        ("gaia_source", "main_web".into()),
                        ("name", name.clone()),
                        ("web_location", SPACE_LOCATION.into()),
                    ],
                )?
            }
        };
        let limit = match target {
            RelationList::Fans(uid) if self.uid() == Some(*uid) => Some(1_000),
            RelationList::Fans(_) => Some(100),
            _ => None,
        };
        Ok(raw.into_page(page, limit, target))
    }

    pub fn relationship_counts(&self, uid: NonZeroU64) -> Result<(u64, u64), RequestError> {
        #[derive(Deserialize)]
        struct Counts {
            following: u64,
            follower: u64,
        }
        let counts: Counts = self.get_for(
            "/x/relation/stat",
            LinkTarget::user_home(uid).as_str(),
            &[("vmid", &uid.to_string()), ("web_location", SPACE_LOCATION)],
        )?;
        Ok((counts.following, counts.follower))
    }

    pub fn follow_groups(&self, owner: NonZeroU64) -> Result<Vec<FollowGroup>, RequestError> {
        self.require_owner(owner)?;
        self.get_for::<Vec<WireFollowGroup>>(
            "/x/relation/tags",
            LinkTarget::user_home(owner).as_str(),
            &[],
        )
        .map(|groups| groups.into_iter().map(Into::into).collect())
    }

    pub fn edit_relations(&self, owner: NonZeroU64, edit: RelationEdit) -> Result<(), RequestError> {
        enqueue(self, owner, edit).map_err(WriteError::into_request_error)
    }

    pub fn edit_connections(
        &self,
        owner: NonZeroU64,
        edit: ConnectionEdit,
        targets: BTreeSet<NonZeroU64>,
    ) -> Result<RelationBatchResult, RequestError> {
        self.require_owner(owner)?;
        let retry_limited = targets.len() > 1
            && matches!(
                edit,
                ConnectionEdit::Relationship(
                    RelationshipChange::Unfollow
                        | RelationshipChange::Unblock
                        | RelationshipChange::RemoveFan
                )
            );
        Ok(run_batch(
            targets,
            retry_limited,
            |uid| enqueue(self, owner, edit.for_target(uid)),
            thread::sleep,
        ))
    }

    fn write_relation(&self, owner: NonZeroU64, edit: RelationEdit) -> Result<(), WriteError> {
        self.require_owner(owner)?;
        match edit {
            RelationEdit::Relationship(target, change) => {
                self.require_other(owner, target)?;
                let extend = json!({ "entity": "user", "entity_id": target.get() }).to_string();
                self.post_relation(
                    "/x/relation/modify",
                    target,
                    &[
                        ("fid", &target.to_string()),
                        ("act", relationship_code(change)),
                        ("re_src", "11"),
                        ("gaia_source", "web_main"),
                        ("spmid", SPACE_LOCATION),
                        ("extend_content", &extend),
                    ],
                )?;
                if matches!(change, RelationshipChange::Block | RelationshipChange::Unblock) {
                    self.api.blocklists.clear();
                }
                Ok(())
            }
            RelationEdit::Special(target, enable) => {
                self.require_other(owner, target)?;
                self.post_relation(
                    if enable {
                        "/x/relation/tag/special/add"
                    } else {
                        "/x/relation/tag/special/del"
                    },
                    target,
                    &[("fid", &target.to_string())],
                )
            }
            RelationEdit::CreateGroup(name) => {
                self.post_relation("/x/relation/tag/create", owner, &[("tag", group_name(&name)?)])
            }
            RelationEdit::RenameGroup(id, name) => {
                require_custom(id)?;
                self.post_relation(
                    "/x/relation/tag/update",
                    owner,
                    &[("tagid", &id.0.to_string()), ("name", group_name(&name)?)],
                )
            }
            RelationEdit::DeleteGroup(id) => {
                require_custom(id)?;
                self.post_relation("/x/relation/tag/del", owner, &[("tagid", &id.0.to_string())])
            }
            RelationEdit::SortGroups(ids) => {
                for &id in &ids {
                    require_custom(id)?;
                }
                if ids.is_empty() {
                    return Ok(());
                }
                self.post_relation("/x/relation/tags/update_sort", owner, &[("tagids", &group_ids(ids))])
            }
            RelationEdit::AssignGroups(target, mut ids) => {
                self.require_other(owner, target)?;
                for &id in &ids {
                    require_custom(id)?;
                }
                if self.relationship(owner, target)?.special() {
                    ids.insert(GroupId::SPECIAL);
                }
                let tags = if ids.is_empty() {
                    "0".into()
                } else {
                    group_ids(ids)
                };
                self.post_relation(
                    "/x/relation/tags/addUsers",
                    target,
                    &[("fids", &target.to_string()), ("tagids", &tags)],
                )
            }
            RelationEdit::Report { target, content, reason } => {
                self.require_other(owner, target)?;
                if content.is_empty() {
                    return Err(RequestError::Unavailable("请选择至少一项举报内容。".into()).into());
                }
                let content = content
                    .iter()
                    .map(|item| report_content_code(*item))
                    .collect::<Vec<_>>()
                    .join(",");
                let uid = target.to_string();
                let reason = reason.map(report_reason_code);
                let mut fields = vec![("mid", uid.as_str()), ("reason", &content)];
                if let Some(reason) = reason {
                    fields.push(("reason_v2", reason));
                }
                #[derive(Deserialize)]
                struct ReportResponse {
                    status: bool,
                    message: Option<String>,
                }
                let response: ReportResponse =
                    self.relation_form(&format!("{SPACE}/ajax/report/add"), target, &fields)?;
                if response.status {
                    Ok(())
                } else {
                    Err(RequestError::Retryable(
                        response.message.unwrap_or_else(|| "举报失败，请稍后重试。".into()),
                    )
                    .into())
                }
            }
        }
    }

    fn require_owner(&self, owner: NonZeroU64) -> Result<(), RequestError> {
        if self.auth()?.account().mid == owner {
            Ok(())
        } else {
            Err(RequestError::Unavailable(PROFILE_SCOPE.into()))
        }
    }

    fn require_other(&self, owner: NonZeroU64, target: NonZeroU64) -> Result<(), RequestError> {
        self.require_owner(owner)?;
        if owner == target {
            Err(RequestError::Unavailable("不能对自己执行此操作。".into()))
        } else {
            Ok(())
        }
    }

    fn post_relation(
        &self,
        endpoint: &str,
        target: NonZeroU64,
        fields: &[(&str, &str)],
    ) -> Result<(), WriteError> {
        let mut url = Url::parse(&endpoint_url(endpoint)).map_err(|error| {
            eprintln!("Bilibili relation endpoint: {error}");
            RequestError::Unavailable("无法构造关注操作地址。".into())
        })?;
        url.query_pairs_mut().append_pair("x-bili-device-req-json", DEVICE);
        if endpoint == "/x/relation/modify" {
            url.query_pairs_mut()
                .append_pair("statistics", r#"{"appId":100,"platform":5}"#);
        }
        let response: Envelope<serde_json::Value> = self.relation_form(url.as_str(), target, fields)?;
        if CooldownReason::from_api_code(response.code).is_some() {
            self.api.transport.observe_api_code(&url, response.code);
            self.api.transport.check_cooldown(&url)?;
        }
        checked(response).map(drop).map_err(Into::into)
    }

    fn relation_form<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        target: NonZeroU64,
        fields: &[(&str, &str)],
    ) -> Result<T, WriteError> {
        let (cookie, csrf) = self.write_credentials()?;
        self.api
            .transport
            .post(endpoint)
            .header(header::COOKIE, cookie)
            .header(header::ORIGIN, SPACE)
            .header(header::REFERER, LinkTarget::user_home(target).as_str())
            .header(header::ACCEPT, "application/json")
            .send_form(fields.iter().copied().chain([("csrf", csrf)]))?
            .read_json()
            .map_err(Into::into)
    }
}

fn require_custom(id: GroupId) -> Result<(), RequestError> {
    if id.is_custom() {
        Ok(())
    } else {
        Err(RequestError::Unavailable("请选择自定义关注分组。".into()))
    }
}

fn group_ids(ids: impl IntoIterator<Item = GroupId>) -> String {
    ids.into_iter().map(|id| id.0.to_string()).collect::<Vec<_>>().join(",")
}

fn group_name(name: &str) -> Result<&str, RequestError> {
    let name = name.trim();
    if (1..=16).contains(&name.chars().count()) {
        Ok(name)
    } else {
        Err(RequestError::Unavailable("分组名称需要 1 至 16 个字符。".into()))
    }
}

fn follow_order(value: FollowOrder) -> &'static str {
    match value {
        FollowOrder::Recent => "",
        FollowOrder::Frequent => "attention",
    }
}

fn relationship_code(value: RelationshipChange) -> &'static str {
    match value {
        RelationshipChange::Follow => "1",
        RelationshipChange::Unfollow => "2",
        RelationshipChange::Block => "5",
        RelationshipChange::Unblock => "6",
        RelationshipChange::RemoveFan => "7",
    }
}

#[derive(Debug, Deserialize)]
struct WireFollowGroup {
    #[serde(rename = "tagid")]
    id: i64,
    name: String,
    count: u64,
}
impl From<WireFollowGroup> for FollowGroup {
    fn from(value: WireFollowGroup) -> Self {
        Self {
            id: GroupId(value.id),
            name: value.name,
            count: value.count,
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct WireRelationship {
    #[serde(default)]
    attribute: i16,
    #[serde(default)]
    special: u8,
    #[serde(rename = "mtime")]
    followed_at: Option<i64>,
    #[serde(rename = "tag")]
    groups: Option<Vec<i64>>,
}
impl From<WireRelationship> for Relationship {
    fn from(value: WireRelationship) -> Self {
        Self {
            state: match value.attribute {
                1 => FollowState::Quiet,
                2 => FollowState::Following,
                6 => FollowState::Mutual,
                128 => FollowState::Blocked,
                _ => FollowState::None,
            },
            special: value.special == 1
                || value
                    .groups
                    .as_ref()
                    .is_some_and(|groups| groups.contains(&GroupId::SPECIAL.0)),
            followed_at: value.followed_at,
            groups: value.groups.unwrap_or_default().into_iter().map(GroupId).collect(),
        }
    }
}

fn report_content_code(content: ReportContent) -> &'static str {
    match content {
        ReportContent::Avatar => "1",
        ReportContent::Name => "2",
        ReportContent::Signature => "3",
    }
}

fn report_reason_code(reason: ReportReason) -> &'static str {
    match reason {
        ReportReason::Explicit => "1",
        ReportReason::Misinformation => "2",
        ReportReason::Prohibited => "3",
        ReportReason::Harassment => "4",
        ReportReason::Fraud => "5",
        ReportReason::UnauthorizedLinks => "6",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fan_rows_distinguish_follow_back_and_mutual_status() -> Result<(), serde_json::Error> {
        let raw: RawPage = serde_json::from_value(json!({
            "list": [
                { "mid": 2, "attribute": 0, "tag": null },
                { "mid": 3, "attribute": 6, "special": 1, "tag": [-10, 45], "live": 1 }
            ],
            "total": 2
        }))?;
        let page = raw.into_page(NonZeroU64::MIN, None, &RelationList::Fans(NonZeroU64::MIN));
        assert_eq!(page.users.len(), 2);
        assert!(!page.users[0].relationship.follows());
        let mutual = &page.users[1];
        assert_eq!(mutual.relationship.state, FollowState::Mutual);
        assert!(mutual.relationship.special());
        assert!(mutual.relationship.groups().contains(&GroupId(45)));
        assert!(mutual.live);
        Ok(())
    }

    #[test]
    fn group_rows_accept_object_live_status() -> Result<(), serde_json::Error> {
        // B 站关注分组接口 /x/relation/tag 已把 live 从 0/1 改为对象。
        let raw: RawPage = serde_json::from_value(json!({
            "list": [
                {
                    "mid": 2,
                    "attribute": 0,
                    "tag": [365951600],
                    "live": { "live_status": 1, "jump_url": "https://live.bilibili.com/1" }
                },
                {
                    "mid": 3,
                    "attribute": 0,
                    "tag": [365951600],
                    "live": { "live_status": 0, "jump_url": "" }
                },
                { "mid": 4, "attribute": 0, "tag": [365951600], "live": 1 }
            ]
        }))?;
        let page = raw.into_page(
            NonZeroU64::MIN,
            None,
            &RelationList::Group {
                owner: NonZeroU64::MIN,
                group: GroupId(365951600),
                order: FollowOrder::Recent,
            },
        );
        assert_eq!(page.users.len(), 3);
        assert!(page.users[0].live);
        assert!(!page.users[1].live);
        assert!(page.users[2].live);
        Ok(())
    }

    #[test]
    fn mutual_fans_endpoint_is_sliced_without_repeating_the_first_page() -> Result<(), serde_json::Error>
    {
        let users: Vec<_> = (2..=u64::from(PAGE_SIZE) + 2)
            .map(|mid| json!({ "mid": mid }))
            .collect();
        let raw: RawPage = serde_json::from_value(json!({ "list": users }))?;
        let page = NonZeroU64::MIN.saturating_add(1);
        let result =
            raw.paginate(page)
                .into_page(page, None, &RelationList::MutualFans(NonZeroU64::MIN));
        assert_eq!(result.users.len(), 1);
        assert_eq!(result.users[0].uid.get(), u64::from(PAGE_SIZE) + 2);
        assert_eq!(result.users[0].relationship.state, FollowState::Mutual);
        assert!(!result.has_more);
        Ok(())
    }
}
