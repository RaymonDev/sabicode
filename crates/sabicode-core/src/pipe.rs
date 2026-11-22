//! Non-blocking writes to a child process's stdin.
//!
//! A pipe holds only a few KB. When the process on the other end is busy (Node running extension code, a
//! language server indexing) a large message (`initialize` with every manifest, `didOpen` of a big file)
//! would block the writer until the child reads, and the writer is the UI thread. [`PipeWriter`] hands the
//! bytes to a dedicated thread instead; messages keep their order.

use std::io::Write;
use std::sync::mpsc::{Sender, channel};

#[derive(Clone)]
pub struct PipeWriter {
    tx: Sender<Vec<u8>>,
}

impl PipeWriter {
    /// Starts the writer thread for `out` (it ends when every `PipeWriter` clone is dropped or the pipe
    /// closes).
    pub fn new(mut out: impl Write + Send + 'static, name: &str) -> Self {
        let (tx, rx) = channel::<Vec<u8>>();
        let _ = std::thread::Builder::new().name(format!("{name}-writer")).spawn(move || {
            while let Ok(bytes) = rx.recv() {
                if out.write_all(&bytes).and_then(|()| out.flush()).is_err() {
                    break;
                }
            }
        });
        Self { tx }
    }

    /// Queues `bytes`; never blocks.
    pub fn write(&self, bytes: Vec<u8>) {
        let _ = self.tx.send(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    struct Shared(Arc<Mutex<Vec<u8>>>);
    impl Write for Shared {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn writes_in_order() {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let w = PipeWriter::new(Shared(Arc::clone(&buf)), "test");
        for i in 0..100u8 {
            w.write(vec![i]);
        }
        drop(w);
        for _ in 0..200 {
            if buf.lock().unwrap().len() == 100 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(*buf.lock().unwrap(), (0..100u8).collect::<Vec<_>>());
    }
}
