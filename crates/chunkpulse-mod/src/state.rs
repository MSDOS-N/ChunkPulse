use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use chunkpulse_core::aggregator::AdminAlert;
use chunkpulse_core::{
    ActionQueue, AggregatorEngine, ChunkKey, ChunkPulseConfig, DimensionRegistry, MetricKind,
    MetricSample, PlayerPositionView, QuarantineManager, SnapshotSummary, TelemetryRing, UndoStore,
    WorldOverview,
};
use chunkpulse_web::{AuthManager, WebContext, WebServerHandle};
use fabric_rs::jni::objects::{GlobalRef, JObject, JValue};
use fabric_rs::jni::JNIEnv;
use parking_lot::{Mutex, RwLock};

pub struct PulseRuntime {
    pub config: Arc<RwLock<ChunkPulseConfig>>,
    pub config_path: PathBuf,
    pub quarantine_path: PathBuf,
    pub undo_store: RwLock<Arc<UndoStore>>,
    pub dims: Arc<DimensionRegistry>,
    pub ring: Arc<TelemetryRing>,
    pub quarantine: Arc<QuarantineManager>,
    pub action_queue: Arc<ActionQueue>,
    pub auth: Arc<AuthManager>,
    pub overview_cache: Arc<RwLock<Arc<WorldOverview>>>,
    pub players_cache: Arc<RwLock<Vec<PlayerPositionView>>>,
    pub audit_queue: Mutex<VecDeque<(String, String, Option<String>, Option<i32>, Option<i32>)>>,
    pub pending_alerts: Mutex<VecDeque<AdminAlert>>,
    pub web_handle: Mutex<Option<WebServerHandle>>,
    pub dim_refs: RwLock<Vec<(GlobalRef, u16)>>,
    pub server_tick: AtomicU64,
    pub tick_start_nanos: Mutex<Option<Instant>>,
    pub running: AtomicBool,
    pub local_hud_status: RwLock<Option<(String, i32, i32, String)>>,
}

static RUNTIME: OnceLock<Arc<PulseRuntime>> = OnceLock::new();

pub fn runtime() -> Option<&'static Arc<PulseRuntime>> {
    RUNTIME.get()
}

pub fn init_or_get_runtime() -> Arc<PulseRuntime> {
    RUNTIME
        .get_or_init(|| {
            let config_dir = PathBuf::from("config").join("chunkpulse");
            let config_path = config_dir.join("config.toml");
            let quarantine_path = config_dir.join("quarantined.json");
            let config = ChunkPulseConfig::load_or_create(&config_path).unwrap_or_default();

            let undo_dir = PathBuf::from("world").join("chunkpulse").join("undo");
            let undo_store = Arc::new(UndoStore::new(
                undo_dir,
                config.undo.zstd_level,
                config.undo.max_snapshots_per_chunk,
                config.undo.max_total_disk_mb,
            ));

            let dims = Arc::new(DimensionRegistry::new());
            let quarantine = Arc::new(QuarantineManager::new());
            let _ = quarantine.load_from_file(&quarantine_path, &dims);

            let ring = Arc::new(TelemetryRing::new(65_536));
            let action_queue = Arc::new(ActionQueue::new());
            let auth = Arc::new(AuthManager::new());
            let overview_cache = Arc::new(RwLock::new(Arc::new(WorldOverview::default())));
            let players_cache = Arc::new(RwLock::new(Vec::new()));

            let rt = Arc::new(PulseRuntime {
                config: Arc::new(RwLock::new(config)),
                config_path,
                quarantine_path,
                undo_store: RwLock::new(undo_store),
                dims,
                ring,
                quarantine,
                action_queue,
                auth,
                overview_cache,
                players_cache,
                audit_queue: Mutex::new(VecDeque::with_capacity(64)),
                pending_alerts: Mutex::new(VecDeque::with_capacity(64)),
                web_handle: Mutex::new(None),
                dim_refs: RwLock::new(Vec::with_capacity(8)),
                server_tick: AtomicU64::new(0),
                tick_start_nanos: Mutex::new(None),
                running: AtomicBool::new(true),
                local_hud_status: RwLock::new(None),
            });

            spawn_aggregator_worker(Arc::clone(&rt));
            rt
        })
        .clone()
}

fn spawn_aggregator_worker(rt: Arc<PulseRuntime>) {
    let _ = std::thread::Builder::new()
        .name("chunkpulse-aggregator".to_string())
        .spawn(move || {
            let mut engine = AggregatorEngine::new();
            while rt.running.load(Ordering::Relaxed) {
                // Drain queued external audit events (from commands/actions)
                {
                    let mut q = rt.audit_queue.lock();
                    while let Some((lvl, msg, dim, cx, cz)) = q.pop_front() {
                        engine.push_audit(&lvl, msg, dim, cx, cz);
                    }
                }

                engine.update_players(rt.players_cache.read().clone());
                let cfg = rt.config.read().clone();
                let before_quar = rt.quarantine.epoch();
                let ticked = engine.step(&rt.ring, &rt.dims, &rt.quarantine, &cfg);
                if ticked {
                    *rt.overview_cache.write() = engine.overview();
                    let alerts = engine.drain_alerts();
                    if !alerts.is_empty() {
                        let mut pq = rt.pending_alerts.lock();
                        for a in alerts {
                            pq.push_back(a);
                        }
                    }
                    if rt.quarantine.epoch() != before_quar {
                        let _ = rt.quarantine.save_to_file(&rt.quarantine_path);
                    }
                }

                std::thread::sleep(Duration::from_millis(20));
            }
        });
}

impl PulseRuntime {
    pub fn set_world_undo_dir(&self, world_dir: PathBuf) {
        let cfg = self.config.read();
        let undo_dir = world_dir.join("chunkpulse").join("undo");
        *self.undo_store.write() = Arc::new(UndoStore::new(
            undo_dir,
            cfg.undo.zstd_level,
            cfg.undo.max_snapshots_per_chunk,
            cfg.undo.max_total_disk_mb,
        ));
    }

    pub fn start_web_server(&self) -> Result<String, String> {
        let mut guard = self.web_handle.lock();
        if let Some(ref existing) = *guard {
            return Ok(existing.bound_addr.clone());
        }
        if !self.config.read().web.enabled {
            return Err("Web UI disabled in config.toml".to_string());
        }
        let ov_ref = Arc::clone(&self.overview_cache);
        let overview_provider = Arc::new(move || ov_ref.read().clone());

        let rt_ref = runtime()
            .cloned()
            .ok_or_else(|| "Runtime not initialized".to_string())?;
        let snapshots_provider = Arc::new(move |dim: &str, cx: i32, cz: i32| -> Vec<SnapshotSummary> {
            let store = rt_ref.undo_store.read().clone();
            store.list_for_chunk(dim, cx, cz).unwrap_or_default()
        });

        let web_ctx = WebContext::new(
            Arc::clone(&self.auth),
            Arc::clone(&self.config),
            overview_provider,
            snapshots_provider,
            Arc::clone(&self.action_queue),
        );
        let handle = WebServerHandle::start(web_ctx)?;
        let addr = handle.bound_addr.clone();
        *guard = Some(handle);
        Ok(addr)
    }

    pub fn stop_web_server(&self) {
        if let Some(h) = self.web_handle.lock().take() {
            h.shutdown();
        }
        self.dim_refs.write().clear();
    }

    pub fn reload_config(&self) -> Result<(), String> {
        let fresh = ChunkPulseConfig::load_or_create(&self.config_path)?;
        *self.config.write() = fresh;
        self.push_audit("info", "Reloaded config/chunkpulse/config.toml", None, None, None);
        Ok(())
    }

    pub fn push_audit(
        &self,
        level: &str,
        message: impl Into<String>,
        dim: Option<String>,
        cx: Option<i32>,
        cz: Option<i32>,
    ) {
        self.audit_queue
            .lock()
            .push_back((level.to_string(), message.into(), dim, cx, cz));
    }

    /// Resolves a `Level` (`ServerLevel`) `JObject` to a compact `u16` dimension ID with zero allocations on cache hit.
    pub fn resolve_level_dim_id(&self, env: &mut JNIEnv<'_>, level_obj: &JObject<'_>) -> Option<u16> {
        if level_obj.is_null() {
            return None;
        }
        {
            let guard = self.dim_refs.read();
            for (gref, id) in guard.iter() {
                if env.is_same_object(level_obj, gref.as_obj()).unwrap_or(false) {
                    return Some(*id);
                }
            }
        }

        // Slow path (once per loaded dimension): extract ResourceKey<Level> -> Identifier -> String
        let dim_name = extract_level_dimension_name(env, level_obj)?;
        let id = self.dims.get_or_register(&dim_name);
        if let Ok(gref) = env.new_global_ref(level_obj) {
            let mut guard = self.dim_refs.write();
            if !guard.iter().any(|(g, _)| env.is_same_object(level_obj, g.as_obj()).unwrap_or(false)) {
                guard.push((gref, id));
            }
        }
        Some(id)
    }

    #[inline]
    pub fn push_metric(&self, key: ChunkKey, kind: MetricKind, nanos: u32, count: u16) {
        self.ring.push_sample(MetricSample {
            key,
            kind,
            nanos,
            count,
        });
    }
}

fn extract_level_dimension_name(env: &mut JNIEnv<'_>, level_obj: &JObject<'_>) -> Option<String> {
    let rk_cls = fabric_rs::jni_cache::find_class_mapped(env, "net/minecraft/resources/ResourceKey").ok()?;
    let mapped_lvl_cls = fabric_rs::mappings::remap_class(env, "net/minecraft/world/level/Level").into_owned();
    let mid_dim = fabric_rs::mappings::remap_method(
        env,
        "net/minecraft/world/level/Level",
        "dimension",
        "()Lnet/minecraft/resources/ResourceKey;",
    )
    .into_owned();
    let desc_dim = fabric_rs::mappings::remap_descriptor(env, "()Lnet/minecraft/resources/ResourceKey;");

    let _ = rk_cls;
    let level_cls = env.find_class(&mapped_lvl_cls).ok()?;
    let mid = env.get_method_id(&level_cls, &mid_dim, &desc_dim).ok()?;
    let rk_val = unsafe { env.call_method_unchecked(level_obj, mid, fabric_rs::jni::signature::ReturnType::Object, &[]) }.ok()?;
    let rk_obj = rk_val.l().ok()?;
    if rk_obj.is_null() {
        return None;
    }

    // ResourceKey.location() -> Identifier (on <=1.21.11) or identifier() (on 26.3)
    let ident_obj = match env.call_method(&rk_obj, "identifier", "()Lnet/minecraft/resources/Identifier;", &[]) {
        Ok(v) => v.l().ok()?,
        Err(_) => {
            let _ = env.exception_clear();
            let loc_method = fabric_rs::mappings::remap_method(
                env,
                "net/minecraft/resources/ResourceKey",
                "location",
                "()Lnet/minecraft/resources/ResourceLocation;",
            )
            .into_owned();
            let loc_desc = fabric_rs::mappings::remap_descriptor(env, "()Lnet/minecraft/resources/ResourceLocation;");
            env.call_method(&rk_obj, &loc_method, &loc_desc, &[])
                .ok()?
                .l()
                .ok()?
        }
    };
    let jstr_obj = env
        .call_method(&ident_obj, "toString", "()Ljava/lang/String;", &[])
        .ok()?
        .l()
        .ok()?;
    let jstr = fabric_rs::jni::objects::JString::from(jstr_obj);
    let s: String = env.get_string(&jstr).ok()?.into();
    let _ = JValue::Void;
    Some(s)
}
