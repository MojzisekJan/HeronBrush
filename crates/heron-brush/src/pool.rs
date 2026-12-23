//! Background work with answers: jobs go in, answers come out frames later. Thumbnails of
//! maps, prefabs and materials are made this way.
//!
//! On the desktop a few threads take the jobs. The web build has no threads, so there the
//! jobs wait in the queue and [`Pool::try_recv`] does some of them on the frame thread,
//! for a few milliseconds a frame, before it looks for answers. A job that asks for a
//! repaint when it is done keeps that going until the queue is empty.

use std::sync::mpsc;
use std::sync::Arc;

/// How long the web build works through the queue in one frame.
#[cfg(target_arch = "wasm32")]
const BUDGET: std::time::Duration = std::time::Duration::from_millis(8);

/// A queue of jobs of type `J`, each turned into an answer of type `R` by one function.
///
/// Every job is answered: one that panics, or that no thread could be started for, gets
/// the answer the pool's `failed` function makes for it.
pub struct Pool<J, R> {
    jobs: mpsc::Sender<J>,
    answers: mpsc::Receiver<R>,
    /// The way back, for jobs no thread takes.
    done: mpsc::Sender<R>,
    failed: fn(J) -> R,
    /// The queue and the work, for the frame thread to run.
    #[cfg(target_arch = "wasm32")]
    inline: (mpsc::Receiver<J>, Arc<dyn Fn(&J) -> R>),
    /// When the frame thread last stopped working through the queue: answers are taken
    /// in a loop, and the work is once a frame, not once a call.
    #[cfg(target_arch = "wasm32")]
    worked: std::cell::Cell<Option<web_time::Instant>>,
}

impl<J: Send + 'static, R: Send + 'static> Pool<J, R> {
    /// A pool doing `work` on `threads` threads named `name` (on the desktop).
    pub fn new(
        name: &str,
        threads: usize,
        work: impl Fn(&J) -> R + Send + Sync + 'static,
        failed: fn(J) -> R,
    ) -> Self {
        let (jobs, queue) = mpsc::channel::<J>();
        let (done, answers) = mpsc::channel::<R>();
        let work = Arc::new(work);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let queue = Arc::new(std::sync::Mutex::new(queue));
            for n in 0..threads.max(1) {
                let (queue, back, work) = (Arc::clone(&queue), done.clone(), Arc::clone(&work));
                let spawned = std::thread::Builder::new()
                    .name(format!("{name} {n}"))
                    .spawn(move || loop {
                        let job = match queue.lock() {
                            Ok(queue) => queue.recv(),
                            Err(_) => return,
                        };
                        let Ok(job) = job else { return };
                        let answer =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&job)))
                                .unwrap_or_else(|_| failed(job));
                        if back.send(answer).is_err() {
                            return;
                        }
                    });
                if let Err(error) = spawned {
                    editor_core::complain!("{name}: {error}");
                    break;
                }
            }
            Pool {
                jobs,
                answers,
                done,
                failed,
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (name, threads);
            Pool {
                jobs,
                answers,
                done,
                failed,
                inline: (queue, work),
                worked: std::cell::Cell::new(None),
            }
        }
    }

    /// Queues a job.
    pub fn send(&self, job: J) {
        // The queue is gone only when no thread could be started.
        if let Err(mpsc::SendError(job)) = self.jobs.send(job) {
            let _ = self.done.send((self.failed)(job));
        }
    }

    /// The next answer, waiting up to `limit` for it. The web build does not wait.
    pub fn recv_within(&self, limit: std::time::Duration) -> Option<R> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = limit;
            // The job was sent after this frame's turn at the queue; it gets one of its own.
            self.worked.set(None);
            self.try_recv()
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.answers.recv_timeout(limit).ok()
    }

    /// The next answer, if one is ready. On the web, does queued jobs first.
    pub fn try_recv(&self) -> Option<R> {
        #[cfg(target_arch = "wasm32")]
        {
            let (queue, work) = &self.inline;
            if self.worked.get().is_none_or(|at| at.elapsed() > BUDGET / 2) {
                let start = web_time::Instant::now();
                while start.elapsed() < BUDGET {
                    let Ok(job) = queue.try_recv() else { break };
                    let _ = self.done.send(work(&job));
                }
                self.worked.set(Some(web_time::Instant::now()));
            }
        }
        self.answers.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panicking_job_is_answered_and_the_thread_goes_on() {
        let pool = Pool::new(
            "test pool",
            1,
            |&job: &u32| {
                assert_ne!(job, 1, "a job that panics");
                Ok(job)
            },
            Err,
        );
        pool.send(1);
        pool.send(2);
        let limit = std::time::Duration::from_secs(20);
        assert_eq!(pool.recv_within(limit), Some(Err(1)));
        assert_eq!(pool.recv_within(limit), Some(Ok(2)));
    }
}
