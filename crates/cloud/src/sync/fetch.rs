//! Reading several files at once, because each takes a few requests and most of the time is spent
//! waiting for the answers.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;

use crate::storage::{CloudStorage, ItemId, RemoteFile, StorageError};

/// How many files are read at once. More would soon make OneDrive ask to slow down.
pub(crate) const PARALLEL_READS: usize = 8;

/// The result of reading each of `ids`, in their order. After a failure other than a missing file,
/// or once `cancelled` is set, no more are started: theirs are `None`.
pub(super) fn read_all(
    storage: &dyn CloudStorage,
    ids: &[&ItemId],
    cancelled: &AtomicBool,
) -> Vec<Option<Result<RemoteFile, StorageError>>> {
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let results = Mutex::new(ids.iter().map(|_| None).collect::<Vec<_>>());
    thread::scope(|scope| {
        for _ in 0..PARALLEL_READS.min(ids.len()) {
            scope.spawn(|| {
                while !failed.load(Ordering::Relaxed) && !cancelled.load(Ordering::Relaxed) {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(id) = ids.get(index) else { break };
                    let result = storage.read(id);
                    if matches!(&result, Err(error) if !matches!(error, StorageError::NotFound)) {
                        failed.store(true, Ordering::Relaxed);
                    }
                    let mut results = results.lock().unwrap_or_else(PoisonError::into_inner);
                    results[index] = Some(result);
                }
            });
        }
    });
    results.into_inner().unwrap_or_else(PoisonError::into_inner)
}
