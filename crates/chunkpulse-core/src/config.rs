use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChunkPulseConfig {
    pub thresholds: ThresholdsConfig,
    pub quarantine: QuarantinePolicyConfig,
    pub whitelist: WhitelistConfig,
    pub web: WebConfig,
    pub undo: UndoConfig,
    pub notifications: NotificationsConfig,
    pub purge: PurgeConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ThresholdsConfig {
    /// EMA smoothing factor in (0.0, 1.0]. Lower = smoother across ticks.
    pub ema_alpha: f64,
    /// Chunk load in ms/tick triggering Warning status.
    pub warning_ms_per_tick: f64,
    /// Chunk load in ms/tick triggering Auto-Quarantine.
    pub quarantine_ms_per_tick: f64,
    /// Redstone updates/tick triggering Warning.
    pub warning_redstone_updates_per_tick: u32,
    /// Redstone updates/tick triggering Auto-Quarantine.
    pub quarantine_redstone_updates_per_tick: u32,
    /// Ticked BlockEntities/chunk triggering Warning.
    pub warning_block_entities: u32,
    /// Ticked BlockEntities/chunk triggering Auto-Quarantine.
    pub quarantine_block_entities: u32,
    /// Active non-player Entities/chunk triggering Warning.
    pub warning_entities: u32,
    /// Active non-player Entities/chunk triggering Auto-Quarantine.
    pub quarantine_entities: u32,
    /// Number of consecutive ticks a chunk must exceed quarantine thresholds before isolation.
    pub sustain_ticks: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct QuarantinePolicyConfig {
    /// Automatically isolate chunks exceeding critical thresholds.
    pub auto_quarantine_enabled: bool,
    /// Minimum cooldown seconds before a manually unfrozen chunk can be auto-quarantined again.
    pub re_quarantine_cooldown_secs: u64,
    /// Block piston pushes attempting to push into or out of a quarantined chunk.
    pub block_piston_border_crossing: bool,
    /// Allow players to pick up dropped items even while inside a quarantined chunk.
    pub allow_player_item_pickup: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WhitelistConfig {
    /// Protect spawn area chunks around (0, 0) in Overworld.
    pub protect_spawn_radius_chunks: i32,
    /// Individual whitelisted chunks: e.g. `"minecraft:overworld:0,0"`.
    pub chunks: Vec<String>,
    /// Rectangular protected regions: `{ dim, min_cx, min_cz, max_cx, max_cz }`.
    pub regions: Vec<WhitelistedRegion>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhitelistedRegion {
    pub dim: String,
    pub min_cx: i32,
    pub min_cz: i32,
    pub max_cx: i32,
    pub max_cz: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WebConfig {
    pub enabled: bool,
    pub bind_addr: String,
    pub port: u16,
    /// Optional external base URL printed by `/pulse web`, e.g. `"https://panel.example.com"`.
    pub public_url: Option<String>,
    /// One-time `/pulse web` login token lifetime in seconds.
    pub token_ttl_secs: u64,
    /// Exchanged session token lifetime in seconds.
    pub session_ttl_secs: u64,
    /// WebSocket telemetry push interval in milliseconds.
    pub ws_push_interval_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UndoConfig {
    /// Zstd compression level (1..=19).
    pub zstd_level: i32,
    /// Maximum snapshots kept per chunk.
    pub max_snapshots_per_chunk: usize,
    /// Total undo storage cap in MiB.
    pub max_total_disk_mb: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NotificationsConfig {
    pub notify_admins_in_chat: bool,
    pub notify_nearby_players_actionbar: bool,
    pub nearby_player_radius_chunks: i32,
    pub required_op_level: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PurgeConfig {
    pub remove_item_drops: bool,
    pub remove_projectiles: bool,
    pub remove_hostile_mobs: bool,
    pub remove_xp_orbs: bool,
    pub clear_scheduled_ticks: bool,
}

impl Default for ChunkPulseConfig {
    fn default() -> Self {
        Self {
            thresholds: ThresholdsConfig::default(),
            quarantine: QuarantinePolicyConfig::default(),
            whitelist: WhitelistConfig::default(),
            web: WebConfig::default(),
            undo: UndoConfig::default(),
            notifications: NotificationsConfig::default(),
            purge: PurgeConfig::default(),
        }
    }
}

impl Default for ThresholdsConfig {
    fn default() -> Self {
        Self {
            ema_alpha: 0.15,
            warning_ms_per_tick: 4.5,
            quarantine_ms_per_tick: 12.0,
            warning_redstone_updates_per_tick: 600,
            quarantine_redstone_updates_per_tick: 2500,
            warning_block_entities: 80,
            quarantine_block_entities: 250,
            warning_entities: 90,
            quarantine_entities: 250,
            sustain_ticks: 20,
        }
    }
}

impl Default for QuarantinePolicyConfig {
    fn default() -> Self {
        Self {
            auto_quarantine_enabled: true,
            re_quarantine_cooldown_secs: 60,
            block_piston_border_crossing: true,
            allow_player_item_pickup: true,
        }
    }
}

impl Default for WhitelistConfig {
    fn default() -> Self {
        Self {
            protect_spawn_radius_chunks: 2,
            chunks: Vec::new(),
            regions: Vec::new(),
        }
    }
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            bind_addr: "127.0.0.1".to_string(),
            port: 8765,
            public_url: None,
            token_ttl_secs: 300,
            session_ttl_secs: 43_200,
            ws_push_interval_ms: 350,
        }
    }
}

impl Default for UndoConfig {
    fn default() -> Self {
        Self {
            zstd_level: 6,
            max_snapshots_per_chunk: 5,
            max_total_disk_mb: 512,
        }
    }
}

impl Default for NotificationsConfig {
    fn default() -> Self {
        Self {
            notify_admins_in_chat: true,
            notify_nearby_players_actionbar: true,
            nearby_player_radius_chunks: 4,
            required_op_level: 2,
        }
    }
}

impl Default for PurgeConfig {
    fn default() -> Self {
        Self {
            remove_item_drops: true,
            remove_projectiles: true,
            remove_hostile_mobs: false,
            remove_xp_orbs: true,
            clear_scheduled_ticks: true,
        }
    }
}

impl ChunkPulseConfig {
    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        if path.is_file() {
            let raw = fs::read_to_string(path)
                .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
            let cfg: Self = toml::from_str(&raw)
                .map_err(|e| format!("Failed to parse {}: {e}", path.display()))?;
            Ok(cfg)
        } else {
            let cfg = Self::default();
            cfg.save(path)?;
            Ok(cfg)
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let body = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(path, body).map_err(|e| format!("Failed to write {}: {e}", path.display()))
    }

    pub fn is_whitelisted(&self, dim: &str, cx: i32, cz: i32) -> bool {
        if dim == "minecraft:overworld" && self.whitelist.protect_spawn_radius_chunks >= 0 {
            let r = self.whitelist.protect_spawn_radius_chunks;
            if cx.abs() <= r && cz.abs() <= r {
                return true;
            }
        }
        let exact = format!("{dim}:{cx},{cz}");
        if self.whitelist.chunks.iter().any(|c| c == &exact) {
            return true;
        }
        self.whitelist.regions.iter().any(|reg| {
            reg.dim == dim
                && cx >= reg.min_cx.min(reg.max_cx)
                && cx <= reg.min_cx.max(reg.max_cx)
                && cz >= reg.min_cz.min(reg.max_cz)
                && cz <= reg.min_cz.max(reg.max_cz)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitelist_checks_spawn_exact_and_regions() {
        let mut cfg = ChunkPulseConfig::default();
        cfg.whitelist.chunks.push("minecraft:the_nether:10,-5".to_string());
        cfg.whitelist.regions.push(WhitelistedRegion {
            dim: "minecraft:overworld".to_string(),
            min_cx: 20,
            min_cz: 30,
            max_cx: 25,
            max_cz: 35,
        });

        assert!(cfg.is_whitelisted("minecraft:overworld", 2, -2));
        assert!(!cfg.is_whitelisted("minecraft:overworld", 3, 0));
        assert!(cfg.is_whitelisted("minecraft:overworld", 22, 33));
        assert!(cfg.is_whitelisted("minecraft:the_nether", 10, -5));
        assert!(!cfg.is_whitelisted("minecraft:the_end", 0, 0));
    }
}
