//! The model that turns text into vectors, for search by meaning.
//!
//! It is `bge-small-en-v1.5`, run on this machine by `fastembed` (ONNX Runtime). Turning
//! search by meaning on downloads it once (about 130 MB) to the app's data folder. After
//! that nothing leaves the machine.

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use fastembed::{EmbeddingModel, TextEmbedding, TextInitOptions};
use memory_core::Db;
use memory_core::memory::{Embedder, WordHash};

const NAME: &str = "bge-small-en-v1.5";

struct Bge(Mutex<TextEmbedding>);

impl Embedder for Bge {
    fn model(&self) -> &str {
        NAME
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
        let mut model = self.0.lock().map_err(|_| "the model stopped".to_string())?;
        model.embed(texts, None).map_err(|e| e.to_string())
    }
}

fn folder() -> io::Result<PathBuf> {
    memory_core::data_dir()
        .map(|dir| dir.join("models"))
        .ok_or_else(|| io::Error::other("the user's data folder was not found"))
}

/// The file that says the whole model was downloaded and could be read.
fn mark() -> io::Result<PathBuf> {
    folder().map(|dir| dir.join(format!("{NAME}.ready")))
}

/// `MEMORY_LANE_EMBEDDER=words` puts the core's stand-in in the model's place: vectors from
/// hashed words, for trying the pipeline without the model. Not search by meaning.
fn stand_in() -> Option<Arc<dyn Embedder>> {
    (std::env::var("MEMORY_LANE_EMBEDDER").as_deref() == Ok("words"))
        .then(|| Arc::new(WordHash) as Arc<dyn Embedder>)
}

/// Whether the model is on this machine.
pub fn downloaded() -> bool {
    stand_in().is_some() || mark().is_ok_and(|mark| mark.is_file())
}

/// Read the model, downloading it the first time. This takes seconds, or minutes.
pub fn load() -> Result<Arc<dyn Embedder>, String> {
    if let Some(model) = stand_in() {
        return Ok(model);
    }
    let dir = folder().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let options = TextInitOptions::new(EmbeddingModel::BGESmallENV15)
        .with_cache_dir(dir)
        .with_show_download_progress(false);
    let model = TextEmbedding::try_new(options).map_err(|e| e.to_string())?;
    let _ = mark().and_then(|mark| std::fs::write(mark, ""));
    Ok(Arc::new(Bge(Mutex::new(model))))
}

/// The model for the agents' tools: read when search by meaning is on and the model is on
/// this machine. An agent's question never waits for a download.
#[derive(Default)]
pub struct WhenOn {
    model: Option<Arc<dyn Embedder>>,
    failed: bool,
}

impl WhenOn {
    pub fn get(&mut self, db: &Db) -> Option<Arc<dyn Embedder>> {
        if self.failed || !db.meaning() || !downloaded() {
            return None;
        }
        if self.model.is_none() {
            match load() {
                Ok(model) => self.model = Some(model),
                Err(why) => {
                    // Words alone still find things.
                    eprintln!("the embedding model could not be read: {why}");
                    self.failed = true;
                }
            }
        }
        self.model.clone()
    }
}
