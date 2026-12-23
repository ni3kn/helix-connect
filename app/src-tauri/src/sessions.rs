use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::error::{ApiError, ApiResult};
use crate::state::lock;

pub type SessionId = u64;

pub struct Sessions<T> {
    next: AtomicU64,
    /// Bumped by `clear`; lets a slow open notice the frontend was reloaded meanwhile.
    epoch: AtomicU64,
    map: Mutex<HashMap<SessionId, Arc<Mutex<T>>>>,
}

impl<T> Default for Sessions<T> {
    fn default() -> Self {
        Self {
            next: AtomicU64::new(1),
            epoch: AtomicU64::new(0),
            map: Mutex::new(HashMap::new()),
        }
    }
}

impl<T> Sessions<T> {
    pub fn insert(&self, session: T) -> SessionId {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.map).insert(id, Arc::new(Mutex::new(session)));
        id
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// Inserts only if `clear` has not run since `epoch` was read. Otherwise hands the
    /// session back: nobody is left to use or close it.
    pub fn insert_if_current(&self, epoch: u64, session: T) -> Result<SessionId, T> {
        let mut map = lock(&self.map);
        if self.epoch() != epoch {
            return Err(session);
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        map.insert(id, Arc::new(Mutex::new(session)));
        Ok(id)
    }

    /// Runs `f` on one session. The map lock is held only for the lookup, so a slow
    /// session never blocks operations on other sessions.
    pub fn with<R>(&self, id: SessionId, f: impl FnOnce(&mut T) -> ApiResult<R>) -> ApiResult<R> {
        let entry = lock(&self.map).get(&id).cloned();
        match entry {
            Some(session) => f(&mut lock(&session)),
            None => Err(ApiError::new(
                "not_found",
                format!("Session {id} does not exist"),
            )),
        }
    }

    /// Removes a session. The session is dropped once the last `Arc` goes away
    /// (immediately, unless an operation is still running on it).
    pub fn remove(&self, id: SessionId) -> Option<Arc<Mutex<T>>> {
        lock(&self.map).remove(&id)
    }

    /// Removes every session and hands them back so the caller decides on which
    /// thread they are dropped (dropping a pty session can sleep).
    pub fn clear(&self) -> Vec<Arc<Mutex<T>>> {
        let mut map = lock(&self.map);
        self.epoch.fetch_add(1, Ordering::SeqCst);
        map.drain().map(|(_, s)| s).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_with_remove() {
        let sessions = Sessions::<String>::default();
        let a = sessions.insert("a".into());
        let b = sessions.insert("b".into());
        assert_ne!(a, b);
        sessions
            .with(a, |s| {
                s.push('!');
                Ok(())
            })
            .unwrap();
        assert_eq!(&*lock(&sessions.remove(a).unwrap()), "a!");
        assert_eq!(sessions.with(a, |_| Ok(())).unwrap_err().code, "not_found");
        assert!(sessions.remove(b).is_some());
    }

    #[test]
    fn insert_after_clear_is_refused() {
        let sessions = Sessions::<String>::default();
        let epoch = sessions.epoch();
        assert!(sessions.insert_if_current(epoch, "early".into()).is_ok());
        sessions.clear();
        assert_eq!(
            sessions.insert_if_current(epoch, "late".into()),
            Err("late".to_string())
        );
        assert!(
            sessions
                .insert_if_current(sessions.epoch(), "new".into())
                .is_ok()
        );
    }

    #[test]
    fn clear_removes_all_sessions() {
        let sessions = Sessions::<String>::default();
        let a = sessions.insert("a".into());
        let b = sessions.insert("b".into());
        assert_eq!(sessions.clear().len(), 2);
        assert_eq!(sessions.with(a, |_| Ok(())).unwrap_err().code, "not_found");
        assert_eq!(sessions.with(b, |_| Ok(())).unwrap_err().code, "not_found");
        assert!(sessions.clear().is_empty());
    }

    #[test]
    fn slow_session_does_not_block_others() {
        use std::sync::mpsc;
        use std::time::Duration;

        let sessions = Arc::new(Sessions::<u32>::default());
        let a = sessions.insert(1);
        let b = sessions.insert(2);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let s1 = Arc::clone(&sessions);
        let slow = std::thread::spawn(move || {
            s1.with(a, |_| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            })
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let (done_tx, done_rx) = mpsc::channel();
        let s2 = Arc::clone(&sessions);
        std::thread::spawn(move || {
            s2.with(b, |v| {
                *v += 1;
                Ok(())
            })
            .unwrap();
            s2.insert(3);
            assert!(s2.remove(b).is_some());
            done_tx.send(()).unwrap();
        });
        let finished = done_rx.recv_timeout(Duration::from_secs(5));
        release_tx.send(()).unwrap();
        slow.join().unwrap().unwrap();
        finished.expect("operations on session B were blocked by session A");
    }
}
