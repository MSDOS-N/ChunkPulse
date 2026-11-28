use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::Instant;

use chunkpulse_core::{ChunkKey, MetricKind};
use fabric_rs::jni::objects::JObject;
use fabric_rs::jni_cache::{get_field_cached, CachedFieldId};
use fabric_rs::prelude::*;

use crate::compat::{chunk_key_from_block_pos, is_level_client_side};
use crate::state::runtime;

thread_local! {
    static RS_STACK: RefCell<Vec<(Instant, ChunkKey)>> = RefCell::new(Vec::with_capacity(16));
}

pub fn clear_stack() {
    RS_STACK.with(|s| s.borrow_mut().clear());
}

fn updater_level_and_key<'local>(
    ctx: &mut JvmContext<'local>,
    updater_obj: &JObject<'local>,
    pos_obj: &JObject<'local>,
) -> Result<Option<ChunkKey>, FabricError> {
    let Some(rt) = runtime() else {
        return Ok(None);
    };
    static F_LEVEL: OnceLock<CachedFieldId> = OnceLock::new();
    let level_obj = get_field_cached(
        &F_LEVEL,
        &mut ctx.env,
        updater_obj,
        "net/minecraft/world/level/redstone/CollectingNeighborUpdater",
        "level",
        "Lnet/minecraft/world/level/Level;",
    )?
    .l()?;
    if level_obj.is_null() || is_level_client_side(ctx, &level_obj)? {
        return Ok(None);
    }
    let Some(dim) = rt.resolve_level_dim_id(&mut ctx.env, &level_obj) else {
        return Ok(None);
    };
    let key = chunk_key_from_block_pos(ctx, dim, pos_obj)?;
    Ok(Some(key))
}

fn on_rs_head<'local>(
    ctx: &mut JvmContext<'local>,
    cb: &CallbackInfo<'local>,
    key_opt: Option<ChunkKey>,
) -> Result<(), FabricError> {
    let Some(key) = key_opt else {
        return Ok(());
    };
    if let Some(rt) = runtime() {
        if rt.quarantine.is_quarantined(key) {
            cb.cancel(ctx)?;
            return Ok(());
        }
        RS_STACK.with(|s| s.borrow_mut().push((Instant::now(), key)));
    }
    Ok(())
}

fn on_rs_return() {
    let popped = RS_STACK.with(|s| s.borrow_mut().pop());
    if let (Some((t0, key)), Some(rt)) = (popped, runtime()) {
        let nanos = t0.elapsed().as_nanos().min(u32::MAX as u128) as u32;
        rt.push_metric(key, MetricKind::Redstone, nanos, 1);
    }
}

#[cfg(feature = "mc_26_3")]
#[mixin(
    target = "net.minecraft.world.level.redstone.CollectingNeighborUpdater",
    priority = 1000,
    side = "common",
    remap = true
)]
pub mod neighbor_updater_mixin {
    use super::*;

    #[inject(
        method = "neighborChanged(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;Lnet/minecraft/world/level/redstone/Orientation;)V",
        at = "HEAD",
        cancellable = true
    )]
    pub fn on_nc3_head<'local>(
        ctx: &mut JvmContext<'local>,
        this: JObject<'local>,
        cb: CallbackInfo<'local>,
        args: &[JObject<'local>],
    ) -> Result<(), FabricError> {
        let key = if let Some(pos) = args.first() {
            updater_level_and_key(ctx, &this, pos)?
        } else {
            None
        };
        on_rs_head(ctx, &cb, key)
    }

    #[inject(
        method = "neighborChanged(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;Lnet/minecraft/world/level/redstone/Orientation;)V",
        at = "RETURN"
    )]
    pub fn on_nc3_ret<'local>(
        _ctx: &mut JvmContext<'local>,
        _this: JObject<'local>,
        _cb: CallbackInfo<'local>,
        _args: &[JObject<'local>],
    ) {
        on_rs_return();
    }

    #[inject(
        method = "neighborChanged(Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;Lnet/minecraft/world/level/redstone/Orientation;Z)V",
        at = "HEAD",
        cancellable = true
    )]
    pub fn on_nc5_head<'local>(
        ctx: &mut JvmContext<'local>,
        this: JObject<'local>,
        cb: CallbackInfo<'local>,
        args: &[JObject<'local>],
    ) -> Result<(), FabricError> {
        let key = if let Some(pos) = args.get(1) {
            updater_level_and_key(ctx, &this, pos)?
        } else {
            None
        };
        on_rs_head(ctx, &cb, key)
    }

    #[inject(
        method = "neighborChanged(Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;Lnet/minecraft/world/level/redstone/Orientation;Z)V",
        at = "RETURN"
    )]
    pub fn on_nc5_ret<'local>(
        _ctx: &mut JvmContext<'local>,
        _this: JObject<'local>,
        _cb: CallbackInfo<'local>,
        _args: &[JObject<'local>],
    ) {
        on_rs_return();
    }
}

#[cfg(any(feature = "mc_1_21", feature = "mc_1_20"))]
#[mixin(
    target = "net.minecraft.world.level.redstone.CollectingNeighborUpdater",
    priority = 1000,
    side = "common",
    remap = true
)]
pub mod neighbor_updater_legacy_mixin {
    use super::*;

    #[inject(
        method = "neighborChanged(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;Lnet/minecraft/core/BlockPos;)V",
        at = "HEAD",
        cancellable = true
    )]
    pub fn on_nc3_head<'local>(
        ctx: &mut JvmContext<'local>,
        this: JObject<'local>,
        cb: CallbackInfo<'local>,
        args: &[JObject<'local>],
    ) -> Result<(), FabricError> {
        let key = if let Some(pos) = args.first() {
            updater_level_and_key(ctx, &this, pos)?
        } else {
            None
        };
        on_rs_head(ctx, &cb, key)
    }

    #[inject(
        method = "neighborChanged(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;Lnet/minecraft/core/BlockPos;)V",
        at = "RETURN"
    )]
    pub fn on_nc3_ret<'local>(
        _ctx: &mut JvmContext<'local>,
        _this: JObject<'local>,
        _cb: CallbackInfo<'local>,
        _args: &[JObject<'local>],
    ) {
        on_rs_return();
    }

    #[inject(
        method = "neighborChanged(Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;Lnet/minecraft/core/BlockPos;Z)V",
        at = "HEAD",
        cancellable = true
    )]
    pub fn on_nc5_head<'local>(
        ctx: &mut JvmContext<'local>,
        this: JObject<'local>,
        cb: CallbackInfo<'local>,
        args: &[JObject<'local>],
    ) -> Result<(), FabricError> {
        let key = if let Some(pos) = args.get(1) {
            updater_level_and_key(ctx, &this, pos)?
        } else {
            None
        };
        on_rs_head(ctx, &cb, key)
    }

    #[inject(
        method = "neighborChanged(Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;Lnet/minecraft/core/BlockPos;Z)V",
        at = "RETURN"
    )]
    pub fn on_nc5_ret<'local>(
        _ctx: &mut JvmContext<'local>,
        _this: JObject<'local>,
        _cb: CallbackInfo<'local>,
        _args: &[JObject<'local>],
    ) {
        on_rs_return();
    }
}

#[mixin(
    target = "net.minecraft.server.level.ServerLevel",
    priority = 1000,
    side = "common",
    remap = true
)]
pub mod server_level_block_tick_mixin {
    use super::*;

    #[inject(
        method = "tickBlock(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;)V",
        at = "HEAD",
        cancellable = true
    )]
    pub fn on_tick_block_head<'local>(
        ctx: &mut JvmContext<'local>,
        this: JObject<'local>,
        cb: CallbackInfo<'local>,
        args: &[JObject<'local>],
    ) -> Result<(), FabricError> {
        let Some(rt) = runtime() else {
            return Ok(());
        };
        if let (Some(pos), Some(dim)) = (args.first(), rt.resolve_level_dim_id(&mut ctx.env, &this)) {
            let key = chunk_key_from_block_pos(ctx, dim, pos)?;
            if rt.quarantine.is_quarantined(key) {
                cb.cancel(ctx)?;
                return Ok(());
            }
            RS_STACK.with(|s| s.borrow_mut().push((Instant::now(), key)));
        }
        Ok(())
    }

    #[inject(
        method = "tickBlock(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;)V",
        at = "RETURN"
    )]
    pub fn on_tick_block_ret<'local>(
        _ctx: &mut JvmContext<'local>,
        _this: JObject<'local>,
        _cb: CallbackInfo<'local>,
        _args: &[JObject<'local>],
    ) {
        on_rs_return();
    }
}

#[mixin(
    target = "net.minecraft.world.level.block.piston.PistonBaseBlock",
    priority = 1000,
    side = "common",
    remap = true
)]
pub mod piston_mixin {
    use super::*;

    #[inject(
        method = "checkIfExtend(Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;)V",
        at = "HEAD",
        cancellable = true
    )]
    pub fn on_check_if_extend<'local>(
        ctx: &mut JvmContext<'local>,
        _this: JObject<'local>,
        cb: CallbackInfo<'local>,
        args: &[JObject<'local>],
    ) -> Result<(), FabricError> {
        let (Some(level), Some(pos)) = (args.first(), args.get(1)) else {
            return Ok(());
        };
        if level.is_null() || is_level_client_side(ctx, level)? {
            return Ok(());
        }
        let Some(rt) = runtime() else {
            return Ok(());
        };
        if !rt.quarantine.has_any() {
            return Ok(());
        }
        let Some(dim) = rt.resolve_level_dim_id(&mut ctx.env, level) else {
            return Ok(());
        };
        let key = chunk_key_from_block_pos(ctx, dim, pos)?;
        if rt.quarantine.is_quarantined(key) {
            cb.cancel(ctx)?;
        }
        Ok(())
    }

    #[inject(
        method = "moveBlocks(Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/core/Direction;Z)Z",
        at = "HEAD",
        cancellable = true
    )]
    pub fn on_move_blocks<'local>(
        ctx: &mut JvmContext<'local>,
        _this: JObject<'local>,
        cb: CallbackInfo<'local>,
        args: &[JObject<'local>],
    ) -> Result<(), FabricError> {
        let (Some(level), Some(pos), Some(dir_obj)) = (args.first(), args.get(1), args.get(2))
        else {
            return Ok(());
        };
        if level.is_null() || is_level_client_side(ctx, level)? {
            return Ok(());
        }
        let Some(rt) = runtime() else {
            return Ok(());
        };
        if !rt.quarantine.has_any() {
            return Ok(());
        }
        let Some(dim) = rt.resolve_level_dim_id(&mut ctx.env, level) else {
            return Ok(());
        };
        let base_key = chunk_key_from_block_pos(ctx, dim, pos)?;
        let mut blocked = rt.quarantine.is_quarantined(base_key);

        // Also block piston pushes reaching into an adjacent quarantined chunk
        if !blocked && rt.config.read().quarantine.block_piston_border_crossing {
            if let Ok(dir) = Direction::from_java(ctx, dir_obj) {
                let (dx, _, dz) = dir.step();
                let bp = BlockPos::from_jobject(unsafe { JObject::from_raw(pos.as_raw()) });
                let coords = bp.coords(ctx);
                std::mem::forget(bp);
                if let Ok((bx, _, bz)) = coords {
                    // Check reach along push axis up to 12 blocks (max piston push distance)
                    for step in 1..=12 {
                        let neighbor_key =
                            ChunkKey::from_block_coords(dim, bx + dx * step, bz + dz * step);
                        if rt.quarantine.is_quarantined(neighbor_key) {
                            blocked = true;
                            break;
                        }
                    }
                }
            }
        }

        if blocked {
            let cir = CallbackInfoReturnable::from_raw(unsafe { JObject::from_raw(cb.as_raw().as_raw()) });
            let false_obj = fabric_rs::api::box_bool(ctx, false)?;
            cir.set_return_value(ctx, &false_obj)?;
            std::mem::forget(cir);
        }
        Ok(())
    }
}
