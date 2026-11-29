use std::cell::RefCell;
use std::time::Instant;

use chunkpulse_core::{ChunkKey, MetricKind};
use fabric_rs::jni::objects::JObject;
use fabric_rs::prelude::*;

use crate::compat::{chunk_key_from_block_pos, chunk_key_from_chunk_access};
use crate::state::runtime;

thread_local! {
    static WORLD_STACK: RefCell<Vec<(Instant, ChunkKey, MetricKind)>> = RefCell::new(Vec::with_capacity(8));
}

pub fn clear_stack() {
    WORLD_STACK.with(|s| s.borrow_mut().clear());
}

#[mixin(
    target = "net.minecraft.server.level.ServerLevel",
    priority = 1000,
    side = "common",
    remap = true
)]
pub mod server_level_world_tick_mixin {
    use super::*;

    #[inject(
        method = "tickChunk(Lnet/minecraft/world/level/chunk/LevelChunk;I)V",
        at = "HEAD",
        cancellable = true
    )]
    pub fn on_tick_chunk_head<'local>(
        ctx: &mut JvmContext<'local>,
        this: JObject<'local>,
        cb: CallbackInfo<'local>,
        args: &[JObject<'local>],
    ) -> Result<(), FabricError> {
        let Some(rt) = runtime() else {
            return Ok(());
        };
        let Some(chunk_obj) = args.first() else {
            return Ok(());
        };
        let Some(dim) = rt.resolve_level_dim_id(&mut ctx.env, &this) else {
            return Ok(());
        };
        let key = chunk_key_from_chunk_access(ctx, dim, chunk_obj)?;
        if rt.quarantine.is_quarantined(key) {
            cb.cancel(ctx)?;
            return Ok(());
        }
        WORLD_STACK.with(|s| {
            s.borrow_mut()
                .push((Instant::now(), key, MetricKind::RandomTick))
        });
        Ok(())
    }

    #[inject(
        method = "tickChunk(Lnet/minecraft/world/level/chunk/LevelChunk;I)V",
        at = "RETURN"
    )]
    pub fn on_tick_chunk_ret<'local>(
        _ctx: &mut JvmContext<'local>,
        _this: JObject<'local>,
        _cb: CallbackInfo<'local>,
        _args: &[JObject<'local>],
    ) {
        let popped = WORLD_STACK.with(|s| s.borrow_mut().pop());
        if let (Some((t0, key, kind)), Some(rt)) = (popped, runtime()) {
            let nanos = t0.elapsed().as_nanos().min(u32::MAX as u128) as u32;
            rt.push_metric(key, kind, nanos, 1);
        }
    }

    #[inject(
        method = "tickFluid(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/material/Fluid;)V",
        at = "HEAD",
        cancellable = true
    )]
    pub fn on_tick_fluid_head<'local>(
        ctx: &mut JvmContext<'local>,
        this: JObject<'local>,
        cb: CallbackInfo<'local>,
        args: &[JObject<'local>],
    ) -> Result<(), FabricError> {
        let Some(rt) = runtime() else {
            return Ok(());
        };
        let Some(pos_obj) = args.first() else {
            return Ok(());
        };
        let Some(dim) = rt.resolve_level_dim_id(&mut ctx.env, &this) else {
            return Ok(());
        };
        let key = chunk_key_from_block_pos(ctx, dim, pos_obj)?;
        if rt.quarantine.is_quarantined(key) {
            cb.cancel(ctx)?;
            return Ok(());
        }
        WORLD_STACK.with(|s| s.borrow_mut().push((Instant::now(), key, MetricKind::Fluid)));
        Ok(())
    }

    #[inject(
        method = "tickFluid(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/material/Fluid;)V",
        at = "RETURN"
    )]
    pub fn on_tick_fluid_ret<'local>(
        _ctx: &mut JvmContext<'local>,
        _this: JObject<'local>,
        _cb: CallbackInfo<'local>,
        _args: &[JObject<'local>],
    ) {
        let popped = WORLD_STACK.with(|s| s.borrow_mut().pop());
        if let (Some((t0, key, kind)), Some(rt)) = (popped, runtime()) {
            let nanos = t0.elapsed().as_nanos().min(u32::MAX as u128) as u32;
            rt.push_metric(key, kind, nanos, 1);
        }
    }
}

fn handle_spawn_for_chunk<'local>(
    ctx: &mut JvmContext<'local>,
    cb: &CallbackInfo<'local>,
    args: &[JObject<'local>],
) -> Result<(), FabricError> {
    let (Some(level), Some(chunk)) = (args.first(), args.get(1)) else {
        return Ok(());
    };
    let Some(rt) = runtime() else {
        return Ok(());
    };
    if !rt.quarantine.has_any() {
        return Ok(());
    }
    let Some(dim) = rt.resolve_level_dim_id(&mut ctx.env, level) else {
        return Ok(());
    };
    let key = chunk_key_from_chunk_access(ctx, dim, chunk)?;
    if rt.quarantine.is_quarantined(key) {
        cb.cancel(ctx)?;
    }
    Ok(())
}

#[cfg(feature = "mc_26_3")]
#[mixin(
    target = "net.minecraft.world.level.NaturalSpawner",
    priority = 1000,
    side = "common",
    remap = true
)]
pub mod natural_spawner_mixin {
    use super::*;

    #[inject(
        method = "spawnForChunk(Lnet/minecraft/server/level/ServerLevel;Lnet/minecraft/world/level/chunk/LevelChunk;Lnet/minecraft/world/level/NaturalSpawner$SpawnState;Ljava/util/List;)V",
        at = "HEAD",
        cancellable = true
    )]
    pub fn on_spawn_for_chunk<'local>(
        ctx: &mut JvmContext<'local>,
        _this: JObject<'local>,
        cb: CallbackInfo<'local>,
        args: &[JObject<'local>],
    ) -> Result<(), FabricError> {
        handle_spawn_for_chunk(ctx, &cb, args)
    }
}

#[cfg(any(feature = "mc_1_21", feature = "mc_1_20"))]
#[mixin(
    target = "net.minecraft.world.level.NaturalSpawner",
    priority = 1000,
    side = "common",
    remap = true
)]
pub mod natural_spawner_legacy_mixin {
    use super::*;

    #[inject(
        method = "spawnForChunk(Lnet/minecraft/server/level/ServerLevel;Lnet/minecraft/world/level/chunk/LevelChunk;Lnet/minecraft/world/level/NaturalSpawner$SpawnState;ZZZ)V",
        at = "HEAD",
        cancellable = true
    )]
    pub fn on_spawn_for_chunk<'local>(
        ctx: &mut JvmContext<'local>,
        _this: JObject<'local>,
        cb: CallbackInfo<'local>,
        args: &[JObject<'local>],
    ) -> Result<(), FabricError> {
        handle_spawn_for_chunk(ctx, &cb, args)
    }
}
