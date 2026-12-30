//! The audio `SCStream`, reporting when macOS stops it (the video one is
//! `capture.rs::DisplayStream`).
//!
//! The crate's `AsyncSCStream` registers no delegate, so a stream macOS ends
//! mid-session (display unplugged, lid closed) just goes quiet: `next()` waits
//! forever and the client hears nothing more. Here `next()` returns
//! `None` once the stream has stopped, so the caller can open a new one.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use screencapturekit::cm::CMSampleBuffer;
use screencapturekit::error::SCError;
use screencapturekit::prelude::{SCContentFilter, SCStreamConfiguration, SCStreamOutputType};
use screencapturekit::stream::delegate_trait::ErrorHandler;
use screencapturekit::stream::SCStream;
use tokio::sync::Notify;

struct State<T> {
    items: VecDeque<T>,
    stopped: bool,
}

/// Bounded single-consumer queue that drops the oldest item when full.
struct Queue<T> {
    state: Mutex<State<T>>,
    capacity: usize,
    ready: Notify,
}

impl<T> Queue<T> {
    fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(State {
                items: VecDeque::with_capacity(capacity),
                stopped: false,
            }),
            capacity,
            ready: Notify::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, item: T) {
        let mut state = self.lock();
        if state.items.len() >= self.capacity {
            state.items.pop_front();
        }
        state.items.push_back(item);
        drop(state);
        self.ready.notify_one();
    }

    fn stop(&self) {
        self.lock().stopped = true;
        self.ready.notify_one();
    }

    async fn next(&self) -> Option<T> {
        loop {
            {
                let mut state = self.lock();
                if let Some(item) = state.items.pop_front() {
                    return Some(item);
                }
                if state.stopped {
                    return None;
                }
            }
            self.ready.notified().await;
        }
    }
}

pub struct SckStream {
    stream: SCStream,
    queue: Arc<Queue<CMSampleBuffer>>,
}

impl SckStream {
    pub fn start(
        filter: &SCContentFilter,
        config: &SCStreamConfiguration,
        capacity: usize,
        output: SCStreamOutputType,
    ) -> Result<Self, SCError> {
        let queue = Arc::new(Queue::new(capacity));
        let on_stop = Arc::clone(&queue);
        let mut stream = SCStream::new_with_delegate(
            filter,
            config,
            ErrorHandler::new(move |error: SCError| {
                tracing::warn!(?output, %error, "macOS stopped the capture stream");
                on_stop.stop();
            }),
        );
        let on_sample = Arc::clone(&queue);
        stream.add_output_handler(
            move |sample: CMSampleBuffer, _: SCStreamOutputType| on_sample.push(sample),
            output,
        );
        stream.start_capture()?;
        Ok(Self { stream, queue })
    }

    /// The next sample, or `None` once macOS has stopped the stream.
    pub async fn next(&self) -> Option<CMSampleBuffer> {
        self.queue.next().await
    }

    pub fn stop_capture(&self) -> Result<(), SCError> {
        self.stream.stop_capture()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn keeps_newest_items_and_ends_after_stop() {
        let queue = Queue::new(2);
        for i in 1..=3 {
            queue.push(i);
        }
        queue.stop();
        assert_eq!(queue.next().await, Some(2));
        assert_eq!(queue.next().await, Some(3));
        assert_eq!(queue.next().await, None);
    }

    #[tokio::test]
    async fn stop_wakes_a_waiting_reader() {
        let queue = Arc::new(Queue::<u8>::new(1));
        let reader = tokio::spawn({
            let queue = Arc::clone(&queue);
            async move { queue.next().await }
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        queue.stop();
        let got = tokio::time::timeout(Duration::from_secs(1), reader).await;
        assert_eq!(got.expect("reader was never woken").unwrap(), None);
    }
}
