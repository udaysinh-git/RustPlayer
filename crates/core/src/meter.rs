//! Finds out where the time goes. Does nothing until it is started.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long one part of the player or one function of a game took.
pub struct Entry {
    pub name: String,
    /// Time spent in it, without the parts it started itself.
    pub time: Duration,
    pub count: u64,
}

type Key = (usize, u32);

struct Open {
    key: Key,
    start: Instant,
    inner: Duration,
}

#[derive(Default)]
struct Meter {
    entries: HashMap<Key, Entry>,
    open: Vec<Open>,
}

thread_local! {
    static METER: RefCell<Meter> = RefCell::default();
}

static ON: AtomicBool = AtomicBool::new(false);

/// What threads that are done with their work found.
static FINISHED: Mutex<Vec<(Key, Entry)>> = Mutex::new(Vec::new());

/// Something being timed until this is dropped.
pub struct Span {
    _private: (),
}

/// Starts timing, on all threads.
pub fn start() {
    ON.store(true, Ordering::Relaxed);
}

pub fn is_on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Times a function until the result is dropped. The key tells it from others.
pub fn function(key: Key, name: impl FnOnce() -> String) -> Option<Span> {
    if !is_on() {
        return None;
    }
    METER.with_borrow_mut(|meter| {
        let entry = meter
            .entries
            .entry(key)
            .or_insert_with(|| Entry { name: name(), time: Duration::ZERO, count: 0 });
        entry.count += 1;
        meter.open.push(Open { key, start: Instant::now(), inner: Duration::ZERO });
        Some(Span { _private: () })
    })
}

/// Times a part of the player until the result is dropped.
pub fn part(name: &'static str) -> Option<Span> {
    function((name.as_ptr() as usize, u32::MAX), || name.to_string())
}

impl Drop for Span {
    fn drop(&mut self) {
        METER.with_borrow_mut(|meter| {
            let Some(open) = meter.open.pop() else { return };
            let time = open.start.elapsed();
            if let Some(entry) = meter.entries.get_mut(&open.key) {
                entry.time += time.saturating_sub(open.inner);
            }
            if let Some(outer) = meter.open.last_mut() {
                outer.inner += time;
            }
        });
    }
}

/// Hands over what this thread found. Call it when nothing is being timed.
pub fn flush() {
    if is_on() {
        let found = METER.with_borrow_mut(|m| std::mem::take(&mut m.entries));
        FINISHED.lock().unwrap_or_else(PoisonError::into_inner).extend(found);
    }
}

/// Everything all threads handed over since the last call, and what this one
/// found, longest first. Call it between frames.
pub fn take() -> Vec<Entry> {
    flush();
    let found = std::mem::take(&mut *FINISHED.lock().unwrap_or_else(PoisonError::into_inner));
    let mut sums: HashMap<Key, Entry> = HashMap::new();
    for (key, entry) in found {
        match sums.get_mut(&key) {
            Some(sum) => {
                sum.time += entry.time;
                sum.count += entry.count;
            }
            None => {
                sums.insert(key, entry);
            }
        }
    }
    let mut entries: Vec<Entry> = sums.into_values().collect();
    entries.sort_by_key(|e| std::cmp::Reverse(e.time));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_counts_once() {
        assert!(part("outer").is_none());
        start();
        let outer = part("outer");
        for _ in 0..2 {
            let _inner = part("inner");
            std::thread::sleep(Duration::from_millis(20));
        }
        drop(outer);
        let other = std::thread::spawn(|| {
            drop(part("outer"));
            flush();
        });
        other.join().unwrap();
        let found = take();
        assert_eq!(found[1].count, 2);
        assert_eq!((found[0].name.as_str(), found[0].count), ("inner", 2));
        assert!(found[0].time >= Duration::from_millis(40));
        assert!(found[1].time < found[0].time);
    }
}
