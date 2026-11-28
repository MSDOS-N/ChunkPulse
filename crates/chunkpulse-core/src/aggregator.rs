use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::config::ChunkPulseConfig;
use crate::quarantine::{QuarantineEntry, QuarantineManager, QuarantineSource};
use crate::telemetry::{ChunkKey, DimensionRegistry, MetricKind, RingEvent, TelemetryRing};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChunkStatus {
    Healthy,
    Warning,
    Quarantined,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkTelemetryView {
    pub dim: String,
    pub dim_idx: u16,
    pub cx: i32,
    pub cz: i32,
    pub status: ChunkStatus,
    pub reason: Option<String>,
    pub ema_ms: f64,
    pub win_20t_ms: f64,
    pub win_100t_ms: f64,
    pub win_1200t_ms: f64,
    pub be_ms: f64,
    pub entity_ms: f64,
    pub redstone_ms: f64,
    pub random_fluid_ms: f64,
    pub redstone_updates_per_tick: u32,
    pub be_ticks_per_tick: u32,
    pub entity_ticks_per_tick: u32,
    pub last_seen_tick: u64,
    pub quarantine: Option<QuarantineEntry>,
    pub sparkline_ms: Vec<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerPositionView {
    pub uuid: String,
    pub name: String,
    pub dim: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub cx: i32,
    pub cz: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEvent {
    pub timestamp_unix: u64,
    pub level: String,
    pub message: String,
    pub dim: Option<String>,
    pub cx: Option<i32>,
    pub cz: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminAlert {
    pub key: ChunkKey,
    pub dim: String,
    pub status: ChunkStatus,
    pub reason: String,
    pub ms_per_tick: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldOverview {
    pub server_tick: u64,
    pub tps: f64,
    pub mspt: f64,
    pub dimensions: Vec<String>,
    pub active_chunks: Vec<ChunkTelemetryView>,
    pub players: Vec<PlayerPositionView>,
    pub quarantined_count: usize,
    pub warning_count: usize,
    pub ring_total_samples: u64,
    pub ring_dropped_samples: u64,
    pub recent_events: Vec<AuditEvent>,
}

impl Default for WorldOverview {
    fn default() -> Self {
        Self {
            server_tick: 0,
            tps: 20.0,
            mspt: 0.0,
            dimensions: vec![
                "minecraft:overworld".to_string(),
                "minecraft:the_nether".to_string(),
                "minecraft:the_end".to_string(),
            ],
            active_chunks: Vec::new(),
            players: Vec::new(),
            quarantined_count: 0,
            warning_count: 0,
            ring_total_samples: 0,
            ring_dropped_samples: 0,
            recent_events: Vec::new(),
        }
    }
}

#[derive(Default, Clone)]
struct TickAccumulator {
    be_ns: u64,
    entity_ns: u64,
    redstone_ns: u64,
    random_fluid_ns: u64,
    be_count: u32,
    entity_count: u32,
    redstone_count: u32,
}

impl TickAccumulator {
    fn total_ns(&self) -> u64 {
        self.be_ns + self.entity_ns + self.redstone_ns + self.random_fluid_ns
    }
}

#[derive(Clone, Copy)]
struct TickSlot {
    total_ns: u64,
}

struct ChunkAccumulator {
    current_tick: TickAccumulator,
    ema_ns: f64,
    ema_be_ns: f64,
    ema_entity_ns: f64,
    ema_redstone_ns: f64,
    ema_random_fluid_ns: f64,
    last_be_count: u32,
    last_entity_count: u32,
    last_redstone_count: u32,
    history_1200t: VecDeque<TickSlot>,
    sparkline_ms: VecDeque<f32>,
    sustain_counter: u32,
    last_seen_tick: u64,
    warned_recently: bool,
}

impl ChunkAccumulator {
    fn new(_key: ChunkKey) -> Self {
        Self {
            current_tick: TickAccumulator::default(),
            ema_ns: 0.0,
            ema_be_ns: 0.0,
            ema_entity_ns: 0.0,
            ema_redstone_ns: 0.0,
            ema_random_fluid_ns: 0.0,
            last_be_count: 0,
            last_entity_count: 0,
            last_redstone_count: 0,
            history_1200t: VecDeque::with_capacity(1200),
            sparkline_ms: VecDeque::with_capacity(60),
            sustain_counter: 0,
            last_seen_tick: 0,
            warned_recently: false,
        }
    }

    fn flush_tick(&mut self, tick: u64, alpha: f64) {
        let total = self.current_tick.total_ns();
        let a = alpha.clamp(0.01, 1.0);
        self.ema_ns = (1.0 - a) * self.ema_ns + a * (total as f64);
        self.ema_be_ns = (1.0 - a) * self.ema_be_ns + a * (self.current_tick.be_ns as f64);
        self.ema_entity_ns =
            (1.0 - a) * self.ema_entity_ns + a * (self.current_tick.entity_ns as f64);
        self.ema_redstone_ns =
            (1.0 - a) * self.ema_redstone_ns + a * (self.current_tick.redstone_ns as f64);
        self.ema_random_fluid_ns = (1.0 - a) * self.ema_random_fluid_ns
            + a * (self.current_tick.random_fluid_ns as f64);

        self.last_be_count = self.current_tick.be_count;
        self.last_entity_count = self.current_tick.entity_count;
        self.last_redstone_count = self.current_tick.redstone_count;

        if total > 0 || self.last_redstone_count > 0 || self.last_be_count > 0 || self.last_entity_count > 0 {
            self.last_seen_tick = tick;
        }

        if self.history_1200t.len() >= 1200 {
            self.history_1200t.pop_front();
        }
        self.history_1200t.push_back(TickSlot { total_ns: total });

        if tick.is_multiple_of(5) {
            if self.sparkline_ms.len() >= 60 {
                self.sparkline_ms.pop_front();
            }
            self.sparkline_ms
                .push_back((self.ema_ns / 1_000_000.0) as f32);
        }

        self.current_tick = TickAccumulator::default();
    }

    fn window_avg_ms(&self, n: usize) -> f64 {
        let len = self.history_1200t.len();
        if len == 0 {
            return 0.0;
        }
        let take = len.min(n);
        let sum: u64 = self
            .history_1200t
            .iter()
            .rev()
            .take(take)
            .map(|s| s.total_ns)
            .sum();
        (sum as f64) / (take as f64) / 1_000_000.0
    }
}

/// stateful telemetry aggregator processing lock-free ring samples into EMA + sliding windows.
pub struct AggregatorEngine {
    chunks: HashMap<ChunkKey, ChunkAccumulator>,
    tick_mspt_history: VecDeque<f64>,
    current_tick: u64,
    players: RwLock<Vec<PlayerPositionView>>,
    latest_overview: RwLock<Arc<WorldOverview>>,
    audit_log: RwLock<VecDeque<AuditEvent>>,
    pending_alerts: RwLock<VecDeque<AdminAlert>>,
}

impl Default for AggregatorEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AggregatorEngine {
    pub fn new() -> Self {
        Self {
            chunks: HashMap::with_capacity(512),
            tick_mspt_history: VecDeque::with_capacity(40),
            current_tick: 0,
            players: RwLock::new(Vec::new()),
            latest_overview: RwLock::new(Arc::new(WorldOverview::default())),
            audit_log: RwLock::new(VecDeque::with_capacity(128)),
            pending_alerts: RwLock::new(VecDeque::with_capacity(64)),
        }
    }

    fn unix_now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    pub fn update_players(&self, list: Vec<PlayerPositionView>) {
        *self.players.write() = list;
    }

    pub fn push_audit(&self, level: &str, message: impl Into<String>, dim: Option<String>, cx: Option<i32>, cz: Option<i32>) {
        let mut guard = self.audit_log.write();
        if guard.len() >= 100 {
            guard.pop_front();
        }
        guard.push_back(AuditEvent {
            timestamp_unix: Self::unix_now(),
            level: level.to_string(),
            message: message.into(),
            dim,
            cx,
            cz,
        });
    }

    pub fn drain_alerts(&self) -> Vec<AdminAlert> {
        let mut guard = self.pending_alerts.write();
        guard.drain(..).collect()
    }

    pub fn overview(&self) -> Arc<WorldOverview> {
        self.latest_overview.read().clone()
    }

    /// Drains pending events from the ring buffer, updates EMA/sliding windows, and evaluates quarantine policies.
    pub fn step(
        &mut self,
        ring: &TelemetryRing,
        dims: &DimensionRegistry,
        quarantine: &QuarantineManager,
        config: &ChunkPulseConfig,
    ) -> bool {
        let mut ticked = false;
        let mut processed = 0usize;

        while let Some(ev) = ring.pop() {
            match ev {
                RingEvent::Sample(s) => {
                    let acc = self
                        .chunks
                        .entry(s.key)
                        .or_insert_with(|| ChunkAccumulator::new(s.key));
                    match s.kind {
                        MetricKind::BlockEntity => {
                            acc.current_tick.be_ns += s.nanos as u64;
                            acc.current_tick.be_count =
                                acc.current_tick.be_count.saturating_add(s.count as u32);
                        }
                        MetricKind::Entity => {
                            acc.current_tick.entity_ns += s.nanos as u64;
                            acc.current_tick.entity_count =
                                acc.current_tick.entity_count.saturating_add(s.count as u32);
                        }
                        MetricKind::Redstone => {
                            acc.current_tick.redstone_ns += s.nanos as u64;
                            acc.current_tick.redstone_count =
                                acc.current_tick.redstone_count.saturating_add(s.count as u32);
                        }
                        MetricKind::RandomTick | MetricKind::Fluid => {
                            acc.current_tick.random_fluid_ns += s.nanos as u64;
                        }
                    }
                }
                RingEvent::TickEnd { tick, tick_nanos } => {
                    ticked = true;
                    self.finish_tick(tick, tick_nanos, dims, quarantine, config);
                }
            }
            processed += 1;
            if processed >= 16_384 {
                break;
            }
        }

        if ticked {
            self.rebuild_snapshot(ring, dims, quarantine, config);
        }
        ticked
    }

    fn finish_tick(
        &mut self,
        tick: u64,
        tick_nanos: u64,
        dims: &DimensionRegistry,
        quarantine: &QuarantineManager,
        config: &ChunkPulseConfig,
    ) {
        self.current_tick = tick;
        if self.tick_mspt_history.len() >= 40 {
            self.tick_mspt_history.pop_front();
        }
        self.tick_mspt_history
            .push_back((tick_nanos as f64) / 1_000_000.0);

        let alpha = config.thresholds.ema_alpha;
        let now_unix = Self::unix_now();
        let mut stale_keys = Vec::new();
        let mut new_audits: Vec<(&'static str, String, String, i32, i32)> = Vec::new();
        let mut new_alerts: Vec<AdminAlert> = Vec::new();

        for (&key, acc) in self.chunks.iter_mut() {
            acc.flush_tick(tick, alpha);

            // Prune cold chunks untouched for > 60s (1200 ticks) and not quarantined
            if tick.saturating_sub(acc.last_seen_tick) > 1200
                && !quarantine.is_quarantined(key)
                && acc.ema_ns < 10_000.0
            {
                stale_keys.push(key);
                continue;
            }

            if quarantine.is_quarantined(key) {
                acc.sustain_counter = 0;
                continue;
            }

            let ema_ms = acc.ema_ns / 1_000_000.0;
            let (is_critical, crit_reason) = Self::check_critical(acc, ema_ms, config);
            if is_critical && config.quarantine.auto_quarantine_enabled {
                let dim_name = dims.name(key.dim);
                if !config.is_whitelisted(&dim_name, key.cx, key.cz)
                    && !quarantine.is_on_auto_cooldown(key, now_unix)
                {
                    acc.sustain_counter += 1;
                    if acc.sustain_counter >= config.thresholds.sustain_ticks.max(1) {
                        let reason_str = crit_reason.unwrap_or_else(|| "Critical spike".to_string());
                        let entry = QuarantineEntry {
                            dim: dim_name.clone(),
                            cx: key.cx,
                            cz: key.cz,
                            reason: reason_str.clone(),
                            source: QuarantineSource::Auto,
                            triggered_at_unix: now_unix,
                            frozen_ms_per_tick: ema_ms,
                            frozen_redstone_updates: acc.last_redstone_count,
                            frozen_block_entities: acc.last_be_count,
                            frozen_entities: acc.last_entity_count,
                        };
                        quarantine.quarantine(key, entry);
                        acc.sustain_counter = 0;
                        new_audits.push((
                            "quarantine",
                            format!("Auto-quarantined chunk ({}, {}) in {dim_name}: {reason_str}", key.cx, key.cz),
                            dim_name.clone(),
                            key.cx,
                            key.cz,
                        ));
                        new_alerts.push(AdminAlert {
                            key,
                            dim: dim_name,
                            status: ChunkStatus::Quarantined,
                            reason: reason_str,
                            ms_per_tick: ema_ms,
                        });
                    }
                }
            } else {
                acc.sustain_counter = acc.sustain_counter.saturating_sub(1);
                if !acc.warned_recently {
                    if let Some(warn_reason) = Self::check_warning(acc, ema_ms, config) {
                        acc.warned_recently = true;
                        let dim_name = dims.name(key.dim);
                        new_audits.push((
                            "warning",
                            format!("Chunk ({}, {}) warning in {dim_name}: {warn_reason}", key.cx, key.cz),
                            dim_name.clone(),
                            key.cx,
                            key.cz,
                        ));
                        new_alerts.push(AdminAlert {
                            key,
                            dim: dim_name,
                            status: ChunkStatus::Warning,
                            reason: warn_reason,
                            ms_per_tick: ema_ms,
                        });
                    }
                } else if ema_ms < config.thresholds.warning_ms_per_tick * 0.6
                    && acc.last_redstone_count < config.thresholds.warning_redstone_updates_per_tick / 2
                {
                    acc.warned_recently = false;
                }
            }
        }

        for k in stale_keys {
            self.chunks.remove(&k);
        }
        for (lvl, msg, dim_name, cx, cz) in new_audits {
            self.push_audit(lvl, msg, Some(dim_name), Some(cx), Some(cz));
        }
        if !new_alerts.is_empty() {
            let mut guard = self.pending_alerts.write();
            for a in new_alerts {
                guard.push_back(a);
            }
        }
    }

    fn dominant_factor(acc: &ChunkAccumulator) -> String {
        let pairs = [
            ("Redstone", acc.ema_redstone_ns, format!("{} upd/t", acc.last_redstone_count)),
            ("BlockEntities", acc.ema_be_ns, format!("{} ticks/t", acc.last_be_count)),
            ("Entities", acc.ema_entity_ns, format!("{} mobs/t", acc.last_entity_count)),
            ("Random/Fluid", acc.ema_random_fluid_ns, "ticks".to_string()),
        ];
        let best = pairs
            .into_iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap();
        format!("{}: {:.2} ms/t ({})", best.0, best.1 / 1_000_000.0, best.2)
    }

    fn check_critical(acc: &ChunkAccumulator, ema_ms: f64, cfg: &ChunkPulseConfig) -> (bool, Option<String>) {
        let t = &cfg.thresholds;
        if ema_ms >= t.quarantine_ms_per_tick {
            return (true, Some(format!("Load {ema_ms:.2} ms/t — {}", Self::dominant_factor(acc))));
        }
        if acc.last_redstone_count >= t.quarantine_redstone_updates_per_tick {
            return (
                true,
                Some(format!(
                    "Redstone storm: {} updates/t ({:.2} ms/t)",
                    acc.last_redstone_count,
                    acc.ema_redstone_ns / 1_000_000.0
                )),
            );
        }
        if acc.last_be_count >= t.quarantine_block_entities {
            return (
                true,
                Some(format!(
                    "Excess BlockEntities: {} ticks/t ({:.2} ms/t)",
                    acc.last_be_count,
                    acc.ema_be_ns / 1_000_000.0
                )),
            );
        }
        if acc.last_entity_count >= t.quarantine_entities {
            return (
                true,
                Some(format!(
                    "Entity overcrowding: {} entities ({:.2} ms/t)",
                    acc.last_entity_count,
                    acc.ema_entity_ns / 1_000_000.0
                )),
            );
        }
        (false, None)
    }

    fn check_warning(acc: &ChunkAccumulator, ema_ms: f64, cfg: &ChunkPulseConfig) -> Option<String> {
        let t = &cfg.thresholds;
        if ema_ms >= t.warning_ms_per_tick {
            return Some(format!("Elevated load {ema_ms:.2} ms/t — {}", Self::dominant_factor(acc)));
        }
        if acc.last_redstone_count >= t.warning_redstone_updates_per_tick {
            return Some(format!(
                "High redstone: {} updates/t ({:.2} ms/t)",
                acc.last_redstone_count,
                acc.ema_redstone_ns / 1_000_000.0
            ));
        }
        if acc.last_be_count >= t.warning_block_entities {
            return Some(format!("Many BlockEntities: {} ticks/t", acc.last_be_count));
        }
        if acc.last_entity_count >= t.warning_entities {
            return Some(format!("Many Entities: {} entities", acc.last_entity_count));
        }
        None
    }

    fn rebuild_snapshot(
        &self,
        ring: &TelemetryRing,
        dims: &DimensionRegistry,
        quarantine: &QuarantineManager,
        config: &ChunkPulseConfig,
    ) {
        let mut active_chunks = Vec::with_capacity(self.chunks.len() + quarantine.count());
        let mut warning_count = 0usize;
        let mut seen = std::collections::HashSet::with_capacity(self.chunks.len());

        for (&key, acc) in &self.chunks {
            seen.insert(key);
            let dim = dims.name(key.dim);
            let q_entry = quarantine.get(key);
            let ema_ms = acc.ema_ns / 1_000_000.0;
            let (status, reason) = if let Some(ref q) = q_entry {
                (ChunkStatus::Quarantined, Some(q.reason.clone()))
            } else if let Some(w) = Self::check_warning(acc, ema_ms, config) {
                warning_count += 1;
                (ChunkStatus::Warning, Some(w))
            } else {
                (ChunkStatus::Healthy, None)
            };

            active_chunks.push(ChunkTelemetryView {
                dim,
                dim_idx: key.dim,
                cx: key.cx,
                cz: key.cz,
                status,
                reason,
                ema_ms,
                win_20t_ms: acc.window_avg_ms(20),
                win_100t_ms: acc.window_avg_ms(100),
                win_1200t_ms: acc.window_avg_ms(1200),
                be_ms: acc.ema_be_ns / 1_000_000.0,
                entity_ms: acc.ema_entity_ns / 1_000_000.0,
                redstone_ms: acc.ema_redstone_ns / 1_000_000.0,
                random_fluid_ms: acc.ema_random_fluid_ns / 1_000_000.0,
                redstone_updates_per_tick: acc.last_redstone_count,
                be_ticks_per_tick: acc.last_be_count,
                entity_ticks_per_tick: acc.last_entity_count,
                last_seen_tick: acc.last_seen_tick,
                quarantine: q_entry,
                sparkline_ms: acc.sparkline_ms.iter().copied().collect(),
            });
        }

        // Include persisted quarantined chunks that had zero ticks yet after server restart
        for (key, q) in quarantine.list() {
            if !seen.contains(&key) {
                active_chunks.push(ChunkTelemetryView {
                    dim: q.dim.clone(),
                    dim_idx: key.dim,
                    cx: key.cx,
                    cz: key.cz,
                    status: ChunkStatus::Quarantined,
                    reason: Some(q.reason.clone()),
                    ema_ms: 0.0,
                    win_20t_ms: 0.0,
                    win_100t_ms: 0.0,
                    win_1200t_ms: 0.0,
                    be_ms: 0.0,
                    entity_ms: 0.0,
                    redstone_ms: 0.0,
                    random_fluid_ms: 0.0,
                    redstone_updates_per_tick: q.frozen_redstone_updates,
                    be_ticks_per_tick: q.frozen_block_entities,
                    entity_ticks_per_tick: q.frozen_entities,
                    last_seen_tick: self.current_tick,
                    quarantine: Some(q),
                    sparkline_ms: Vec::new(),
                });
            }
        }

        active_chunks.sort_by(|a, b| {
            let rank = |s: ChunkStatus| match s {
                ChunkStatus::Quarantined => 0,
                ChunkStatus::Warning => 1,
                ChunkStatus::Healthy => 2,
            };
            rank(a.status)
                .cmp(&rank(b.status))
                .then_with(|| b.ema_ms.total_cmp(&a.ema_ms))
        });

        let mspt = if self.tick_mspt_history.is_empty() {
            0.0
        } else {
            self.tick_mspt_history.iter().sum::<f64>() / (self.tick_mspt_history.len() as f64)
        };
        let tps = if mspt <= 50.0 {
            20.0
        } else {
            (1000.0 / mspt).min(20.0)
        };

        let overview = WorldOverview {
            server_tick: self.current_tick,
            tps,
            mspt,
            dimensions: dims.all_names().into_iter().map(|(_, n)| n).collect(),
            quarantined_count: quarantine.count(),
            warning_count,
            active_chunks,
            players: self.players.read().clone(),
            ring_total_samples: ring.total_samples(),
            ring_dropped_samples: ring.dropped_samples(),
            recent_events: self.audit_log.read().iter().rev().cloned().collect(),
        };

        *self.latest_overview.write() = Arc::new(overview);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::MetricSample;

    #[test]
    fn aggregator_promotes_heavy_chunk_to_quarantine() {
        let ring = TelemetryRing::new(4096);
        let dims = DimensionRegistry::new();
        let quarantine = QuarantineManager::new();
        let mut cfg = ChunkPulseConfig::default();
        cfg.thresholds.sustain_ticks = 3;
        cfg.thresholds.ema_alpha = 0.8;
        cfg.whitelist.protect_spawn_radius_chunks = 0;

        let mut agg = AggregatorEngine::new();
        let lag_chunk = ChunkKey::new(0, 12, -8);

        for tick in 1..=6u64 {
            ring.push_sample(MetricSample {
                key: lag_chunk,
                kind: MetricKind::Redstone,
                nanos: 15_000_000, // 15 ms
                count: 3200,
            });
            ring.push_tick_end(tick, 18_000_000);
            agg.step(&ring, &dims, &quarantine, &cfg);
        }

        assert!(quarantine.is_quarantined(lag_chunk));
        let ov = agg.overview();
        assert_eq!(ov.quarantined_count, 1);
        assert_eq!(ov.active_chunks[0].status, ChunkStatus::Quarantined);
    }

    #[test]
    fn players_persist_across_aggregator_ticks() {
        let ring = TelemetryRing::new(1024);
        let dims = DimensionRegistry::new();
        let quarantine = QuarantineManager::new();
        let cfg = ChunkPulseConfig::default();
        let mut agg = AggregatorEngine::new();

        agg.update_players(vec![PlayerPositionView {
            uuid: "0000-0000".to_string(),
            name: "MSDOS_N".to_string(),
            dim: "minecraft:overworld".to_string(),
            x: 16.5,
            y: 70.0,
            z: -32.2,
            cx: 1,
            cz: -2,
        }]);

        for tick in 1..=5u64 {
            ring.push_tick_end(tick, 1_000_000);
            agg.step(&ring, &dims, &quarantine, &cfg);
            let ov = agg.overview();
            assert_eq!(ov.players.len(), 1);
            assert_eq!(ov.players[0].name, "MSDOS_N");
        }
    }
}
