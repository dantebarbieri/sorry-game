//! Waiting for the disk or for a lock, kept away from the runtime.

use std::sync::{LockResult, PoisonError, TryLockError, TryLockResult};

use tokio::runtime::{Handle, RuntimeFlavor};
use tokio::task::block_in_place;

/// Runs `work`, which waits for the database, on this thread after handing the
/// runtime's other tasks to another one.
///
/// The accounts client writes to the same database, in transactions that need
/// the runtime between their statements. A save that kept a worker while it
/// waited for one of those would, with every worker so taken, wait in vain.
///
/// There is no `await` here: a room stays locked while it saves, so its moves
/// stay in order and are stored before anyone hears of them. A current-thread
/// runtime, which only tests use, has no other thread to hand tasks to, so there
/// the work just runs.
pub fn blocking<T>(work: impl FnOnce() -> T) -> T {
    match Handle::try_current().map(|h| h.runtime_flavor()) {
        Ok(RuntimeFlavor::MultiThread) => block_in_place(work),
        _ => work(),
    }
}

/// Takes a lock whose holder may be waiting for the database. Only a lock that
/// is taken costs a thread. A poisoned one means a panic in another request;
/// what it guards is still consistent enough to serve, so keep going.
pub fn wait_lock<G>(
    try_lock: impl FnOnce() -> TryLockResult<G>,
    lock: impl FnOnce() -> LockResult<G>,
) -> G {
    match try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(TryLockError::WouldBlock) => blocking(lock).unwrap_or_else(PoisonError::into_inner),
    }
}
