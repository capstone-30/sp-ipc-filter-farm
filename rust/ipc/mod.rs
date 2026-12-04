//! Only bridge.c enters this module. It keeps the channel live until scoped
//! threads join. The backend permits a concurrent sender and receiver.
use super::{apply, Filter};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

mod client;
mod server;

#[repr(C)]
#[derive(Clone, Copy)]
struct Config {
    size: u32,
    depth: u32,
    workers: u32,
    clients: u32,
    count: u32,
    id: u32,
    filter: u32,
    warmup: u32,
    meter: u32,
    quiet: u32,
}
impl Config {
    fn bytes(self) -> usize {
        self.size as usize * self.size as usize * 3
    }
    fn total(self) -> u32 {
        self.count + self.warmup
    }
}

const MAGIC: u32 = 0x49504331;
const REQ: u32 = 1;
const RESP: u32 = 2;
const ERR: u32 = 3;
const BYE: u32 = 4;
const SLOTS: usize = 4;
#[derive(Default, Clone, Copy)]
#[repr(C)]
struct Header {
    magic: u32,
    kind: u32,
    id: u32,
    seq: u32,
    filter: u32,
    width: u32,
    height: u32,
    channels: u32,
    len: u32,
    checksum: u32,
    sent: u64,
}
const _: () = assert!(size_of::<Header>() == 48 && size_of::<Config>() == 40);

unsafe extern "C" {
    fn farm_tick() -> i32;
    fn farm_stop();
    fn farm_acquire() -> i32;
    fn farm_release() -> i32;
    fn farm_start() -> i32;
    fn farm_end() -> i32;
    fn farm_now() -> u64;
    fn farm_send(h: *const Header, data: *const u8) -> i32;
    fn farm_recv(h: *mut Header, data: *mut u8, cap: usize) -> i32;
    fn fnv1a32(data: *const u8, len: usize) -> u32;
    fn farm_report(rtt: *mut u64, first: u64, last: u64, output: *const u8) -> i32;
}

type Status = Result<(), ()>;
fn ok(rc: i32) -> Status {
    if rc == 0 {
        Ok(())
    } else {
        Err(())
    }
}
fn checksum(data: &[u8]) -> u32 {
    // C reads exactly len bytes and retains no reference.
    unsafe { fnv1a32(data.as_ptr(), data.len()) }
}
impl Header {
    fn valid(&self, c: Config, kind: u32, data: &[u8]) -> bool {
        let sum = checksum(data);
        self.magic == MAGIC
            && self.kind == kind
            && (1..=4).contains(&self.id)
            && self.width == c.size
            && self.height == c.size
            && self.channels == 3
            && self.filter <= 2
            && self.len as usize == c.bytes()
            && self.checksum == sum
    }
    fn recv(data: &mut [u8]) -> Result<Self, ()> {
        let mut h = Self::default();
        // The buffer is exclusively borrowed and bounded by cap during recv.
        ok(unsafe { farm_recv(&mut h, data.as_mut_ptr(), data.len()) })?;
        if h.len as usize > data.len() || !(1..=4).contains(&h.id) {
            return Err(());
        }
        Ok(h)
    }
    fn send(&self, data: &[u8], allow_closed: bool) -> Status {
        if self.len as usize != data.len() {
            return Err(());
        }
        // The synchronous backend copies the payload before returning.
        match unsafe { farm_send(self, data.as_ptr()) } {
            0 => Ok(()),
            1 if allow_closed => Ok(()),
            _ => Err(()),
        }
    }
}

// All wait loops poll cancellation. farm_stop also wakes the backend's retry loops.
const POLL: Duration = Duration::from_millis(100);
#[derive(Default)]
struct Control {
    stopped: AtomicBool,
    failed: AtomicBool,
}
impl Control {
    fn running(&self) -> bool {
        !self.stopped.load(Ordering::Acquire)
    }
    fn stop(&self, failed: bool) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        self.failed.store(failed, Ordering::Release);
        unsafe {
            farm_stop();
        }
    }
    fn monitor(&self) {
        while self.running() {
            let signal = unsafe { farm_tick() };
            if signal != 0 {
                self.stop(signal < 0);
            }
        }
    }
    fn spawn<'s, 'e: 's>(
        &'s self,
        scope: &'s thread::Scope<'s, 'e>,
        task: impl FnOnce() -> Status + Send + 's,
    ) {
        if self.running()
            && thread::Builder::new()
                .spawn_scoped(scope, move || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
                    if !matches!(result, Ok(Ok(()))) {
                        self.stop(true);
                    }
                })
                .is_err()
        {
            self.stop(true);
        }
    }
}

// SAFETY: bridge.c passes validated options and owns the RGB input throughout
// this call. Only a client gets a non-null pointer. The server never reads it.
#[no_mangle]
unsafe extern "C" fn run_application(c: Config, input: *const u8) -> i32 {
    let ctl = Control::default();
    if c.id == 0 {
        server::run(c, &ctl);
    } else {
        let src = unsafe { std::slice::from_raw_parts(input, c.bytes()) };
        if client::run(c, &ctl, src).is_err() {
            return 1;
        }
    }
    ctl.failed.load(Ordering::Acquire) as i32
}
