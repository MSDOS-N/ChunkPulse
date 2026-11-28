use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use chunkpulse_core::{
    ChunkSnapshotV1, SavedBlockEntity, SavedEntity, SectionData, SectionSnapshot, SnapshotSummary,
    UndoStore,
};
use fabric_rs::api::{BlockState, ServerLevel};
use fabric_rs::jni::objects::{JObject, JObjectArray, JValue};
use fabric_rs::jni_cache::{
    call_method_cached, call_static_method_cached, CachedMethodId, CachedStaticMethodId,
};
use fabric_rs::{FabricError, JvmContext, McObject};

use crate::actions::purge::{get_height, get_min_y};
use crate::compat::{
    block_state_to_nbt_bytes, is_player_entity, save_block_entity_nbt, save_entity_nbt,
};
use crate::state::PulseRuntime;

pub fn get_chunk_now<'local>(
    ctx: &mut JvmContext<'local>,
    level: &ServerLevel<'local>,
    cx: i32,
    cz: i32,
) -> Result<JObject<'local>, FabricError> {
    static GET_CHUNK_NOW: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_CS: OnceLock<CachedMethodId> = OnceLock::new();
    let cs = call_method_cached(
        &GET_CS,
        &mut ctx.env,
        level.as_jobject(),
        "net/minecraft/server/level/ServerLevel",
        "getChunkSource",
        "()Lnet/minecraft/server/level/ServerChunkCache;",
        &[],
    )?
    .l()?;
    let chunk = call_method_cached(
        &GET_CHUNK_NOW,
        &mut ctx.env,
        &cs,
        "net/minecraft/server/level/ServerChunkCache",
        "getChunkNow",
        "(II)Lnet/minecraft/world/level/chunk/LevelChunk;",
        &[JValue::Int(cx), JValue::Int(cz)],
    )?
    .l()?;
    if chunk.is_null() {
        return Err(FabricError::Internal(format!(
            "Chunk ({cx}, {cz}) is not currently loaded"
        )));
    }
    Ok(chunk)
}

/// Captures a complete zstd-compressed `ChunkSnapshotV1` of `(cx, cz)` prior to destructive operations.
pub fn capture_and_save_zstd<'local>(
    rt: &PulseRuntime,
    ctx: &mut JvmContext<'local>,
    level: &ServerLevel<'local>,
    dim: &str,
    cx: i32,
    cz: i32,
    actor: &str,
) -> Result<SnapshotSummary, FabricError> {
    let chunk_obj = get_chunk_now(ctx, level, cx, cz)?;
    let lvl_view = level.as_level();
    let min_y = get_min_y(ctx, &lvl_view)?;
    let height = get_height(ctx, &lvl_view)?;
    let max_y = min_y + height;

    static GET_SECTIONS: OnceLock<CachedMethodId> = OnceLock::new();
    static SEC_GET_BS: OnceLock<CachedMethodId> = OnceLock::new();
    static BLOCK_GET_ID: OnceLock<CachedStaticMethodId> = OnceLock::new();
    static GET_MIN_SEC: OnceLock<CachedMethodId> = OnceLock::new();

    let min_section_y = call_method_cached(
        &GET_MIN_SEC,
        &mut ctx.env,
        lvl_view.as_jobject(),
        "net/minecraft/world/level/LevelHeightAccessor",
        "getMinSectionY",
        "()I",
        &[],
    )
    .or_else(|_| {
        let _ = ctx.env.exception_clear();
        static GET_MIN_SEC_OLD: OnceLock<CachedMethodId> = OnceLock::new();
        call_method_cached(
            &GET_MIN_SEC_OLD,
            &mut ctx.env,
            lvl_view.as_jobject(),
            "net/minecraft/world/level/LevelHeightAccessor",
            "getMinSection",
            "()I",
            &[],
        )
    })?
    .i()?;

    let sec_arr_obj = call_method_cached(
        &GET_SECTIONS,
        &mut ctx.env,
        &chunk_obj,
        "net/minecraft/world/level/chunk/ChunkAccess",
        "getSections",
        "()[Lnet/minecraft/world/level/chunk/LevelChunkSection;",
        &[],
    )?
    .l()?;
    let sec_arr = JObjectArray::from(sec_arr_obj);
    let num_sections = ctx.env.get_array_length(&sec_arr)?;

    let mut palette_by_runtime_id: HashMap<i32, u16> = HashMap::with_capacity(64);
    let mut block_palette_nbt: Vec<Vec<u8>> = Vec::with_capacity(64);
    let mut sections = Vec::with_capacity(num_sections.max(0) as usize);

    for sec_idx in 0..num_sections {
        let section_y = min_section_y + sec_idx;
        let sec_obj = ctx.env.get_object_array_element(&sec_arr, sec_idx)?;
        if sec_obj.is_null() {
            continue;
        }

        let mut indices = Vec::with_capacity(4096);
        let mut first_idx: Option<u16> = None;
        let mut uniform = true;

        for y in 0..16 {
            // One local frame per Y-layer (256 blocks) keeps JNI local ref table tiny
            let frame_res: Result<(), FabricError> = ctx.env.with_local_frame(512, |env| {
                let mut inner_ctx = JvmContext::from_env_ref(env);
                for z in 0..16 {
                    for x in 0..16 {
                        let bs_obj = call_method_cached(
                            &SEC_GET_BS,
                            &mut inner_ctx.env,
                            &sec_obj,
                            "net/minecraft/world/level/chunk/LevelChunkSection",
                            "getBlockState",
                            "(III)Lnet/minecraft/world/level/block/state/BlockState;",
                            &[JValue::Int(x), JValue::Int(y), JValue::Int(z)],
                        )?
                        .l()?;
                        let state_id = call_static_method_cached(
                            &BLOCK_GET_ID,
                            &mut inner_ctx.env,
                            "net/minecraft/world/level/block/Block",
                            "getId",
                            "(Lnet/minecraft/world/level/block/state/BlockState;)I",
                            &[JValue::Object(&bs_obj)],
                        )?
                        .i()?;

                        let pal_idx = if let Some(&existing) = palette_by_runtime_id.get(&state_id) {
                            existing
                        } else {
                            let bs = BlockState::from_jobject(bs_obj);
                            let nbt_bytes = block_state_to_nbt_bytes(&mut inner_ctx, &bs)?;
                            let new_idx = u16::try_from(block_palette_nbt.len()).map_err(|_| {
                                FabricError::Internal("Chunk block palette exceeded u16".to_string())
                            })?;
                            block_palette_nbt.push(nbt_bytes);
                            palette_by_runtime_id.insert(state_id, new_idx);
                            new_idx
                        };

                        if let Some(f) = first_idx {
                            if pal_idx != f {
                                uniform = false;
                            }
                        } else {
                            first_idx = Some(pal_idx);
                        }
                        indices.push(pal_idx);
                    }
                }
                Ok(())
            });
            frame_res?;
        }

        let data = if uniform {
            SectionData::Uniform(first_idx.unwrap_or(0))
        } else {
            SectionData::Paletted(indices)
        };
        sections.push(SectionSnapshot { section_y, data });
    }

    // BlockEntities
    static GET_BES: OnceLock<CachedMethodId> = OnceLock::new();
    static MAP_VALS: OnceLock<CachedMethodId> = OnceLock::new();
    static COLL_ITER: OnceLock<CachedMethodId> = OnceLock::new();
    static HAS_NEXT: OnceLock<CachedMethodId> = OnceLock::new();
    static NEXT: OnceLock<CachedMethodId> = OnceLock::new();
    static BE_POS: OnceLock<CachedMethodId> = OnceLock::new();

    let be_map = call_method_cached(
        &GET_BES,
        &mut ctx.env,
        &chunk_obj,
        "net/minecraft/world/level/chunk/LevelChunk",
        "getBlockEntities",
        "()Ljava/util/Map;",
        &[],
    )?
    .l()?;
    let vals = call_method_cached(
        &MAP_VALS,
        &mut ctx.env,
        &be_map,
        "java/util/Map",
        "values",
        "()Ljava/util/Collection;",
        &[],
    )?
    .l()?;
    let iter = call_method_cached(
        &COLL_ITER,
        &mut ctx.env,
        &vals,
        "java/util/Collection",
        "iterator",
        "()Ljava/util/Iterator;",
        &[],
    )?
    .l()?;

    let mut block_entities = Vec::new();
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
        let be_obj = call_method_cached(
            &NEXT,
            &mut ctx.env,
            &iter,
            "java/util/Iterator",
            "next",
            "()Ljava/lang/Object;",
            &[],
        )?
        .l()?;
        if be_obj.is_null() {
            continue;
        }
        let pos_obj = call_method_cached(
            &BE_POS,
            &mut ctx.env,
            &be_obj,
            "net/minecraft/world/level/block/entity/BlockEntity",
            "getBlockPos",
            "()Lnet/minecraft/core/BlockPos;",
            &[],
        )?
        .l()?;
        let bp = fabric_rs::api::BlockPos::from_jobject(pos_obj);
        let (x, y, z) = bp.coords(ctx)?;
        let nbt_bytes = save_block_entity_nbt(ctx, &be_obj, level)?;
        block_entities.push(SavedBlockEntity { x, y, z, nbt_bytes });
    }

    // Non-player Entities
    let raw_ents = lvl_view.get_entities_in_aabb(
        ctx,
        (cx * 16) as f64,
        min_y as f64,
        (cz * 16) as f64,
        (cx * 16 + 16) as f64,
        max_y as f64,
        (cz * 16 + 16) as f64,
    )?;
    let mut entities = Vec::new();
    for ent in raw_ents {
        if ent.is_null() || is_player_entity(ctx, &ent) {
            continue;
        }
        if let Some((id, nbt_bytes)) = save_entity_nbt(ctx, &ent, level)? {
            entities.push(SavedEntity { id, nbt_bytes });
        }
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let snap = ChunkSnapshotV1 {
        id: UndoStore::make_snapshot_id(),
        dim: dim.to_string(),
        cx,
        cz,
        created_at_unix: now,
        created_by: actor.to_string(),
        mc_version: ctx.mc_version().to_string(),
        min_y,
        max_y,
        block_palette_nbt,
        sections,
        block_entities,
        entities,
    };

    let store = rt.undo_store.read().clone();
    store
        .save(&snap)
        .map_err(|e| FabricError::Internal(format!("Failed to write zstd undo snapshot: {e}")))
}
