use chunkpulse_core::{ChunkActionKind, ChunkStatus};
use fabric_rs::api::{
    integer, literal, string, word, CommandContext, CommandRegistrationCallback, Entity,
};
use fabric_rs::prelude::*;

use crate::actions::{find_server_level, purge, regen};
use crate::compat::{has_admin_permission, send_clickable_url};
use crate::state::runtime;

fn resolve_caller_dim_and_chunk<'local>(
    ctx: &mut JvmContext<'local>,
    cmd: &CommandContext<'local>,
) -> Result<(String, i32, i32), FabricError> {
    let src = cmd.get_source(ctx)?;
    let lvl = src.get_level(ctx)?;
    let rt = runtime().ok_or_else(|| FabricError::Internal("Runtime uninitialized".into()))?;
    let dim_id = rt
        .resolve_level_dim_id(&mut ctx.env, lvl.as_jobject())
        .unwrap_or(0);
    let dim_name = rt.dims.name(dim_id);
    if let Ok(Some(player)) = src.get_player(ctx) {
        let ent = Entity::from_jobject(unsafe {
            fabric_rs::jni::objects::JObject::from_raw(player.as_jobject().as_raw())
        });
        let x = ent.get_x(ctx)?;
        let z = ent.get_z(ctx)?;
        std::mem::forget(ent);
        return Ok((dim_name, (x.floor() as i32) >> 4, (z.floor() as i32) >> 4));
    }
    Ok((dim_name, 0, 0))
}

pub fn register_commands(ctx: &mut JvmContext<'_>) -> Result<(), FabricError> {
    CommandRegistrationCallback::register(ctx, |c, dispatcher, _build_ctx, _sel| {
        let status_cmd = literal(c, "status")?.executes(c, |cc, cmd_ctx| {
            let src = cmd_ctx.get_source(cc)?;
            let Some(rt) = runtime() else {
                src.send_failure(cc, "ChunkPulse runtime is not initialized")?;
                return Ok(0);
            };
            let ov = rt.overview_cache.read().clone();
            src.send_success(
                cc,
                &format!(
                    "§b[ChunkPulse]§r TPS: §a{:.2}§r | MSPT: §e{:.2}ms§r | Active: {} | Warn: §e{}§r | Quarantined: §c{}§r | Samples: {} | Drops: {}",
                    ov.tps,
                    ov.mspt,
                    ov.active_chunks.len(),
                    ov.warning_count,
                    ov.quarantined_count,
                    ov.ring_total_samples,
                    ov.ring_dropped_samples
                ),
                false,
            )?;
            for ch in ov.active_chunks.iter().take(5) {
                let icon = match ch.status {
                    ChunkStatus::Healthy => "§a[OK]",
                    ChunkStatus::Warning => "§e[WARN]",
                    ChunkStatus::Quarantined => "§c[QUAR]",
                };
                let reason = ch.reason.as_deref().unwrap_or("-");
                src.send_success(
                    cc,
                    &format!(
                        "  {icon} §f{} ({}, {}) §7{:.2} ms/t (BE:{} E:{} RS:{}) §8{}",
                        ch.dim,
                        ch.cx,
                        ch.cz,
                        ch.ema_ms,
                        ch.be_ticks_per_tick,
                        ch.entity_ticks_per_tick,
                        ch.redstone_updates_per_tick,
                        reason
                    ),
                    false,
                )?;
            }
            Ok(1)
        })?;

        let cz_t = integer(c)?;
        let cx_t = integer(c)?;
        let insp_cz = argument(c, "cz", &cz_t)?.executes(c, |cc, cmd_ctx| {
            let cx = cmd_ctx.get_integer(cc, "cx")?;
            let cz = cmd_ctx.get_integer(cc, "cz")?;
            let (dim, _, _) = resolve_caller_dim_and_chunk(cc, cmd_ctx)?;
            run_inspect(cc, cmd_ctx, &dim, cx, cz)
        })?;
        let inspect_at = argument(c, "cx", &cx_t)?.then(c, insp_cz)?;
        let inspect_cmd = literal(c, "inspect")?
            .executes(c, |cc, cmd_ctx| {
                let (dim, cx, cz) = resolve_caller_dim_and_chunk(cc, cmd_ctx)?;
                run_inspect(cc, cmd_ctx, &dim, cx, cz)
            })?
            .then(c, inspect_at)?;

        let quar_cmd = build_chunk_action_cmd(c, "quarantine", || ChunkActionKind::Quarantine { reason: None })?;
        let unfreeze_cmd = build_chunk_action_cmd(c, "unfreeze", || ChunkActionKind::Unfreeze)?;
        let purge_cmd = build_chunk_action_cmd(c, "purge", || ChunkActionKind::Purge)?;

        let regen_confirm = literal(c, "confirm")?.executes(c, |cc, cmd_ctx| {
            let cx = cmd_ctx.get_integer(cc, "cx")?;
            let cz = cmd_ctx.get_integer(cc, "cz")?;
            let (dim, _, _) = resolve_caller_dim_and_chunk(cc, cmd_ctx)?;
            run_sync_action(cc, cmd_ctx, dim, cx, cz, ChunkActionKind::Regenerate)
        })?;
        let regen_cz_t = integer(c)?;
        let regen_cz = argument(c, "cz", &regen_cz_t)?
            .executes(c, |cc, cmd_ctx| {
                let src = cmd_ctx.get_source(cc)?;
                let cx = cmd_ctx.get_integer(cc, "cx")?;
                let cz = cmd_ctx.get_integer(cc, "cz")?;
                src.send_success(
                    cc,
                    &format!(
                        "§e[ChunkPulse]§r Regenerating chunk ({cx}, {cz}) will reset terrain to world seed (a zstd Undo snapshot will be saved first). Run §f/pulse regen {cx} {cz} confirm§r to execute."
                    ),
                    false,
                )?;
                Ok(1)
            })?
            .then(c, regen_confirm)?;
        let regen_cx_t = integer(c)?;
        let regen_cx = argument(c, "cx", &regen_cx_t)?.then(c, regen_cz)?;
        let regen_cmd = literal(c, "regen")?.then(c, regen_cx)?;

        let snap_t = word(c)?;
        let undo_id = argument(c, "snapshot_id", &snap_t)?.executes(c, |cc, cmd_ctx| {
            let cx = cmd_ctx.get_integer(cc, "cx")?;
            let cz = cmd_ctx.get_integer(cc, "cz")?;
            let snap_id = cmd_ctx.get_string(cc, "snapshot_id")?;
            let (dim, _, _) = resolve_caller_dim_and_chunk(cc, cmd_ctx)?;
            run_sync_action(
                cc,
                cmd_ctx,
                dim,
                cx,
                cz,
                ChunkActionKind::Undo {
                    snapshot_id: Some(snap_id),
                },
            )
        })?;
        let undo_cz_t = integer(c)?;
        let undo_cz = argument(c, "cz", &undo_cz_t)?
            .executes(c, |cc, cmd_ctx| {
                let cx = cmd_ctx.get_integer(cc, "cx")?;
                let cz = cmd_ctx.get_integer(cc, "cz")?;
                let (dim, _, _) = resolve_caller_dim_and_chunk(cc, cmd_ctx)?;
                run_sync_action(
                    cc,
                    cmd_ctx,
                    dim,
                    cx,
                    cz,
                    ChunkActionKind::Undo { snapshot_id: None },
                )
            })?
            .then(c, undo_id)?;
        let undo_cx_t = integer(c)?;
        let undo_cx = argument(c, "cx", &undo_cx_t)?.then(c, undo_cz)?;
        let undo_cmd = literal(c, "undo")?.then(c, undo_cx)?;

        let web_cmd = literal(c, "web")?.executes(c, |cc, cmd_ctx| {
            let src = cmd_ctx.get_source(cc)?;
            let Some(rt) = runtime() else {
                src.send_failure(cc, "ChunkPulse runtime is not initialized")?;
                return Ok(0);
            };
            let bound = match rt.start_web_server() {
                Ok(b) => b,
                Err(e) => {
                    src.send_failure(cc, &format!("Web UI unavailable: {e}"))?;
                    return Ok(0);
                }
            };
            let actor = src
                .get_player(cc)
                .ok()
                .flatten()
                .and_then(|p| {
                    cc.env
                        .call_method(p.as_jobject(), "getScoreboardName", "()Ljava/lang/String;", &[])
                        .ok()
                        .and_then(|v| v.l().ok())
                        .and_then(|o| cc.get_string(&o).ok())
                })
                .unwrap_or_else(|| "Console".to_string());

            let cfg = rt.config.read().clone();
            let token = rt.auth.issue_one_time_token(&actor, cfg.web.token_ttl_secs);
            let base = cfg
                .web
                .public_url
                .clone()
                .unwrap_or_else(|| format!("http://{bound}"));
            let url = format!("{}/?token={token}", base.trim_end_matches('/'));
            println!("[ChunkPulse] Web UI one-time URL for {actor}: {url}");
            send_clickable_url(
                cc,
                src.as_jobject(),
                "§b[ChunkPulse]§r Open Web Dashboard (single-use): ",
                "§a[Click to Open ChunkPulse Web UI]",
                &url,
            )?;
            Ok(1)
        })?;

        let reload_cmd = literal(c, "reload")?.executes(c, |cc, cmd_ctx| {
            let src = cmd_ctx.get_source(cc)?;
            let Some(rt) = runtime() else {
                src.send_failure(cc, "ChunkPulse runtime not initialized")?;
                return Ok(0);
            };
            match rt.reload_config() {
                Ok(()) => {
                    src.send_success(cc, "§a[ChunkPulse]§r Reloaded config/chunkpulse/config.toml", true)?;
                    Ok(1)
                }
                Err(e) => {
                    src.send_failure(cc, &format!("Reload failed: {e}"))?;
                    Ok(0)
                }
            }
        })?;

        let root = literal(c, "pulse")?
            .requires(c, |cc, src| {
                let op = runtime()
                    .map(|r| r.config.read().notifications.required_op_level)
                    .unwrap_or(2);
                Ok(has_admin_permission(cc, src.as_jobject(), op))
            })?
            .then(c, status_cmd)?
            .then(c, inspect_cmd)?
            .then(c, quar_cmd)?
            .then(c, unfreeze_cmd)?
            .then(c, purge_cmd)?
            .then(c, regen_cmd)?
            .then(c, undo_cmd)?
            .then(c, web_cmd)?
            .then(c, reload_cmd)?;

        let _ = string;
        dispatcher.register(c, root)?;
        Ok(())
    })
}

fn build_chunk_action_cmd<'local, F>(
    c: &mut JvmContext<'local>,
    name: &str,
    make_action: F,
) -> Result<fabric_rs::api::command::ArgumentBuilder<'local>, FabricError>
where
    F: Fn() -> ChunkActionKind + Clone + Send + 'static,
{
    let f_coords = make_action.clone();
    let f_here = make_action;
    let cz_t = integer(c)?;
    let cz_node = argument(c, "cz", &cz_t)?.executes(c, move |cc, cmd_ctx| {
        let cx = cmd_ctx.get_integer(cc, "cx")?;
        let cz = cmd_ctx.get_integer(cc, "cz")?;
        let (dim, _, _) = resolve_caller_dim_and_chunk(cc, cmd_ctx)?;
        run_sync_action(cc, cmd_ctx, dim, cx, cz, f_coords())
    })?;
    let cx_t = integer(c)?;
    let cx_node = argument(c, "cx", &cx_t)?.then(c, cz_node)?;
    literal(c, name)?
        .executes(c, move |cc, cmd_ctx| {
            let (dim, cx, cz) = resolve_caller_dim_and_chunk(cc, cmd_ctx)?;
            run_sync_action(cc, cmd_ctx, dim, cx, cz, f_here())
        })?
        .then(c, cx_node)
}

fn run_inspect<'local>(
    ctx: &mut JvmContext<'local>,
    cmd: &CommandContext<'local>,
    dim: &str,
    cx: i32,
    cz: i32,
) -> Result<i32, FabricError> {
    let src = cmd.get_source(ctx)?;
    let Some(rt) = runtime() else {
        src.send_failure(ctx, "Runtime not ready")?;
        return Ok(0);
    };
    let ov = rt.overview_cache.read().clone();
    let snaps = rt
        .undo_store
        .read()
        .list_for_chunk(dim, cx, cz)
        .unwrap_or_default();

    if let Some(ch) = ov
        .active_chunks
        .iter()
        .find(|c| c.dim == dim && c.cx == cx && c.cz == cz)
    {
        src.send_success(
            ctx,
            &format!(
                "§b[ChunkPulse]§r {} ({}, {}) — {:?} | EMA: {:.2}ms/t | 20t: {:.2}ms | 100t: {:.2}ms | BE:{} E:{} RS:{} | Snapshots: {}",
                ch.dim,
                cx,
                cz,
                ch.status,
                ch.ema_ms,
                ch.win_20t_ms,
                ch.win_100t_ms,
                ch.be_ticks_per_tick,
                ch.entity_ticks_per_tick,
                ch.redstone_updates_per_tick,
                snaps.len()
            ),
            false,
        )?;
        if let Some(ref r) = ch.reason {
            src.send_success(ctx, &format!("  §7Reason: §f{r}"), false)?;
        }
    } else {
        src.send_success(
            ctx,
            &format!(
                "§b[ChunkPulse]§r {dim} ({cx}, {cz}) — Healthy (0.00 ms/t tracked) | Undo snapshots: {}",
                snaps.len()
            ),
            false,
        )?;
    }
    Ok(1)
}

fn run_sync_action<'local>(
    ctx: &mut JvmContext<'local>,
    cmd: &CommandContext<'local>,
    dim: String,
    cx: i32,
    cz: i32,
    action: ChunkActionKind,
) -> Result<i32, FabricError> {
    let src = cmd.get_source(ctx)?;
    let server = src.get_server(ctx)?;
    let Some(rt) = runtime() else {
        src.send_failure(ctx, "Runtime not ready")?;
        return Ok(0);
    };
    let actor = src
        .get_player(ctx)
        .ok()
        .flatten()
        .and_then(|p| {
            ctx.env
                .call_method(p.as_jobject(), "getScoreboardName", "()Ljava/lang/String;", &[])
                .ok()
                .and_then(|v| v.l().ok())
                .and_then(|o| ctx.get_string(&o).ok())
        })
        .unwrap_or_else(|| "Console".to_string());

    let dim_id = rt.dims.get_or_register(&dim);
    let key = chunkpulse_core::ChunkKey::new(dim_id, cx, cz);
    match action {
        ChunkActionKind::Quarantine { reason } => {
            if rt.config.read().is_whitelisted(&dim, cx, cz) {
                src.send_failure(ctx, "Chunk is protected by whitelist")?;
                return Ok(0);
            }
            let rsn = reason.unwrap_or_else(|| format!("Manual quarantine by {actor}"));
            rt.quarantine.quarantine(
                key,
                chunkpulse_core::QuarantineEntry {
                    dim: dim.clone(),
                    cx,
                    cz,
                    reason: rsn.clone(),
                    source: chunkpulse_core::QuarantineSource::Manual,
                    triggered_at_unix: chunkpulse_core::QuarantineManager::unix_now(),
                    frozen_ms_per_tick: 0.0,
                    frozen_redstone_updates: 0,
                    frozen_block_entities: 0,
                    frozen_entities: 0,
                },
            );
            let _ = rt.quarantine.save_to_file(&rt.quarantine_path);
            rt.push_audit(
                "quarantine",
                format!("{actor} quarantined ({cx}, {cz}) in {dim}: {rsn}"),
                Some(dim),
                Some(cx),
                Some(cz),
            );
            src.send_success(ctx, &format!("§c[ChunkPulse]§r Quarantined chunk ({cx}, {cz})"), true)?;
        }
        ChunkActionKind::Unfreeze => {
            let cooldown = rt.config.read().quarantine.re_quarantine_cooldown_secs;
            if rt.quarantine.unfreeze(key, cooldown).is_some() {
                let _ = rt.quarantine.save_to_file(&rt.quarantine_path);
                rt.push_audit(
                    "info",
                    format!("{actor} unfroze ({cx}, {cz}) in {dim}"),
                    Some(dim),
                    Some(cx),
                    Some(cz),
                );
                src.send_success(ctx, &format!("§a[ChunkPulse]§r Unfroze chunk ({cx}, {cz})"), true)?;
            } else {
                src.send_failure(ctx, &format!("Chunk ({cx}, {cz}) is not quarantined"))?;
                return Ok(0);
            }
        }
        ChunkActionKind::Purge => {
            let Some(level) = find_server_level(rt, ctx, &server, &dim)? else {
                src.send_failure(ctx, &format!("Dimension {dim} not found"))?;
                return Ok(0);
            };
            let msg = purge::purge_chunk(rt, ctx, &level, cx, cz)?;
            rt.push_audit("info", format!("{actor}: {msg}"), Some(dim), Some(cx), Some(cz));
            src.send_success(ctx, &format!("§a[ChunkPulse]§r {msg}"), true)?;
        }
        ChunkActionKind::Regenerate => {
            let Some(level) = find_server_level(rt, ctx, &server, &dim)? else {
                src.send_failure(ctx, &format!("Dimension {dim} not found"))?;
                return Ok(0);
            };
            match regen::regenerate_chunk_with_undo(rt, ctx, &level, &dim, cx, cz, &actor) {
                Ok((msg, snap_id)) => {
                    rt.push_audit(
                        "warning",
                        format!("{actor}: {msg} [snap:{snap_id}]"),
                        Some(dim),
                        Some(cx),
                        Some(cz),
                    );
                    src.send_success(ctx, &format!("§e[ChunkPulse]§r {msg}"), true)?;
                }
                Err(e) => {
                    eprintln!("[ChunkPulse] regen error: {e}");
                    src.send_failure(ctx, &format!("Regen failed: {e}"))?;
                    return Ok(0);
                }
            }
        }
        ChunkActionKind::Undo { snapshot_id } => {
            let Some(level) = find_server_level(rt, ctx, &server, &dim)? else {
                src.send_failure(ctx, &format!("Dimension {dim} not found"))?;
                return Ok(0);
            };
            match regen::undo_chunk_from_snapshot(
                rt,
                ctx,
                &level,
                &dim,
                cx,
                cz,
                snapshot_id.as_deref(),
            ) {
                Ok(msg) => {
                    rt.push_audit("info", format!("{actor}: {msg}"), Some(dim), Some(cx), Some(cz));
                    src.send_success(ctx, &format!("§a[ChunkPulse]§r {msg}"), true)?;
                }
                Err(e) => {
                    eprintln!("[ChunkPulse] undo error: {e}");
                    src.send_failure(ctx, &format!("Undo failed: {e}"))?;
                    return Ok(0);
                }
            }
        }
    }
    Ok(1)
}
