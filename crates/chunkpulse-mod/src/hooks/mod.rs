pub mod block_entity_hook;
pub mod entity_hook;
pub mod redstone_piston_hook;
pub mod world_tick_hook;

/// Clears any unbalanced thread-local timing stacks at tick boundary.
pub fn reset_thread_local_stacks() {
    block_entity_hook::clear_stack();
    entity_hook::clear_stack();
    redstone_piston_hook::clear_stack();
    world_tick_hook::clear_stack();
}
