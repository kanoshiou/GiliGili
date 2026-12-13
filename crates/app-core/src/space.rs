use crate::{RequestError, favorites::FavoritePage};
use std::{collections::BTreeSet, num::NonZeroU64, sync::Arc};

pub mod account;
pub mod content;
pub mod relations;

use content::{CollectionId, ContentKind, ContentPage, Cursor, Medal, Profile};
use relations::{
    ConnectionEdit, FollowGroup, RelationBatchResult, RelationEdit, RelationList, RelationPage,
    Relationship,
};

pub type SpaceClient = Arc<dyn SpaceSession>;

pub trait SpaceSession: Send + Sync {
    fn relationship(&self, owner: NonZeroU64, target: NonZeroU64) -> Result<Relationship, RequestError>;
    fn followed_by(&self, owner: NonZeroU64, target: NonZeroU64) -> Result<bool, RequestError>;
    fn relation_list(
        &self,
        target: &RelationList,
        page: NonZeroU64,
    ) -> Result<RelationPage, RequestError>;
    fn relationship_counts(&self, uid: NonZeroU64) -> Result<(u64, u64), RequestError>;
    fn follow_groups(&self, owner: NonZeroU64) -> Result<Vec<FollowGroup>, RequestError>;
    fn edit_relations(&self, owner: NonZeroU64, edit: RelationEdit) -> Result<(), RequestError>;
    fn edit_connections(
        &self,
        owner: NonZeroU64,
        edit: ConnectionEdit,
        targets: BTreeSet<NonZeroU64>,
    ) -> Result<RelationBatchResult, RequestError>;
    fn dynamic_posts(
        &self,
        uid: NonZeroU64,
        keyword: &str,
        page: u64,
        offset: Option<&str>,
        filter: crate::dynamics::Source,
    ) -> Result<crate::dynamics::FeedPage, RequestError>;
    fn content(
        &self,
        uid: NonZeroU64,
        kind: ContentKind,
        keyword: &str,
        cursor: Option<&Cursor>,
    ) -> Result<ContentPage, RequestError>;
    fn collection(
        &self,
        uid: NonZeroU64,
        id: CollectionId,
        cursor: Option<&Cursor>,
    ) -> Result<ContentPage, RequestError>;
    fn favorite_season(
        &self,
        owner: NonZeroU64,
        id: NonZeroU64,
        page: u64,
    ) -> Result<FavoritePage, RequestError>;
    fn profile(&self, uid: NonZeroU64) -> Result<Profile, RequestError>;
    fn mine_profile(&self) -> Result<Profile, RequestError>;
    fn mine_banner(&self) -> Result<Option<String>, RequestError>;
    fn mine_dynamic_count(&self) -> Result<u64, RequestError>;
    fn medals(&self, uid: NonZeroU64) -> Result<Vec<Medal>, RequestError>;
    fn uid(&self) -> Option<NonZeroU64>;
}
