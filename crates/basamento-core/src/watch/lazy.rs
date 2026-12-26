//! The embedding model of a watched collection. It is loaded the first time a passage needs a
//! vector, not at each update, and it is released after a period without one. A sweep that
//! finds nothing to embed never loads it.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::config;
use crate::embed::Embedder;
use crate::error::{Error, Result};

/// Loads the embedder of the collection at a folder for the given settings. Production uses
/// the configured model; tests pass a fake.
pub type Loader = fn(&Path, &config::Embed) -> Result<Box<dyn Embedder>>;

/// An embedder that loads its model when it is first asked for a vector.
pub struct Lazy {
    root: PathBuf,
    embed: config::Embed,
    identity: String,
    loader: Loader,
    loaded: RefCell<Option<Box<dyn Embedder>>>,
    last_used: Cell<Option<Instant>>,
}

impl Lazy {
    #[must_use]
    /// Creates the lazy watcher for a folder.
    pub fn new(root: &Path, embed: &config::Embed, loader: Loader) -> Self {
        Self {
            root: root.to_path_buf(),
            embed: embed.clone(),
            // An own model's identity hashes its folder; an unreadable folder fails at load.
            identity: crate::embed::identity(embed).unwrap_or_else(|_| embed.model.clone()),
            loader,
            loaded: RefCell::new(None),
            last_used: Cell::new(None),
        }
    }

    /// Whether this embedder was made for these settings; a changed model is loaded again.
    #[must_use]
    pub fn matches(&self, embed: &config::Embed) -> bool {
        &self.embed == embed
    }

    /// Whether the model is in memory now.
    #[must_use]
    pub fn is_loaded(&self) -> bool {
        self.loaded.borrow().is_some()
    }

    /// Drops the model once it has not been used for `idle`.
    pub fn release_if_idle(&self, idle: Duration) {
        if self.last_used.get().is_some_and(|at| at.elapsed() >= idle) {
            self.loaded.borrow_mut().take();
            self.last_used.set(None);
        }
    }

    /// A property of the local model without loading it when it can be known: from the model in
    /// memory, or from the catalogue entry of a catalogue model. Only an own model is loaded.
    fn known_onnx<T>(
        &self,
        from_model: impl FnOnce(&dyn Embedder) -> T,
        from_entry: impl FnOnce(&crate::embed::catalogue::Entry) -> T,
    ) -> Option<T> {
        if let Some(model) = self.loaded.borrow().as_deref() {
            return Some(from_model(model));
        }
        if let Some(entry) = crate::embed::catalogue::find(&self.embed.model) {
            return Some(from_entry(entry));
        }
        self.with_model(|model| Ok(from_model(model))).ok()
    }

    /// Runs `use_it` with the model, loading it first if it is not in memory.
    fn with_model<T>(&self, use_it: impl FnOnce(&mut dyn Embedder) -> Result<T>) -> Result<T> {
        let mut slot = self.loaded.borrow_mut();
        if slot.is_none() {
            *slot = Some((self.loader)(&self.root, &self.embed)?);
        }
        self.last_used.set(Some(Instant::now()));
        match slot.as_deref_mut() {
            Some(model) => use_it(model),
            None => Err(Error::Internal("the model is not loaded".to_owned())),
        }
    }
}

impl Embedder for Lazy {
    fn model_id(&self) -> &str {
        &self.identity
    }

    fn dimensions(&self) -> usize {
        // A remote service without a configured size tells it in its first answer. A local
        // model is loaded to ask: its size is the model's own, not a constant.
        if self.embed.provider == "onnx" {
            self.known_onnx(|model| model.dimensions(), |entry| entry.dimensions)
                .unwrap_or(0)
        } else {
            self.embed.dimensions.unwrap_or(0)
        }
    }

    fn max_tokens(&self) -> usize {
        if self.embed.provider == "onnx" {
            self.known_onnx(|model| model.max_tokens(), |entry| entry.max_tokens)
                .unwrap_or(crate::embed::DEFAULT_MAX_TOKENS)
        } else {
            crate::embed::DEFAULT_MAX_TOKENS
        }
    }

    fn embed_passages(&mut self, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.with_model(|model| model.embed_passages(texts))
    }

    fn embed_query(&mut self, text: &str) -> Result<Vec<f32>> {
        self.with_model(|model| model.embed_query(text))
    }

    fn count_tokens(&self, text: &str) -> Result<usize> {
        self.with_model(|model| model.count_tokens(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::fake::FakeEmbedder;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static LOADS: AtomicUsize = AtomicUsize::new(0);

    fn counting_loader(_: &Path, _: &config::Embed) -> Result<Box<dyn Embedder>> {
        LOADS.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FakeEmbedder::new()))
    }

    fn plain_loader(_: &Path, _: &config::Embed) -> Result<Box<dyn Embedder>> {
        Ok(Box::new(FakeEmbedder::new()))
    }

    fn settings() -> config::Embed {
        config::Embed {
            provider: "local".to_owned(),
            model: "test-model".to_owned(),
            local: Default::default(),
            api_key_env: None,
            base_url: None,
            dimensions: None,
            price_per_million_tokens: None,
        }
    }

    #[test]
    fn the_model_is_not_loaded_until_a_vector_is_needed() {
        let embed = settings();
        let mut lazy = Lazy::new(Path::new("/notes"), &embed, counting_loader);
        let before = LOADS.load(Ordering::SeqCst);
        assert!(!lazy.is_loaded());
        assert_eq!(lazy.model_id(), "test-model");
        assert_eq!(LOADS.load(Ordering::SeqCst), before);
        lazy.embed_passages(&["passage"]).expect("embeds");
        assert!(lazy.is_loaded());
        assert_eq!(LOADS.load(Ordering::SeqCst), before + 1);
    }

    #[test]
    fn an_idle_model_is_released_and_loaded_again_on_use() {
        let embed = settings();
        let mut lazy = Lazy::new(Path::new("/notes"), &embed, plain_loader);
        lazy.embed_passages(&["one"]).expect("embeds");
        lazy.release_if_idle(Duration::from_secs(3600));
        assert!(lazy.is_loaded(), "not idle long enough");
        lazy.release_if_idle(Duration::ZERO);
        assert!(!lazy.is_loaded());
        lazy.embed_query("again").expect("loads again");
        assert!(lazy.is_loaded());
    }

    #[test]
    fn other_settings_need_a_new_embedder() {
        let embed = settings();
        let lazy = Lazy::new(Path::new("/notes"), &embed, counting_loader);
        assert!(lazy.matches(&embed));
        let other = config::Embed {
            model: "other".to_owned(),
            local: Default::default(),
            ..settings()
        };
        assert!(!lazy.matches(&other));
    }
}
