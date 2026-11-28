use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};

use crossbeam_queue::ArrayQueue;
use dashmap::DashMap;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

/// Canonical key identifying a chunk in a specific dimension without heap allocations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChunkKey {
    pub dim: u16,
    pub cx: i32,
    pub cz: i32,
}

impl ChunkKey {
    #[inline]
    pub const fn new(dim: u16, cx: i32, cz: i32) -> Self {
        Self { dim, cx, cz }
    }

    #[inline]
    pub const fn from_block_coords(dim: u16, bx: i32, bz: i32) -> Self {
        Self {
            dim,
            cx: bx >> 4,
            cz: bz >> 4,
        }
    }

    /// Unpacks a Minecraft `BlockPos.asLong()` packed 64-bit integer (MC 1.14+: X=26b@38, Z=26b@12, Y=12b@0).
    #[inline]
    pub const fn from_packed_block_pos(dim: u16, packed: i64) -> Self {
        let bx = (packed >> 38) as i32;
        let bz = ((packed << 26) >> 38) as i32;
        Self::from_block_coords(dim, bx, bz)
    }

    /// Packs `(cx, cz)` using Minecraft `ChunkPos.asLong(int, int)` layout `(cx as u32 as u64) | ((cz as u32 as u64) << 32)`.
    #[inline]
    pub const fn to_mc_chunk_long(self) -> i64 {
        ((self.cx as u32 as u64) | ((self.cz as u32 as u64) << 32)) as i64
    }

    #[inline]
    pub const fn from_mc_chunk_long(dim: u16, packed: i64) -> Self {
        let raw = packed as u64;
        let cx = (raw & 0xFFFF_FFFF) as u32 as i32;
        let cz = (raw >> 32) as u32 as i32;
        Self { dim, cx, cz }
    }
}

/// Telemetry category recorded per chunk.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MetricKind {
    BlockEntity = 0,
    Entity = 1,
    Redstone = 2,
    RandomTick = 3,
    Fluid = 4,
}

/// Fixed-size zero-allocation sample pushed from JVM hot-path hooks.
#[derive(Debug, Clone, Copy)]
pub struct MetricSample {
    pub key: ChunkKey,
    pub kind: MetricKind,
    pub nanos: u32,
    pub count: u16,
}

/// Event items placed into the lock-free ring buffer.
#[derive(Debug, Clone, Copy)]
pub enum RingEvent {
    Sample(MetricSample),
    TickEnd { tick: u64, tick_nanos: u64 },
}

/// Lock-free fixed-capacity ring buffer that never blocks the server tick thread.
pub struct TelemetryRing {
    queue: ArrayQueue<RingEvent>,
    total_samples: AtomicU64,
    dropped_samples: AtomicU64,
}

impl TelemetryRing {
    pub fn new(capacity: usize) -> Self {
        Self {
            queue: ArrayQueue::new(capacity.max(1024)),
            total_samples: AtomicU64::new(0),
            dropped_samples: AtomicU64::new(0),
        }
    }

    #[inline]
    pub fn push_sample(&self, sample: MetricSample) {
        self.total_samples.fetch_add(1, Ordering::Relaxed);
        if self.queue.push(RingEvent::Sample(sample)).is_err() {
            self.dropped_samples.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[inline]
    pub fn push_tick_end(&self, tick: u64, tick_nanos: u64) {
        let _ = self.queue.push(RingEvent::TickEnd { tick, tick_nanos });
    }

    #[inline]
    pub fn pop(&self) -> Option<RingEvent> {
        self.queue.pop()
    }

    #[inline]
    pub fn total_samples(&self) -> u64 {
        self.total_samples.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn dropped_samples(&self) -> u64 {
        self.dropped_samples.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

/// Maps dimension names (`"minecraft:overworld"`, etc.) to compact `u16` IDs.
pub struct DimensionRegistry {
    by_name: DashMap<String, u16>,
    names: RwLock<Vec<String>>,
    next_id: AtomicU16,
}

impl Default for DimensionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl DimensionRegistry {
    pub fn new() -> Self {
        let reg = Self {
            by_name: DashMap::new(),
            names: RwLock::new(Vec::new()),
            next_id: AtomicU16::new(0),
        };
        reg.get_or_register("minecraft:overworld");
        reg.get_or_register("minecraft:the_nether");
        reg.get_or_register("minecraft:the_end");
        reg
    }

    pub fn get_or_register(&self, name: &str) -> u16 {
        if let Some(id) = self.by_name.get(name) {
            return *id;
        }
        let mut guard = self.names.write();
        if let Some(id) = self.by_name.get(name) {
            return *id;
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        guard.push(name.to_string());
        self.by_name.insert(name.to_string(), id);
        id
    }

    pub fn get_id(&self, name: &str) -> Option<u16> {
        self.by_name.get(name).map(|v| *v)
    }

    pub fn name(&self, id: u16) -> String {
        let guard = self.names.read();
        guard
            .get(id as usize)
            .cloned()
            .unwrap_or_else(|| format!("unknown:{id}"))
    }

    pub fn all_names(&self) -> Vec<(u16, String)> {
        let guard = self.names.read();
        guard
            .iter()
            .enumerate()
            .map(|(i, n)| (i as u16, n.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_block_pos_unpacks_negative_and_positive() {
        fn pack_mc_block_pos(x: i32, y: i32, z: i32) -> i64 {
            let x_bits = (x as i64 & 0x3FF_FFFF) << 38;
            let z_bits = (z as i64 & 0x3FF_FFFF) << 12;
            let y_bits = y as i64 & 0xFFF;
            x_bits | z_bits | y_bits
        }

        for (x, y, z) in [(0, 64, 0), (-33, -64, 129), (1024, 319, -2049), (-16, 0, -1)] {
            let packed = pack_mc_block_pos(x, y, z);
            let ck = ChunkKey::from_packed_block_pos(0, packed);
            assert_eq!(ck.cx, x >> 4, "failed for x={x}");
            assert_eq!(ck.cz, z >> 4, "failed for z={z}");
        }
    }

    #[test]
    fn chunk_long_roundtrip() {
        let k = ChunkKey::new(1, -17, 42);
        let packed = k.to_mc_chunk_long();
        assert_eq!(ChunkKey::from_mc_chunk_long(1, packed), k);
    }

    #[test]
    fn ring_buffer_non_blocking_on_overflow() {
        let ring = TelemetryRing::new(1024);
        for i in 0..2000u32 {
            ring.push_sample(MetricSample {
                key: ChunkKey::new(0, i as i32, 0),
                kind: MetricKind::Redstone,
                nanos: 100,
                count: 1,
            });
        }
        assert_eq!(ring.total_samples(), 2000);
        assert_eq!(ring.len(), 1024);
        assert_eq!(ring.dropped_samples(), 976);
    }
}
