//! Per-client named FIFO IPC backend with metadata lock-based liveness detection.

use std::io;
use std::os::fd::RawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ipc::{IpcConfig, StreamBuf, c_path, close_fd, meta, nap, unlink_path, write_nonblock};
use crate::proto::{MAX_PAYLOAD, MAX_SLOTS, MsgHdr};

const WAIT_MS: libc::c_int = 100;

struct RxState {
    rd: [RawFd; MAX_SLOTS],
    hold: [RawFd; MAX_SLOTS],
    part: [StreamBuf; MAX_SLOTS],
}

pub struct FifoChannel {
    server: bool,
    meta_fd: RawFd,
    nslots: usize,
    slots: u32,
    id: u32,
    key: String,
    dead: [AtomicBool; MAX_SLOTS],
    tx: Mutex<[RawFd; MAX_SLOTS]>,
    rx: Mutex<RxState>,
}

fn fifo_path(key: &str, dir: &str, id: u32) -> String {
    format!("{key}.{dir}.{id}")
}

fn open_fifo(path: &str, mode: libc::c_int) -> io::Result<RawFd> {
    let c = c_path(path)?;
    let fd = unsafe { libc::open(c.as_ptr(), mode | libc::O_NONBLOCK | libc::O_NOFOLLOW) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } < 0 {
        let e = io::Error::last_os_error();
        let _ = close_fd(fd);
        return Err(e);
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFIFO || st.st_uid != unsafe { libc::geteuid() } {
        let _ = close_fd(fd);
        return Err(io::Error::from_raw_os_error(libc::EPERM));
    }
    Ok(fd)
}

fn create_fifo(path: &str, created: &mut u32, bit: u32) -> io::Result<()> {
    let c = c_path(path)?;
    if unsafe { libc::mkfifo(c.as_ptr(), 0o600 as libc::mode_t) } == 0 {
        *created |= 1u32 << bit;
        return Ok(());
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() != Some(libc::EEXIST) {
        return Err(e);
    }
    let st = std::fs::symlink_metadata(path)?;
    if !st.file_type().is_fifo() || st.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::from_raw_os_error(libc::EPERM));
    }
    Ok(())
}

impl FifoChannel {
    pub fn open_server(key: &str, cfg: &IpcConfig) -> io::Result<Self> {
        Self::open(key, 0, cfg)
    }

    pub fn open_client(key: &str, id: u32, cfg: &IpcConfig) -> io::Result<Self> {
        if id == 0 {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        Self::open(key, id, cfg)
    }

    fn open(key: &str, id: u32, cfg: &IpcConfig) -> io::Result<Self> {
        if key.is_empty() || !cfg.is_valid() || id > cfg.slot_count {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        if key.len() >= 496 {
            return Err(io::Error::from_raw_os_error(libc::ENAMETOOLONG));
        }
        let server = id == 0;
        let nslots = if server { cfg.slot_count as usize } else { 1 };
        let mut created = 0u32;
        let mut own_meta = false;
        let mut ch = Self {
            server,
            meta_fd: -1,
            nslots,
            slots: cfg.slot_count,
            id,
            key: key.to_string(),
            dead: std::array::from_fn(|_| AtomicBool::new(false)),
            tx: Mutex::new([-1; MAX_SLOTS]),
            rx: Mutex::new(RxState {
                rd: [-1; MAX_SLOTS],
                hold: [-1; MAX_SLOTS],
                part: std::array::from_fn(|_| StreamBuf::default()),
            }),
        };

        let init = (|| -> io::Result<()> {
            ch.meta_fd = meta::open(key)?;
            if meta::trylock(ch.meta_fd, id).is_err() {
                return Err(io::Error::from_raw_os_error(libc::EADDRINUSE));
            }
            own_meta = server;
            let mut m = meta::begin(ch.meta_fd, id, "fifo", cfg)?;
            let rx = ch.rx.get_mut().unwrap();
            let wr = ch.tx.get_mut().unwrap();
            for slot in 1..=(nslots as u32) {
                let cid = if server { slot } else { id };
                let req = fifo_path(key, "req", cid);
                let resp = fifo_path(key, "resp", cid);
                if server {
                    let idx = (slot - 1) as usize;
                    create_fifo(&req, &mut created, (slot - 1) * 2)?;
                    create_fifo(&resp, &mut created, (slot - 1) * 2 + 1)?;
                    rx.rd[idx] = open_fifo(&req, libc::O_RDONLY)?;
                    rx.hold[idx] = open_fifo(&req, libc::O_WRONLY)?;
                } else {
                    rx.rd[0] = open_fifo(&resp, libc::O_RDONLY)?;
                    rx.hold[0] = open_fifo(&resp, libc::O_WRONLY)?;
                    wr[0] = open_fifo(&req, libc::O_WRONLY)?;
                }
            }
            if server {
                m.ready = 1;
                meta::store(ch.meta_fd, &m)?;
            }
            Ok(())
        })();

        if let Err(e) = init {
            for bit in 0..(cfg.slot_count * 2) {
                if (created & (1u32 << bit)) != 0 {
                    let dir = if bit % 2 == 1 { "resp" } else { "req" };
                    let _ = unlink_path(&fifo_path(&ch.key, dir, bit / 2 + 1));
                }
            }
            if own_meta {
                let _ = meta::remove(&ch.key);
            }
            return Err(e);
        }
        Ok(ch)
    }

    fn peer_alive(&self, idx: usize) -> bool {
        let byte = if self.server {
            (idx + 1) as u32
        } else {
            meta::META_LOCK_SERVER
        };
        meta::owner(self.meta_fd, byte).unwrap_or(0) != 0
    }

    fn retire(&self, rx: &mut RxState, idx: usize) {
        rx.part[idx].clear();
        if rx.rd[idx] >= 0 {
            let _ = close_fd(rx.rd[idx]);
            rx.rd[idx] = -1;
        }
        if rx.hold[idx] >= 0 {
            let _ = close_fd(rx.hold[idx]);
            rx.hold[idx] = -1;
        }
        self.dead[idx].store(true, Ordering::Release);
    }

    fn ensure_wr(&self, wr: &mut [RawFd; MAX_SLOTS], idx: usize) -> io::Result<()> {
        if wr[idx] >= 0 {
            return Ok(());
        }
        let path = fifo_path(&self.key, "resp", (idx + 1) as u32);
        loop {
            if crate::is_stopped() {
                return Err(io::Error::from_raw_os_error(libc::ECANCELED));
            }
            match open_fifo(&path, libc::O_WRONLY) {
                Ok(fd) => {
                    wr[idx] = fd;
                    return Ok(());
                }
                Err(e) if e.raw_os_error() == Some(libc::ENXIO) => {
                    if !self.peer_alive(idx) {
                        return Err(io::Error::from_raw_os_error(libc::EPIPE));
                    }
                    nap()?;
                }
                Err(e) => return Err(e),
            }
        }
    }

    pub fn send(&self, hdr: &MsgHdr, payload: &[u8]) -> io::Result<()> {
        if hdr.payload_len as usize > MAX_PAYLOAD
            || hdr.client_id < 1
            || hdr.client_id > self.slots
            || (!self.server && hdr.client_id != self.id)
        {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let idx = if self.server {
            (hdr.client_id - 1) as usize
        } else {
            0
        };
        if self.dead[idx].load(Ordering::Acquire) {
            return Err(io::Error::from_raw_os_error(libc::EPIPE));
        }
        let mut wr = self
            .tx
            .lock()
            .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
        self.ensure_wr(&mut wr, idx)?;
        let fd = wr[idx];
        let raw_hdr = hdr.to_bytes();
        write_nonblock(fd, &self.dead[idx], &raw_hdr, || self.peer_alive(idx))?;
        if !payload.is_empty() {
            write_nonblock(fd, &self.dead[idx], payload, || self.peer_alive(idx))?;
        }
        Ok(())
    }

    pub fn recv(&self, out: &mut [u8]) -> io::Result<MsgHdr> {
        let mut rx = self
            .rx
            .lock()
            .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
        loop {
            if crate::is_stopped() {
                return Err(io::Error::from_raw_os_error(libc::ECANCELED));
            }
            let mut pf = [libc::pollfd {
                fd: -1,
                events: 0,
                revents: 0,
            }; MAX_SLOTS];
            let mut map = [0usize; MAX_SLOTS];
            let mut n = 0usize;
            for i in 0..self.nslots {
                if rx.rd[i] >= 0 && !self.dead[i].load(Ordering::Acquire) {
                    pf[n] = libc::pollfd {
                        fd: rx.rd[i],
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    map[n] = i;
                    n += 1;
                }
            }
            if n == 0 {
                return Err(io::Error::from_raw_os_error(libc::ECONNRESET));
            }
            let r = unsafe { libc::poll(pf.as_mut_ptr(), n as libc::nfds_t, WAIT_MS) };
            if r < 0 {
                let e = io::Error::last_os_error();
                if e.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(e);
            }
            for k in 0..n {
                if (pf[k].revents & libc::POLLIN) == 0 {
                    continue;
                }
                let idx = map[k];
                let want = if self.server {
                    (idx + 1) as u32
                } else {
                    self.id
                };
                let fd = rx.rd[idx];
                match rx.part[idx].read_msg(fd, want, out, false) {
                    Ok(Some(hdr)) => return Ok(hdr),
                    Ok(None) => {}
                    Err(_) => self.retire(&mut rx, idx),
                }
            }
            if r == 0 {
                if !self.server {
                    if !self.peer_alive(0) {
                        return Err(io::Error::from_raw_os_error(libc::ECONNRESET));
                    }
                } else {
                    for i in 0..self.nslots {
                        if !self.dead[i].load(Ordering::Acquire)
                            && rx.part[i].in_progress()
                            && !self.peer_alive(i)
                        {
                            self.retire(&mut rx, i);
                        }
                    }
                }
            }
        }
    }

    pub fn destroy(&mut self) {
        if !self.server {
            return;
        }
        for id in 1..=self.slots {
            let _ = unlink_path(&fifo_path(&self.key, "req", id));
            let _ = unlink_path(&fifo_path(&self.key, "resp", id));
        }
        let _ = meta::remove(&self.key);
    }
}

impl Drop for FifoChannel {
    fn drop(&mut self) {
        if let Ok(rx) = self.rx.get_mut() {
            for i in 0..MAX_SLOTS {
                if rx.rd[i] >= 0 {
                    let _ = close_fd(rx.rd[i]);
                }
                if rx.hold[i] >= 0 {
                    let _ = close_fd(rx.hold[i]);
                }
            }
        }
        if let Ok(wr) = self.tx.get_mut() {
            for fd in wr.iter() {
                if *fd >= 0 {
                    let _ = close_fd(*fd);
                }
            }
        }
        if self.meta_fd >= 0 {
            let _ = close_fd(self.meta_fd);
        }
    }
}
