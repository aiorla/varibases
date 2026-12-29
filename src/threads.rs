//! Shares work between threads.

use std::sync::Mutex;

/// Gives out the items to so many threads, each the next once it is done with
/// one.
pub fn share<T: Send>(
    threads: usize,
    items: impl Iterator<Item = T> + Send,
    work: impl Fn(T) + Sync,
) {
    let items = Mutex::new(items);
    let run = || {
        loop {
            let next = items.lock().expect("no panic while it is held").next();
            let Some(item) = next else {
                break;
            };
            work(item);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..threads {
            scope.spawn(run);
        }
        run();
    });
}

/// Goes through the items on so many threads, and gives the results in their
/// order.
pub fn each<T: Sync, R: Send>(
    threads: usize,
    items: &[T],
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let mut results: Vec<Option<R>> = items.iter().map(|_| None).collect();
    let all = items.iter().zip(&mut results);
    share(threads.min(items.len()), all, |(item, result)| {
        *result = Some(work(item));
    });
    let results = results.into_iter();
    results.map(|result| result.expect("worked out")).collect()
}
