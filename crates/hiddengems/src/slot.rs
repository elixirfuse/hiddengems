//! Holds a model that is loaded on first use.

use std::sync::{Arc, PoisonError};

use hiddengems_core::error::Result;
use tokio::sync::Mutex;
use tokio::task::AbortHandle;

use crate::joined;

/// One model. A load runs in a task of its own, which keeps the slot locked: when the caller
/// gives up, the load goes on, and the next caller waits for it. Loading blocks a thread and
/// cannot be dropped, so without this the next caller would start a second load beside it.
pub(crate) struct Slot<T> {
    model: Arc<Mutex<Option<T>>>,
    /// The last load, also after it has ended.
    load: std::sync::Mutex<Option<AbortHandle>>,
}

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self {
            model: Arc::default(),
            load: std::sync::Mutex::default(),
        }
    }
}

impl<T> Drop for Slot<T> {
    fn drop(&mut self) {
        // Nobody can ask for it any more.
        if let Some(load) = self.last_load().take() {
            load.abort();
        }
    }
}

impl<T: Clone + Send + 'static> Slot<T> {
    /// The model. `load` runs only when there is none.
    pub(crate) async fn get_or_load<F>(&self, load: impl FnOnce() -> F) -> Result<T>
    where
        F: Future<Output = Result<T>> + Send + 'static,
    {
        let mut slot = Arc::clone(&self.model).lock_owned().await;
        if let Some(model) = &*slot {
            return Ok(model.clone());
        }
        let load = load();
        let task = tokio::spawn(async move {
            let model = load.await?;
            *slot = Some(model.clone());
            Ok(model)
        });
        *self.last_load() = Some(task.abort_handle());
        joined(task.await)
    }

    /// Empties the slot. Waits for a load that is running.
    pub(crate) async fn take(&self) -> Option<T> {
        self.model.lock().await.take()
    }

    /// Empties the slot, and gives up a load that is running. Work that it has begun on a
    /// thread of its own still ends there.
    pub(crate) async fn cancel(&self) -> Option<T> {
        if let Some(load) = self.last_load().take() {
            load.abort();
        }
        self.take().await
    }
}

impl<T> Slot<T> {
    fn last_load(&self) -> std::sync::MutexGuard<'_, Option<AbortHandle>> {
        self.load.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    use super::*;
    use crate::blocking;

    const SHORT: Duration = Duration::from_millis(50);

    /// Loads like a model file does: on a thread that nobody can stop.
    async fn slow(loads: Arc<AtomicU32>) -> Result<u32> {
        blocking(move || {
            let number = loads.fetch_add(1, Ordering::SeqCst) + 1;
            std::thread::sleep(SHORT * 6);
            Ok(number)
        })
        .await
    }

    #[tokio::test]
    async fn a_caller_that_gives_up_leaves_the_load_to_the_next_one() {
        let (slot, loads) = (Slot::default(), Arc::new(AtomicU32::new(0)));
        let first = slot.get_or_load(|| slow(Arc::clone(&loads)));
        assert!(tokio::time::timeout(SHORT, first).await.is_err());
        let second = slot.get_or_load(|| slow(Arc::clone(&loads))).await;
        assert_eq!(second.unwrap(), 1);
        assert_eq!(loads.load(Ordering::SeqCst), 1);
        assert_eq!(slot.take().await, Some(1));
    }

    #[tokio::test]
    async fn a_failed_load_is_tried_again() {
        let slot = Slot::default();
        let failed = slot.get_or_load(|| async { Err(std::io::Error::other("no").into()) });
        assert!(failed.await.is_err());
        assert_eq!(slot.get_or_load(|| async { Ok(5) }).await.unwrap(), 5);
    }

    #[tokio::test]
    async fn a_load_can_be_given_up() {
        let slot = Slot::<u32>::default();
        let never = slot.get_or_load(std::future::pending);
        assert!(tokio::time::timeout(SHORT, never).await.is_err());
        let emptied = tokio::time::timeout(SHORT * 100, slot.cancel()).await;
        assert_eq!(emptied.unwrap(), None);
    }

    #[tokio::test]
    #[should_panic(expected = "broken model")]
    async fn a_panic_reaches_the_caller() {
        let slot = Slot::<u32>::default();
        let _ = slot.get_or_load(|| async { panic!("broken model") }).await;
    }
}
