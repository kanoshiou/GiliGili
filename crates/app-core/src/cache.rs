use std::{sync::Arc, time::SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheStats {
    pub image_bytes: u64,
    pub network_bytes: u64,
    pub memory_bytes: u64,
    pub disk_bytes: u64,
    pub max_bytes: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Image,
    Network,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    pub kind: Kind,
    digest: [u8; 32],
}

impl Key {
    pub fn new(kind: Kind, digest: [u8; 32]) -> Self {
        Self { kind, digest }
    }

    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }
}

pub trait ResponseCache: Send + Sync {
    fn stats(&self) -> CacheStats;
    fn generation(&self) -> u64;
    fn clear(&self);
    fn release_disk_backed(&self) {}
    fn set_max_bytes(&self, max_bytes: u64);
    fn set_persist_enabled(&self, enabled: bool);
    fn lookup(&self, key: Key) -> (u64, Option<Arc<[u8]>>);
    fn store(&self, generation: u64, key: Key, bytes: Arc<[u8]>, expires: SystemTime);
}
