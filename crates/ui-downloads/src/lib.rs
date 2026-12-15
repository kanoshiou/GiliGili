pub mod cache;
mod download_panel;
mod downloads;

use std::path::PathBuf;

use gpui_kit::{Div, ObjectFit, div, img, prelude::*};

pub use download_panel::{DownloadPanel, Origin};
pub use downloads::{Downloads, ProgressChanged, RefreshRequest, Refreshed, cache_path, global, init, start};

pub fn cache_cover(path: Option<PathBuf>, fit: ObjectFit) -> Div {
    div()
        .size_full()
        .overflow_hidden()
        .children(path.map(|path| img(path).size_full().object_fit(fit)))
}
