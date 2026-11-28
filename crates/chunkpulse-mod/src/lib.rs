#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::sync::atomic::Ordering;
use std::time::Instant;

use fabric_rs::api::{ServerLifecycleEvents, ServerTickEvents};
use fabric_rs::prelude::*;

pub mod actions;
pub mod client_hud;
pub mod commands;
pub mod compat;
pub mod hooks;
pub mod state;

use compat::get_world_root_dir;
use state::{init_or_get_runtime, runtime};

#[mod_init]
pub fn on_init(ctx: &mut JvmContext<'_>) -> Result<(), FabricError> {
    println!(
        "[ChunkPulse] Initializing FLR v2 Rust runtime (mc={}, env={:?})",
        ctx.mc_version(),
        ctx.env_type()
    );

    let _rt = init_or_get_runtime();
    commands::register_commands(ctx)?;

    ServerLifecycleEvents::on_server_starting(ctx, |c, server| {
        if let Some(rt) = runtime() {
            if let Some(world_dir) = get_world_root_dir(c, server) {
                rt.set_world_undo_dir(world_dir);
            }
        }
        Ok(())
    })?;

    ServerLifecycleEvents::on_server_started(ctx, |_c, _server| {
        if let Some(rt) = runtime() {
            match rt.start_web_server() {
                Ok(addr) => println!("[ChunkPulse] Web UI listening on http://{addr} (use `/pulse web` to login)"),
                Err(e) => eprintln!("[ChunkPulse] Web UI failed to start: {e}"),
            }
        }
        Ok(())
    })?;

    ServerLifecycleEvents::on_server_stopping(ctx, |_c, _server| {
        if let Some(rt) = runtime() {
            let _ = rt.quarantine.save_to_file(&rt.quarantine_path);
            rt.stop_web_server();
        }
        Ok(())
    })?;

    ServerTickEvents::on_start_tick(ctx, |_c, _server| {
        hooks::reset_thread_local_stacks();
        if let Some(rt) = runtime() {
            *rt.tick_start_nanos.lock() = Some(Instant::now());
        }
        Ok(())
    })?;

    ServerTickEvents::on_end_tick(ctx, |c, server| {
        hooks::reset_thread_local_stacks();
        let Some(rt) = runtime() else {
            return Ok(());
        };
        let tick_nanos = rt
            .tick_start_nanos
            .lock()
            .take()
            .map(|t0| t0.elapsed().as_nanos() as u64)
            .unwrap_or(0);
        let tick = rt.server_tick.fetch_add(1, Ordering::Relaxed) + 1;
        rt.ring.push_tick_end(tick, tick_nanos);

        actions::process_pending_actions(c, server);
        if tick % 5 == 0 {
            actions::collect_players_and_dispatch_alerts(c, server);
        }
        Ok(())
    })?;

    Ok(())
}

#[client_init]
pub fn on_client_init(ctx: &mut JvmContext<'_>) -> Result<(), FabricError> {
    client_hud::register_client_hooks(ctx)
}
