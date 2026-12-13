use http::HeaderValue;
use std::{num::NonZeroU64, sync::Arc};

use url::Url;

use crate::{RequestError, links::Bvid};

mod heatmap;
mod watched;

pub use heatmap::{Heatmap, InvalidHeatmap};
pub use watched::{PlaybackPhase, PlaybackSample, TimeRange, WatchedIntervals, WatchedRanges};

#[derive(Debug, PartialEq)]
pub struct Chapter {
    pub start: f64,
    pub end: f64,
    pub title: String,
}

pub struct Storyboard {
    sheets: Vec<Option<Url>>,
    times: Vec<u16>,
    grid: SpriteGrid,
}

#[derive(Clone, Copy)]
pub struct SpriteGrid {
    pub columns: u32,
    pub rows: u32,
    pub width: u32,
    pub height: u32,
}

pub struct SpriteFrame<'a> {
    pub sheet: &'a Url,
    pub column: u32,
    pub row: u32,
}

impl Storyboard {
    pub fn new(sheets: Vec<Option<Url>>, times: Vec<u16>, grid: SpriteGrid) -> Self {
        Self { sheets, times, grid }
    }

    pub fn grid(&self) -> SpriteGrid {
        self.grid
    }

    pub fn frame_at(&self, seconds: f64) -> Option<SpriteFrame<'_>> {
        let frame = self
            .times
            .partition_point(|time| f64::from(*time) <= seconds)
            .saturating_sub(1) as u32;
        let sheet_size = self.grid.columns * self.grid.rows;
        let tile = frame % sheet_size;
        Some(SpriteFrame {
            sheet: self.sheets.get((frame / sheet_size) as usize)?.as_ref()?,
            column: tile % self.grid.columns,
            row: tile / self.grid.columns,
        })
    }
}

pub trait Timeline {
    fn video_heat(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        aid: NonZeroU64,
    ) -> Result<Option<Heatmap>, RequestError>;

    fn video_chapters(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Result<Vec<Chapter>, RequestError>;

    fn video_storyboard(
        &self,
        bvid: &Bvid,
        cid: NonZeroU64,
        cookie: Option<&HeaderValue>,
    ) -> Option<Storyboard>;

    fn sprite_image(&self, sheet: &Url) -> Result<Arc<[u8]>, RequestError>;
}
