//! What the disk says, asked away from the UI thread. A folder on a network share that is
//! gone answers only after the mount times out, and a window that asks about it on every
//! frame would stand still for that long.
use crate::pool::Pool;
use eframe::egui;
use std::collections::HashMap;
use web_time::{Duration, Instant};

/// How long the first question about something may hold the frame up. A disk that is there
/// answers well within it, so the window does not flicker.
const FIRST: Duration = Duration::from_millis(50);
/// How old an answer may be before the question is asked again.
const FRESH: Duration = Duration::from_secs(2);
/// More answers than this are dropped: every state of an edited path asks its own.
const KEPT: usize = 64;

struct Known<V> {
    answer: Option<V>,
    asked: Instant,
    waiting: bool,
}

type Job<J> = (String, J, egui::Context);

/// Answers of type `V` to questions of type `J`, each known by a string.
pub struct Checks<J, V> {
    pool: Pool<Job<J>, (String, Option<V>)>,
    known: HashMap<String, Known<V>>,
}

impl<J: Send + 'static, V: Clone + Send + 'static> Checks<J, V> {
    pub fn new(name: &str, look: impl Fn(&J) -> V + Send + Sync + 'static) -> Self {
        Self {
            pool: Pool::new(
                name,
                1,
                move |(key, question, ctx): &Job<J>| {
                    let answer = look(question);
                    ctx.request_repaint();
                    (key.clone(), Some(answer))
                },
                |(key, _, _)| (key, None),
            ),
            known: HashMap::new(),
        }
    }

    fn take(&mut self, (key, answer): (String, Option<V>)) {
        if let Some(known) = self.known.get_mut(&key) {
            known.waiting = false;
            known.asked = Instant::now();
            known.answer = answer;
        }
    }

    /// The last answer for `key`, asking `question` when there is none or it is old;
    /// `None` while nothing has answered yet.
    pub fn get(
        &mut self,
        ctx: &egui::Context,
        key: String,
        question: impl FnOnce() -> J,
    ) -> Option<V> {
        while let Some(answer) = self.pool.try_recv() {
            self.take(answer);
        }
        let first = !self.known.contains_key(&key);
        if first && self.known.len() >= KEPT {
            self.known.clear();
        }
        let known = self.known.entry(key.clone()).or_insert_with(|| Known {
            answer: None,
            asked: Instant::now(),
            waiting: false,
        });
        if first || (!known.waiting && known.asked.elapsed() > FRESH) {
            known.waiting = true;
            self.pool.send((key.clone(), question(), ctx.clone()));
        }
        if first {
            let until = Instant::now() + FIRST;
            while self.known[&key].waiting {
                let left = until.saturating_duration_since(Instant::now());
                let Some(answer) = self.pool.recv_within(left) else {
                    break;
                };
                self.take(answer);
            }
        }
        self.known[&key].answer.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_disk_does_not_hold_the_caller_up() {
        let (let_go, held) = std::sync::mpsc::channel::<()>();
        let held = std::sync::Mutex::new(held);
        let mut checks = Checks::new("slow disk", move |slow: &bool| {
            if *slow {
                let _ = held.lock().unwrap().recv();
            }
            *slow
        });
        let ctx = egui::Context::default();
        assert_eq!(checks.get(&ctx, "here".into(), || false), Some(false));
        let start = Instant::now();
        for _ in 0..50 {
            assert_eq!(checks.get(&ctx, "gone".into(), || true), None);
        }
        assert!(start.elapsed() < Duration::from_secs(2));
        let_go.send(()).unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        while checks.get(&ctx, "gone".into(), || true).is_none() {
            assert!(Instant::now() < until, "the answer comes");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
