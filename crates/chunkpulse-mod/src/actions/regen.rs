use std::sync::OnceLock;

use chunkpulse_core::{ChunkSnapshotV1, SectionData};
#[cfg(not(feature = "mc_1_20"))]
use fabric_rs::api::box_int;
use fabric_rs::api::{BlockPos, BlockState, ServerLevel};
#[cfg(not(feature = "mc_1_20"))]
use fabric_rs::jni::objects::GlobalRef;
use fabric_rs::jni::objects::{JObject, JValue};
#[cfg(not(feature = "mc_1_20"))]
use fabric_rs::jni::sys::jlong;
use fabric_rs::jni_cache::{
    call_method_cached, call_static_method_cached, get_field_cached, get_static_field_cached,
    new_object_cached, CachedFieldId, CachedMethodId, CachedStaticFieldId, CachedStaticMethodId,
};
#[cfg(not(feature = "mc_1_20"))]
use fabric_rs::subclass;
use fabric_rs::{FabricError, JvmContext, McObject};

#[cfg(not(feature = "mc_1_20"))]
#[subclass(
    extends = "net/minecraft/server/level/GenerationChunkHolder",
    name = "PulseGenChunkHolder",
    constructors = ["(Lnet/minecraft/world/level/ChunkPos;)V"]
)]
pub mod pulse_gen_chunk_holder {
    use super::*;

    #[override_method(
        name = "addSaveDependency",
        desc = "(Ljava/util/concurrent/CompletableFuture;)V"
    )]
    pub fn add_save_dep<'a>(
        _ctx: &mut JvmContext<'a>,
        _handle: jlong,
        _this: JObject<'a>,
        _args: &[JObject<'a>],
    ) -> Result<JObject<'a>, FabricError> {
        Ok(JObject::null())
    }

    #[override_method(name = "getTicketLevel", desc = "()I")]
    pub fn get_ticket_level<'a>(
        ctx: &mut JvmContext<'a>,
        _handle: jlong,
        _this: JObject<'a>,
        _args: &[JObject<'a>],
    ) -> Result<JObject<'a>, FabricError> {
        box_int(ctx, 33)
    }

    #[override_method(name = "getQueueLevel", desc = "()I")]
    pub fn get_queue_level<'a>(
        ctx: &mut JvmContext<'a>,
        _handle: jlong,
        _this: JObject<'a>,
        _args: &[JObject<'a>],
    ) -> Result<JObject<'a>, FabricError> {
        box_int(ctx, 33)
    }

    #[override_method(
        name = "getLatestChunk",
        desc = "()Lnet/minecraft/world/level/chunk/ChunkAccess;"
    )]
    pub fn get_latest_chunk<'a>(
        ctx: &mut JvmContext<'a>,
        handle: jlong,
        _this: JObject<'a>,
        _args: &[JObject<'a>],
    ) -> Result<JObject<'a>, FabricError> {
        let Some(gref) = borrow_state::<GlobalRef>(handle) else {
            return Ok(JObject::null());
        };
        Ok(ctx.env.new_local_ref(gref.as_obj())?)
    }

    #[override_method(
        name = "getChunkIfPresentUnchecked",
        desc = "(Lnet/minecraft/world/level/chunk/status/ChunkStatus;)Lnet/minecraft/world/level/chunk/ChunkAccess;"
    )]
    pub fn get_chunk_if_present_unchecked<'a>(
        ctx: &mut JvmContext<'a>,
        handle: jlong,
        _this: JObject<'a>,
        _args: &[JObject<'a>],
    ) -> Result<JObject<'a>, FabricError> {
        let Some(gref) = borrow_state::<GlobalRef>(handle) else {
            return Ok(JObject::null());
        };
        Ok(ctx.env.new_local_ref(gref.as_obj())?)
    }

    #[override_method(
        name = "getPersistedStatus",
        desc = "()Lnet/minecraft/world/level/chunk/status/ChunkStatus;"
    )]
    pub fn get_persisted_status<'a>(
        ctx: &mut JvmContext<'a>,
        handle: jlong,
        _this: JObject<'a>,
        _args: &[JObject<'a>],
    ) -> Result<JObject<'a>, FabricError> {
        if let Some(gref) = borrow_state::<GlobalRef>(handle) {
            static GET_PS: OnceLock<CachedMethodId> = OnceLock::new();
            if let Ok(v) = call_method_cached(
                &GET_PS,
                &mut ctx.env,
                gref.as_obj(),
                "net/minecraft/world/level/chunk/ChunkAccess",
                "getPersistedStatus",
                "()Lnet/minecraft/world/level/chunk/status/ChunkStatus;",
                &[],
            ) {
                return Ok(v.l()?);
            }
            let _ = ctx.env.exception_clear();
        }
        static ST_EMPTY: OnceLock<CachedStaticFieldId> = OnceLock::new();
        Ok(get_static_field_cached(
            &ST_EMPTY,
            &mut ctx.env,
            "net/minecraft/world/level/chunk/status/ChunkStatus",
            "EMPTY",
            "Lnet/minecraft/world/level/chunk/status/ChunkStatus;",
        )?
        .l()?)
    }
}

use crate::actions::purge::{get_height, get_min_y};
use crate::actions::snapshot::{capture_and_save_zstd, get_chunk_now};
use crate::compat::{
    is_player_entity, nbt_bytes_to_block_state, restore_block_entity_from_bytes,
    restore_entity_from_bytes,
};
use crate::state::PulseRuntime;

fn capture_java_err<'local, T>(
    ctx: &mut JvmContext<'local>,
    step_name: &str,
    res: Result<T, FabricError>,
) -> Result<T, FabricError> {
    match res {
        Ok(v) => Ok(v),
        Err(e) => {
            if ctx.env.exception_check().unwrap_or(false) {
                if let Ok(exc) = ctx.env.exception_occurred() {
                    let _ = ctx.env.exception_clear();
                    let _ = ctx.env.call_method(&exc, "printStackTrace", "()V", &[]);
                    let msg = ctx
                        .call_to_string(&exc.into())
                        .unwrap_or_else(|_| format!("{e}"));
                    return Err(FabricError::JavaException(format!("{step_name}: {msg}")));
                }
                let _ = ctx.env.exception_clear();
            }
            Err(FabricError::Internal(format!("{step_name}: {e}")))
        }
    }
}

fn set_chunk_block_state<'local>(
    ctx: &mut JvmContext<'local>,
    live_chunk: &JObject<'local>,
    pos: &BlockPos<'local>,
    state: &BlockState<'local>,
) -> Result<(), FabricError> {
    static SET_BS_INT: OnceLock<CachedMethodId> = OnceLock::new();
    static SET_BS_BOOL: OnceLock<CachedMethodId> = OnceLock::new();

    if call_method_cached(
        &SET_BS_INT,
        &mut ctx.env,
        live_chunk,
        "net/minecraft/world/level/chunk/LevelChunk",
        "setBlockState",
        "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;I)Lnet/minecraft/world/level/block/state/BlockState;",
        &[
            JValue::Object(pos.as_jobject()),
            JValue::Object(state.as_jobject()),
            JValue::Int(18),
        ],
    )
    .is_ok()
    {
        return Ok(());
    }

    let _ = ctx.env.exception_clear();
    let _ = call_method_cached(
        &SET_BS_BOOL,
        &mut ctx.env,
        live_chunk,
        "net/minecraft/world/level/chunk/LevelChunk",
        "setBlockState",
        "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;Z)Lnet/minecraft/world/level/block/state/BlockState;",
        &[
            JValue::Object(pos.as_jobject()),
            JValue::Object(state.as_jobject()),
            JValue::Bool(0),
        ],
    )?;
    Ok(())
}

/// Captures a mandatory zstd Undo snapshot, regenerates `(cx, cz)` via `ChunkGenerator`, relights, and resends chunk packets.
pub fn regenerate_chunk_with_undo<'local>(
    rt: &PulseRuntime,
    ctx: &mut JvmContext<'local>,
    level: &ServerLevel<'local>,
    dim: &str,
    cx: i32,
    cz: i32,
    actor: &str,
) -> Result<(String, String), FabricError> {
    // 1. Mandatory pre-regeneration zstd Undo snapshot
    let r1 = capture_and_save_zstd(rt, ctx, level, dim, cx, cz, actor);
    let summary = capture_java_err(ctx, "snapshot", r1)?;
    let snap_id = summary.id.clone();

    // 2. Build clean terrain in an ephemeral ProtoChunk using active ChunkGenerator
    let r2 = generate_fresh_proto_chunk(ctx, level, cx, cz);
    let proto_chunk = capture_java_err(ctx, "generate_fresh_proto_chunk", r2)?;

    // 3. Clear current BlockEntities & non-player Entities in live chunk
    let r3 = get_chunk_now(ctx, level, cx, cz);
    let live_chunk = capture_java_err(ctx, "get_chunk_now", r3)?;
    let r4 = clear_chunk_contents(ctx, level, &live_chunk, cx, cz);
    capture_java_err(ctx, "clear_chunk_contents", r4)?;

    // 4. Copy generated BlockStates into live LevelChunk
    let r5 = copy_proto_blocks_to_live(ctx, level, &proto_chunk, &live_chunk, cx, cz);
    capture_java_err(ctx, "copy_proto_blocks", r5)?;

    // 5. Mark unsaved, relight, and resend chunk packet to tracking players
    let r6 = finalize_and_resend_chunk(ctx, level, &live_chunk, cx, cz);
    capture_java_err(ctx, "finalize_and_resend", r6)?;

    Ok((
        format!(
            "Regenerated ({cx}, {cz}) in {dim} (saved undo snapshot {snap_id}, {} KiB zstd)",
            summary.compressed_bytes / 1024
        ),
        snap_id,
    ))
}

/// Restores chunk blocks, BlockEntities, and Entities from a saved zstd snapshot.
pub fn undo_chunk_from_snapshot<'local>(
    rt: &PulseRuntime,
    ctx: &mut JvmContext<'local>,
    level: &ServerLevel<'local>,
    dim: &str,
    cx: i32,
    cz: i32,
    snapshot_id: Option<&str>,
) -> Result<String, FabricError> {
    let store = rt.undo_store.read().clone();
    let snap: ChunkSnapshotV1 = store
        .load(dim, cx, cz, snapshot_id)
        .map_err(|e| FabricError::Internal(e.to_string()))?;

    let live_chunk = get_chunk_now(ctx, level, cx, cz)?;
    clear_chunk_contents(ctx, level, &live_chunk, cx, cz)?;

    // Decode BlockState palette once
    let mut palette_states: Vec<BlockState<'_>> = Vec::with_capacity(snap.block_palette_nbt.len());
    for raw in &snap.block_palette_nbt {
        palette_states.push(nbt_bytes_to_block_state(ctx, level, raw)?);
    }

    let base_x = cx * 16;
    let base_z = cz * 16;

    for sec in &snap.sections {
        let sec_base_y = sec.section_y * 16;
        match &sec.data {
            SectionData::Uniform(idx) => {
                let Some(state) = palette_states.get(*idx as usize) else {
                    continue;
                };
                for y in 0..16 {
                    let wy = sec_base_y + y;
                    let frame_res: Result<(), FabricError> = ctx.env.with_local_frame(512, |env| {
                        let mut inner = JvmContext::from_env_ref(env);
                        for z in 0..16 {
                            for x in 0..16 {
                                let pos = BlockPos::new(&mut inner, base_x + x, wy, base_z + z)?;
                                set_chunk_block_state(&mut inner, &live_chunk, &pos, state)?;
                            }
                        }
                        Ok(())
                    });
                    frame_res?;
                }
            }
            SectionData::Paletted(indices) => {
                for y in 0..16 {
                    let wy = sec_base_y + y;
                    let frame_res: Result<(), FabricError> = ctx.env.with_local_frame(512, |env| {
                        let mut inner = JvmContext::from_env_ref(env);
                        for z in 0..16 {
                            for x in 0..16 {
                                let flat = (y as usize) * 256 + (z as usize) * 16 + (x as usize);
                                let pal_idx = indices.get(flat).copied().unwrap_or(0) as usize;
                                let Some(state) = palette_states.get(pal_idx) else {
                                    continue;
                                };
                                let pos = BlockPos::new(&mut inner, base_x + x, wy, base_z + z)?;
                                set_chunk_block_state(&mut inner, &live_chunk, &pos, state)?;
                            }
                        }
                        Ok(())
                    });
                    frame_res?;
                }
            }
        }
    }

    // Restore BlockEntities
    for be in &snap.block_entities {
        let pos = BlockPos::new(ctx, be.x, be.y, be.z)?;
        let cur_state = level.get_block_state(ctx, &pos)?;
        restore_block_entity_from_bytes(ctx, level, &live_chunk, &pos, &cur_state, &be.nbt_bytes)?;
    }

    // Restore saved non-player Entities
    for ent in &snap.entities {
        let _ = restore_entity_from_bytes(ctx, level, &ent.nbt_bytes);
    }

    finalize_and_resend_chunk(ctx, level, &live_chunk, cx, cz)?;
    Ok(format!(
        "Restored chunk ({cx}, {cz}) from snapshot {} ({} BE, {} entities)",
        snap.id,
        snap.block_entities.len(),
        snap.entities.len()
    ))
}

fn clear_chunk_contents<'local>(
    ctx: &mut JvmContext<'local>,
    level: &ServerLevel<'local>,
    live_chunk: &JObject<'local>,
    cx: i32,
    cz: i32,
) -> Result<(), FabricError> {
    static CLEAR_BES: OnceLock<CachedMethodId> = OnceLock::new();
    let _ = call_method_cached(
        &CLEAR_BES,
        &mut ctx.env,
        live_chunk,
        "net/minecraft/world/level/chunk/LevelChunk",
        "clearAllBlockEntities",
        "()V",
        &[],
    );

    let lvl_view = level.as_level();
    let min_y = get_min_y(ctx, &lvl_view)?;
    let max_y = min_y + get_height(ctx, &lvl_view)?;
    let ents = lvl_view.get_entities_in_aabb(
        ctx,
        (cx * 16) as f64,
        min_y as f64,
        (cz * 16) as f64,
        (cx * 16 + 16) as f64,
        max_y as f64,
        (cz * 16 + 16) as f64,
    )?;
    static DISCARD: OnceLock<CachedMethodId> = OnceLock::new();
    for ent in ents {
        if !ent.is_null() && !is_player_entity(ctx, &ent) {
            let _ = call_method_cached(
                &DISCARD,
                &mut ctx.env,
                &ent,
                "net/minecraft/world/entity/Entity",
                "discard",
                "()V",
                &[],
            );
        }
    }
    Ok(())
}

#[cfg(feature = "mc_1_20")]
fn generate_fresh_proto_chunk<'local>(
    ctx: &mut JvmContext<'local>,
    level: &ServerLevel<'local>,
    cx: i32,
    cz: i32,
) -> Result<JObject<'local>, FabricError> {
    static CP_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
    static UPGRADE_EMPTY: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static REG_ACCESS: OnceLock<CachedMethodId> = OnceLock::new();
    static BIOME_KEY: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static REG_OR_THROW: OnceLock<CachedMethodId> = OnceLock::new();
    static PROTO_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_CS: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_GEN: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_RS: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_SM: OnceLock<CachedMethodId> = OnceLock::new();
    static BLEND_EMPTY: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static BG_EXEC: OnceLock<CachedStaticMethodId> = OnceLock::new();
    static CREATE_BIOMES: OnceLock<CachedMethodId> = OnceLock::new();
    static FILL_NOISE: OnceLock<CachedMethodId> = OnceLock::new();
    static BUILD_SURFACE: OnceLock<CachedMethodId> = OnceLock::new();
    static CF_JOIN: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_CHUNK: OnceLock<CachedMethodId> = OnceLock::new();
    static IMPOSTER_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
    static AL_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
    static AL_ADD: OnceLock<CachedMethodId> = OnceLock::new();
    static ST_SURFACE: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static WGR_CTOR: OnceLock<CachedMethodId> = OnceLock::new();

    let cpos = new_object_cached(
        &CP_CTOR,
        &mut ctx.env,
        "net/minecraft/world/level/ChunkPos",
        "(II)V",
        &[JValue::Int(cx), JValue::Int(cz)],
    )?;
    let upgrade_empty = get_static_field_cached(
        &UPGRADE_EMPTY,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/UpgradeData",
        "EMPTY",
        "Lnet/minecraft/world/level/chunk/UpgradeData;",
    )?
    .l()?;
    let reg_acc = call_method_cached(
        &REG_ACCESS,
        &mut ctx.env,
        level.as_jobject(),
        "net/minecraft/world/level/Level",
        "registryAccess",
        "()Lnet/minecraft/core/RegistryAccess;",
        &[],
    )?
    .l()?;
    let biome_key = get_static_field_cached(
        &BIOME_KEY,
        &mut ctx.env,
        "net/minecraft/core/registries/Registries",
        "BIOME",
        "Lnet/minecraft/resources/ResourceKey;",
    )?
    .l()?;
    let biome_reg = call_method_cached(
        &REG_OR_THROW,
        &mut ctx.env,
        &reg_acc,
        "net/minecraft/core/RegistryAccess",
        "registryOrThrow",
        "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/core/Registry;",
        &[JValue::Object(&biome_key)],
    )?
    .l()?;

    let proto = new_object_cached(
        &PROTO_CTOR,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/ProtoChunk",
        "(Lnet/minecraft/world/level/ChunkPos;Lnet/minecraft/world/level/chunk/UpgradeData;Lnet/minecraft/world/level/LevelHeightAccessor;Lnet/minecraft/core/Registry;Lnet/minecraft/world/level/levelgen/blending/BlendingData;)V",
        &[
            JValue::Object(&cpos),
            JValue::Object(&upgrade_empty),
            JValue::Object(level.as_jobject()),
            JValue::Object(&biome_reg),
            JValue::Object(&JObject::null()),
        ],
    )?;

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
    let chunk_gen = call_method_cached(
        &GET_GEN,
        &mut ctx.env,
        &cs,
        "net/minecraft/server/level/ServerChunkCache",
        "getGenerator",
        "()Lnet/minecraft/world/level/chunk/ChunkGenerator;",
        &[],
    )?
    .l()?;
    let rs = call_method_cached(
        &GET_RS,
        &mut ctx.env,
        &cs,
        "net/minecraft/server/level/ServerChunkCache",
        "randomState",
        "()Lnet/minecraft/world/level/levelgen/RandomState;",
        &[],
    )?
    .l()?;
    let sm = call_method_cached(
        &GET_SM,
        &mut ctx.env,
        level.as_jobject(),
        "net/minecraft/server/level/ServerLevel",
        "structureManager",
        "()Lnet/minecraft/world/level/StructureManager;",
        &[],
    )?
    .l()?;
    let blender = get_static_field_cached(
        &BLEND_EMPTY,
        &mut ctx.env,
        "net/minecraft/world/level/levelgen/blending/Blender",
        "EMPTY",
        "Lnet/minecraft/world/level/levelgen/blending/Blender;",
    )?
    .l()?;
    let exec = call_static_method_cached(
        &BG_EXEC,
        &mut ctx.env,
        "net/minecraft/Util",
        "backgroundExecutor",
        "()Ljava/util/concurrent/ExecutorService;",
        &[],
    )?
    .l()?;

    static FOR_WGR: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_CHUNK_NOW: OnceLock<CachedMethodId> = OnceLock::new();

    static SET_STATUS: OnceLock<CachedMethodId> = OnceLock::new();
    static ST_STRUCT_REFS: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static ST_BIOMES: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static ST_NOISE: OnceLock<CachedStaticFieldId> = OnceLock::new();
    let st_struct_refs = get_static_field_cached(
        &ST_STRUCT_REFS,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/ChunkStatus",
        "STRUCTURE_REFERENCES",
        "Lnet/minecraft/world/level/chunk/ChunkStatus;",
    )?
    .l()?;
    let st_biomes = get_static_field_cached(
        &ST_BIOMES,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/ChunkStatus",
        "BIOMES",
        "Lnet/minecraft/world/level/chunk/ChunkStatus;",
    )?
    .l()?;
    let st_noise = get_static_field_cached(
        &ST_NOISE,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/ChunkStatus",
        "NOISE",
        "Lnet/minecraft/world/level/chunk/ChunkStatus;",
    )?
    .l()?;

    // Advance center proto to STRUCTURE_REFERENCES so createBiomes/Beardifier accepts it in WorldGenRegion
    call_method_cached(
        &SET_STATUS,
        &mut ctx.env,
        &proto,
        "net/minecraft/world/level/chunk/ProtoChunk",
        "setStatus",
        "(Lnet/minecraft/world/level/chunk/ChunkStatus;)V",
        &[JValue::Object(&st_struct_refs)],
    )?;

    // Build 3x3 chunk cache and WorldGenRegion-scoped StructureManager first so Beardifier/fillFromNoise never blocks waiting on ServerChunkCache
    let chunks_list = new_object_cached(&AL_CTOR, &mut ctx.env, "java/util/ArrayList", "()V", &[])?;
    for dz in -1..=1 {
        for dx in -1..=1 {
            let chunk_acc = if dx == 0 && dz == 0 {
                ctx.env.new_local_ref(&proto)?
            } else {
                let gx = cx + dx;
                let gz = cz + dz;
                let existing = call_method_cached(
                    &GET_CHUNK_NOW,
                    &mut ctx.env,
                    &cs,
                    "net/minecraft/server/level/ServerChunkCache",
                    "getChunkNow",
                    "(II)Lnet/minecraft/world/level/chunk/LevelChunk;",
                    &[JValue::Int(gx), JValue::Int(gz)],
                )
                .and_then(|v| Ok(v.l()?))
                .unwrap_or_else(|_| JObject::null());
                if !existing.is_null() {
                    new_object_cached(
                        &IMPOSTER_CTOR,
                        &mut ctx.env,
                        "net/minecraft/world/level/chunk/ImposterProtoChunk",
                        "(Lnet/minecraft/world/level/chunk/LevelChunk;Z)V",
                        &[JValue::Object(&existing), JValue::Bool(1)],
                    )?
                } else {
                    let npos = new_object_cached(
                        &CP_CTOR,
                        &mut ctx.env,
                        "net/minecraft/world/level/ChunkPos",
                        "(II)V",
                        &[JValue::Int(gx), JValue::Int(gz)],
                    )?;
                    let nb = new_object_cached(
                        &PROTO_CTOR,
                        &mut ctx.env,
                        "net/minecraft/world/level/chunk/ProtoChunk",
                        "(Lnet/minecraft/world/level/ChunkPos;Lnet/minecraft/world/level/chunk/UpgradeData;Lnet/minecraft/world/level/LevelHeightAccessor;Lnet/minecraft/core/Registry;Lnet/minecraft/world/level/levelgen/blending/BlendingData;)V",
                        &[
                            JValue::Object(&npos),
                            JValue::Object(&upgrade_empty),
                            JValue::Object(level.as_jobject()),
                            JValue::Object(&biome_reg),
                            JValue::Object(&JObject::null()),
                        ],
                    )?;
                    call_method_cached(
                        &SET_STATUS,
                        &mut ctx.env,
                        &nb,
                        "net/minecraft/world/level/chunk/ProtoChunk",
                        "setStatus",
                        "(Lnet/minecraft/world/level/chunk/ChunkStatus;)V",
                        &[JValue::Object(&st_biomes)],
                    )?;
                    nb
                }
            };
            let _ = call_method_cached(
                &AL_ADD,
                &mut ctx.env,
                &chunks_list,
                "java/util/List",
                "add",
                "(Ljava/lang/Object;)Z",
                &[JValue::Object(&chunk_acc)],
            )?;
        }
    }

    let st_surface = get_static_field_cached(
        &ST_SURFACE,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/ChunkStatus",
        "SURFACE",
        "Lnet/minecraft/world/level/chunk/ChunkStatus;",
    )?
    .l()?;
    let wgr = new_object_cached(
        &WGR_CTOR,
        &mut ctx.env,
        "net/minecraft/server/level/WorldGenRegion",
        "(Lnet/minecraft/server/level/ServerLevel;Ljava/util/List;Lnet/minecraft/world/level/chunk/ChunkStatus;I)V",
        &[
            JValue::Object(level.as_jobject()),
            JValue::Object(&chunks_list),
            JValue::Object(&st_surface),
            JValue::Int(0),
        ],
    )?;
    let wgr_sm = call_method_cached(
        &FOR_WGR,
        &mut ctx.env,
        &sm,
        "net/minecraft/world/level/StructureManager",
        "forWorldGenRegion",
        "(Lnet/minecraft/server/level/WorldGenRegion;)Lnet/minecraft/world/level/StructureManager;",
        &[JValue::Object(&wgr)],
    )?
    .l()?;

    let fut_biomes = call_method_cached(
        &CREATE_BIOMES,
        &mut ctx.env,
        &chunk_gen,
        "net/minecraft/world/level/chunk/ChunkGenerator",
        "createBiomes",
        "(Ljava/util/concurrent/Executor;Lnet/minecraft/world/level/levelgen/RandomState;Lnet/minecraft/world/level/levelgen/blending/Blender;Lnet/minecraft/world/level/StructureManager;Lnet/minecraft/world/level/chunk/ChunkAccess;)Ljava/util/concurrent/CompletableFuture;",
        &[
            JValue::Object(&exec),
            JValue::Object(&rs),
            JValue::Object(&blender),
            JValue::Object(&wgr_sm),
            JValue::Object(&proto),
        ],
    )?
    .l()?;
    let _ = call_method_cached(
        &CF_JOIN,
        &mut ctx.env,
        &fut_biomes,
        "java/util/concurrent/CompletableFuture",
        "join",
        "()Ljava/lang/Object;",
        &[],
    )?;
    call_method_cached(
        &SET_STATUS,
        &mut ctx.env,
        &proto,
        "net/minecraft/world/level/chunk/ProtoChunk",
        "setStatus",
        "(Lnet/minecraft/world/level/chunk/ChunkStatus;)V",
        &[JValue::Object(&st_biomes)],
    )?;

    let fut_noise = call_method_cached(
        &FILL_NOISE,
        &mut ctx.env,
        &chunk_gen,
        "net/minecraft/world/level/chunk/ChunkGenerator",
        "fillFromNoise",
        "(Ljava/util/concurrent/Executor;Lnet/minecraft/world/level/levelgen/blending/Blender;Lnet/minecraft/world/level/levelgen/RandomState;Lnet/minecraft/world/level/StructureManager;Lnet/minecraft/world/level/chunk/ChunkAccess;)Ljava/util/concurrent/CompletableFuture;",
        &[
            JValue::Object(&exec),
            JValue::Object(&blender),
            JValue::Object(&rs),
            JValue::Object(&wgr_sm),
            JValue::Object(&proto),
        ],
    )?
    .l()?;
    let _ = call_method_cached(
        &CF_JOIN,
        &mut ctx.env,
        &fut_noise,
        "java/util/concurrent/CompletableFuture",
        "join",
        "()Ljava/lang/Object;",
        &[],
    )?;
    call_method_cached(
        &SET_STATUS,
        &mut ctx.env,
        &proto,
        "net/minecraft/world/level/chunk/ProtoChunk",
        "setStatus",
        "(Lnet/minecraft/world/level/chunk/ChunkStatus;)V",
        &[JValue::Object(&st_noise)],
    )?;

    call_method_cached(
        &BUILD_SURFACE,
        &mut ctx.env,
        &chunk_gen,
        "net/minecraft/world/level/chunk/ChunkGenerator",
        "buildSurface",
        "(Lnet/minecraft/server/level/WorldGenRegion;Lnet/minecraft/world/level/StructureManager;Lnet/minecraft/world/level/levelgen/RandomState;Lnet/minecraft/world/level/chunk/ChunkAccess;)V",
        &[
            JValue::Object(&wgr),
            JValue::Object(&wgr_sm),
            JValue::Object(&rs),
            JValue::Object(&proto),
        ],
    )?;

    let _ = (&GET_CHUNK,);
    Ok(proto)
}

#[cfg(not(feature = "mc_1_20"))]
fn generate_fresh_proto_chunk<'local>(
    ctx: &mut JvmContext<'local>,
    level: &ServerLevel<'local>,
    cx: i32,
    cz: i32,
) -> Result<JObject<'local>, FabricError> {
    static CP_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
    static UPGRADE_EMPTY: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static PAL_FAC: OnceLock<CachedMethodId> = OnceLock::new();
    static PROTO_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_CS: OnceLock<CachedMethodId> = OnceLock::new();
    static F_CHUNK_MAP: OnceLock<CachedFieldId> = OnceLock::new();
    static F_WGC: OnceLock<CachedFieldId> = OnceLock::new();
    static GET_STEP: OnceLock<CachedMethodId> = OnceLock::new();
    static GEN_PYR: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static ST_BIOMES: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static ST_TERRAIN: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static ST_FEATURES: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static ST_EMPTY: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static ACCUM_DEPS: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_RAD: OnceLock<CachedMethodId> = OnceLock::new();
    static SC2D_CREATE: OnceLock<CachedStaticMethodId> = OnceLock::new();
    static GCH_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
    static GCH_COMPLETE: OnceLock<CachedMethodId> = OnceLock::new();
    static TASK_BIOMES: OnceLock<CachedStaticMethodId> = OnceLock::new();
    static TASK_TERRAIN: OnceLock<CachedStaticMethodId> = OnceLock::new();
    static TASK_FEATURES: OnceLock<CachedStaticMethodId> = OnceLock::new();
    static CF_JOIN: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_CHUNK: OnceLock<CachedMethodId> = OnceLock::new();
    static IMPOSTER_CTOR: OnceLock<CachedMethodId> = OnceLock::new();

    let cpos = new_object_cached(
        &CP_CTOR,
        &mut ctx.env,
        "net/minecraft/world/level/ChunkPos",
        "(II)V",
        &[JValue::Int(cx), JValue::Int(cz)],
    )?;
    let upgrade_empty = get_static_field_cached(
        &UPGRADE_EMPTY,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/UpgradeData",
        "EMPTY",
        "Lnet/minecraft/world/level/chunk/UpgradeData;",
    )?
    .l()?;
    let pal_fac = call_method_cached(
        &PAL_FAC,
        &mut ctx.env,
        level.as_jobject(),
        "net/minecraft/world/level/Level",
        "palettedContainerFactory",
        "()Lnet/minecraft/world/level/chunk/PalettedContainerFactory;",
        &[],
    )?
    .l()?;

    let proto = new_object_cached(
        &PROTO_CTOR,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/ProtoChunk",
        "(Lnet/minecraft/world/level/ChunkPos;Lnet/minecraft/world/level/chunk/UpgradeData;Lnet/minecraft/world/level/LevelHeightAccessor;Lnet/minecraft/world/level/chunk/PalettedContainerFactory;Lnet/minecraft/world/level/levelgen/blending/BlendingData;)V",
        &[
            JValue::Object(&cpos),
            JValue::Object(&upgrade_empty),
            JValue::Object(level.as_jobject()),
            JValue::Object(&pal_fac),
            JValue::Object(&JObject::null()),
        ],
    )?;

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
    let cmap = get_field_cached(
        &F_CHUNK_MAP,
        &mut ctx.env,
        &cs,
        "net/minecraft/server/level/ServerChunkCache",
        "chunkMap",
        "Lnet/minecraft/server/level/ChunkMap;",
    )?
    .l()?;
    let wgc = get_field_cached(
        &F_WGC,
        &mut ctx.env,
        &cmap,
        "net/minecraft/server/level/ChunkMap",
        "worldGenContext",
        "Lnet/minecraft/world/level/chunk/status/WorldGenContext;",
    )?
    .l()?;

    let pyr = get_static_field_cached(
        &GEN_PYR,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/status/ChunkPyramid",
        "GENERATION_PYRAMID",
        "Lnet/minecraft/world/level/chunk/status/ChunkPyramid;",
    )?
    .l()?;

    let st_empty = get_static_field_cached(
        &ST_EMPTY,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/status/ChunkStatus",
        "EMPTY",
        "Lnet/minecraft/world/level/chunk/status/ChunkStatus;",
    )?
    .l()?;
    let st_biomes = get_static_field_cached(
        &ST_BIOMES,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/status/ChunkStatus",
        "BIOMES",
        "Lnet/minecraft/world/level/chunk/status/ChunkStatus;",
    )?
    .l()?;
    let st_terrain = get_static_field_cached(
        &ST_TERRAIN,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/status/ChunkStatus",
        "TERRAIN",
        "Lnet/minecraft/world/level/chunk/status/ChunkStatus;",
    )?
    .l()?;
    let st_features = get_static_field_cached(
        &ST_FEATURES,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/status/ChunkStatus",
        "FEATURES",
        "Lnet/minecraft/world/level/chunk/status/ChunkStatus;",
    )?
    .l()?;

    let step_biomes = call_method_cached(
        &GET_STEP,
        &mut ctx.env,
        &pyr,
        "net/minecraft/world/level/chunk/status/ChunkPyramid",
        "getStepTo",
        "(Lnet/minecraft/world/level/chunk/status/ChunkStatus;)Lnet/minecraft/world/level/chunk/status/ChunkStep;",
        &[JValue::Object(&st_biomes)],
    )?
    .l()?;
    let step_terrain = call_method_cached(
        &GET_STEP,
        &mut ctx.env,
        &pyr,
        "net/minecraft/world/level/chunk/status/ChunkPyramid",
        "getStepTo",
        "(Lnet/minecraft/world/level/chunk/status/ChunkStatus;)Lnet/minecraft/world/level/chunk/status/ChunkStep;",
        &[JValue::Object(&st_terrain)],
    )?
    .l()?;
    let step_features = call_method_cached(
        &GET_STEP,
        &mut ctx.env,
        &pyr,
        "net/minecraft/world/level/chunk/status/ChunkPyramid",
        "getStepTo",
        "(Lnet/minecraft/world/level/chunk/status/ChunkStatus;)Lnet/minecraft/world/level/chunk/status/ChunkStep;",
        &[JValue::Object(&st_features)],
    )?
    .l()?;

    let deps = call_method_cached(
        &ACCUM_DEPS,
        &mut ctx.env,
        &step_features,
        "net/minecraft/world/level/chunk/status/ChunkStep",
        "accumulatedDependencies",
        "()Lnet/minecraft/world/level/chunk/status/ChunkDependencies;",
        &[],
    )?
    .l()?;
    let radius = call_method_cached(
        &GET_RAD,
        &mut ctx.env,
        &deps,
        "net/minecraft/world/level/chunk/status/ChunkDependencies",
        "getRadius",
        "()I",
        &[],
    )
    .and_then(|v| Ok(v.i()?))
    .unwrap_or(8)
    .clamp(1, 12);

    let level_g = ctx.persist(level)?;
    let proto_g = ctx.env.new_global_ref(&proto)?;
    let upgrade_g = ctx.env.new_global_ref(&upgrade_empty)?;
    let pal_g = ctx.env.new_global_ref(&pal_fac)?;
    let biomes_st_g = ctx.env.new_global_ref(&st_biomes)?;
    let created_holders: std::sync::Arc<parking_lot::Mutex<Vec<GlobalRef>>> =
        std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
    let holders_for_proxy = std::sync::Arc::clone(&created_holders);

    let init_proxy = fabric_rs::create_dynamic_proxy(
        &mut ctx.env,
        "net/minecraft/util/StaticCache2D$Initializer",
        fabric_rs::events::obj_closure(move |env, args| {
            let gx = env.call_method(&args[0], "intValue", "()I", &[])?.i()?;
            let gz = env.call_method(&args[1], "intValue", "()I", &[])?.i()?;
            let mut inner = JvmContext::from_env_ref(env);
            let npos = new_object_cached(
                &CP_CTOR,
                &mut inner.env,
                "net/minecraft/world/level/ChunkPos",
                "(II)V",
                &[JValue::Int(gx), JValue::Int(gz)],
            )?;
            let lvl_loc: ServerLevel<'_> = level_g.borrow(&mut inner)?;
            let chunk_acc = if gx == cx && gz == cz {
                inner.env.new_local_ref(proto_g.as_obj())?
            } else {
                let existing = call_method_cached(
                    &GET_CHUNK,
                    &mut inner.env,
                    lvl_loc.as_jobject(),
                    "net/minecraft/world/level/Level",
                    "getChunk",
                    "(II)Lnet/minecraft/world/level/chunk/LevelChunk;",
                    &[JValue::Int(gx), JValue::Int(gz)],
                )
                .and_then(|v| Ok(v.l()?))
                .unwrap_or_else(|_| JObject::null());
                if !existing.is_null() {
                    new_object_cached(
                        &IMPOSTER_CTOR,
                        &mut inner.env,
                        "net/minecraft/world/level/chunk/ImposterProtoChunk",
                        "(Lnet/minecraft/world/level/chunk/LevelChunk;Z)V",
                        &[JValue::Object(&existing), JValue::Bool(1)],
                    )?
                } else {
                    let nb = new_object_cached(
                        &PROTO_CTOR,
                        &mut inner.env,
                        "net/minecraft/world/level/chunk/ProtoChunk",
                        "(Lnet/minecraft/world/level/ChunkPos;Lnet/minecraft/world/level/chunk/UpgradeData;Lnet/minecraft/world/level/LevelHeightAccessor;Lnet/minecraft/world/level/chunk/PalettedContainerFactory;Lnet/minecraft/world/level/levelgen/blending/BlendingData;)V",
                        &[
                            JValue::Object(&npos),
                            JValue::Object(upgrade_g.as_obj()),
                            JValue::Object(lvl_loc.as_jobject()),
                            JValue::Object(pal_g.as_obj()),
                            JValue::Object(&JObject::null()),
                        ],
                    )?;
                    // Populate biomes on unloaded neighbor ProtoChunk so buildSurface/BiomeManager can query it
                    static GET_CS_NB: OnceLock<CachedMethodId> = OnceLock::new();
                    static GET_GEN_NB: OnceLock<CachedMethodId> = OnceLock::new();
                    static GET_RS_NB: OnceLock<CachedMethodId> = OnceLock::new();
                    static BLEND_EMPTY: OnceLock<CachedStaticFieldId> = OnceLock::new();
                    static DO_BIOMES: OnceLock<CachedMethodId> = OnceLock::new();
                    static SET_PS_NB: OnceLock<CachedMethodId> = OnceLock::new();
                    if let (Ok(cs_nb), Ok(be_nb)) = (
                        call_method_cached(
                            &GET_CS_NB,
                            &mut inner.env,
                            lvl_loc.as_jobject(),
                            "net/minecraft/server/level/ServerLevel",
                            "getChunkSource",
                            "()Lnet/minecraft/server/level/ServerChunkCache;",
                            &[],
                        )
                        .and_then(|v| Ok(v.l()?)),
                        get_static_field_cached(
                            &BLEND_EMPTY,
                            &mut inner.env,
                            "net/minecraft/world/level/levelgen/blending/Blender",
                            "EMPTY",
                            "Lnet/minecraft/world/level/levelgen/blending/Blender;",
                        )
                        .and_then(|v| Ok(v.l()?)),
                    ) {
                        if let (Ok(gen_nb), Ok(rs_nb)) = (
                            call_method_cached(
                                &GET_GEN_NB,
                                &mut inner.env,
                                &cs_nb,
                                "net/minecraft/server/level/ServerChunkCache",
                                "getGenerator",
                                "()Lnet/minecraft/world/level/chunk/ChunkGenerator;",
                                &[],
                            )
                            .and_then(|v| Ok(v.l()?)),
                            call_method_cached(
                                &GET_RS_NB,
                                &mut inner.env,
                                &cs_nb,
                                "net/minecraft/server/level/ServerChunkCache",
                                "randomState",
                                "()Lnet/minecraft/world/level/levelgen/RandomState;",
                                &[],
                            )
                            .and_then(|v| Ok(v.l()?)),
                        ) {
                            let _ = call_method_cached(
                                &DO_BIOMES,
                                &mut inner.env,
                                &gen_nb,
                                "net/minecraft/world/level/chunk/ChunkGenerator",
                                "doCreateBiomes",
                                "(Lnet/minecraft/world/level/levelgen/blending/Blender;Lnet/minecraft/world/level/levelgen/RandomState;Lnet/minecraft/world/level/chunk/ChunkAccess;)V",
                                &[
                                    JValue::Object(&be_nb),
                                    JValue::Object(&rs_nb),
                                    JValue::Object(&nb),
                                ],
                            );
                            let _ = call_method_cached(
                                &SET_PS_NB,
                                &mut inner.env,
                                &nb,
                                "net/minecraft/world/level/chunk/ProtoChunk",
                                "setPersistedStatus",
                                "(Lnet/minecraft/world/level/chunk/status/ChunkStatus;)V",
                                &[JValue::Object(biomes_st_g.as_obj())],
                            );
                        }
                    }
                    nb
                }
            };
            let chunk_g = inner.env.new_global_ref(&chunk_acc)?;
            let holder = pulse_gen_chunk_holder::new_with_handle(
                &mut inner,
                "(Lnet/minecraft/world/level/ChunkPos;)V",
                &[JValue::Object(&npos)],
                chunk_g,
            )?;
            if let Ok(hg) = inner.env.new_global_ref(&holder) {
                holders_for_proxy.lock().push(hg);
            }
            Ok(holder)
        }),
    )?;

    let cache = call_static_method_cached(
        &SC2D_CREATE,
        &mut ctx.env,
        "net/minecraft/util/StaticCache2D",
        "create",
        "(IIILnet/minecraft/util/StaticCache2D$Initializer;)Lnet/minecraft/util/StaticCache2D;",
        &[
            JValue::Int(cx),
            JValue::Int(cz),
            JValue::Int(radius),
            JValue::Object(&init_proxy),
        ],
    )?
    .l()?;

    // Run Biomes -> Terrain -> Features synchronously via .join()
    let fut_b = call_static_method_cached(
        &TASK_BIOMES,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/status/ChunkStatusTasks",
        "generateBiomes",
        "(Lnet/minecraft/world/level/chunk/status/WorldGenContext;Lnet/minecraft/world/level/chunk/status/ChunkStep;Lnet/minecraft/util/StaticCache2D;Lnet/minecraft/world/level/chunk/ChunkAccess;)Ljava/util/concurrent/CompletableFuture;",
        &[
            JValue::Object(&wgc),
            JValue::Object(&step_biomes),
            JValue::Object(&cache),
            JValue::Object(&proto),
        ],
    )?
    .l()?;
    let _ = call_method_cached(&CF_JOIN, &mut ctx.env, &fut_b, "java/util/concurrent/CompletableFuture", "join", "()Ljava/lang/Object;", &[])?;

    static SET_PS: OnceLock<CachedMethodId> = OnceLock::new();
    let _ = call_method_cached(
        &SET_PS,
        &mut ctx.env,
        &proto,
        "net/minecraft/world/level/chunk/ProtoChunk",
        "setPersistedStatus",
        "(Lnet/minecraft/world/level/chunk/status/ChunkStatus;)V",
        &[JValue::Object(&st_biomes)],
    );

    let fut_t = call_static_method_cached(
        &TASK_TERRAIN,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/status/ChunkStatusTasks",
        "buildTerrain",
        "(Lnet/minecraft/world/level/chunk/status/WorldGenContext;Lnet/minecraft/world/level/chunk/status/ChunkStep;Lnet/minecraft/util/StaticCache2D;Lnet/minecraft/world/level/chunk/ChunkAccess;)Ljava/util/concurrent/CompletableFuture;",
        &[
            JValue::Object(&wgc),
            JValue::Object(&step_terrain),
            JValue::Object(&cache),
            JValue::Object(&proto),
        ],
    )?
    .l()?;
    let _ = call_method_cached(&CF_JOIN, &mut ctx.env, &fut_t, "java/util/concurrent/CompletableFuture", "join", "()Ljava/lang/Object;", &[])?;

    // Advance proto status to TERRAIN before optional FEATURES step
    let _ = call_method_cached(
        &SET_PS,
        &mut ctx.env,
        &proto,
        "net/minecraft/world/level/chunk/ProtoChunk",
        "setPersistedStatus",
        "(Lnet/minecraft/world/level/chunk/status/ChunkStatus;)V",
        &[JValue::Object(&st_terrain)],
    );

    if let Ok(fut_f) = call_static_method_cached(
        &TASK_FEATURES,
        &mut ctx.env,
        "net/minecraft/world/level/chunk/status/ChunkStatusTasks",
        "generateFeatures",
        "(Lnet/minecraft/world/level/chunk/status/WorldGenContext;Lnet/minecraft/world/level/chunk/status/ChunkStep;Lnet/minecraft/util/StaticCache2D;Lnet/minecraft/world/level/chunk/ChunkAccess;)Ljava/util/concurrent/CompletableFuture;",
        &[
            JValue::Object(&wgc),
            JValue::Object(&step_features),
            JValue::Object(&cache),
            JValue::Object(&proto),
        ],
    )
    .and_then(|v| Ok(v.l()?))
    {
        if call_method_cached(&CF_JOIN, &mut ctx.env, &fut_f, "java/util/concurrent/CompletableFuture", "join", "()Ljava/lang/Object;", &[]).is_err() {
            let _ = ctx.env.exception_clear();
        }
    } else {
        let _ = ctx.env.exception_clear();
    }

    // Free Rust handle boxes stored inside PulseGenChunkHolder instances
    for hg in created_holders.lock().drain(..) {
        let _ = pulse_gen_chunk_holder::take_handle::<GlobalRef>(ctx, hg.as_obj());
    }
    let _ = (&st_empty, &GCH_CTOR, &GCH_COMPLETE);

    Ok(proto)
}

fn copy_proto_blocks_to_live<'local>(
    ctx: &mut JvmContext<'local>,
    level: &ServerLevel<'local>,
    proto: &JObject<'local>,
    live: &JObject<'local>,
    cx: i32,
    cz: i32,
) -> Result<(), FabricError> {
    let lvl_view = level.as_level();
    let min_y = get_min_y(ctx, &lvl_view)?;
    let max_y = min_y + get_height(ctx, &lvl_view)?;
    let base_x = cx * 16;
    let base_z = cz * 16;

    static GET_BS: OnceLock<CachedMethodId> = OnceLock::new();

    for wy in min_y..max_y {
        let res: Result<(), FabricError> = ctx.env.with_local_frame(512, |env| {
            let mut inner = JvmContext::from_env_ref(env);
            for z in 0..16 {
                for x in 0..16 {
                    let pos = BlockPos::new(&mut inner, base_x + x, wy, base_z + z)?;
                    let new_bs = call_method_cached(
                        &GET_BS,
                        &mut inner.env,
                        proto,
                        "net/minecraft/world/level/chunk/ChunkAccess",
                        "getBlockState",
                        "(Lnet/minecraft/core/BlockPos;)Lnet/minecraft/world/level/block/state/BlockState;",
                        &[JValue::Object(pos.as_jobject())],
                    )?
                    .l()?;
                    let state = BlockState::from_jobject(new_bs);
                    set_chunk_block_state(&mut inner, live, &pos, &state)?;
                }
            }
            Ok(())
        });
        res?;
    }
    Ok(())
}

fn finalize_and_resend_chunk<'local>(
    ctx: &mut JvmContext<'local>,
    level: &ServerLevel<'local>,
    live: &JObject<'local>,
    cx: i32,
    cz: i32,
) -> Result<(), FabricError> {
    static MARK_UNSAVED: OnceLock<CachedMethodId> = OnceLock::new();
    static SET_UNSAVED: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_CS: OnceLock<CachedMethodId> = OnceLock::new();
    static F_CMAP: OnceLock<CachedFieldId> = OnceLock::new();
    static F_LIGHT: OnceLock<CachedFieldId> = OnceLock::new();
    static CP_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
    static LIGHT_CHUNK: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_PLAYERS: OnceLock<CachedMethodId> = OnceLock::new();
    static SIZE_MID: OnceLock<CachedMethodId> = OnceLock::new();
    static GET_MID: OnceLock<CachedMethodId> = OnceLock::new();
    static PKT_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
    static F_CONN: OnceLock<CachedFieldId> = OnceLock::new();
    static SEND_PKT: OnceLock<CachedMethodId> = OnceLock::new();

    if call_method_cached(
        &MARK_UNSAVED,
        &mut ctx.env,
        live,
        "net/minecraft/world/level/chunk/LevelChunk",
        "markUnsaved",
        "()V",
        &[],
    )
    .is_err()
    {
        let _ = ctx.env.exception_clear();
        let _ = call_method_cached(
            &SET_UNSAVED,
            &mut ctx.env,
            live,
            "net/minecraft/world/level/chunk/ChunkAccess",
            "setUnsaved",
            "(Z)V",
            &[JValue::Bool(1)],
        );
    }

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
    let cmap = get_field_cached(
        &F_CMAP,
        &mut ctx.env,
        &cs,
        "net/minecraft/server/level/ServerChunkCache",
        "chunkMap",
        "Lnet/minecraft/server/level/ChunkMap;",
    )?
    .l()?;
    let light_eng = get_field_cached(
        &F_LIGHT,
        &mut ctx.env,
        &cs,
        "net/minecraft/server/level/ServerChunkCache",
        "lightEngine",
        "Lnet/minecraft/server/level/ThreadedLevelLightEngine;",
    )?
    .l()?;

    let _ = call_method_cached(
        &LIGHT_CHUNK,
        &mut ctx.env,
        &light_eng,
        "net/minecraft/server/level/ThreadedLevelLightEngine",
        "lightChunk",
        "(Lnet/minecraft/world/level/chunk/ChunkAccess;Z)Ljava/util/concurrent/CompletableFuture;",
        &[JValue::Object(live), JValue::Bool(1)],
    );

    let cpos = new_object_cached(
        &CP_CTOR,
        &mut ctx.env,
        "net/minecraft/world/level/ChunkPos",
        "(II)V",
        &[JValue::Int(cx), JValue::Int(cz)],
    )?;
    let players = call_method_cached(
        &GET_PLAYERS,
        &mut ctx.env,
        &cmap,
        "net/minecraft/server/level/ChunkMap",
        "getPlayers",
        "(Lnet/minecraft/world/level/ChunkPos;Z)Ljava/util/List;",
        &[JValue::Object(&cpos), JValue::Bool(0)],
    )?
    .l()?;
    let count = call_method_cached(
        &SIZE_MID,
        &mut ctx.env,
        &players,
        "java/util/List",
        "size",
        "()I",
        &[],
    )?
    .i()?;

    if count > 0 {
        let pkt = new_object_cached(
            &PKT_CTOR,
            &mut ctx.env,
            "net/minecraft/network/protocol/game/ClientboundLevelChunkWithLightPacket",
            "(Lnet/minecraft/world/level/chunk/LevelChunk;Lnet/minecraft/world/level/lighting/LevelLightEngine;Ljava/util/BitSet;Ljava/util/BitSet;)V",
            &[
                JValue::Object(live),
                JValue::Object(&light_eng),
                JValue::Object(&JObject::null()),
                JValue::Object(&JObject::null()),
            ],
        )?;
        for i in 0..count {
            let p = call_method_cached(
                &GET_MID,
                &mut ctx.env,
                &players,
                "java/util/List",
                "get",
                "(I)Ljava/lang/Object;",
                &[JValue::Int(i)],
            )?
            .l()?;
            #[cfg(feature = "mc_1_20")]
            if let Ok(conn) = get_field_cached(
                &F_CONN,
                &mut ctx.env,
                &p,
                "net/minecraft/server/level/ServerPlayer",
                "connection",
                "Lnet/minecraft/server/network/ServerGamePacketListenerImpl;",
            )
            .and_then(|v| Ok(v.l()?))
            {
                let _ = call_method_cached(
                    &SEND_PKT,
                    &mut ctx.env,
                    &conn,
                    "net/minecraft/server/network/ServerPlayerConnection",
                    "send",
                    "(Lnet/minecraft/network/protocol/Packet;)V",
                    &[JValue::Object(&pkt)],
                );
            }
            #[cfg(not(feature = "mc_1_20"))]
            if let Ok(conn) = get_field_cached(
                &F_CONN,
                &mut ctx.env,
                &p,
                "net/minecraft/server/level/ServerPlayer",
                "connection",
                "Lnet/minecraft/server/network/ServerGamePacketListenerImpl;",
            )
            .and_then(|v| Ok(v.l()?))
            {
                let _ = call_method_cached(
                    &SEND_PKT,
                    &mut ctx.env,
                    &conn,
                    "net/minecraft/server/network/ServerCommonPacketListenerImpl",
                    "send",
                    "(Lnet/minecraft/network/protocol/Packet;)V",
                    &[JValue::Object(&pkt)],
                );
            }
        }
    }

    Ok(())
}
