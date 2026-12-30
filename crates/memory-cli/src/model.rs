//! The model for the agents' tools: the daemon's, or one of this program when no daemon runs.

use std::path::Path;
use std::sync::Arc;

use memory_client::Daemon;
use memory_core::Db;
use memory_core::memory::Embedder;
use memory_service::embed::WhenOn;

/// The model is large. With a daemon it is in memory once, whatever number of agents work.
pub struct Shared {
    daemon: Arc<Daemon>,
    own: WhenOn,
}

impl Shared {
    pub fn new(file: &Path) -> Self {
        Self {
            daemon: Arc::new(Daemon::new(file)),
            own: WhenOn::default(),
        }
    }

    /// The model, when search by meaning is on. While the daemon still reads it, words alone
    /// must do: an agent's question does not wait for that.
    pub fn get(&mut self, db: &Db) -> Option<Arc<dyn Embedder>> {
        if !db.meaning() {
            return None;
        }
        match self.daemon.state() {
            Ok(state) => self
                .daemon
                .embedder(&state.model)
                .map(|model| Arc::new(model) as Arc<dyn Embedder>),
            Err(_) => self.own.get(db),
        }
    }
}
