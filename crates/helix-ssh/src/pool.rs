//! Shares one connection per key between users (tabs), and closes it a while after
//! the last user is gone.

use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::SshClient;

/// Anything the pool can hold: it only needs to tell when it has died.
pub trait Connection: Send + Sync + 'static {
    fn is_closed(&self) -> bool;
}

impl Connection for SshClient {
    fn is_closed(&self) -> bool {
        SshClient::is_closed(self)
    }
}

/// One entry's connection slot; it also tells a lease which entry is its own.
type Cell<C> = Arc<tokio::sync::Mutex<Option<Arc<C>>>>;

struct Entry<C> {
    /// Async lock so concurrent `acquire`s for one key wait for a single connect.
    cell: Cell<C>,
    users: usize,
    /// Bumped on every release to zero; an idle timer only closes its own generation.
    generation: u64,
}

pub struct Pool<K, C> {
    inner: Arc<Inner<K, C>>,
}

struct Inner<K, C> {
    entries: Mutex<HashMap<K, Entry<C>>>,
    idle: Duration,
    runtime: tokio::runtime::Handle,
}

impl<K, C> Clone for Pool<K, C> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<K, C> Pool<K, C>
where
    K: Clone + Eq + Hash + Send + Sync + 'static,
    C: Connection,
{
    /// `runtime` runs the idle timers, so leases may be dropped on any thread.
    pub fn new(idle: Duration, runtime: tokio::runtime::Handle) -> Self {
        Self {
            inner: Arc::new(Inner {
                entries: Mutex::new(HashMap::new()),
                idle,
                runtime,
            }),
        }
    }

    /// Returns the live connection for `key`, or runs `connect` to make one. Concurrent
    /// callers for the same key share one `connect`; if it fails, each caller that was
    /// waiting tries again with its own `connect`.
    pub async fn acquire<F, Fut, E>(&self, key: K, connect: F) -> Result<Lease<K, C>, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<C, E>>,
    {
        let cell = {
            let mut entries = self.inner.entries.lock().unwrap();
            let entry = entries.entry(key.clone()).or_insert_with(|| Entry {
                cell: Arc::new(tokio::sync::Mutex::new(None)),
                users: 0,
                generation: 0,
            });
            entry.users += 1;
            entry.cell.clone()
        };
        // Counted as a user from here on. The guard gives the count back if this future
        // fails, panics or is dropped (cancelled) before it hands out a lease.
        let mut pending = Pending {
            pool: self,
            key: Some(key.clone()),
            cell: cell.clone(),
        };
        let mut slot = cell.lock().await;
        if let Some(conn) = slot.as_ref().filter(|c| !c.is_closed()) {
            let conn = conn.clone();
            pending.key = None;
            return Ok(self.lease(key, cell.clone(), conn));
        }
        // A dead connection is dropped before reconnecting, so it does not linger.
        *slot = None;
        let conn = Arc::new(connect().await?);
        *slot = Some(conn.clone());
        pending.key = None;
        Ok(self.lease(key, cell.clone(), conn))
    }

    /// Forgets every connection: the next `acquire` connects anew. Connections that are
    /// leased stay open until those leases are dropped.
    pub fn clear(&self) {
        let removed = std::mem::take(&mut *self.inner.entries.lock().unwrap());
        // Dropped after the lock: a connection may hold a lease on its jump host.
        drop(removed);
    }

    /// Number of keys with a connection or users; for tests and diagnostics.
    pub fn len(&self) -> usize {
        self.inner.entries.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn lease(&self, key: K, cell: Cell<C>, conn: Arc<C>) -> Lease<K, C> {
        Lease {
            pool: self.clone(),
            key,
            cell,
            conn,
        }
    }

    fn release(&self, key: &K, cell: &Cell<C>) {
        let mut entries = self.inner.entries.lock().unwrap();
        let Some(entry) = entries.get_mut(key).filter(|e| Arc::ptr_eq(&e.cell, cell)) else {
            return;
        };
        entry.users -= 1;
        if entry.users > 0 {
            return;
        }
        entry.generation += 1;
        let generation = entry.generation;
        // Weak: the timer must not keep a cleared connection open.
        let (pool, key, cell) = (self.clone(), key.clone(), Arc::downgrade(cell));
        self.inner.runtime.spawn(async move {
            tokio::time::sleep(pool.inner.idle).await;
            let removed = {
                let mut entries = pool.inner.entries.lock().unwrap();
                let idle = entries.get(&key).is_some_and(|e| {
                    e.users == 0
                        && e.generation == generation
                        && std::ptr::eq(Arc::as_ptr(&e.cell), cell.as_ptr())
                });
                if idle { entries.remove(&key) } else { None }
            };
            // Dropped after the lock is released: a connection may hold a lease on its
            // jump host, and releasing that lease locks `entries` again.
            drop(removed);
        });
    }
}

/// A user counted by `acquire` that has no lease yet.
struct Pending<'a, K, C>
where
    K: Clone + Eq + Hash + Send + Sync + 'static,
    C: Connection,
{
    pool: &'a Pool<K, C>,
    key: Option<K>,
    cell: Cell<C>,
}

impl<K, C> Drop for Pending<'_, K, C>
where
    K: Clone + Eq + Hash + Send + Sync + 'static,
    C: Connection,
{
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            self.pool.release(&key, &self.cell);
        }
    }
}

/// A user's hold on a pooled connection; dropping it releases the hold.
pub struct Lease<K, C>
where
    K: Clone + Eq + Hash + Send + Sync + 'static,
    C: Connection,
{
    pool: Pool<K, C>,
    key: K,
    cell: Cell<C>,
    conn: Arc<C>,
}

impl<K, C> std::ops::Deref for Lease<K, C>
where
    K: Clone + Eq + Hash + Send + Sync + 'static,
    C: Connection,
{
    type Target = C;
    fn deref(&self) -> &C {
        &self.conn
    }
}

/// Another hold on the same connection (e.g. a host that tunnels through this one).
impl<K, C> Clone for Lease<K, C>
where
    K: Clone + Eq + Hash + Send + Sync + 'static,
    C: Connection,
{
    fn clone(&self) -> Self {
        if let Some(entry) = self
            .pool
            .inner
            .entries
            .lock()
            .unwrap()
            .get_mut(&self.key)
            .filter(|e| Arc::ptr_eq(&e.cell, &self.cell))
        {
            entry.users += 1;
        }
        Self {
            pool: self.pool.clone(),
            key: self.key.clone(),
            cell: self.cell.clone(),
            conn: self.conn.clone(),
        }
    }
}

impl<K, C> Drop for Lease<K, C>
where
    K: Clone + Eq + Hash + Send + Sync + 'static,
    C: Connection,
{
    fn drop(&mut self) {
        self.pool.release(&self.key, &self.cell);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct Fake {
        closed: Arc<AtomicBool>,
    }
    impl Connection for Fake {
        fn is_closed(&self) -> bool {
            self.closed.load(Ordering::SeqCst)
        }
    }

    fn pool() -> Pool<&'static str, Fake> {
        Pool::new(Duration::from_secs(60), tokio::runtime::Handle::current())
    }

    async fn connect_counting(
        count: &AtomicUsize,
        closed: &Arc<AtomicBool>,
    ) -> Result<Fake, String> {
        count.fetch_add(1, Ordering::SeqCst);
        tokio::task::yield_now().await;
        Ok(Fake {
            closed: closed.clone(),
        })
    }

    #[tokio::test]
    async fn concurrent_acquires_share_one_connect() {
        let pool = pool();
        let count = AtomicUsize::new(0);
        let closed = Arc::new(AtomicBool::new(false));
        let (a, b) = tokio::join!(
            pool.acquire("nas", || connect_counting(&count, &closed)),
            pool.acquire("nas", || connect_counting(&count, &closed)),
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert!(Arc::ptr_eq(&a.conn, &b.conn));
    }

    #[tokio::test]
    async fn dead_connection_is_replaced() {
        let pool = pool();
        let count = AtomicUsize::new(0);
        let closed = Arc::new(AtomicBool::new(false));
        let first = pool
            .acquire("nas", || connect_counting(&count, &closed))
            .await
            .unwrap();
        closed.store(true, Ordering::SeqCst);
        let fresh = Arc::new(AtomicBool::new(false));
        let second = pool
            .acquire("nas", || connect_counting(&count, &fresh))
            .await
            .unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 2);
        assert!(!second.is_closed());
        drop(first);
    }

    #[tokio::test]
    async fn failed_connect_releases_and_next_caller_retries() {
        let pool = pool();
        let err = pool
            .acquire("nas", || async { Err::<Fake, _>("refused".to_string()) })
            .await;
        assert!(err.is_err());
        let closed = Arc::new(AtomicBool::new(false));
        let count = AtomicUsize::new(0);
        assert!(
            pool.acquire("nas", || connect_counting(&count, &closed))
                .await
                .is_ok()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_acquire_gives_its_user_back() {
        let pool = pool();
        let slow = tokio::time::timeout(
            Duration::from_secs(1),
            pool.acquire("nas", || async {
                tokio::time::sleep(Duration::from_secs(10)).await;
                Err::<Fake, _>("never".to_string())
            }),
        );
        assert!(slow.await.is_err());
        let count = AtomicUsize::new(0);
        let closed = Arc::new(AtomicBool::new(false));
        drop(
            pool.acquire("nas", || connect_counting(&count, &closed))
                .await
                .unwrap(),
        );
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert!(pool.is_empty());
    }

    /// A connection that tunnels through another one in the same pool.
    struct Hop {
        _via: Option<Lease<&'static str, Hop>>,
    }
    impl Connection for Hop {
        fn is_closed(&self) -> bool {
            false
        }
    }

    #[tokio::test(start_paused = true)]
    async fn idle_close_of_a_tunnelled_connection_releases_its_jump_host() {
        let pool: Pool<&'static str, Hop> =
            Pool::new(Duration::from_secs(60), tokio::runtime::Handle::current());
        let jump = pool
            .acquire("jump", || async { Ok::<_, String>(Hop { _via: None }) })
            .await
            .unwrap();
        let via = jump.clone();
        let inner = pool
            .acquire("inner", || async move {
                Ok::<_, String>(Hop { _via: Some(via) })
            })
            .await
            .unwrap();
        drop(inner);
        drop(jump);
        // inner closes after 60 s and releases its hold on jump, which closes 60 s later.
        // Before the fix the first close deadlocked on the pool's own lock.
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert_eq!(pool.len(), 1);
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert!(pool.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn cloned_lease_keeps_the_connection_open() {
        let pool = pool();
        let count = AtomicUsize::new(0);
        let closed = Arc::new(AtomicBool::new(false));
        let lease = pool
            .acquire("jump", || connect_counting(&count, &closed))
            .await
            .unwrap();
        let held_by_child = lease.clone();
        drop(lease);
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert_eq!(pool.len(), 1);
        drop(held_by_child);
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert!(pool.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn idle_connection_closes_after_timeout_unless_reused() {
        let pool = pool();
        let count = AtomicUsize::new(0);
        let closed = Arc::new(AtomicBool::new(false));
        drop(
            pool.acquire("nas", || connect_counting(&count, &closed))
                .await
                .unwrap(),
        );
        tokio::time::sleep(Duration::from_secs(30)).await;
        // Reused within the idle window: no reconnect, and the old timer must not close it.
        let lease = pool
            .acquire("nas", || connect_counting(&count, &closed))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(90)).await;
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_eq!(pool.len(), 1);
        drop(lease);
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert!(pool.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn clear_forgets_every_connection_and_old_leases_do_not_count() {
        let pool = pool();
        let count = AtomicUsize::new(0);
        let closed = Arc::new(AtomicBool::new(false));
        let old = pool
            .acquire("nas", || connect_counting(&count, &closed))
            .await
            .unwrap();
        pool.clear();
        assert!(pool.is_empty());
        let new = pool
            .acquire("nas", || connect_counting(&count, &closed))
            .await
            .unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 2);
        assert!(!Arc::ptr_eq(&old.conn, &new.conn));
        let again = old.clone();
        drop(old);
        drop(again);
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert_eq!(pool.len(), 1, "the old leases released the new entry");
        drop(new);
        tokio::time::sleep(Duration::from_secs(61)).await;
        assert!(pool.is_empty());
    }
}
