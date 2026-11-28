use fabric_rs::api::ClientLifecycleEvents;
use fabric_rs::prelude::*;

pub fn register_client_hooks(ctx: &mut JvmContext<'_>) -> Result<(), FabricError> {
    ClientLifecycleEvents::on_client_started(ctx, |_c, _client| {
        println!("[ChunkPulse] Client hooks initialized (universal mode: optional client UX active)");
        Ok(())
    })?;
    Ok(())
}
