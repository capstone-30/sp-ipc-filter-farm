pub mod app;
pub mod bqueue;
pub mod filter;
pub mod ipc;
pub mod metrics;
pub mod options;
pub mod pipe_run;
pub mod ppm;
pub mod proto;
pub mod tools;

use std::sync::atomic::{AtomicBool, Ordering};

static STOP: AtomicBool = AtomicBool::new(false);

pub fn is_stopped() -> bool {
    STOP.load(Ordering::Acquire)
}

pub fn request_stop() {
    STOP.store(true, Ordering::Release);
}

pub fn reset_stop() {
    STOP.store(false, Ordering::Release);
}
