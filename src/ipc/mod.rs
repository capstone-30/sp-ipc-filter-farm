//! Local IPC backend dispatch (R7), configuration, and low-level POSIX utilities.

pub mod fifo;
pub mod meta;
pub mod owned;
pub mod pipe;
pub mod posix_shm;
pub mod shm_ring;
pub mod sysv_mq;
pub mod sysv_shm;

use std::ffi::CString;
use std::io;
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::proto::{APP_SLOTS, BASIC_SLOTS, IPC_MAGIC, MAX_PAYLOAD, MSG_HDR_SIZE, MsgHdr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendKind {
    Pipe,
    Fifo,
    SysvMq,
    SysvShm,
    PosixShm,
}

impl BackendKind {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "pipe" => Some(Self::Pipe),
            "fifo" => Some(Self::Fifo),
            "sysv_mq" => Some(Self::SysvMq),
            "sysv_shm" => Some(Self::SysvShm),
            "posix_shm" => Some(Self::PosixShm),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pipe => "pipe",
            Self::Fifo => "fifo",
            Self::SysvMq => "sysv_mq",
            Self::SysvShm => "sysv_shm",
            Self::PosixShm => "posix_shm",
        }
    }

    pub fn open_server(self, key: &str, cfg: &IpcConfig) -> io::Result<Channel> {
        match self {
            Self::Pipe => Ok(Channel::Pipe(pipe::PipeChannel::open_server(key, cfg)?)),
            Self::Fifo => Ok(Channel::Fifo(fifo::FifoChannel::open_server(key, cfg)?)),
            Self::SysvMq => Ok(Channel::SysvMq(Box::new(sysv_mq::MqChannel::open_server(
                key, cfg,
            )?))),
            Self::SysvShm => Ok(Channel::SysvShm(sysv_shm::SysvShmChannel::open_server(
                key, cfg,
            )?)),
            Self::PosixShm => Ok(Channel::PosixShm(posix_shm::PosixShmChannel::open_server(
                key, cfg,
            )?)),
        }
    }

    pub fn open_client(self, key: &str, id: u32, cfg: &IpcConfig) -> io::Result<Channel> {
        match self {
            Self::Pipe => Ok(Channel::Pipe(pipe::PipeChannel::open_client(key, id, cfg)?)),
            Self::Fifo => Ok(Channel::Fifo(fifo::FifoChannel::open_client(key, id, cfg)?)),
            Self::SysvMq => Ok(Channel::SysvMq(Box::new(sysv_mq::MqChannel::open_client(
                key, id, cfg,
            )?))),
            Self::SysvShm => Ok(Channel::SysvShm(sysv_shm::SysvShmChannel::open_client(
                key, id, cfg,
            )?)),
            Self::PosixShm => Ok(Channel::PosixShm(posix_shm::PosixShmChannel::open_client(
                key, id, cfg,
            )?)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IpcConfig {
    pub size: u32,
    pub depth: u32,
    pub team: u32,
    pub payload_bytes: u32,
    pub slot_count: u32,
    pub warmup: u32,
}

impl Default for IpcConfig {
    fn default() -> Self {
        Self {
            size: 512,
            depth: 1,
            team: 1,
            payload_bytes: 0,
            slot_count: APP_SLOTS,
            warmup: 0,
        }
    }
}

impl IpcConfig {
    pub fn is_valid(&self) -> bool {
        (1..=2048).contains(&self.size)
            && (1..=16).contains(&self.depth)
            && (1..=99).contains(&self.team)
            && self.payload_bytes <= 1_048_576
            && (self.slot_count == APP_SLOTS || self.slot_count == BASIC_SLOTS)
    }

    pub fn payload_size(&self) -> usize {
        if self.payload_bytes != 0 {
            self.payload_bytes as usize
        } else {
            (self.size as usize) * (self.size as usize) * 3
        }
    }
}

pub enum Channel {
    Pipe(pipe::PipeChannel),
    Fifo(fifo::FifoChannel),
    SysvMq(Box<sysv_mq::MqChannel>),
    SysvShm(sysv_shm::SysvShmChannel),
    PosixShm(posix_shm::PosixShmChannel),
}

impl Channel {
    pub fn send(&self, hdr: &MsgHdr, payload: &[u8]) -> io::Result<()> {
        if hdr.payload_len as usize > MAX_PAYLOAD || hdr.payload_len as usize != payload.len() {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        match self {
            Self::Pipe(c) => c.send(hdr, payload),
            Self::Fifo(c) => c.send(hdr, payload),
            Self::SysvMq(c) => c.send(hdr, payload),
            Self::SysvShm(c) => c.send(hdr, payload),
            Self::PosixShm(c) => c.send(hdr, payload),
        }
    }

    pub fn recv(&self, buf: &mut [u8]) -> io::Result<MsgHdr> {
        match self {
            Self::Pipe(c) => c.recv(buf),
            Self::Fifo(c) => c.recv(buf),
            Self::SysvMq(c) => c.recv(buf),
            Self::SysvShm(c) => c.recv(buf),
            Self::PosixShm(c) => c.recv(buf),
        }
    }

    pub fn destroy(&mut self) {
        match self {
            Self::Pipe(c) => c.destroy(),
            Self::Fifo(c) => c.destroy(),
            Self::SysvMq(c) => c.destroy(),
            Self::SysvShm(c) => c.destroy(),
            Self::PosixShm(c) => c.destroy(),
        }
    }
}

/// SysV IPC key 60xxy: xx = team (1..=99), y = purpose (0=MQ req, 1=MQ resp, 2=SHM, 3=SEM).
pub fn team_key(team: u32, purpose: u32) -> io::Result<libc::key_t> {
    if !(1..=99).contains(&team) || purpose > 3 {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    Ok((60_000 + 10 * team + purpose) as libc::key_t)
}

pub fn c_path(path: &str) -> io::Result<CString> {
    CString::new(path).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))
}

pub fn stat_owned(fd: RawFd) -> io::Result<libc::stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let euid = unsafe { libc::geteuid() };
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG || st.st_uid != euid || st.st_nlink != 1 {
        return Err(io::Error::from_raw_os_error(libc::EPERM));
    }
    Ok(st)
}

pub fn pio_read(fd: RawFd, buf: &mut [u8], offset: libc::off_t) -> io::Result<()> {
    let mut off = 0usize;
    while off < buf.len() {
        let n = unsafe {
            libc::pread(
                fd,
                buf.as_mut_ptr().add(off).cast(),
                buf.len() - off,
                offset + off as libc::off_t,
            )
        };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(e);
        }
        if n == 0 {
            return Err(io::Error::from_raw_os_error(libc::EIO));
        }
        off += n as usize;
    }
    Ok(())
}

pub fn pio_write(fd: RawFd, buf: &[u8], offset: libc::off_t) -> io::Result<()> {
    let mut off = 0usize;
    while off < buf.len() {
        let n = unsafe {
            libc::pwrite(
                fd,
                buf.as_ptr().add(off).cast(),
                buf.len() - off,
                offset + off as libc::off_t,
            )
        };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(e);
        }
        if n == 0 {
            return Err(io::Error::from_raw_os_error(libc::EIO));
        }
        off += n as usize;
    }
    Ok(())
}

pub fn unlink_path(path: &str) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn close_fd(fd: RawFd) -> io::Result<()> {
    if unsafe { libc::close(fd) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// 1ms retry yield with cancellation check before and after sleep.
pub fn nap() -> io::Result<()> {
    if crate::is_stopped() {
        return Err(io::Error::from_raw_os_error(libc::ECANCELED));
    }
    std::thread::sleep(Duration::from_millis(1));
    if crate::is_stopped() {
        return Err(io::Error::from_raw_os_error(libc::ECANCELED));
    }
    Ok(())
}

/// Non-blocking byte-stream message framer shared by pipe and FIFO backends.
pub(crate) struct StreamBuf {
    hdr_buf: [u8; MSG_HDR_SIZE],
    hdr_got: usize,
    hdr: MsgHdr,
    payload: Vec<u8>,
    pay_got: usize,
}

impl Default for StreamBuf {
    fn default() -> Self {
        Self {
            hdr_buf: [0u8; MSG_HDR_SIZE],
            hdr_got: 0,
            hdr: MsgHdr::default(),
            payload: Vec::new(),
            pay_got: 0,
        }
    }
}

impl StreamBuf {
    pub(crate) fn clear(&mut self) {
        self.hdr_got = 0;
        self.pay_got = 0;
        self.payload.clear();
    }

    pub(crate) fn in_progress(&self) -> bool {
        self.hdr_got > 0 || self.pay_got > 0
    }

    fn read_fill(fd: RawFd, buf: &mut [u8], got: &mut usize, eof_is_err: bool) -> io::Result<bool> {
        while *got < buf.len() {
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().add(*got).cast(), buf.len() - *got) };
            if n > 0 {
                *got += n as usize;
                continue;
            }
            if n == 0 {
                return if eof_is_err {
                    Err(io::Error::from_raw_os_error(libc::ECONNRESET))
                } else {
                    Ok(false)
                };
            }
            let e = io::Error::last_os_error();
            match e.raw_os_error() {
                Some(libc::EINTR) => continue,
                Some(libc::EAGAIN) => return Ok(false),
                _ => return Err(e),
            }
        }
        Ok(true)
    }

    pub(crate) fn read_msg(
        &mut self,
        fd: RawFd,
        want_id: u32,
        out: &mut [u8],
        eof_is_err: bool,
    ) -> io::Result<Option<MsgHdr>> {
        if self.hdr_got < MSG_HDR_SIZE {
            if !Self::read_fill(fd, &mut self.hdr_buf, &mut self.hdr_got, eof_is_err)? {
                return Ok(None);
            }
            self.hdr = MsgHdr::from_bytes(&self.hdr_buf);
            let len = self.hdr.payload_len as usize;
            if self.hdr.magic != IPC_MAGIC
                || self.hdr.client_id != want_id
                || len > out.len()
                || len > MAX_PAYLOAD
            {
                return Err(io::Error::from_raw_os_error(libc::EPROTO));
            }
            if len > 0 {
                self.payload.resize(len, 0);
            }
        }
        let len = self.hdr.payload_len as usize;
        if len > out.len() {
            return Err(io::Error::from_raw_os_error(libc::EPROTO));
        }
        if len > 0 && !Self::read_fill(fd, &mut self.payload[..len], &mut self.pay_got, eof_is_err)?
        {
            return Ok(None);
        }
        let hdr = self.hdr;
        if len > 0 {
            out[..len].copy_from_slice(&self.payload[..len]);
        }
        self.clear();
        Ok(Some(hdr))
    }
}

pub(crate) fn write_nonblock(
    fd: RawFd,
    dead: &AtomicBool,
    data: &[u8],
    mut peer_alive: impl FnMut() -> bool,
) -> io::Result<()> {
    let mut off = 0usize;
    while off < data.len() {
        if crate::is_stopped() {
            return Err(io::Error::from_raw_os_error(libc::ECANCELED));
        }
        if dead.load(Ordering::Acquire) {
            return Err(io::Error::from_raw_os_error(libc::EPIPE));
        }
        let n = unsafe { libc::write(fd, data.as_ptr().add(off).cast(), data.len() - off) };
        if n > 0 {
            off += n as usize;
            continue;
        }
        let e = io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::EAGAIN) => {}
            _ => return Err(e),
        }
        let mut pf = libc::pollfd {
            fd,
            events: libc::POLLOUT,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pf, 1, 100) };
        if crate::is_stopped() {
            return Err(io::Error::from_raw_os_error(libc::ECANCELED));
        }
        if rc < 0 {
            let pe = io::Error::last_os_error();
            if pe.raw_os_error() != Some(libc::EINTR) {
                return Err(pe);
            }
        } else if rc == 0 && !peer_alive() {
            return Err(io::Error::from_raw_os_error(libc::EPIPE));
        }
    }
    Ok(())
}
