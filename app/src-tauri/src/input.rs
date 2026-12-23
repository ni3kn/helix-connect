use std::io::Write;
use std::sync::mpsc::{self, Sender};

/// Queue in front of a blocking writer. Enqueueing never blocks; a dedicated thread
/// owns the writer and performs the (possibly blocking) writes in order. Dropping the
/// queue lets the thread exit once any in-progress write finishes or fails.
pub struct InputQueue {
    tx: Sender<Vec<u8>>,
}

impl InputQueue {
    pub fn spawn(mut writer: Box<dyn Write + Send>) -> Self {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            while let Ok(chunk) = rx.recv() {
                if writer
                    .write_all(&chunk)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        Self { tx }
    }

    /// Returns false when the writer thread is gone (session ended).
    pub fn enqueue(&self, data: Vec<u8>) -> bool {
        self.tx.send(data).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    /// Blocks inside `write` until released, like a pty whose buffer is full.
    struct StuckWriter {
        entered: Sender<()>,
        release: Receiver<()>,
        written: Arc<Mutex<Vec<u8>>>,
    }

    impl Write for StuckWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let _ = self.entered.send(());
            let _ = self.release.recv();
            self.written.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn enqueue_does_not_block_and_queue_can_be_dropped_while_write_is_stuck() {
        let (entered_tx, entered_rx) = channel();
        let (release_tx, release_rx) = channel::<()>();
        let written = Arc::new(Mutex::new(Vec::new()));
        let queue = InputQueue::spawn(Box::new(StuckWriter {
            entered: entered_tx,
            release: release_rx,
            written: Arc::clone(&written),
        }));

        let (done_tx, done_rx) = channel();
        std::thread::spawn(move || {
            assert!(queue.enqueue(b"first".to_vec()));
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            // The writer is now stuck inside write(); further input must still queue.
            for _ in 0..1000 {
                assert!(queue.enqueue(vec![b'x'; 1024]));
            }
            drop(queue); // session removal while the write is blocked
            done_tx.send(()).unwrap();
        });
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("enqueue or drop blocked on a stuck writer");

        // Unstick the writer: it finishes the write and drains what was queued.
        drop(release_tx);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while written.lock().unwrap().len() < 5 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(written.lock().unwrap().starts_with(b"first"));
    }
}
