pub mod purge;
pub mod regen;
pub mod snapshot;

use std::sync::OnceLock;

use chunkpulse_core::{
    ActionRequest, ActionResult, ChunkActionKind, ChunkKey, ChunkStatus, PlayerPositionView,
    QuarantineEntry, QuarantineSource,
};
use fabric_rs::api::{MinecraftServer, Player, ServerLevel};
use fabric_rs::jni::objects::{JObject, JValue};
use fabric_rs::jni_cache::{call_method_cached, CachedMethodId};
use fabric_rs::{FabricError, JvmContext, McObject};

use crate::compat::has_admin_permission;
use crate::state::{runtime, PulseRuntime};

pub fn find_server_level<'local>(
    rt: &PulseRuntime,
    ctx: &mut JvmContext<'local>,
    server: &MinecraftServer<'local>,
    dim_name: &str,
) -> Result<Option<ServerLevel<'local>>, FabricError> {
    static GET_ALL: OnceLock<CachedMethodId> = OnceLock::new();
    static ITER: OnceLock<CachedMethodId> = OnceLock::new();
    static HAS_NEXT: OnceLock<CachedMethodId> = OnceLock::new();
    static NEXT: OnceLock<CachedMethodId> = OnceLock::new();

    let iterable = call_method_cached(
        &GET_ALL,
        &mut ctx.env,
        server.as_jobject(),
        "net/minecraft/server/MinecraftServer",
        "getAllLevels",
        "()Ljava/lang/Iterable;",
        &[],
    )?
    .l()?;
    let iter = call_method_cached(
        &ITER,
        &mut ctx.env,
        &iterable,
        "java/lang/Iterable",
        "iterator",
        "()Ljava/util/Iterator;",
        &[],
    )?
    .l()?;

    loop {
        let has = call_method_cached(
            &HAS_NEXT,
            &mut ctx.env,
            &iter,
            "java/util/Iterator",
            "hasNext",
            "()Z",
            &[],
        )?
        .z()?;
        if !has {
            break;
        }
        let lvl_obj = call_method_cached(
            &NEXT,
            &mut ctx.env,
            &iter,
            "java/util/Iterator",
            "next",
            "()Ljava/lang/Object;",
            &[],
        )?
        .l()?;
        if let Some(dim_id) = rt.resolve_level_dim_id(&mut ctx.env, &lvl_obj) {
            if rt.dims.name(dim_id) == dim_name {
                return Ok(Some(ServerLevel::from_jobject(lvl_obj)));
            }
        }
    }
    Ok(None)
}

pub fn process_pending_actions<'local>(ctx: &mut JvmContext<'local>, server: &MinecraftServer<'local>) {
    let Some(rt) = runtime() else {
        return;
    };
    let mut processed = 0;
    while processed < 4 {
        let Some(req) = rt.action_queue.pop() else {
            break;
        };
        let res = execute_action(rt, ctx, server, &req);
        let _ = req.reply.send(res);
        processed += 1;
    }
}

fn execute_action<'local>(
    rt: &PulseRuntime,
    ctx: &mut JvmContext<'local>,
    server: &MinecraftServer<'local>,
    req: &ActionRequest,
) -> ActionResult {
    let dim_id = rt.dims.get_or_register(&req.dim);
    let key = ChunkKey::new(dim_id, req.cx, req.cz);

    match &req.action {
        ChunkActionKind::Quarantine { reason } => {
            if rt.config.read().is_whitelisted(&req.dim, req.cx, req.cz) {
                return ActionResult::err(format!(
                    "Chunk ({}, {}) in {} is protected by whitelist",
                    req.cx, req.cz, req.dim
                ));
            }
            let rsn = reason
                .clone()
                .unwrap_or_else(|| format!("Manual quarantine by {}", req.actor));
            let entry = QuarantineEntry {
                dim: req.dim.clone(),
                cx: req.cx,
                cz: req.cz,
                reason: rsn.clone(),
                source: QuarantineSource::Manual,
                triggered_at_unix: chunkpulse_core::QuarantineManager::unix_now(),
                frozen_ms_per_tick: 0.0,
                frozen_redstone_updates: 0,
                frozen_block_entities: 0,
                frozen_entities: 0,
            };
            rt.quarantine.quarantine(key, entry);
            let _ = rt.quarantine.save_to_file(&rt.quarantine_path);
            rt.push_audit(
                "quarantine",
                format!("{} quarantined ({}, {}) in {}: {}", req.actor, req.cx, req.cz, req.dim, rsn),
                Some(req.dim.clone()),
                Some(req.cx),
                Some(req.cz),
            );
            ActionResult::ok(format!("Chunk ({}, {}) quarantined", req.cx, req.cz))
        }
        ChunkActionKind::Unfreeze => {
            let cooldown = rt.config.read().quarantine.re_quarantine_cooldown_secs;
            if rt.quarantine.unfreeze(key, cooldown).is_some() {
                let _ = rt.quarantine.save_to_file(&rt.quarantine_path);
                rt.push_audit(
                    "info",
                    format!("{} unfroze ({}, {}) in {}", req.actor, req.cx, req.cz, req.dim),
                    Some(req.dim.clone()),
                    Some(req.cx),
                    Some(req.cz),
                );
                ActionResult::ok(format!(
                    "Chunk ({}, {}) unfrozen (auto-quarantine cooldown {}s)",
                    req.cx, req.cz, cooldown
                ))
            } else {
                ActionResult::err(format!("Chunk ({}, {}) is not quarantined", req.cx, req.cz))
            }
        }
        ChunkActionKind::Purge => {
            let level = match find_server_level(rt, ctx, server, &req.dim) {
                Ok(Some(l)) => l,
                Ok(None) => return ActionResult::err(format!("Dimension {} not loaded", req.dim)),
                Err(e) => return ActionResult::err(format!("Level lookup failed: {e}")),
            };
            match purge::purge_chunk(rt, ctx, &level, req.cx, req.cz) {
                Ok(summary) => {
                    rt.push_audit(
                        "info",
                        format!("{} purged ({}, {}) in {}: {}", req.actor, req.cx, req.cz, req.dim, summary),
                        Some(req.dim.clone()),
                        Some(req.cx),
                        Some(req.cz),
                    );
                    ActionResult::ok(summary)
                }
                Err(e) => ActionResult::err(format!("Purge failed: {e}")),
            }
        }
        ChunkActionKind::Regenerate => {
            let level = match find_server_level(rt, ctx, server, &req.dim) {
                Ok(Some(l)) => l,
                Ok(None) => return ActionResult::err(format!("Dimension {} not loaded", req.dim)),
                Err(e) => return ActionResult::err(format!("Level lookup failed: {e}")),
            };
            match regen::regenerate_chunk_with_undo(rt, ctx, &level, &req.dim, req.cx, req.cz, &req.actor) {
                Ok((msg, snap_id)) => {
                    rt.push_audit(
                        "warning",
                        format!("{} regenerated ({}, {}) in {} [undo: {}]", req.actor, req.cx, req.cz, req.dim, snap_id),
                        Some(req.dim.clone()),
                        Some(req.cx),
                        Some(req.cz),
                    );
                    ActionResult::ok_with_snapshot(msg, snap_id)
                }
                Err(e) => ActionResult::err(format!("Regenerate failed: {e}")),
            }
        }
        ChunkActionKind::Undo { snapshot_id } => {
            let level = match find_server_level(rt, ctx, server, &req.dim) {
                Ok(Some(l)) => l,
                Ok(None) => return ActionResult::err(format!("Dimension {} not loaded", req.dim)),
                Err(e) => return ActionResult::err(format!("Level lookup failed: {e}")),
            };
            match regen::undo_chunk_from_snapshot(rt, ctx, &level, &req.dim, req.cx, req.cz, snapshot_id.as_deref()) {
                Ok(msg) => {
                    rt.push_audit(
                        "info",
                        format!("{} restored undo snapshot for ({}, {}) in {}: {}", req.actor, req.cx, req.cz, req.dim, msg),
                        Some(req.dim.clone()),
                        Some(req.cx),
                        Some(req.cz),
                    );
                    ActionResult::ok(msg)
                }
                Err(e) => ActionResult::err(format!("Undo failed: {e}")),
            }
        }
    }
}

pub fn collect_players_and_dispatch_alerts<'local>(
    ctx: &mut JvmContext<'local>,
    server: &MinecraftServer<'local>,
) {
    let Some(rt) = runtime() else {
        return;
    };
    let alerts: Vec<_> = {
        let mut guard = rt.pending_alerts.lock();
        guard.drain(..).collect()
    };

    static GET_PL: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_PLAYERS: OnceLock<CachedMethodId> = OnceLock::new();
    static SIZE_MID: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_MID: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_NAME: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_UUID: OnceLock<CachedMethodId> = OnceLock::new();
    static CREATE_SRC: OnceLock<CachedMethodId> = OnceLock::new();

    let Ok(pl) = call_method_cached(
        &GET_PL,
        &mut ctx.env,
        server.as_jobject(),
        "net/minecraft/server/MinecraftServer",
        "getPlayerList",
        "()Lnet/minecraft/server/players/PlayerList;",
        &[],
    )
    .and_then(|v| Ok(v.l()?)) else {
        return;
    };
    let Ok(players_list) = call_method_cached(
        &GET_PLAYERS,
        &mut ctx.env,
        &pl,
        "net/minecraft/server/players/PlayerList",
        "getPlayers",
        "()Ljava/util/List;",
        &[],
    )
    .and_then(|v| Ok(v.l()?)) else {
        return;
    };
    let size = call_method_cached(
        &SIZE_MID,
        &mut ctx.env,
        &players_list,
        "java/util/List",
        "size",
        "()I",
        &[],
    )
    .and_then(|v| Ok(v.i()?))
    .unwrap_or(0);

    let cfg = rt.config.read().clone();
    let mut positions = Vec::with_capacity(size.max(0) as usize);

    for i in 0..size {
        let Ok(p_obj) = call_method_cached(
            &GET_MID,
            &mut ctx.env,
            &players_list,
            "java/util/List",
            "get",
            "(I)Ljava/lang/Object;",
            &[JValue::Int(i)],
        )
        .and_then(|v| Ok(v.l()?)) else {
            continue;
        };
        if p_obj.is_null() {
            continue;
        }
        let player = Player::from_jobject(p_obj);
        let Ok(lvl) = fabric_rs::api::Entity::from_jobject(unsafe { JObject::from_raw(player.as_jobject().as_raw()) })
            .get_level(ctx)
        else {
            continue;
        };
        let dim_id = rt
            .resolve_level_dim_id(&mut ctx.env, lvl.as_jobject())
            .unwrap_or(0);
        let dim_name = rt.dims.name(dim_id);
        let ent = fabric_rs::api::Entity::from_jobject(unsafe { JObject::from_raw(player.as_jobject().as_raw()) });
        let x = ent.get_x(ctx).unwrap_or(0.0);
        let y = ent.get_y(ctx).unwrap_or(0.0);
        let z = ent.get_z(ctx).unwrap_or(0.0);
        std::mem::forget(ent);
        let cx = (x.floor() as i32) >> 4;
        let cz = (z.floor() as i32) >> 4;

        let name = call_method_cached(
            &GET_NAME,
            &mut ctx.env,
            player.as_jobject(),
            "net/minecraft/world/entity/player/Player",
            "getScoreboardName",
            "()Ljava/lang/String;",
            &[],
        )
        .and_then(|v| {
            let o = v.l()?;
            ctx.get_string(&o)
        })
        .unwrap_or_else(|_| "Player".to_string());

        let uuid = call_method_cached(
            &GET_UUID,
            &mut ctx.env,
            player.as_jobject(),
            "net/minecraft/world/entity/Entity",
            "getStringUUID",
            "()Ljava/lang/String;",
            &[],
        )
        .and_then(|v| {
            let o = v.l()?;
            ctx.get_string(&o)
        })
        .unwrap_or_default();

        positions.push(PlayerPositionView {
            uuid,
            name,
            dim: dim_name.clone(),
            x,
            y,
            z,
            cx,
            cz,
        });

        // Show subtle actionbar notice when standing inside a quarantined chunk every 40 ticks
        if rt.server_tick.load(std::sync::atomic::Ordering::Relaxed) % 40 == 0
            && rt.quarantine.is_quarantined(ChunkKey::new(dim_id, cx, cz))
        {
            let _ = player.send_actionbar(
                ctx,
                &format!("§c[ChunkPulse] Chunk ({cx}, {cz}) is QUARANTINED — automation paused; player actions allowed"),
                true,
            );
        }

        // Admin & nearby notifications for newly triggered alerts
        if !alerts.is_empty() {
            let is_admin = if cfg.notifications.notify_admins_in_chat {
                if let Ok(src) = call_method_cached(
                    &CREATE_SRC,
                    &mut ctx.env,
                    player.as_jobject(),
                    "net/minecraft/world/entity/Entity",
                    "createCommandSourceStack",
                    "()Lnet/minecraft/commands/CommandSourceStack;",
                    &[],
                )
                .and_then(|v| Ok(v.l()?))
                {
                    has_admin_permission(ctx, &src, cfg.notifications.required_op_level)
                } else {
                    let _ = ctx.env.exception_clear();
                    false
                }
            } else {
                false
            };

            for a in &alerts {
                if is_admin {
                    let badge = match a.status {
                        ChunkStatus::Quarantined => "§c[QUARANTINE]",
                        ChunkStatus::Warning => "§e[WARNING]",
                        ChunkStatus::Healthy => "§a[HEALTHY]",
                    };
                    let _ = player.send_message(
                        ctx,
                        &format!(
                            "{badge} §f{} §7({}, {}): §f{}",
                            a.dim, a.key.cx, a.key.cz, a.reason
                        ),
                    );
                } else if cfg.notifications.notify_nearby_players_actionbar
                    && a.status == ChunkStatus::Quarantined
                    && dim_name == a.dim
                    && (cx - a.key.cx).abs() <= cfg.notifications.nearby_player_radius_chunks
                    && (cz - a.key.cz).abs() <= cfg.notifications.nearby_player_radius_chunks
                {
                    let _ = player.send_actionbar(
                        ctx,
                        &format!(
                            "§c[ChunkPulse] Nearby chunk ({}, {}) was auto-quarantined due to lag",
                            a.key.cx, a.key.cz
                        ),
                        true,
                    );
                }
            }
        }
    }

    if let Some(engine_cache) = rt.overview_cache.try_read() {
        let _ = engine_cache;
    }
    // Update positions directly inside overview_cache if aggregator hasn't overwritten it this tick
    let mut ov_guard = rt.overview_cache.write();
    let mut cloned = (**ov_guard).clone();
    cloned.players = positions;
    *ov_guard = std::sync::Arc::new(cloned);
}
