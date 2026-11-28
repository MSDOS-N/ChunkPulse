use std::cell::RefCell;
use std::time::Instant;

use chunkpulse_core::{ChunkKey, MetricKind};
use fabric_rs::jni::objects::JObject;
use fabric_rs::prelude::*;

use crate::compat::{is_player_entity, resolve_entity_chunk_key};
use crate::state::runtime;

thread_local! {
    static ENT_STACK: RefCell<Vec<(Instant, ChunkKey)>> = RefCell::new(Vec::with_capacity(8));
}

pub fn clear_stack() {
    ENT_STACK.with(|s| s.borrow_mut().clear());
}

fn handle_entity_head<'local>(
    ctx: &mut JvmContext<'local>,
    level_obj: &JObject<'local>,
    entity_obj: &JObject<'local>,
    cb: &CallbackInfo<'local>,
) -> Result<(), FabricError> {
    if entity_obj.is_null() {
        return Ok(());
    }
    // Players MUST remain completely unrestricted inside quarantined chunks
    if is_player_entity(ctx, entity_obj) {
        return Ok(());
    }
    let Some(rt) = runtime() else {
        return Ok(());
    };
    let Some(dim) = rt.resolve_level_dim_id(&mut ctx.env, level_obj) else {
        return Ok(());
    };
    let key = resolve_entity_chunk_key(rt, ctx, dim, entity_obj)?;
    if rt.quarantine.is_quarantined(key) {
        cb.cancel(ctx)?;
        return Ok(());
    }
    ENT_STACK.with(|s| s.borrow_mut().push((Instant::now(), key)));
    Ok(())
}

fn handle_entity_return() {
    let popped = ENT_STACK.with(|s| s.borrow_mut().pop());
    if let (Some((t0, key)), Some(rt)) = (popped, runtime()) {
        let nanos = t0.elapsed().as_nanos().min(u32::MAX as u128) as u32;
        rt.push_metric(key, MetricKind::Entity, nanos, 1);
    }
}

#[mixin(
    target = "net.minecraft.server.level.ServerLevel",
    priority = 1000,
    side = "common",
    remap = true
)]
pub mod server_level_entity_mixin {
    use super::*;

    #[inject(
        method = "tickNonPassenger(Lnet/minecraft/world/entity/Entity;)V",
        at = "HEAD",
        cancellable = true
    )]
    pub fn on_tick_non_passenger_head<'local>(
        ctx: &mut JvmContext<'local>,
        this: JObject<'local>,
        cb: CallbackInfo<'local>,
        args: &[JObject<'local>],
    ) -> Result<(), FabricError> {
        if let Some(ent) = args.first() {
            handle_entity_head(ctx, &this, ent, &cb)?;
        }
        Ok(())
    }

    #[inject(
        method = "tickNonPassenger(Lnet/minecraft/world/entity/Entity;)V",
        at = "RETURN"
    )]
    pub fn on_tick_non_passenger_ret<'local>(
        _ctx: &mut JvmContext<'local>,
        _this: JObject<'local>,
        _cb: CallbackInfo<'local>,
        _args: &[JObject<'local>],
    ) {
        handle_entity_return();
    }

    #[inject(
        method = "tickPassenger(Lnet/minecraft/world/entity/Entity;Lnet/minecraft/world/entity/Entity;)V",
        at = "HEAD",
        cancellable = true
    )]
    pub fn on_tick_passenger_head<'local>(
        ctx: &mut JvmContext<'local>,
        this: JObject<'local>,
        cb: CallbackInfo<'local>,
        args: &[JObject<'local>],
    ) -> Result<(), FabricError> {
        if let Some(passenger) = args.get(1) {
            handle_entity_head(ctx, &this, passenger, &cb)?;
        }
        Ok(())
    }

    #[inject(
        method = "tickPassenger(Lnet/minecraft/world/entity/Entity;Lnet/minecraft/world/entity/Entity;)V",
        at = "RETURN"
    )]
    pub fn on_tick_passenger_ret<'local>(
        _ctx: &mut JvmContext<'local>,
        _this: JObject<'local>,
        _cb: CallbackInfo<'local>,
        _args: &[JObject<'local>],
    ) {
        handle_entity_return();
    }
}
