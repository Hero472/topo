//! How many bots may think at the same moment, in all rooms together.

use std::sync::Arc;

use tokio::sync::Semaphore;

/// Each keeps the CPU busy while it thinks, and the server has one, which the games share.
const BOTS_AT_ONCE: usize = 2;

/// The places to think, shared by every room. Clones share the same places.
#[derive(Clone)]
pub struct Thinkers(Arc<Semaphore>);

impl Default for Thinkers {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(BOTS_AT_ONCE)))
    }
}

impl Thinkers {
    /// Waits for a place, then runs `think` off the async threads. `None` if it crashed.
    pub async fn run<T: Send + 'static>(&self, think: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let _place = self.0.acquire().await.expect("never closed");
        tokio::task::spawn_blocking(think).await.ok()
    }

    /// Takes every place until the returned guard is dropped, so that no bot can think.
    #[cfg(test)]
    pub fn hold_all(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.0.clone().try_acquire_many_owned(BOTS_AT_ONCE as u32).expect("nobody is thinking")
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use futures_util::future::join_all;

    use super::*;

    #[tokio::test]
    async fn only_a_few_think_at_once_and_all_get_their_turn() {
        let thinkers = Thinkers::default();
        let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let answers = join_all((0..10).map(|n| {
            let (now, most) = (now.clone(), most.clone());
            thinkers.run(move || {
                most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(5));
                now.fetch_sub(1, Ordering::SeqCst);
                n
            })
        }))
        .await;
        assert_eq!(answers, (0..10).map(Some).collect::<Vec<_>>());
        assert_eq!(most.load(Ordering::SeqCst), BOTS_AT_ONCE);
    }

    #[tokio::test]
    async fn a_crash_gives_its_place_back() {
        let thinkers = Thinkers::default();
        for _ in 0..=BOTS_AT_ONCE {
            assert_eq!(thinkers.run(|| -> u8 { panic!("on purpose, for this test") }).await, None);
        }
        assert_eq!(thinkers.run(|| 7).await, Some(7));
    }
}
