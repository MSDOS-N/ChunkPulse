use std::path::PathBuf;
use std::sync::OnceLock;

use chunkpulse_core::ChunkKey;
use fabric_rs::api::{BlockPos, BlockState, Component, Level, ServerLevel};
use fabric_rs::jni::objects::{JByteArray, JObject, JValue};
use fabric_rs::jni_cache::{
    call_method_cached, call_static_method_cached, find_class_mapped, get_field_cached,
    get_static_field_cached, new_object_cached, CachedClass, CachedFieldId, CachedMethodId,
    CachedStaticFieldId, CachedStaticMethodId,
};
use fabric_rs::{FabricError, JvmContext, McObject};

use crate::state::PulseRuntime;

/// Reads `Vec3i.x` and `Vec3i.z` directly via cached JNI fields and converts to `ChunkKey`.
#[inline]
pub fn chunk_key_from_block_pos<'local>(
    ctx: &mut JvmContext<'local>,
    dim: u16,
    pos_obj: &JObject<'local>,
) -> Result<ChunkKey, FabricError> {
    static FX: OnceLock<CachedFieldId> = OnceLock::new();
    static FZ: OnceLock<CachedFieldId> = OnceLock::new();
    let bx = get_field_cached(
        &FX,
        &mut ctx.env,
        pos_obj,
        "net/minecraft/core/Vec3i",
        "x",
        "I",
    )?
    .i()?;
    let bz = get_field_cached(
        &FZ,
        &mut ctx.env,
        pos_obj,
        "net/minecraft/core/Vec3i",
        "z",
        "I",
    )?
    .i()?;
    Ok(ChunkKey::from_block_coords(dim, bx, bz))
}

/// Reads `ChunkAccess.chunkPos` -> `(ChunkPos.x, ChunkPos.z)` directly via cached JNI fields.
#[inline]
pub fn chunk_key_from_chunk_access<'local>(
    ctx: &mut JvmContext<'local>,
    dim: u16,
    chunk_obj: &JObject<'local>,
) -> Result<ChunkKey, FabricError> {
    static FCP: OnceLock<CachedFieldId> = OnceLock::new();
    static FCX: OnceLock<CachedFieldId> = OnceLock::new();
    static FCZ: OnceLock<CachedFieldId> = OnceLock::new();
    let cpos = get_field_cached(
        &FCP,
        &mut ctx.env,
        chunk_obj,
        "net/minecraft/world/level/chunk/ChunkAccess",
        "chunkPos",
        "Lnet/minecraft/world/level/ChunkPos;",
    )?
    .l()?;
    let cx = get_field_cached(
        &FCX,
        &mut ctx.env,
        &cpos,
        "net/minecraft/world/level/ChunkPos",
        "x",
        "I",
    )?
    .i()?;
    let cz = get_field_cached(
        &FCZ,
        &mut ctx.env,
        &cpos,
        "net/minecraft/world/level/ChunkPos",
        "z",
        "I",
    )?
    .i()?;
    Ok(ChunkKey::new(dim, cx, cz))
}

/// Reads `Level.isClientSide` fast via cached JNI field.
#[inline]
pub fn is_level_client_side<'local>(
    ctx: &mut JvmContext<'local>,
    level_obj: &JObject<'local>,
) -> Result<bool, FabricError> {
    static FIS_CLIENT: OnceLock<CachedFieldId> = OnceLock::new();
    Ok(get_field_cached(
        &FIS_CLIENT,
        &mut ctx.env,
        level_obj,
        "net/minecraft/world/level/Level",
        "isClientSide",
        "Z",
    )?
    .z()?)
}

/// Fast cached `IsInstanceOf` check for `Player`.
#[inline]
pub fn is_player_entity<'local>(ctx: &mut JvmContext<'local>, entity_obj: &JObject<'local>) -> bool {
    static PLAYER_CLS: OnceLock<CachedClass> = OnceLock::new();
    let Ok(cls) = CachedClass::get_or_resolve(
        &PLAYER_CLS,
        &mut ctx.env,
        "net/minecraft/world/entity/player/Player",
    ) else {
        return false;
    };
    let cls_ref: &fabric_rs::jni::objects::JClass = cls.as_obj().into();
    ctx.env.is_instance_of(entity_obj, cls_ref).unwrap_or(false)
}

pub fn resolve_entity_chunk_key<'local>(
    rt: &PulseRuntime,
    ctx: &mut JvmContext<'local>,
    dim: u16,
    entity_obj: &JObject<'local>,
) -> Result<ChunkKey, FabricError> {
    static CHUNK_POS_MID: OnceLock<CachedMethodId> = OnceLock::new();
    static FCX: OnceLock<CachedFieldId> = OnceLock::new();
    static FCZ: OnceLock<CachedFieldId> = OnceLock::new();
    let cpos = call_method_cached(
        &CHUNK_POS_MID,
        &mut ctx.env,
        entity_obj,
        "net/minecraft/world/entity/Entity",
        "chunkPosition",
        "()Lnet/minecraft/world/level/ChunkPos;",
        &[],
    )?
    .l()?;
    let cx = get_field_cached(
        &FCX,
        &mut ctx.env,
        &cpos,
        "net/minecraft/world/level/ChunkPos",
        "x",
        "I",
    )?
    .i()?;
    let cz = get_field_cached(
        &FCZ,
        &mut ctx.env,
        &cpos,
        "net/minecraft/world/level/ChunkPos",
        "z",
        "I",
    )?
    .i()?;
    let _ = rt;
    Ok(ChunkKey::new(dim, cx, cz))
}

/// Checks whether a `CommandSourceStack` has admin privileges (Fabric Permissions API, 26.3 PermissionSet, or legacy `hasPermission(int)`).
pub fn has_admin_permission<'local>(
    ctx: &mut JvmContext<'local>,
    source: &JObject<'local>,
    op_level: i32,
) -> bool {
    if fabric_rs::api::Permissions::check(ctx, source, "chunkpulse.admin", op_level).unwrap_or(false) {
        return true;
    }

    // MC 26.3+ `source.permissions().hasPermission(Permissions.COMMANDS_GAMEMASTER)`
    static GET_PERMS: OnceLock<CachedMethodId> = OnceLock::new();
    static CMD_PERM_FIELD: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static HAS_PERM_26: OnceLock<CachedMethodId> = OnceLock::new();
    if let Ok(pset_val) = call_method_cached(
        &GET_PERMS,
        &mut ctx.env,
        source,
        "net/minecraft/commands/CommandSourceStack",
        "permissions",
        "()Lnet/minecraft/server/permissions/PermissionSet;",
        &[],
    ) {
        if let Ok(pset) = pset_val.l() {
            let field_name = if op_level >= 3 {
                "COMMANDS_ADMIN"
            } else {
                "COMMANDS_GAMEMASTER"
            };
            if let Ok(perm_val) = get_static_field_cached(
                &CMD_PERM_FIELD,
                &mut ctx.env,
                "net/minecraft/server/permissions/Permissions",
                field_name,
                "Lnet/minecraft/server/permissions/Permission;",
            ) {
                if let Ok(perm_obj) = perm_val.l() {
                    if let Ok(res) = call_method_cached(
                        &HAS_PERM_26,
                        &mut ctx.env,
                        &pset,
                        "net/minecraft/server/permissions/PermissionSet",
                        "hasPermission",
                        "(Lnet/minecraft/server/permissions/Permission;)Z",
                        &[JValue::Object(&perm_obj)],
                    ) {
                        if let Ok(b) = res.z() {
                            return b;
                        }
                    }
                }
            }
        }
    }
    let _ = ctx.env.exception_clear();

    // Legacy MC <=1.21.11 `hasPermission(int)`
    static HAS_PERM_LEGACY: OnceLock<CachedMethodId> = OnceLock::new();
    if let Ok(res) = call_method_cached(
        &HAS_PERM_LEGACY,
        &mut ctx.env,
        source,
        "net/minecraft/commands/CommandSourceStack",
        "hasPermission",
        "(I)Z",
        &[JValue::Int(op_level)],
    ) {
        if let Ok(b) = res.z() {
            return b;
        }
    }
    let _ = ctx.env.exception_clear();
    false
}

/// Sends a message with a clickable OpenUrl link to a `CommandSourceStack`, supporting both 1.21.5+ (`ClickEvent$OpenUrl`) and legacy `<=1.21.4` (`ClickEvent(Action.OPEN_URL, String)`).
pub fn send_clickable_url<'local>(
    ctx: &mut JvmContext<'local>,
    source: &JObject<'local>,
    prefix_text: &str,
    link_label: &str,
    url: &str,
) -> Result<(), FabricError> {
    let click_ev = build_open_url_click_event(ctx, url);
    if let Some(ev) = click_ev {
        if send_styled_click_component(ctx, source, prefix_text, link_label, &ev).is_ok() {
            return Ok(());
        }
        let _ = ctx.env.exception_clear();
    }
    let _ = ctx.env.exception_clear();
    let fallback = format!("{prefix_text}{url}");
    let comp = Component::literal(ctx, &fallback)?;
    send_source_component(ctx, source, comp.as_jobject())
}

fn build_open_url_click_event<'local>(
    ctx: &mut JvmContext<'local>,
    url: &str,
) -> Option<JObject<'local>> {
    // MC 1.21.5+ / 26.3+: ClickEvent$OpenUrl(URI)
    if find_class_mapped(&mut ctx.env, "java/net/URI").is_ok() {
        if let Ok(url_j) = ctx.new_string(url) {
            static URI_CREATE: OnceLock<CachedStaticMethodId> = OnceLock::new();
            if let Ok(uri_val) = call_static_method_cached(
                &URI_CREATE,
                &mut ctx.env,
                "java/net/URI",
                "create",
                "(Ljava/lang/String;)Ljava/net/URI;",
                &[JValue::Object(&url_j.into())],
            ) {
                if let Ok(uri_obj) = uri_val.l() {
                    static OPEN_URL_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
                    if let Ok(ev) = new_object_cached(
                        &OPEN_URL_CTOR,
                        &mut ctx.env,
                        "net/minecraft/network/chat/ClickEvent$OpenUrl",
                        "(Ljava/net/URI;)V",
                        &[JValue::Object(&uri_obj)],
                    ) {
                        return Some(ev);
                    }
                }
            }
        }
    }
    let _ = ctx.env.exception_clear();

    // MC <=1.21.4: new ClickEvent(ClickEvent$Action.OPEN_URL, url)
    static ACT_OPEN_URL: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static CLICK_CTOR_LEGACY: OnceLock<CachedMethodId> = OnceLock::new();
    let action = get_static_field_cached(
        &ACT_OPEN_URL,
        &mut ctx.env,
        "net/minecraft/network/chat/ClickEvent$Action",
        "OPEN_URL",
        "Lnet/minecraft/network/chat/ClickEvent$Action;",
    )
    .ok()
    .and_then(|v| v.l().ok())?;
    let url_j = ctx.new_string(url).ok()?;
    let ev = new_object_cached(
        &CLICK_CTOR_LEGACY,
        &mut ctx.env,
        "net/minecraft/network/chat/ClickEvent",
        "(Lnet/minecraft/network/chat/ClickEvent$Action;Ljava/lang/String;)V",
        &[JValue::Object(&action), JValue::Object(&url_j.into())],
    )
    .ok()?;
    Some(ev)
}

fn send_styled_click_component<'local>(
    ctx: &mut JvmContext<'local>,
    source: &JObject<'local>,
    prefix_text: &str,
    link_label: &str,
    click_ev: &JObject<'local>,
) -> Result<(), FabricError> {
    static EMPTY_STYLE: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static WITH_CLICK: OnceLock<CachedMethodId> = OnceLock::new();
    static WITH_UNDERLINE: OnceLock<CachedMethodId> = OnceLock::new();
    static SET_STYLE: OnceLock<CachedMethodId> = OnceLock::new();
    static APPEND_MID: OnceLock<CachedMethodId> = OnceLock::new();

    let base_style = get_static_field_cached(
        &EMPTY_STYLE,
        &mut ctx.env,
        "net/minecraft/network/chat/Style",
        "EMPTY",
        "Lnet/minecraft/network/chat/Style;",
    )?
    .l()?;
    let prefix_comp = Component::literal(ctx, prefix_text)?;
    let link_comp = Component::literal(ctx, link_label)?;
    let s1 = call_method_cached(
        &WITH_CLICK,
        &mut ctx.env,
        &base_style,
        "net/minecraft/network/chat/Style",
        "withClickEvent",
        "(Lnet/minecraft/network/chat/ClickEvent;)Lnet/minecraft/network/chat/Style;",
        &[JValue::Object(click_ev)],
    )?
    .l()?;
    let true_box = fabric_rs::api::box_bool(ctx, true)?;
    let s2 = call_method_cached(
        &WITH_UNDERLINE,
        &mut ctx.env,
        &s1,
        "net/minecraft/network/chat/Style",
        "withUnderlined",
        "(Ljava/lang/Boolean;)Lnet/minecraft/network/chat/Style;",
        &[JValue::Object(&true_box)],
    )
    .and_then(|v| Ok(v.l()?))
    .unwrap_or(s1);
    let _ = call_method_cached(
        &SET_STYLE,
        &mut ctx.env,
        link_comp.as_jobject(),
        "net/minecraft/network/chat/MutableComponent",
        "withStyle",
        "(Lnet/minecraft/network/chat/Style;)Lnet/minecraft/network/chat/MutableComponent;",
        &[JValue::Object(&s2)],
    );
    let full = call_method_cached(
        &APPEND_MID,
        &mut ctx.env,
        prefix_comp.as_jobject(),
        "net/minecraft/network/chat/MutableComponent",
        "append",
        "(Lnet/minecraft/network/chat/Component;)Lnet/minecraft/network/chat/MutableComponent;",
        &[JValue::Object(link_comp.as_jobject())],
    )?
    .l()?;
    send_source_component(ctx, source, &full)
}

pub fn send_source_component<'local>(
    ctx: &mut JvmContext<'local>,
    source: &JObject<'local>,
    comp: &JObject<'local>,
) -> Result<(), FabricError> {
    static SEND_SYS: OnceLock<CachedMethodId> = OnceLock::new();
    call_method_cached(
        &SEND_SYS,
        &mut ctx.env,
        source,
        "net/minecraft/commands/CommandSourceStack",
        "sendSystemMessage",
        "(Lnet/minecraft/network/chat/Component;)V",
        &[JValue::Object(comp)],
    )?;
    Ok(())
}

/// Resolves the active world directory path via `MinecraftServer.getWorldPath(LevelResource.ROOT)`.
pub fn get_world_root_dir<'local>(
    ctx: &mut JvmContext<'local>,
    server: &fabric_rs::api::MinecraftServer<'local>,
) -> Option<PathBuf> {
    static LR_ROOT: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static GET_WP: OnceLock<CachedMethodId> = OnceLock::new();
    static TO_ABS: OnceLock<CachedMethodId> = OnceLock::new();
    static TO_STR: OnceLock<CachedMethodId> = OnceLock::new();
    let root_lr = get_static_field_cached(
        &LR_ROOT,
        &mut ctx.env,
        "net/minecraft/world/level/storage/LevelResource",
        "ROOT",
        "Lnet/minecraft/world/level/storage/LevelResource;",
    )
    .ok()?
    .l()
    .ok()?;
    let path_obj = call_method_cached(
        &GET_WP,
        &mut ctx.env,
        server.as_jobject(),
        "net/minecraft/server/MinecraftServer",
        "getWorldPath",
        "(Lnet/minecraft/world/level/storage/LevelResource;)Ljava/nio/file/Path;",
        &[JValue::Object(&root_lr)],
    )
    .ok()?
    .l()
    .ok()?;
    let abs = call_method_cached(
        &TO_ABS,
        &mut ctx.env,
        &path_obj,
        "java/nio/file/Path",
        "toAbsolutePath",
        "()Ljava/nio/file/Path;",
        &[],
    )
    .ok()?
    .l()
    .ok()?;
    let jstr = call_method_cached(
        &TO_STR,
        &mut ctx.env,
        &abs,
        "java/nio/file/Path",
        "toString",
        "()Ljava/lang/String;",
        &[],
    )
    .ok()?
    .l()
    .ok()?;
    let s = ctx.get_string(&jstr).ok()?;
    Some(PathBuf::from(s))
}

/// Serializes any `CompoundTag` to binary NBT bytes using `NbtIo.write(CompoundTag, DataOutput)`.
pub fn nbt_to_bytes<'local>(
    ctx: &mut JvmContext<'local>,
    tag: &JObject<'local>,
) -> Result<Vec<u8>, FabricError> {
    static BAOS_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
    static DOS_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
    static NBT_WRITE: OnceLock<CachedStaticMethodId> = OnceLock::new();
    static FLUSH_MID: OnceLock<CachedMethodId> = OnceLock::new();
    static TO_BYTES: OnceLock<CachedMethodId> = OnceLock::new();

    let baos = new_object_cached(&BAOS_CTOR, &mut ctx.env, "java/io/ByteArrayOutputStream", "()V", &[])?;
    let dos = new_object_cached(
        &DOS_CTOR,
        &mut ctx.env,
        "java/io/DataOutputStream",
        "(Ljava/io/OutputStream;)V",
        &[JValue::Object(&baos)],
    )?;
    call_static_method_cached(
        &NBT_WRITE,
        &mut ctx.env,
        "net/minecraft/nbt/NbtIo",
        "write",
        "(Lnet/minecraft/nbt/CompoundTag;Ljava/io/DataOutput;)V",
        &[JValue::Object(tag), JValue::Object(&dos)],
    )?;
    call_method_cached(
        &FLUSH_MID,
        &mut ctx.env,
        &dos,
        "java/io/DataOutputStream",
        "flush",
        "()V",
        &[],
    )?;
    let arr_obj = call_method_cached(
        &TO_BYTES,
        &mut ctx.env,
        &baos,
        "java/io/ByteArrayOutputStream",
        "toByteArray",
        "()[B",
        &[],
    )?
    .l()?;
    let jarr = JByteArray::from(arr_obj);
    Ok(ctx.env.convert_byte_array(&jarr)?)
}

/// Deserializes binary NBT bytes into a `CompoundTag` via `NbtIo.read(DataInput)`.
pub fn bytes_to_nbt<'local>(
    ctx: &mut JvmContext<'local>,
    bytes: &[u8],
) -> Result<JObject<'local>, FabricError> {
    static BAIS_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
    static DIS_CTOR: OnceLock<CachedMethodId> = OnceLock::new();
    static NBT_READ: OnceLock<CachedStaticMethodId> = OnceLock::new();

    let jarr = ctx.env.byte_array_from_slice(bytes)?;
    let bais = new_object_cached(
        &BAIS_CTOR,
        &mut ctx.env,
        "java/io/ByteArrayInputStream",
        "([B)V",
        &[JValue::Object(&jarr.into())],
    )?;
    let dis = new_object_cached(
        &DIS_CTOR,
        &mut ctx.env,
        "java/io/DataInputStream",
        "(Ljava/io/InputStream;)V",
        &[JValue::Object(&bais)],
    )?;
    let tag = call_static_method_cached(
        &NBT_READ,
        &mut ctx.env,
        "net/minecraft/nbt/NbtIo",
        "read",
        "(Ljava/io/DataInput;)Lnet/minecraft/nbt/CompoundTag;",
        &[JValue::Object(&dis)],
    )?
    .l()?;
    Ok(tag)
}

pub fn block_state_to_nbt_bytes<'local>(
    ctx: &mut JvmContext<'local>,
    state: &BlockState<'local>,
) -> Result<Vec<u8>, FabricError> {
    static WRITE_BS: OnceLock<CachedStaticMethodId> = OnceLock::new();
    let tag = call_static_method_cached(
        &WRITE_BS,
        &mut ctx.env,
        "net/minecraft/nbt/NbtUtils",
        "writeBlockState",
        "(Lnet/minecraft/world/level/block/state/BlockState;)Lnet/minecraft/nbt/CompoundTag;",
        &[JValue::Object(state.as_jobject())],
    )?
    .l()?;
    nbt_to_bytes(ctx, &tag)
}

pub fn nbt_bytes_to_block_state<'local>(
    ctx: &mut JvmContext<'local>,
    level: &ServerLevel<'local>,
    bytes: &[u8],
) -> Result<BlockState<'local>, FabricError> {
    let tag = bytes_to_nbt(ctx, bytes)?;
    static REG_ACCESS: OnceLock<CachedMethodId> = OnceLock::new();
    static BLOCK_KEY: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static LOOKUP_OR_THROW: OnceLock<CachedMethodId> = OnceLock::new();
    static READ_BS: OnceLock<CachedStaticMethodId> = OnceLock::new();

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
    let block_key = get_static_field_cached(
        &BLOCK_KEY,
        &mut ctx.env,
        "net/minecraft/core/registries/Registries",
        "BLOCK",
        "Lnet/minecraft/resources/ResourceKey;",
    )?
    .l()?;
    let holder_getter = call_method_cached(
        &LOOKUP_OR_THROW,
        &mut ctx.env,
        &reg_acc,
        "net/minecraft/core/HolderLookup$Provider",
        "lookupOrThrow",
        "(Lnet/minecraft/resources/ResourceKey;)Lnet/minecraft/core/HolderLookup$RegistryLookup;",
        &[JValue::Object(&block_key)],
    )?
    .l()?;
    let bs_obj = call_static_method_cached(
        &READ_BS,
        &mut ctx.env,
        "net/minecraft/nbt/NbtUtils",
        "readBlockState",
        "(Lnet/minecraft/core/HolderGetter;Lnet/minecraft/nbt/CompoundTag;)Lnet/minecraft/world/level/block/state/BlockState;",
        &[JValue::Object(&holder_getter), JValue::Object(&tag)],
    )?
    .l()?;
    Ok(BlockState::from_jobject(bs_obj))
}

pub fn save_block_entity_nbt<'local>(
    ctx: &mut JvmContext<'local>,
    be_obj: &JObject<'local>,
    level: &ServerLevel<'local>,
) -> Result<Vec<u8>, FabricError> {
    static REG_ACCESS: OnceLock<CachedMethodId> = OnceLock::new();
    static SAVE_FULL: OnceLock<CachedMethodId> = OnceLock::new();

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

    match call_method_cached(
        &SAVE_FULL,
        &mut ctx.env,
        be_obj,
        "net/minecraft/world/level/block/entity/BlockEntity",
        "saveWithFullMetadata",
        "(Lnet/minecraft/core/HolderLookup$Provider;)Lnet/minecraft/nbt/CompoundTag;",
        &[JValue::Object(&reg_acc)],
    ) {
        Ok(v) => {
            let tag = v.l()?;
            nbt_to_bytes(ctx, &tag)
        }
        Err(_) => {
            let _ = ctx.env.exception_clear();
            // MC 1.20.x fallback `saveWithFullMetadata() -> CompoundTag`
            static SAVE_LEGACY: OnceLock<CachedMethodId> = OnceLock::new();
            let tag = call_method_cached(
                &SAVE_LEGACY,
                &mut ctx.env,
                be_obj,
                "net/minecraft/world/level/block/entity/BlockEntity",
                "saveWithFullMetadata",
                "()Lnet/minecraft/nbt/CompoundTag;",
                &[],
            )?
            .l()?;
            nbt_to_bytes(ctx, &tag)
        }
    }
}

pub fn restore_block_entity_from_bytes<'local>(
    ctx: &mut JvmContext<'local>,
    level: &ServerLevel<'local>,
    chunk_obj: &JObject<'local>,
    pos: &BlockPos<'local>,
    state: &BlockState<'local>,
    bytes: &[u8],
) -> Result<(), FabricError> {
    let tag = bytes_to_nbt(ctx, bytes)?;
    static REG_ACCESS: OnceLock<CachedMethodId> = OnceLock::new();
    static LOAD_STATIC: OnceLock<CachedStaticMethodId> = OnceLock::new();
    static SET_BE: OnceLock<CachedMethodId> = OnceLock::new();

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

    let be_obj = match call_static_method_cached(
        &LOAD_STATIC,
        &mut ctx.env,
        "net/minecraft/world/level/block/entity/BlockEntity",
        "loadStatic",
        "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/nbt/CompoundTag;Lnet/minecraft/core/HolderLookup$Provider;)Lnet/minecraft/world/level/block/entity/BlockEntity;",
        &[
            JValue::Object(pos.as_jobject()),
            JValue::Object(state.as_jobject()),
            JValue::Object(&tag),
            JValue::Object(&reg_acc),
        ],
    ) {
        Ok(v) => v.l()?,
        Err(_) => {
            let _ = ctx.env.exception_clear();
            static LOAD_LEGACY: OnceLock<CachedStaticMethodId> = OnceLock::new();
            call_static_method_cached(
                &LOAD_LEGACY,
                &mut ctx.env,
                "net/minecraft/world/level/block/entity/BlockEntity",
                "loadStatic",
                "(Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/nbt/CompoundTag;)Lnet/minecraft/world/level/block/entity/BlockEntity;",
                &[
                    JValue::Object(pos.as_jobject()),
                    JValue::Object(state.as_jobject()),
                    JValue::Object(&tag),
                ],
            )?
            .l()?
        }
    };

    if !be_obj.is_null() {
        call_method_cached(
            &SET_BE,
            &mut ctx.env,
            chunk_obj,
            "net/minecraft/world/level/chunk/LevelChunk",
            "addAndRegisterBlockEntity",
            "(Lnet/minecraft/world/level/block/entity/BlockEntity;)V",
            &[JValue::Object(&be_obj)],
        )?;
    }
    Ok(())
}

/// Saves non-player Entity to NBT bytes using MC 26.3 `TagValueOutput` or legacy `CompoundTag` `save`.
pub fn save_entity_nbt<'local>(
    ctx: &mut JvmContext<'local>,
    entity_obj: &JObject<'local>,
    level: &ServerLevel<'local>,
) -> Result<Option<(String, Vec<u8>)>, FabricError> {
    static GET_ENC_ID: OnceLock<CachedMethodId> = OnceLock::new();
    let enc_obj = call_method_cached(
        &GET_ENC_ID,
        &mut ctx.env,
        entity_obj,
        "net/minecraft/world/entity/Entity",
        "getEncodeId",
        "()Ljava/lang/String;",
        &[],
    )?
    .l()?;
    if enc_obj.is_null() {
        return Ok(None);
    }
    let id_str = ctx.get_string(&enc_obj)?;

    // MC 1.21.6+/26.3+ `TagValueOutput.createWithContext` -> `entity.saveAsPassenger(out)`
    static PR_DISCARD: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static REG_ACCESS: OnceLock<CachedMethodId> = OnceLock::new();
    static TVO_CREATE: OnceLock<CachedStaticMethodId> = OnceLock::new();
    static SAVE_PASS: OnceLock<CachedMethodId> = OnceLock::new();
    static BUILD_RES: OnceLock<CachedMethodId> = OnceLock::new();

    if let (Ok(pr), Ok(reg)) = (
        get_static_field_cached(
            &PR_DISCARD,
            &mut ctx.env,
            "net/minecraft/util/ProblemReporter",
            "DISCARDING",
            "Lnet/minecraft/util/ProblemReporter;",
        ),
        call_method_cached(
            &REG_ACCESS,
            &mut ctx.env,
            level.as_jobject(),
            "net/minecraft/world/level/Level",
            "registryAccess",
            "()Lnet/minecraft/core/RegistryAccess;",
            &[],
        ),
    ) {
        if let (Ok(pr_obj), Ok(reg_obj)) = (pr.l(), reg.l()) {
            if let Ok(tvo_val) = call_static_method_cached(
                &TVO_CREATE,
                &mut ctx.env,
                "net/minecraft/world/level/storage/TagValueOutput",
                "createWithContext",
                "(Lnet/minecraft/util/ProblemReporter;Lnet/minecraft/core/HolderLookup$Provider;)Lnet/minecraft/world/level/storage/TagValueOutput;",
                &[JValue::Object(&pr_obj), JValue::Object(&reg_obj)],
            ) {
                if let Ok(tvo) = tvo_val.l() {
                    let saved = call_method_cached(
                        &SAVE_PASS,
                        &mut ctx.env,
                        entity_obj,
                        "net/minecraft/world/entity/Entity",
                        "saveAsPassenger",
                        "(Lnet/minecraft/world/level/storage/ValueOutput;)Z",
                        &[JValue::Object(&tvo)],
                    )
                    .and_then(|v| Ok(v.z()?))
                    .unwrap_or(false);
                    if saved {
                        let tag = call_method_cached(
                            &BUILD_RES,
                            &mut ctx.env,
                            &tvo,
                            "net/minecraft/world/level/storage/TagValueOutput",
                            "buildResult",
                            "()Lnet/minecraft/nbt/CompoundTag;",
                            &[],
                        )?
                        .l()?;
                        return Ok(Some((id_str, nbt_to_bytes(ctx, &tag)?)));
                    }
                    return Ok(None);
                }
            }
        }
    }
    let _ = ctx.env.exception_clear();

    // Legacy MC <=1.21.5 fallback `entity.save(CompoundTag)`
    let tag = fabric_rs::api::CompoundTag::new(ctx)?;
    static SAVE_LEGACY: OnceLock<CachedMethodId> = OnceLock::new();
    let saved = call_method_cached(
        &SAVE_LEGACY,
        &mut ctx.env,
        entity_obj,
        "net/minecraft/world/entity/Entity",
        "save",
        "(Lnet/minecraft/nbt/CompoundTag;)Z",
        &[JValue::Object(tag.as_jobject())],
    )?
    .z()?;
    if !saved {
        return Ok(None);
    }
    Ok(Some((id_str, nbt_to_bytes(ctx, tag.as_jobject())?)))
}

pub fn restore_entity_from_bytes<'local>(
    ctx: &mut JvmContext<'local>,
    level: &ServerLevel<'local>,
    bytes: &[u8],
) -> Result<(), FabricError> {
    let tag = bytes_to_nbt(ctx, bytes)?;
    static PR_DISCARD: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static REG_ACCESS: OnceLock<CachedMethodId> = OnceLock::new();
    static TVI_CREATE: OnceLock<CachedStaticMethodId> = OnceLock::new();
    static SPAWN_REASON: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static ENT_PROC_NOP: OnceLock<CachedStaticFieldId> = OnceLock::new();
    static LOAD_REC_26: OnceLock<CachedStaticMethodId> = OnceLock::new();
    static ADD_ENT: OnceLock<CachedMethodId> = OnceLock::new();

    if let (Ok(pr), Ok(reg), Ok(sr), Ok(nop)) = (
        get_static_field_cached(
            &PR_DISCARD,
            &mut ctx.env,
            "net/minecraft/util/ProblemReporter",
            "DISCARDING",
            "Lnet/minecraft/util/ProblemReporter;",
        ),
        call_method_cached(
            &REG_ACCESS,
            &mut ctx.env,
            level.as_jobject(),
            "net/minecraft/world/level/Level",
            "registryAccess",
            "()Lnet/minecraft/core/RegistryAccess;",
            &[],
        ),
        get_static_field_cached(
            &SPAWN_REASON,
            &mut ctx.env,
            "net/minecraft/world/entity/EntitySpawnReason",
            "LOAD",
            "Lnet/minecraft/world/entity/EntitySpawnReason;",
        )
        .or_else(|_| {
            let _ = ctx.env.exception_clear();
            static SR_CMD: OnceLock<CachedStaticFieldId> = OnceLock::new();
            get_static_field_cached(
                &SR_CMD,
                &mut ctx.env,
                "net/minecraft/world/entity/EntitySpawnReason",
                "COMMAND",
                "Lnet/minecraft/world/entity/EntitySpawnReason;",
            )
        }),
        get_static_field_cached(
            &ENT_PROC_NOP,
            &mut ctx.env,
            "net/minecraft/world/entity/EntityProcessor",
            "NOP",
            "Lnet/minecraft/world/entity/EntityProcessor;",
        ),
    ) {
        if let (Ok(pr_obj), Ok(reg_obj), Ok(sr_obj), Ok(nop_obj)) =
            (pr.l(), reg.l(), sr.l(), nop.l())
        {
            if let Ok(vi) = call_static_method_cached(
                &TVI_CREATE,
                &mut ctx.env,
                "net/minecraft/world/level/storage/TagValueInput",
                "create",
                "(Lnet/minecraft/util/ProblemReporter;Lnet/minecraft/core/HolderLookup$Provider;Lnet/minecraft/nbt/CompoundTag;)Lnet/minecraft/world/level/storage/ValueInput;",
                &[
                    JValue::Object(&pr_obj),
                    JValue::Object(&reg_obj),
                    JValue::Object(&tag),
                ],
            )
            .and_then(|v| Ok(v.l()?))
            {
                if let Ok(ent) = call_static_method_cached(
                    &LOAD_REC_26,
                    &mut ctx.env,
                    "net/minecraft/world/entity/EntityType",
                    "loadEntityRecursive",
                    "(Lnet/minecraft/world/level/storage/ValueInput;Lnet/minecraft/world/level/Level;Lnet/minecraft/world/entity/EntitySpawnReason;Lnet/minecraft/world/entity/EntityProcessor;)Lnet/minecraft/world/entity/Entity;",
                    &[
                        JValue::Object(&vi),
                        JValue::Object(level.as_jobject()),
                        JValue::Object(&sr_obj),
                        JValue::Object(&nop_obj),
                    ],
                )
                .and_then(|v| Ok(v.l()?))
                {
                    if !ent.is_null() {
                        let _ = call_method_cached(
                            &ADD_ENT,
                            &mut ctx.env,
                            level.as_jobject(),
                            "net/minecraft/server/level/ServerLevel",
                            "tryAddFreshEntityWithPassengers",
                            "(Lnet/minecraft/world/entity/Entity;)Z",
                            &[JValue::Object(&ent)],
                        );
                    }
                    return Ok(());
                }
            }
        }
    }
    let _ = ctx.env.exception_clear();

    // Legacy MC <=1.21.5 fallback: `EntityType.loadEntityRecursive(CompoundTag, Level, Function.identity())`
    static FN_ID: OnceLock<CachedStaticMethodId> = OnceLock::new();
    static LOAD_REC_LEGACY: OnceLock<CachedStaticMethodId> = OnceLock::new();
    if let Ok(id_fn) = call_static_method_cached(
        &FN_ID,
        &mut ctx.env,
        "java/util/function/Function",
        "identity",
        "()Ljava/util/function/Function;",
        &[],
    ) {
        if let Ok(fn_obj) = id_fn.l() {
            if let Ok(ent) = call_static_method_cached(
                &LOAD_REC_LEGACY,
                &mut ctx.env,
                "net/minecraft/world/entity/EntityType",
                "loadEntityRecursive",
                "(Lnet/minecraft/nbt/CompoundTag;Lnet/minecraft/world/level/Level;Ljava/util/function/Function;)Lnet/minecraft/world/entity/Entity;",
                &[
                    JValue::Object(&tag),
                    JValue::Object(level.as_jobject()),
                    JValue::Object(&fn_obj),
                ],
            )
            .and_then(|v| Ok(v.l()?))
            {
                if !ent.is_null() {
                    let _ = call_method_cached(
                        &ADD_ENT,
                        &mut ctx.env,
                        level.as_jobject(),
                        "net/minecraft/server/level/ServerLevel",
                        "tryAddFreshEntityWithPassengers",
                        "(Lnet/minecraft/world/entity/Entity;)Z",
                        &[JValue::Object(&ent)],
                    );
                }
            }
        }
    }
    let _ = ctx.env.exception_clear();
    Ok(())
}

/// Checks if `Level` is actually a `ServerLevel` (or non-client).
pub fn as_level_from_obj<'local>(obj: JObject<'local>) -> Level<'local> {
    Level::from_jobject(obj)
}
