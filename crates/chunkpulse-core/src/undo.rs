use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

const SNAPSHOT_MAGIC: &[u8; 4] = b"CPZ1";

#[derive(Debug, Error)]
pub enum UndoError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Serialization error: {0}")]
    Codec(String),
    #[error("Invalid snapshot header")]
    InvalidHeader,
    #[error("Snapshot not found: {0}")]
    NotFound(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum SectionData {
    Uniform(u16),
    Paletted(Vec<u16>),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SectionSnapshot {
    pub section_y: i32,
    pub data: SectionData,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedBlockEntity {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    /// Compressed or raw GZIP NBT bytes written via `NbtIo.writeCompressed` / `write`.
    pub nbt_bytes: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedEntity {
    pub id: String,
    pub nbt_bytes: Vec<u8>,
}

/// Version-independent zstd-compressed chunk snapshot stored prior to chunk regeneration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChunkSnapshotV1 {
    pub id: String,
    pub dim: String,
    pub cx: i32,
    pub cz: i32,
    pub created_at_unix: u64,
    pub created_by: String,
    pub mc_version: String,
    pub min_y: i32,
    pub max_y: i32,
    /// Canonical NBT bytes for each unique `BlockState` (via `NbtUtils.writeBlockState` + `NbtIo.write`).
    pub block_palette_nbt: Vec<Vec<u8>>,
    pub sections: Vec<SectionSnapshot>,
    pub block_entities: Vec<SavedBlockEntity>,
    pub entities: Vec<SavedEntity>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotSummary {
    pub id: String,
    pub dim: String,
    pub cx: i32,
    pub cz: i32,
    pub created_at_unix: u64,
    pub created_by: String,
    pub compressed_bytes: u64,
    pub block_entities: usize,
    pub entities: usize,
}

pub struct UndoStore {
    root: PathBuf,
    zstd_level: i32,
    max_per_chunk: usize,
    max_total_bytes: u64,
}

impl UndoStore {
    pub fn new(
        root: impl Into<PathBuf>,
        zstd_level: i32,
        max_per_chunk: usize,
        max_total_disk_mb: u64,
    ) -> Self {
        Self {
            root: root.into(),
            zstd_level: zstd_level.clamp(1, 19),
            max_per_chunk: max_per_chunk.max(1),
            max_total_bytes: max_total_disk_mb.max(16) * 1024 * 1024,
        }
    }

    pub fn make_snapshot_id() -> String {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_millis())
            .unwrap_or(0);
        format!("{secs}_{millis:03}")
    }

    fn dim_slug(dim: &str) -> String {
        dim.replace([':', '/', '\\'], "_")
    }

    fn chunk_prefix(dim: &str, cx: i32, cz: i32) -> String {
        format!("{}_{}_{}_", Self::dim_slug(dim), cx, cz)
    }

    fn snapshot_path(&self, dim: &str, cx: i32, cz: i32, id: &str) -> PathBuf {
        self.root
            .join(format!("{}{id}.cpz", Self::chunk_prefix(dim, cx, cz)))
    }

    pub fn save(&self, snap: &ChunkSnapshotV1) -> Result<SnapshotSummary, UndoError> {
        fs::create_dir_all(&self.root)?;
        let encoded = postcard::to_allocvec(snap).map_err(|e| UndoError::Codec(e.to_string()))?;
        let compressed = zstd::encode_all(&encoded[..], self.zstd_level)
            .map_err(|e| UndoError::Codec(e.to_string()))?;

        let mut payload = Vec::with_capacity(4 + compressed.len());
        payload.extend_from_slice(SNAPSHOT_MAGIC);
        payload.extend_from_slice(&compressed);

        let path = self.snapshot_path(&snap.dim, snap.cx, snap.cz, &snap.id);
        let tmp = path.with_extension("cpz.tmp");
        fs::write(&tmp, &payload)?;
        fs::rename(&tmp, &path)?;

        let summary = SnapshotSummary {
            id: snap.id.clone(),
            dim: snap.dim.clone(),
            cx: snap.cx,
            cz: snap.cz,
            created_at_unix: snap.created_at_unix,
            created_by: snap.created_by.clone(),
            compressed_bytes: payload.len() as u64,
            block_entities: snap.block_entities.len(),
            entities: snap.entities.len(),
        };

        self.enforce_quotas(&snap.dim, snap.cx, snap.cz)?;
        Ok(summary)
    }

    pub fn load(&self, dim: &str, cx: i32, cz: i32, id: Option<&str>) -> Result<ChunkSnapshotV1, UndoError> {
        let path = if let Some(exact_id) = id {
            let p = self.snapshot_path(dim, cx, cz, exact_id);
            if !p.is_file() {
                return Err(UndoError::NotFound(exact_id.to_string()));
            }
            p
        } else {
            let list = self.list_for_chunk(dim, cx, cz)?;
            let newest = list
                .first()
                .ok_or_else(|| UndoError::NotFound(format!("{dim}:{cx},{cz}")))?;
            self.snapshot_path(dim, cx, cz, &newest.id)
        };

        Self::decode_file(&path)
    }

    fn decode_file(path: &Path) -> Result<ChunkSnapshotV1, UndoError> {
        let raw = fs::read(path)?;
        if raw.len() < 4 || &raw[..4] != SNAPSHOT_MAGIC {
            return Err(UndoError::InvalidHeader);
        }
        let decompressed =
            zstd::decode_all(&raw[4..]).map_err(|e| UndoError::Codec(e.to_string()))?;
        postcard::from_bytes(&decompressed).map_err(|e| UndoError::Codec(e.to_string()))
    }

    pub fn list_for_chunk(
        &self,
        dim: &str,
        cx: i32,
        cz: i32,
    ) -> Result<Vec<SnapshotSummary>, UndoError> {
        if !self.root.is_dir() {
            return Ok(Vec::new());
        }
        let prefix = Self::chunk_prefix(dim, cx, cz);
        let mut results = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("cpz") {
                continue;
            }
            let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if !fname.starts_with(&prefix) {
                continue;
            }
            if let Ok(snap) = Self::decode_file(&path) {
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
                results.push(SnapshotSummary {
                    id: snap.id,
                    dim: snap.dim,
                    cx: snap.cx,
                    cz: snap.cz,
                    created_at_unix: snap.created_at_unix,
                    created_by: snap.created_by,
                    compressed_bytes: size,
                    block_entities: snap.block_entities.len(),
                    entities: snap.entities.len(),
                });
            }
        }
        results.sort_by(|a, b| b.created_at_unix.cmp(&a.created_at_unix).then(b.id.cmp(&a.id)));
        Ok(results)
    }

    fn enforce_quotas(&self, dim: &str, cx: i32, cz: i32) -> Result<(), UndoError> {
        let list = self.list_for_chunk(dim, cx, cz)?;
        for old in list.iter().skip(self.max_per_chunk) {
            let _ = fs::remove_file(self.snapshot_path(dim, cx, cz, &old.id));
        }

        // Enforce global disk cap (oldest mtime first)
        let mut all_files = Vec::new();
        let mut total_size = 0u64;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let p = entry.path();
            if p.extension().and_then(|s| s.to_str()) == Some("cpz") {
                if let Ok(meta) = entry.metadata() {
                    let len = meta.len();
                    let modified = meta.modified().unwrap_or(UNIX_EPOCH);
                    total_size += len;
                    all_files.push((modified, len, p));
                }
            }
        }

        if total_size > self.max_total_bytes {
            all_files.sort_by_key(|(m, _, _)| *m);
            for (_, len, p) in all_files {
                if total_size <= self.max_total_bytes {
                    break;
                }
                if fs::remove_file(p).is_ok() {
                    total_size = total_size.saturating_sub(len);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zstd_snapshot_roundtrip_and_lru_quota() {
        let dir = std::env::temp_dir().join(format!("chunkpulse_undo_test_{}", UndoStore::make_snapshot_id()));
        let store = UndoStore::new(&dir, 3, 2, 16);

        for i in 0..3u64 {
            let snap = ChunkSnapshotV1 {
                id: format!("snap_{i}"),
                dim: "minecraft:overworld".to_string(),
                cx: 4,
                cz: -9,
                created_at_unix: 1000 + i,
                created_by: "Tester".to_string(),
                mc_version: "26.3".to_string(),
                min_y: -64,
                max_y: 320,
                block_palette_nbt: vec![vec![1, 2, 3], vec![4, 5, 6]],
                sections: vec![SectionSnapshot {
                    section_y: 0,
                    data: SectionData::Paletted(vec![1; 4096]),
                }],
                block_entities: vec![SavedBlockEntity {
                    x: 64,
                    y: 64,
                    z: -140,
                    nbt_bytes: vec![10, 20, 30],
                }],
                entities: vec![SavedEntity {
                    id: "minecraft:cow".to_string(),
                    nbt_bytes: vec![7, 8, 9],
                }],
            };
            store.save(&snap).unwrap();
        }

        // max_per_chunk = 2 -> snap_0 should have been pruned
        let list = store.list_for_chunk("minecraft:overworld", 4, -9).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "snap_2");
        assert_eq!(list[1].id, "snap_1");

        let loaded = store.load("minecraft:overworld", 4, -9, None).unwrap();
        assert_eq!(loaded.id, "snap_2");
        assert_eq!(loaded.sections[0].data, SectionData::Paletted(vec![1; 4096]));

        let _ = fs::remove_dir_all(&dir);
    }
}
