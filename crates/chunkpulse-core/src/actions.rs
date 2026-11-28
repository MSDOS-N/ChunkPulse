use std::sync::mpsc;

use crossbeam_queue::SegQueue;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChunkActionKind {
    Quarantine {
        reason: Option<String>,
    },
    Unfreeze,
    Purge,
    Regenerate,
    Undo {
        snapshot_id: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionResult {
    pub ok: bool,
    pub message: String,
    pub snapshot_id: Option<String>,
}

impl ActionResult {
    pub fn ok(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: message.into(),
            snapshot_id: None,
        }
    }

    pub fn ok_with_snapshot(message: impl Into<String>, snapshot_id: String) -> Self {
        Self {
            ok: true,
            message: message.into(),
            snapshot_id: Some(snapshot_id),
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: message.into(),
            snapshot_id: None,
        }
    }
}

pub struct ActionRequest {
    pub dim: String,
    pub cx: i32,
    pub cz: i32,
    pub actor: String,
    pub action: ChunkActionKind,
    pub reply: mpsc::Sender<ActionResult>,
}

/// Thread-safe MPSC queue transferring actions from Web/Async tasks onto the Main Server Thread.
pub struct ActionQueue {
    queue: SegQueue<ActionRequest>,
}

impl Default for ActionQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl ActionQueue {
    pub fn new() -> Self {
        Self {
            queue: SegQueue::new(),
        }
    }

    pub fn submit(
        &self,
        dim: String,
        cx: i32,
        cz: i32,
        actor: String,
        action: ChunkActionKind,
    ) -> mpsc::Receiver<ActionResult> {
        let (tx, rx) = mpsc::channel();
        self.queue.push(ActionRequest {
            dim,
            cx,
            cz,
            actor,
            action,
            reply: tx,
        });
        rx
    }

    pub fn pop(&self) -> Option<ActionRequest> {
        self.queue.pop()
    }
}
