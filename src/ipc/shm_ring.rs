//! Shared memory ring buffer logic common to SysV SHM and POSIX SHM backends.

use std::io;
use std::os::fd::RawFd;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ipc::{IpcConfig, meta, nap};
use crate::metrics::now_ns;
use crate::proto::{IPC_MAGIC, MAX_PAYLOAD, MAX_SLOTS, MSG_BYE, MSG_HDR_SIZE, MsgHdr};

pub const SEM_REQ_EMPTY: usize = 0;
pub const SEM_REQ_FULL: usize = 1;
pub const SEM_RESP_EMPTY: usize = 2;
pub const SEM_RESP_FULL: usize = 3;
pub const SEM_PER_SLOT: usize = 4;

pub const SHM_HDR_SIZE: usize = 24;
const _: () = assert!(SHM_HDR_SIZE.is_multiple_of(align_of::<MsgHdr>()));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShmHdr {
    pub magic: u32,
    pub slot_count: u32,
    pub depth: u32,
    pub reserved: u32,
    pub slot_bytes: u64,
}

impl ShmHdr {
    pub fn to_bytes(self) -> [u8; SHM_HDR_SIZE] {
        let mut out = [0u8; SHM_HDR_SIZE];
        out[0..4].copy_from_slice(&self.magic.to_ne_bytes());
        out[4..8].copy_from_slice(&self.slot_count.to_ne_bytes());
        out[8..12].copy_from_slice(&self.depth.to_ne_bytes());
        out[12..16].copy_from_slice(&self.reserved.to_ne_bytes());
        out[16..24].copy_from_slice(&self.slot_bytes.to_ne_bytes());
        out
    }
}

pub fn align_up(v: usize, align: usize) -> usize {
    (v + align - 1) & !(align - 1)
}

struct RxState {
    next: u32,
    head: [u64; MAX_SLOTS],
}

pub struct ShmRing {
    pub server: bool,
    pub meta_fd: RawFd,
    pub timed: bool,
    pub id: u32,
    pub slots: u32,
    pub depth: u32,
    pub server_pid: libc::pid_t,
    pub payload: usize,
    pub stride: usize,
    pub bytes: usize,
    pub offset: usize,
    pub mem: *mut u8,
    dead: [AtomicBool; MAX_SLOTS],
    tx: Mutex<[u64; MAX_SLOTS]>,
    rx: Mutex<RxState>,
}

// SAFETY: `mem` points to process-mapped shared memory live until channel Drop.
// Outgoing ring slots are exclusively touched under `tx`, incoming under `rx`,
// synchronized with the peer via IPC semaphores.
unsafe impl Send for ShmRing {}
unsafe impl Sync for ShmRing {}

impl ShmRing {
    pub fn new(id: u32, cfg: &IpcConfig, header_bytes: usize, timed: bool) -> io::Result<Self> {
        if !cfg.is_valid() || id > cfg.slot_count {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let payload = cfg.payload_size();
        if payload > MAX_PAYLOAD {
            return Err(io::Error::from_raw_os_error(libc::EOVERFLOW));
        }
        let stride = align_up(MSG_HDR_SIZE + payload, align_of::<MsgHdr>());
        let ring_slots = 2usize
            .checked_mul(cfg.slot_count as usize)
            .and_then(|n| n.checked_mul(cfg.depth as usize))
            .and_then(|n| n.checked_mul(stride))
            .and_then(|n| n.checked_add(header_bytes))
            .ok_or_else(|| io::Error::from_raw_os_error(libc::EOVERFLOW))?;
        Ok(Self {
            server: id == 0,
            meta_fd: -1,
            timed,
            id,
            slots: cfg.slot_count,
            depth: cfg.depth,
            server_pid: 0,
            payload,
            stride,
            bytes: ring_slots,
            offset: header_bytes,
            mem: std::ptr::null_mut(),
            dead: std::array::from_fn(|_| AtomicBool::new(false)),
            tx: Mutex::new([0; MAX_SLOTS]),
            rx: Mutex::new(RxState {
                next: 0,
                head: [0; MAX_SLOTS],
            }),
        })
    }

    pub(crate) fn init_or_verify_hdr(&self, cfg: &IpcConfig) -> io::Result<()> {
        let expected = ShmHdr {
            magic: IPC_MAGIC,
            slot_count: cfg.slot_count,
            depth: cfg.depth,
            reserved: 0,
            slot_bytes: self.payload as u64,
        }
        .to_bytes();
        if self.server {
            unsafe {
                std::ptr::copy_nonoverlapping(expected.as_ptr(), self.mem, SHM_HDR_SIZE);
            }
            return Ok(());
        }
        let mut got = [0u8; SHM_HDR_SIZE];
        unsafe {
            std::ptr::copy_nonoverlapping(self.mem, got.as_mut_ptr(), SHM_HDR_SIZE);
        }
        if got != expected {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        Ok(())
    }

    fn slot_ptr(&self, id: u32, response: bool, index: u64) -> *mut u8 {
        let dir = usize::from(response);
        let pos = (dir * (self.slots as usize) + (id - 1) as usize) * (self.depth as usize)
            + (index % u64::from(self.depth)) as usize;
        unsafe { self.mem.add(self.offset + pos * self.stride) }
    }

    fn step_checked<F>(&self, id: u32, which: usize, change: i16, step: &F) -> io::Result<()>
    where
        F: Fn(u32, usize, i16) -> io::Result<()>,
    {
        if change < 0 && crate::is_stopped() {
            return Err(io::Error::from_raw_os_error(libc::ECANCELED));
        }
        step(id, which, change)?;
        if change < 0 && crate::is_stopped() {
            step(id, which, 1)?;
            return Err(io::Error::from_raw_os_error(libc::ECANCELED));
        }
        Ok(())
    }

    fn check_peer(&self, id: u32) -> io::Result<()> {
        let dead_err = || {
            io::Error::from_raw_os_error(if self.server {
                libc::EPIPE
            } else {
                libc::ECONNRESET
            })
        };
        if self.dead[(id - 1) as usize].load(Ordering::Acquire) {
            return Err(dead_err());
        }
        let lock_byte = if self.server {
            id
        } else {
            meta::META_LOCK_SERVER
        };
        let pid = meta::owner(self.meta_fd, lock_byte)?;
        let retired = meta::id_retired(self.meta_fd, id, self.slots)?;
        if pid == 0 || (!self.server && pid != self.server_pid) || retired {
            if self.server {
                meta::retire_id(self.meta_fd, id, self.slots)?;
            }
            self.dead[(id - 1) as usize].store(true, Ordering::Release);
            return Err(dead_err());
        }
        Ok(())
    }

    pub fn send<F>(&self, hdr: &MsgHdr, payload: &[u8], step: F) -> io::Result<()>
    where
        F: Fn(u32, usize, i16) -> io::Result<()>,
    {
        if hdr.client_id == 0
            || hdr.client_id > self.slots
            || hdr.payload_len as usize > self.payload
            || hdr.payload_len as usize > MAX_PAYLOAD
            || (!self.server && hdr.client_id != self.id)
        {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let mut tails = self
            .tx
            .lock()
            .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
        let id = hdr.client_id;
        let empty = if self.server {
            SEM_RESP_EMPTY
        } else {
            SEM_REQ_EMPTY
        };
        let full = empty + 1;
        let mut checked = 0u64;
        loop {
            if crate::is_stopped() {
                return Err(io::Error::from_raw_os_error(libc::ECANCELED));
            }
            let now = now_ns()?;
            if checked == 0 || now.saturating_sub(checked) >= 100_000_000 {
                self.check_peer(id)?;
                checked = now;
            }
            match self.step_checked(id, empty, -1, &step) {
                Ok(()) => {
                    let idx = tails[(id - 1) as usize];
                    tails[(id - 1) as usize] = idx + 1;
                    let p = self.slot_ptr(id, self.server, idx);
                    let raw = hdr.to_bytes();
                    unsafe {
                        std::ptr::copy_nonoverlapping(raw.as_ptr(), p, MSG_HDR_SIZE);
                        if !payload.is_empty() {
                            std::ptr::copy_nonoverlapping(
                                payload.as_ptr(),
                                p.add(MSG_HDR_SIZE),
                                payload.len(),
                            );
                        }
                    }
                    return self.step_checked(id, full, 1, &step);
                }
                Err(e)
                    if matches!(
                        e.raw_os_error(),
                        Some(libc::EAGAIN) | Some(libc::EINTR) | Some(libc::ETIMEDOUT)
                    ) =>
                {
                    if !self.timed {
                        nap()?;
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }

    pub fn recv<F>(&self, out: &mut [u8], step: F) -> io::Result<MsgHdr>
    where
        F: Fn(u32, usize, i16) -> io::Result<()>,
    {
        let mut rx = self
            .rx
            .lock()
            .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
        let mut checked = 0u64;
        loop {
            if crate::is_stopped() {
                return Err(io::Error::from_raw_os_error(libc::ECANCELED));
            }
            let now = now_ns()?;
            if checked == 0 || now.saturating_sub(checked) >= 100_000_000 {
                if !self.server {
                    self.check_peer(self.id)?;
                } else {
                    let m = meta::load(self.meta_fd)?;
                    for id in 1..=self.slots {
                        if m.used[(id - 1) as usize] != 0
                            && let Err(e) = self.check_peer(id)
                            && e.raw_os_error() != Some(libc::EPIPE)
                        {
                            return Err(e);
                        }
                    }
                }
                checked = now;
            }
            let attempts = if self.server { self.slots } else { 1 };
            for _ in 0..attempts {
                let id = if self.server {
                    let cur = rx.next;
                    rx.next = cur.wrapping_add(1);
                    (cur % self.slots) + 1
                } else {
                    self.id
                };
                if !self.server && self.dead[(id - 1) as usize].load(Ordering::Acquire) {
                    return Err(io::Error::from_raw_os_error(libc::ECONNRESET));
                }
                let full = if self.server {
                    SEM_REQ_FULL
                } else {
                    SEM_RESP_FULL
                };
                match self.step_checked(id, full, -1, &step) {
                    Ok(()) => {}
                    Err(e)
                        if matches!(
                            e.raw_os_error(),
                            Some(libc::EAGAIN) | Some(libc::EINTR) | Some(libc::ETIMEDOUT)
                        ) =>
                    {
                        continue;
                    }
                    Err(e) => return Err(e),
                }
                let idx = rx.head[(id - 1) as usize];
                rx.head[(id - 1) as usize] = idx + 1;
                let p = self.slot_ptr(id, !self.server, idx);
                let mut raw = [0u8; MSG_HDR_SIZE];
                unsafe { std::ptr::copy_nonoverlapping(p, raw.as_mut_ptr(), MSG_HDR_SIZE) };
                let hdr = MsgHdr::from_bytes(&raw);
                let mut valid = hdr.magic == IPC_MAGIC
                    && hdr.client_id == id
                    && hdr.payload_len as usize <= self.payload
                    && hdr.payload_len as usize <= MAX_PAYLOAD
                    && hdr.payload_len as usize <= out.len();
                let is_bye = hdr.msg_type == MSG_BYE && hdr.payload_len == 0;
                if self.dead[(id - 1) as usize].load(Ordering::Acquire) && !is_bye {
                    valid = false;
                }
                if valid && hdr.payload_len > 0 {
                    let len = hdr.payload_len as usize;
                    unsafe {
                        std::ptr::copy_nonoverlapping(p.add(MSG_HDR_SIZE), out.as_mut_ptr(), len);
                    }
                }
                self.step_checked(id, full - 1, 1, &step)?;
                if !valid || is_bye {
                    self.dead[(id - 1) as usize].store(true, Ordering::Release);
                    if self.server {
                        meta::retire_id(self.meta_fd, id, self.slots)?;
                    }
                }
                if valid {
                    return Ok(hdr);
                }
                if !self.server {
                    return Err(io::Error::from_raw_os_error(libc::EPROTO));
                }
            }
            if self.server || !self.timed {
                nap()?;
            }
        }
    }
}
