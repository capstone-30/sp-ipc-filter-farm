//! Bounded thread-safe queue and counting permit pool with cancellation.

use std::collections::VecDeque;
use std::io;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

const WAIT_SLICE: Duration = Duration::from_millis(100);

struct QueueInner<T> {
    buf: VecDeque<T>,
    closed: bool,
}

pub struct BoundedQueue<T> {
    cap: usize,
    inner: Mutex<QueueInner<T>>,
    not_empty: Condvar,
    not_full: Condvar,
}

impl<T> BoundedQueue<T> {
    pub fn new(cap: usize) -> io::Result<Self> {
        if cap == 0 {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        Ok(Self {
            cap,
            inner: Mutex::new(QueueInner {
                buf: VecDeque::with_capacity(cap),
                closed: false,
            }),
            not_empty: Condvar::new(),
            not_full: Condvar::new(),
        })
    }

    pub fn push(&self, item: T) -> io::Result<()> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
        while g.buf.len() == self.cap && !g.closed {
            g = self
                .not_full
                .wait(g)
                .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
        }
        if g.closed {
            return Err(io::Error::from_raw_os_error(libc::ECANCELED));
        }
        g.buf.push_back(item);
        self.not_empty.notify_one();
        Ok(())
    }

    pub fn pop(&self) -> io::Result<T> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
        while g.buf.is_empty() && !g.closed {
            g = self
                .not_empty
                .wait(g)
                .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
        }
        if let Some(item) = g.buf.pop_front() {
            self.not_full.notify_one();
            Ok(item)
        } else {
            Err(io::Error::from_raw_os_error(libc::ECANCELED))
        }
    }

    pub fn close(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.closed = true;
            self.not_empty.notify_all();
            self.not_full.notify_all();
        }
    }
}

/// Counting semaphore with finite-wait cancellation (replaces unnamed sem_t).
pub struct PermitPool {
    permits: Mutex<usize>,
    avail: Condvar,
}

impl PermitPool {
    pub fn new(initial: usize) -> Self {
        Self {
            permits: Mutex::new(initial),
            avail: Condvar::new(),
        }
    }

    pub fn acquire(&self, is_stopped: impl Fn() -> bool) -> io::Result<()> {
        let mut g = self
            .permits
            .lock()
            .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
        loop {
            if is_stopped() {
                return Err(io::Error::from_raw_os_error(libc::ECANCELED));
            }
            if *g > 0 {
                *g -= 1;
                return Ok(());
            }
            let (guard, _) = self
                .avail
                .wait_timeout(g, WAIT_SLICE)
                .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
            g = guard;
        }
    }

    pub fn release(&self) {
        if let Ok(mut g) = self.permits.lock() {
            *g += 1;
            self.avail.notify_one();
        }
    }

    pub fn wake_all(&self) {
        if let Ok(_g) = self.permits.lock() {
            self.avail.notify_all();
        }
    }
}
