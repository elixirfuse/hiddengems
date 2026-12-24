//! Which GGUF models this process holds, so that it can exit cleanly. On a Mac, llama.cpp
//! aborts a process that exits with a model or a context still in memory: its Metal code
//! checks for that while the C++ statics are torn down. A load or an answer that nobody waits
//! for any more can still hold one.

use std::ops::Deref;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use llama_cpp_2::model::LlamaModel;
use tokio::sync::watch;

static MODELS: LazyLock<Models> = LazyLock::new(Models::default);

#[derive(Default)]
struct Models {
    held: watch::Sender<usize>,
    exiting: AtomicBool,
}

/// Counts one model from before it loads until after it is freed.
pub(super) struct Held(&'static Models);

impl Held {
    /// `None` when the process is about to exit.
    pub(super) fn begin() -> Option<Self> {
        MODELS.begin()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.0.held.send_modify(|held| *held -= 1);
    }
}

impl Models {
    fn begin(&'static self) -> Option<Held> {
        self.held.send_modify(|held| *held += 1);
        let held = Held(self);
        // Checked after counting, so that `free_for_exit` cannot miss this one.
        (!self.exiting.load(Ordering::SeqCst)).then_some(held)
    }

    async fn free_for_exit(&self) {
        self.exiting.store(true, Ordering::SeqCst);
        // Fails only when the sender is gone, and `self` holds it.
        let _ = self.held.subscribe().wait_for(|held| *held == 0).await;
    }
}

/// A model with its place in the count. The order of the fields matters: the first one is
/// dropped first.
pub(super) struct LoadedModel {
    pub(super) model: LlamaModel,
    pub(super) _held: Held,
}

impl Deref for LoadedModel {
    type Target = LlamaModel;

    fn deref(&self) -> &LlamaModel {
        &self.model
    }
}

pub(super) fn is_exiting() -> bool {
    MODELS.exiting.load(Ordering::SeqCst)
}

/// For a program that is about to exit: gives up the loads that are running and waits until no
/// model is in memory. No model can be loaded afterwards. Set a time limit, because whoever
/// still holds a provider keeps its model.
pub async fn free_for_exit() {
    MODELS.free_for_exit().await;
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn exiting_waits_for_the_last_model_and_allows_no_new_one() {
        let models: &'static Models = Box::leak(Box::default());
        let held = models.begin().unwrap();
        let mut exiting = tokio::spawn(models.free_for_exit());
        let early = tokio::time::timeout(Duration::from_millis(50), &mut exiting).await;
        assert!(early.is_err(), "a model is still in memory");
        assert!(models.begin().is_none());
        drop(held);
        let freed = tokio::time::timeout(Duration::from_secs(20), exiting).await;
        freed.unwrap().unwrap();
    }
}
