use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::Instant;

use chunkpulse_core::{ChunkKey, MetricKind};
use fabric_rs::jni::objects::JObject;
use fabric_rs::jni_cache::{get_field_cached, CachedFieldId};
use fabric_rs::prelude::*;

use crate::compat::{chunk_key_from_chunk_access, is_level_client_side};
use crate::state::runtime;

thread_local! {
    static BE_STACK: RefCell<Vec<(Instant, ChunkKey)>> = RefCell::new(Vec::with_capacity(8));
}

pub fn clear_stack() {
    BE_STACK.with(|s| s.borrow_mut().clear());
}

fn resolve_bound_be_chunk<'local>(
    ctx: &mut JvmContext<'local>,
    this: &JObject<'local>,
) -> Result<Option<ChunkKey>, FabricError> {
    let Some(rt) = runtime() else {
        return Ok(None);
    };
    static F_CHUNK: OnceLock<CachedFieldId> = OnceLock::new();
    static F_LEVEL: OnceLock<CachedFieldId> = OnceLock::new();

    let chunk_obj = get_field_cached(
        &F_CHUNK,
        &mut ctx.env,
        this,
        "net/minecraft/world/level/chunk/LevelChunk$BoundTickingBlockEntity",
        "this$0",
        "Lnet/minecraft/world/level/chunk/LevelChunk;",
    )?
    .l()?;
    if chunk_obj.is_null() {
        return Ok(None);
    }

    let level_obj = get_field_cached(
        &F_LEVEL,
        &mut ctx.env,
        &chunk_obj,
        "net/minecraft/world/level/chunk/LevelChunk",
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
    let key = chunk_key_from_chunk_access(ctx, dim, &chunk_obj)?;
    Ok(Some(key))
}

#[mixin(
    target = "net.minecraft.world.level.chunk.LevelChunk$BoundTickingBlockEntity",
    priority = 1000,
    side = "common",
    remap = true
)]
pub mod bound_ticking_block_entity_mixin {
    use super::*;

    #[inject(method = "tick()V", at = "HEAD", cancellable = true)]
    pub fn on_tick_head<'local>(
        ctx: &mut JvmContext<'local>,
        this: JObject<'local>,
        cb: CallbackInfo<'local>,
    ) -> Result<(), FabricError> {
        let Some(key) = resolve_bound_be_chunk(ctx, &this)? else {
            return Ok(());
        };
        if let Some(rt) = runtime() {
            if rt.quarantine.is_quarantined(key) {
                cb.cancel(ctx)?;
                return Ok(());
            }
            BE_STACK.with(|s| s.borrow_mut().push((Instant::now(), key)));
        }
        Ok(())
    }

    #[inject(method = "tick()V", at = "RETURN")]
    pub fn on_tick_return<'local>(
        _ctx: &mut JvmContext<'local>,
        _this: JObject<'local>,
        _cb: CallbackInfo<'local>,
    ) {
        let popped = BE_STACK.with(|s| s.borrow_mut().pop());
        if let (Some((t0, key)), Some(rt)) = (popped, runtime()) {
            let nanos = t0.elapsed().as_nanos().min(u32::MAX as u128) as u32;
            rt.push_metric(key, MetricKind::BlockEntity, nanos, 1);
        }
    }
}
