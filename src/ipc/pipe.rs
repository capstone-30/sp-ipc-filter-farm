//! Inherited anonymous pipe IPC backend (fds created by `pipe-run`).

use std::io;
use std::os::fd::RawFd;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ipc::{IpcConfig, StreamBuf, close_fd, meta, write_nonblock};
use crate::proto::{MAX_PAYLOAD, MAX_SLOTS, MsgHdr};

struct RxState {
    next: usize,
    part: [StreamBuf; MAX_SLOTS],
}

pub struct PipeChannel {
    server: bool,
    meta_fd: RawFd,
    id: u32,
    slots: usize,
    key: String,
    rd: [RawFd; MAX_SLOTS],
    wr: [RawFd; MAX_SLOTS],
    dead: [AtomicBool; MAX_SLOTS],
    tx: Mutex<()>,
    rx: Mutex<RxState>,
}

fn parse_inherited_fd(s: &str) -> io::Result<RawFd> {
    let n: i64 = s
        .parse()
        .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
    if n < -1 || n > i64::from(i32::MAX) {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    if n == -1 {
        return Ok(-1);
    }
    let fd = n as RawFd;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } < 0 {
        return Err(io::Error::last_os_error());
    }
    if (st.st_mode & libc::S_IFMT) != libc::S_IFIFO {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(fd)
}

impl PipeChannel {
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
        let env = std::env::var("IPCFF_PIPE_FDS")
            .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
        if !cfg.is_valid() || id > cfg.slot_count {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        if key.len() >= 496 {
            return Err(io::Error::from_raw_os_error(libc::ENAMETOOLONG));
        }
        let slots = cfg.slot_count as usize;
        let mut ch = Self {
            server: id == 0,
            meta_fd: -1,
            id,
            slots,
            key: key.to_string(),
            rd: [-1; MAX_SLOTS],
            wr: [-1; MAX_SLOTS],
            dead: std::array::from_fn(|_| AtomicBool::new(false)),
            tx: Mutex::new(()),
            rx: Mutex::new(RxState {
                next: 0,
                part: std::array::from_fn(|_| StreamBuf::default()),
            }),
        };

        let mut rest = env.as_str();
        for i in 0..slots {
            let (pair, tail) = rest
                .split_once(',')
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            rest = tail;
            let (rd_s, wr_s) = pair
                .split_once(':')
                .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
            ch.rd[i] = parse_inherited_fd(rd_s)?;
            ch.wr[i] = parse_inherited_fd(wr_s)?;
            if (ch.rd[i] < 0) != (ch.wr[i] < 0)
                || (id != 0 && i != (id - 1) as usize && ch.rd[i] >= 0)
            {
                return Err(io::Error::from_raw_os_error(libc::EINVAL));
            }
        }
        if !rest.is_empty() || (id != 0 && ch.rd[(id - 1) as usize] < 0) {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }

        ch.meta_fd = meta::open(key)?;
        meta::trylock(ch.meta_fd, id)?;
        let mut m = meta::begin(ch.meta_fd, id, "pipe", cfg)?;
        if id == 0 {
            m.ready = 1;
            meta::store(ch.meta_fd, &m)?;
        }
        Ok(ch)
    }

    pub fn send(&self, hdr: &MsgHdr, payload: &[u8]) -> io::Result<()> {
        if hdr.client_id < 1
            || hdr.client_id as usize > self.slots
            || hdr.payload_len as usize > MAX_PAYLOAD
            || (!self.server && hdr.client_id != self.id)
        {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let i = (hdr.client_id - 1) as usize;
        if self.wr[i] < 0 {
            return Err(io::Error::from_raw_os_error(libc::EPIPE));
        }
        let _guard = self
            .tx
            .lock()
            .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
        let raw_hdr = hdr.to_bytes();
        write_nonblock(self.wr[i], &self.dead[i], &raw_hdr, || true)?;
        if !payload.is_empty() {
            write_nonblock(self.wr[i], &self.dead[i], payload, || true)?;
        }
        Ok(())
    }

    pub fn recv(&self, out: &mut [u8]) -> io::Result<MsgHdr> {
        let mut rx = self
            .rx
            .lock()
            .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
        while !crate::is_stopped() {
            let mut pf = [libc::pollfd {
                fd: -1,
                events: 0,
                revents: 0,
            }; MAX_SLOTS];
            let mut map = [0usize; MAX_SLOTS];
            let mut n = 0usize;
            for k in 0..self.slots {
                let i = (rx.next + k) % self.slots;
                if self.rd[i] >= 0 && !self.dead[i].load(Ordering::Acquire) {
                    pf[n] = libc::pollfd {
                        fd: self.rd[i],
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
            let rc = unsafe { libc::poll(pf.as_mut_ptr(), n as libc::nfds_t, 100) };
            if rc < 0 {
                let e = io::Error::last_os_error();
                if e.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(e);
            }
            for k in 0..n {
                if pf[k].revents == 0 {
                    continue;
                }
                let i = map[k];
                match rx.part[i].read_msg(self.rd[i], (i + 1) as u32, out, true) {
                    Ok(Some(hdr)) => {
                        rx.next = (i + 1) % self.slots;
                        return Ok(hdr);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        self.dead[i].store(true, Ordering::Release);
                        rx.part[i].clear();
                        if !self.server {
                            return Err(e);
                        }
                        meta::retire_id(self.meta_fd, (i + 1) as u32, self.slots as u32)?;
                    }
                }
            }
        }
        Err(io::Error::from_raw_os_error(libc::ECANCELED))
    }

    pub fn destroy(&mut self) {
        if self.server {
            let _ = meta::remove(&self.key);
        }
    }
}

impl Drop for PipeChannel {
    fn drop(&mut self) {
        for i in 0..MAX_SLOTS {
            if self.rd[i] >= 0 {
                let _ = close_fd(self.rd[i]);
            }
            if self.wr[i] >= 0 {
                let _ = close_fd(self.wr[i]);
            }
        }
        if self.meta_fd >= 0 {
            let _ = close_fd(self.meta_fd);
        }
    }
}
