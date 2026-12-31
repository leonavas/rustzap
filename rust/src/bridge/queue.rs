//! Work that waits for a thread, without threads that wait for work.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use crate::bridge::out::lock;

pub fn go(job: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new().stack_size(1 << 20).spawn(job) {
        log::error!("thread: {error}");
    }
}

type Job = Box<dyn FnOnce() + Send>;

pub struct Pool {
    state: Mutex<(VecDeque<Job>, usize)>,
    workers: usize,
    limit: usize,
}

impl Pool {
    pub const fn new(workers: usize, limit: usize) -> Self {
        Self { state: Mutex::new((VecDeque::new(), 0)), workers, limit }
    }

    /// Runs the job in order, or says no when the queue is full.
    pub fn offer(&'static self, job: impl FnOnce() + Send + 'static) -> bool {
        let state = lock(&self.state);
        if state.0.len() >= self.limit {
            return false;
        }
        self.add(state, Box::new(job));
        true
    }

    fn add(&'static self, mut state: std::sync::MutexGuard<'_, (VecDeque<Job>, usize)>, job: Job) {
        state.0.push_back(job);
        if state.1 < self.workers {
            state.1 += 1;
            drop(state);
            go(move || self.work());
        }
    }

    fn work(&self) {
        loop {
            let mut state = lock(&self.state);
            let Some(job) = state.0.pop_front() else {
                state.1 -= 1;
                return;
            };
            drop(state);
            job();
        }
    }
}

/// One queue per key: jobs of a chat run in order, chats do not wait for each other.
#[derive(Default)]
pub struct Lanes(Mutex<HashMap<String, VecDeque<Job>>>);

impl Lanes {
    pub fn push(&'static self, key: &str, job: impl FnOnce() + Send + 'static) {
        let mut lanes = lock(&self.0);
        if let Some(lane) = lanes.get_mut(key) {
            lane.push_back(Box::new(job));
            return;
        }
        lanes.insert(key.to_owned(), VecDeque::from([Box::new(job) as Job]));
        drop(lanes);
        let key = key.to_owned();
        go(move || {
            loop {
                let job = {
                    let mut lanes = lock(&self.0);
                    match lanes.get_mut(&key).and_then(VecDeque::pop_front) {
                        Some(job) => job,
                        None => {
                            lanes.remove(&key);
                            return;
                        }
                    }
                };
                job();
            }
        });
    }
}

/// Waits only so long for an answer. The work itself goes on, and ends by the limits of the library.
pub fn within<T: Send + 'static>(limit: std::time::Duration, job: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (sender, answer) = std::sync::mpsc::sync_channel(1);
    go(move || {
        let _ = sender.send(job());
    });
    answer.recv_timeout(limit).ok()
}
