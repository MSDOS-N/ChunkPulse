use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use dashmap::DashMap;
use serde::{Deserialize, Serialize};

use crate::telemetry::{ChunkKey, DimensionRegistry};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuarantineSource {
    Manual,
    Auto,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuarantineEntry {
    pub dim: String,
    pub cx: i32,
    pub cz: i32,
    pub reason: String,
    pub source: QuarantineSource,
    pub triggered_at_unix: u64,
    pub frozen_ms_per_tick: f64,
    pub frozen_redstone_updates: u32,
    pub frozen_block_entities: u32,
    pub frozen_entities: u32,
}

#[derive(Debug, Serialize, Deserialize, Default)]
struct PersistedQuarantines {
    entries: Vec<QuarantineEntry>,
}

/// Lock-free quarantine lookup table backed by `DashMap` and cooldown tracking.
pub struct QuarantineManager {
    active: DashMap<ChunkKey, QuarantineEntry>,
    cooldowns_until_unix: DashMap<ChunkKey, u64>,
    epoch: AtomicU64,
}

impl Default for QuarantineManager {
    fn default() -> Self {
        Self::new()
    }
}

impl QuarantineManager {
    pub fn new() -> Self {
        Self {
            active: DashMap::new(),
            cooldowns_until_unix: DashMap::new(),
            epoch: AtomicU64::new(1),
        }
    }

    #[inline]
    pub fn unix_now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    #[inline]
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn is_quarantined(&self, key: ChunkKey) -> bool {
        !self.active.is_empty() && self.active.contains_key(&key)
    }

    #[inline]
    pub fn has_any(&self) -> bool {
        !self.active.is_empty()
    }

    pub fn is_on_auto_cooldown(&self, key: ChunkKey, now_unix: u64) -> bool {
        self.cooldowns_until_unix
            .get(&key)
            .map(|until| *until > now_unix)
            .unwrap_or(false)
    }

    pub fn get(&self, key: ChunkKey) -> Option<QuarantineEntry> {
        self.active.get(&key).map(|e| e.clone())
    }

    pub fn quarantine(&self, key: ChunkKey, entry: QuarantineEntry) -> bool {
        let existed = self.active.insert(key, entry).is_some();
        self.epoch.fetch_add(1, Ordering::Release);
        !existed
    }

    pub fn unfreeze(&self, key: ChunkKey, cooldown_secs: u64) -> Option<QuarantineEntry> {
        let removed = self.active.remove(&key).map(|(_, v)| v);
        if removed.is_some() {
            if cooldown_secs > 0 {
                self.cooldowns_until_unix
                    .insert(key, Self::unix_now() + cooldown_secs);
            }
            self.epoch.fetch_add(1, Ordering::Release);
        }
        removed
    }

    pub fn list(&self) -> Vec<(ChunkKey, QuarantineEntry)> {
        self.active
            .iter()
            .map(|r| (*r.key(), r.value().clone()))
            .collect()
    }

    pub fn count(&self) -> usize {
        self.active.len()
    }

    pub fn load_from_file(&self, path: &Path, dims: &DimensionRegistry) -> Result<usize, String> {
        if !path.is_file() {
            return Ok(0);
        }
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
        let data: PersistedQuarantines = serde_json::from_str(&raw)
            .map_err(|e| format!("Failed to parse {}: {e}", path.display()))?;
        let mut loaded = 0;
        for entry in data.entries {
            let dim_id = dims.get_or_register(&entry.dim);
            let key = ChunkKey::new(dim_id, entry.cx, entry.cz);
            self.active.insert(key, entry);
            loaded += 1;
        }
        if loaded > 0 {
            self.epoch.fetch_add(1, Ordering::Release);
        }
        Ok(loaded)
    }

    pub fn save_to_file(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut entries: Vec<QuarantineEntry> = self.active.iter().map(|r| r.value().clone()).collect();
        entries.sort_by(|a, b| a.dim.cmp(&b.dim).then(a.cx.cmp(&b.cx)).then(a.cz.cmp(&b.cz)));
        let json = serde_json::to_string_pretty(&PersistedQuarantines { entries })
            .map_err(|e| e.to_string())?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json).map_err(|e| e.to_string())?;
        fs::rename(&tmp, path).map_err(|e| e.to_string())
    }
}
