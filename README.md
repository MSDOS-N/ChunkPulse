<p align="center">
  <img src="crates/chunkpulse-mod/assets/chunkpulse/icon.png" alt="ChunkPulse Logo" width="128" />
</p>

# ChunkPulse

**ChunkPulse** is a real-time Minecraft Fabric chunk profiler, automatic lag-machine quarantine engine, safe world-seed chunk regenerator (`zstd` Undo snapshots), and embedded HTTP/WebSocket dashboard — written in **Rust** on top of [FLR v2 (`fabric-rs-sdk`)](https://github.com/MSDOS-N/FLR).

## Features

- **Lock-Free Chunk Telemetry:** Measures `BlockEntity` ticks, `Entity` ticks, `Redstone` neighbor/scheduled updates, `randomTick`, and fluid ticks per `(dimension, chunk_x, chunk_z)`, pushing fixed-size samples through a zero-blocking `ArrayQueue` into an async EMA + sliding window (`20t / 100t / 1200t`) aggregator.
- **Sticky Chunk Quarantine (`🟢 Healthy` / `🟡 Warning` / `🔴 Quarantined`):**
  - Isolates lagging chunks manually or automatically (`sustain_ticks`, configurable thresholds, dimension/coordinate whitelist, and anti-oscillation cooldown).
  - Blocks redstone & neighbor updates, pistons (including border pushes), `BlockEntity` tickers, non-player entity AI/movement, mob spawning, fluid spread, and `randomTick`.
  - **Preserves full player freedom:** Players inside quarantined chunks can walk, break blocks, place blocks, interact manually, and pick up items so they can dismantle lag machines safely.
- **Safe Purge & Live Chunk Regeneration + `zstd` Undo:**
  - `/pulse purge` cleans excess drops, projectiles, XP orbs, and pending scheduled ticks without breaking structures.
  - `/pulse regen <cx> <cz> confirm` (or confirmed Web UI modal) captures a mandatory **version-independent `zstd`-compressed Undo snapshot** (`BlockState` NBT palette + `BlockEntity` + non-player `Entity` NBT), runs `ChunkGenerator` + relight live, and resends `ClientboundLevelChunkWithLightPacket` to tracking players.
  - `/pulse undo <cx> <cz>` restores any saved snapshot in one click.
- **Embedded Axum + WebSocket SPA:** Run `/pulse web` to mint a single-use login URL for the built-in real-time 2D chunk map, player overlay, sparkline inspector, and chunk controls — zero Node.js or external database required.

## Commands

Requires OP level `>= 2` (or `chunkpulse.admin` permission via LuckPerms):

- `/pulse status` — TPS, MSPT, ring health, and top-5 hottest chunks
- `/pulse inspect [<cx> <cz>]` — Detailed breakdown & snapshot count
- `/pulse quarantine [<cx> <cz>]` / `/pulse unfreeze [<cx> <cz>]`
- `/pulse purge [<cx> <cz>]` — Soft entity & scheduled tick cleanup
- `/pulse regen <cx> <cz> confirm` — Mandatory `zstd` snapshot + live regeneration
- `/pulse undo <cx> <cz> [<snapshot_id>]` — Restore from `zstd` snapshot
- `/pulse web` — Generate a one-time login link for the Web Dashboard
- `/pulse reload` — Reload `config/chunkpulse/config.toml`

## Building

```bash
# Run pure-Rust unit & web API tests (no JVM required)
cargo test --workspace

# Build Fabric JAR for MC 26.3
cd crates/chunkpulse-mod
cargo fabric sync
cargo fabric build --release

# Build multi-platform Fat JAR (Linux x86_64 + Windows x86_64 static CRT)
XWIN_ACCEPT_LICENSE=true \
CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static" \
  cargo fabric build --release \
  --target x86_64-unknown-linux-gnu \
  --target x86_64-pc-windows-msvc
```

## Multi-Version Targets

ChunkPulse separates pure Rust telemetry/web logic (`chunkpulse-core`, `chunkpulse-web`) from the JVM Mixin/JNI adapter (`chunkpulse-mod`) with Cargo feature gates (`mc_26_3`, `mc_1_21`, `mc_1_20`) for building dedicated version artifacts for Modrinth.

## License

MIT — Copyright (c) 2026 MSDOS_N
