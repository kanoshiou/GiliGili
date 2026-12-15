mod bilibili;
mod cast;
mod cast_relay;
mod chromecast;
mod dlna;
mod media_http;
mod offline;

use app_core::{NetworkPrefs, Remote, cache::ResponseCache};
use std::sync::Arc;

impl Remote for bilibili::Api {}

#[cfg(feature = "memory-soak")]
pub use bilibili::soak::connect as memory_soak;

pub fn connect(
    prefs: &NetworkPrefs,
    cache: Arc<dyn ResponseCache>,
) -> Result<impl Remote + use<>, String> {
    bilibili::Api::with_network(prefs, cache)
}
