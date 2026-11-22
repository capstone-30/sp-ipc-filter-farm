//! Channel lifecycle metadata and fcntl record locking shared by all IPC backends.

use std::io;
use std::os::fd::RawFd;
use std::time::Duration;

use crate::ipc::{IpcConfig, c_path, close_fd, pio_read, pio_write, stat_owned, unlink_path};
use crate::proto::{IPC_MAGIC, MAX_SLOTS};

pub const META_LOCK_SERVER: u32 = 0;
pub const META_DATA_OFF: libc::off_t = 16;
const META_USED_OFF: usize = 52;
pub const META_SIZE: usize = 64;

const _: () = assert!(META_DATA_OFF as usize > MAX_SLOTS);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Meta {
    pub magic: u32,
    pub ready: u32,
    pub size: u32,
    pub depth: u32,
    pub server_pid: i32,
    pub team: u32,
    pub payload_bytes: u32,
    pub slot_count: u32,
    pub warmup: u32,
    pub backend: [u8; 16],
    pub used: [u8; MAX_SLOTS],
}

impl Meta {
    pub fn backend_str(&self) -> &str {
        let end = self.backend.iter().position(|&b| b == 0).unwrap_or(16);
        std::str::from_utf8(&self.backend[..end]).unwrap_or("")
    }

    pub fn to_bytes(&self) -> [u8; META_SIZE] {
        let mut out = [0u8; META_SIZE];
        out[0..4].copy_from_slice(&self.magic.to_ne_bytes());
        out[4..8].copy_from_slice(&self.ready.to_ne_bytes());
        out[8..12].copy_from_slice(&self.size.to_ne_bytes());
        out[12..16].copy_from_slice(&self.depth.to_ne_bytes());
        out[16..20].copy_from_slice(&self.server_pid.to_ne_bytes());
        out[20..24].copy_from_slice(&self.team.to_ne_bytes());
        out[24..28].copy_from_slice(&self.payload_bytes.to_ne_bytes());
        out[28..32].copy_from_slice(&self.slot_count.to_ne_bytes());
        out[32..36].copy_from_slice(&self.warmup.to_ne_bytes());
        out[36..52].copy_from_slice(&self.backend);
        out[52..60].copy_from_slice(&self.used);
        out
    }

    pub fn from_bytes(raw: &[u8; META_SIZE]) -> Self {
        let u32_at = |o: usize| u32::from_ne_bytes(raw[o..o + 4].try_into().unwrap());
        let mut backend = [0u8; 16];
        backend.copy_from_slice(&raw[36..52]);
        let mut used = [0u8; MAX_SLOTS];
        used.copy_from_slice(&raw[52..60]);
        Self {
            magic: u32_at(0),
            ready: u32_at(4),
            size: u32_at(8),
            depth: u32_at(12),
            server_pid: i32::from_ne_bytes(raw[16..20].try_into().unwrap()),
            team: u32_at(20),
            payload_bytes: u32_at(24),
            slot_count: u32_at(28),
            warmup: u32_at(32),
            backend,
            used,
        }
    }
}

pub fn meta_path(key: &str) -> io::Result<String> {
    let path = format!("{key}.meta");
    if path.len() >= 1024 {
        return Err(io::Error::from_raw_os_error(libc::ENAMETOOLONG));
    }
    Ok(path)
}

pub fn open(key: &str) -> io::Result<RawFd> {
    let path = meta_path(key)?;
    let c = c_path(&path)?;
    // Keep a single fd per process: closing any duplicate fd drops all fcntl locks.
    let fd = unsafe {
        libc::open(
            c.as_ptr(),
            libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_NONBLOCK,
            0o600 as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    if let Err(e) = stat_owned(fd) {
        let _ = close_fd(fd);
        return Err(e);
    }
    Ok(fd)
}

pub fn remove(key: &str) -> io::Result<()> {
    let path = meta_path(key)?;
    unlink_path(&path)
}

fn flock(byte: u32) -> libc::flock {
    libc::flock {
        l_start: libc::off_t::from(byte),
        l_len: 1,
        l_pid: 0,
        l_type: libc::F_WRLCK as _,
        l_whence: libc::SEEK_SET as _,
    }
}

pub fn trylock(fd: RawFd, byte: u32) -> io::Result<()> {
    let fl = flock(byte);
    if unsafe { libc::fcntl(fd, libc::F_SETLK, &fl) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn owner(fd: RawFd, byte: u32) -> io::Result<libc::pid_t> {
    let mut fl = flock(byte);
    if unsafe { libc::fcntl(fd, libc::F_GETLK, &mut fl) } < 0 {
        return Err(io::Error::last_os_error());
    }
    if fl.l_type == libc::F_UNLCK as _ {
        Ok(0)
    } else {
        Ok(fl.l_pid)
    }
}

pub fn store(fd: RawFd, m: &Meta) -> io::Result<()> {
    let buf = m.to_bytes();
    pio_write(fd, &buf, META_DATA_OFF)
}

pub fn load(fd: RawFd) -> io::Result<Meta> {
    let mut buf = [0u8; META_SIZE];
    pio_read(fd, &mut buf, META_DATA_OFF)?;
    Ok(Meta::from_bytes(&buf))
}

pub fn wait_ready(fd: RawFd, timeout_ms: u32) -> io::Result<Meta> {
    let mut waited = 0u32;
    while waited < timeout_ms {
        if crate::is_stopped() {
            return Err(io::Error::from_raw_os_error(libc::ECANCELED));
        }
        if let Ok(m) = load(fd)
            && m.magic == IPC_MAGIC
            && m.ready == 1
        {
            let pid = owner(fd, META_LOCK_SERVER)?;
            if pid > 0 && pid == m.server_pid {
                return Ok(m);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
        waited += 20;
    }
    Err(io::Error::from_raw_os_error(libc::ETIMEDOUT))
}

fn used_offset(client_id: u32, slot_count: u32) -> io::Result<libc::off_t> {
    if client_id < 1 || client_id > slot_count {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    Ok(META_DATA_OFF + (META_USED_OFF as libc::off_t) + libc::off_t::from(client_id - 1))
}

pub fn claim_id(fd: RawFd, client_id: u32, slot_count: u32) -> io::Result<()> {
    let off = used_offset(client_id, slot_count)?;
    let mut used = [0u8; 1];
    pio_read(fd, &mut used, off)?;
    if used[0] != 0 {
        return Err(io::Error::from_raw_os_error(libc::EADDRINUSE));
    }
    used[0] = 1;
    pio_write(fd, &used, off)
}

pub fn retire_id(fd: RawFd, client_id: u32, slot_count: u32) -> io::Result<()> {
    let off = used_offset(client_id, slot_count)?;
    pio_write(fd, &[2u8], off)
}

pub fn id_retired(fd: RawFd, client_id: u32, slot_count: u32) -> io::Result<bool> {
    let off = used_offset(client_id, slot_count)?;
    let mut used = [0u8; 1];
    pio_read(fd, &mut used, off)?;
    Ok(used[0] == 2)
}

pub fn begin(fd: RawFd, id: u32, backend: &str, cfg: &IpcConfig) -> io::Result<Meta> {
    let bytes = backend.as_bytes();
    if bytes.len() >= 16 || !(1..=99).contains(&cfg.team) {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    if id == 0 {
        let mut m = Meta {
            magic: IPC_MAGIC,
            ready: 0,
            size: cfg.size,
            depth: cfg.depth,
            server_pid: unsafe { libc::getpid() },
            team: cfg.team,
            payload_bytes: cfg.payload_bytes,
            slot_count: cfg.slot_count,
            warmup: cfg.warmup,
            backend: [0u8; 16],
            used: [0u8; MAX_SLOTS],
        };
        m.backend[..bytes.len()].copy_from_slice(bytes);
        store(fd, &m)?;
        return Ok(m);
    }
    let m = wait_ready(fd, 5000)?;
    if m.backend_str() != backend
        || m.size != cfg.size
        || m.depth != cfg.depth
        || m.team != cfg.team
        || m.payload_bytes != cfg.payload_bytes
        || m.slot_count != cfg.slot_count
        || m.warmup != cfg.warmup
    {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let pid = owner(fd, META_LOCK_SERVER)?;
    if pid <= 0 || pid != m.server_pid {
        return Err(io::Error::from_raw_os_error(libc::ECONNRESET));
    }
    claim_id(fd, id, cfg.slot_count)?;
    Ok(m)
}
