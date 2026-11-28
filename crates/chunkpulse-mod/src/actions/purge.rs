use std::sync::OnceLock;

use fabric_rs::api::ServerLevel;
use fabric_rs::jni::objects::{JObject, JValue};
use fabric_rs::jni_cache::{
    call_method_cached, find_class_mapped, new_object_cached, CachedClass, CachedMethodId,
};
use fabric_rs::{FabricError, JvmContext, McObject};

use crate::compat::is_player_entity;
use crate::state::PulseRuntime;

fn is_instance<'local>(
    ctx: &mut JvmContext<'local>,
    obj: &JObject<'local>,
    cell: &'static OnceLock<CachedClass>,
    cls_name: &str,
) -> bool {
    let Ok(cls) = CachedClass::get_or_resolve(cell, &mut ctx.env, cls_name) else {
        return false;
    };
    let cls_ref: &fabric_rs::jni::objects::JClass = cls.as_obj().into();
    ctx.env.is_instance_of(obj, cls_ref).unwrap_or(false)
}

/// Soft-cleans drops, projectiles, XP orbs, and pending scheduled ticks in `(cx, cz)` without touching blocks.
pub fn purge_chunk<'local>(
    rt: &PulseRuntime,
    ctx: &mut JvmContext<'local>,
    level: &ServerLevel<'local>,
    cx: i32,
    cz: i32,
) -> Result<String, FabricError> {
    let cfg = rt.config.read().purge.clone();
    let min_x = (cx * 16) as f64;
    let min_z = (cz * 16) as f64;
    let max_x = min_x + 16.0;
    let max_z = min_z + 16.0;

    let lvl_view = level.as_level();
    let min_y = get_min_y(ctx, &lvl_view)?;
    let max_y = min_y + get_height(ctx, &lvl_view)?;

    let entities = lvl_view.get_entities_in_aabb(
        ctx,
        min_x,
        min_y as f64,
        min_z,
        max_x,
        max_y as f64,
        max_z,
    )?;

    static ITEM_CLS: OnceLock<CachedClass> = OnceLock::new();
    static PROJ_CLS: OnceLock<CachedClass> = OnceLock::new();
    static ENEMY_CLS: OnceLock<CachedClass> = OnceLock::new();
    static XP_CLS: OnceLock<CachedClass> = OnceLock::new();
    static DISCARD_MID: OnceLock<CachedMethodId> = OnceLock::new();

    let mut removed_entities = 0usize;
    for ent in entities {
        if ent.is_null() || is_player_entity(ctx, &ent) {
            continue;
        }
        let should_discard = (cfg.remove_item_drops
            && is_instance(ctx, &ent, &ITEM_CLS, "net/minecraft/world/entity/item/ItemEntity"))
            || (cfg.remove_projectiles
                && is_instance(
                    ctx,
                    &ent,
                    &PROJ_CLS,
                    "net/minecraft/world/entity/projectile/Projectile",
                ))
            || (cfg.remove_xp_orbs
                && is_instance(
                    ctx,
                    &ent,
                    &XP_CLS,
                    "net/minecraft/world/entity/ExperienceOrb",
                ))
            || (cfg.remove_hostile_mobs
                && is_instance(ctx, &ent, &ENEMY_CLS, "net/minecraft/world/entity/monster/Enemy"));

        if should_discard {
            call_method_cached(
                &DISCARD_MID,
                &mut ctx.env,
                &ent,
                "net/minecraft/world/entity/Entity",
                "discard",
                "()V",
                &[],
            )?;
            removed_entities += 1;
        }
    }

    let mut cleared_ticks = false;
    if cfg.clear_scheduled_ticks {
        static BB_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
        static GET_BT: OnceLock<CachedMethodId> = OnceLock::new();
        static GET_FT: OnceLock<CachedMethodId> = OnceLock::new();
        static CLEAR_BT: OnceLock<CachedMethodId> = OnceLock::new();
        static CLEAR_FT: OnceLock<CachedMethodId> = OnceLock::new();

        let _ = find_class_mapped(&mut ctx.env, "net/minecraft/world/level/levelgen/structure/BoundingBox");
        let bbox = new_object_cached(
            &BB_CTOR,
            &mut ctx.env,
            "net/minecraft/world/level/levelgen/structure/BoundingBox",
            "(IIIIII)V",
            &[
                JValue::Int(cx * 16),
                JValue::Int(min_y),
                JValue::Int(cz * 16),
                JValue::Int(cx * 16 + 15),
                JValue::Int(max_y - 1),
                JValue::Int(cz * 16 + 15),
            ],
        )?;

        if let Ok(bt) = call_method_cached(
            &GET_BT,
            &mut ctx.env,
            level.as_jobject(),
            "net/minecraft/server/level/ServerLevel",
            "getBlockTicks",
            "()Lnet/minecraft/world/ticks/LevelTicks;",
            &[],
        )
        .and_then(|v| Ok(v.l()?))
        {
            let _ = call_method_cached(
                &CLEAR_BT,
                &mut ctx.env,
                &bt,
                "net/minecraft/world/ticks/LevelTicks",
                "clearArea",
                "(Lnet/minecraft/world/level/levelgen/structure/BoundingBox;)V",
                &[JValue::Object(&bbox)],
            );
            cleared_ticks = true;
        }
        if let Ok(ft) = call_method_cached(
            &GET_FT,
            &mut ctx.env,
            level.as_jobject(),
            "net/minecraft/server/level/ServerLevel",
            "getFluidTicks",
            "()Lnet/minecraft/world/ticks/LevelTicks;",
            &[],
        )
        .and_then(|v| Ok(v.l()?))
        {
            let _ = call_method_cached(
                &CLEAR_FT,
                &mut ctx.env,
                &ft,
                "net/minecraft/world/ticks/LevelTicks",
                "clearArea",
                "(Lnet/minecraft/world/level/levelgen/structure/BoundingBox;)V",
                &[JValue::Object(&bbox)],
            );
        }
    }

    Ok(format!(
        "Purged ({cx}, {cz}): discarded {removed_entities} entities, cleared scheduled ticks={cleared_ticks}"
    ))
}

pub fn get_min_y<'local>(
    ctx: &mut JvmContext<'local>,
    level: &fabric_rs::api::Level<'local>,
) -> Result<i32, FabricError> {
    static MID: OnceLock<CachedMethodId> = OnceLock::new();
    Ok(call_method_cached(
        &MID,
        &mut ctx.env,
        level.as_jobject(),
        "net/minecraft/world/level/LevelHeightAccessor",
        "getMinY",
        "()I",
        &[],
    )
    .or_else(|_| {
        let _ = ctx.env.exception_clear();
        static MID_OLD: OnceLock<CachedMethodId> = OnceLock::new();
        call_method_cached(
            &MID_OLD,
            &mut ctx.env,
            level.as_jobject(),
            "net/minecraft/world/level/LevelHeightAccessor",
            "getMinBuildHeight",
            "()I",
            &[],
        )
    })?
    .i()?)
}

pub fn get_height<'local>(
    ctx: &mut JvmContext<'local>,
    level: &fabric_rs::api::Level<'local>,
) -> Result<i32, FabricError> {
    static MID: OnceLock<CachedMethodId> = OnceLock::new();
    Ok(call_method_cached(
        &MID,
        &mut ctx.env,
        level.as_jobject(),
        "net/minecraft/world/level/LevelHeightAccessor",
        "getHeight",
        "()I",
        &[],
    )?
    .i()?)
}
