//! The same work for several things at once.

use std::sync::atomic::{AtomicUsize, Ordering};

/// More threads than this gain little here, and each one needs memory.
const MOST: usize = 8;

/// `work` for each item, on several threads. The results come in the order of
/// the items.
pub fn each<'a, T: Sync, R: Send>(items: &'a [T], work: impl Fn(&'a T) -> R + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(MOST).min(items.len());
    let next = AtomicUsize::new(0);
    let some = || {
        let mut done = Vec::new();
        while let Some((i, item)) = Some(next.fetch_add(1, Ordering::Relaxed)).and_then(|i| Some((i, items.get(i)?))) {
            done.push((i, work(item)));
        }
        done
    };
    let mut all = std::thread::scope(|s| {
        // This thread works too.
        let others: Vec<_> = (1..threads).map(|_| s.spawn(some)).collect();
        let mut all = some();
        for other in others {
            all.extend(other.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
        }
        all
    });
    all.sort_by_key(|(i, _)| *i);
    all.into_iter().map(|(_, r)| r).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn results_keep_the_order_of_the_items() {
        let items: Vec<u64> = (0..100).collect();
        let slow_first = |n: &u64| {
            std::thread::sleep(std::time::Duration::from_micros(200 - n * 2));
            n * n
        };
        assert_eq!(super::each(&items, slow_first), items.iter().map(|n| n * n).collect::<Vec<_>>());
        assert!(super::each(&[], |n: &u64| *n).is_empty());
    }
}
