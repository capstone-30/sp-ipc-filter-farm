//! Ownership records for SysV MQ/SHM/SEM and POSIX SHM cleanup safety.

use std::io;
use std::os::fd::RawFd;

use crate::ipc::{c_path, close_fd, meta, pio_read, pio_write, stat_owned, unlink_path};
use crate::proto::IPC_MAGIC;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SysvKind {
    Mq,
    Shm,
}

pub const SYSV_RECORD_SIZE: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SysvRecord {
    pub magic: u32,
    pub ids: [i32; 2],
    pub key_owned: i32,
    pub keys: [libc::key_t; 2],
}

impl SysvRecord {
    pub fn new(keys: [libc::key_t; 2]) -> Self {
        Self {
            magic: IPC_MAGIC,
            ids: [-1, -1],
            key_owned: 0,
            keys,
        }
    }

    fn to_bytes(self) -> [u8; SYSV_RECORD_SIZE] {
        let mut out = [0u8; SYSV_RECORD_SIZE];
        out[0..4].copy_from_slice(&self.magic.to_ne_bytes());
        out[4..8].copy_from_slice(&self.ids[0].to_ne_bytes());
        out[8..12].copy_from_slice(&self.ids[1].to_ne_bytes());
        out[12..16].copy_from_slice(&self.key_owned.to_ne_bytes());
        out[16..20].copy_from_slice(&self.keys[0].to_ne_bytes());
        out[20..24].copy_from_slice(&self.keys[1].to_ne_bytes());
        out
    }

    fn from_bytes(raw: &[u8; SYSV_RECORD_SIZE]) -> Self {
        let i32_at = |o: usize| i32::from_ne_bytes(raw[o..o + 4].try_into().unwrap());
        Self {
            magic: u32::from_ne_bytes(raw[0..4].try_into().unwrap()),
            ids: [i32_at(4), i32_at(8)],
            key_owned: i32_at(12),
            keys: [i32_at(16) as libc::key_t, i32_at(20) as libc::key_t],
        }
    }
}

pub fn sysv_read(fd: RawFd) -> io::Result<Option<SysvRecord>> {
    let st = stat_owned(fd)?;
    if st.st_size == 0 {
        return Ok(None);
    }
    if st.st_size as usize != SYSV_RECORD_SIZE {
        return Err(io::Error::from_raw_os_error(libc::EPROTO));
    }
    let mut raw = [0u8; SYSV_RECORD_SIZE];
    pio_read(fd, &mut raw, 0)?;
    let r = SysvRecord::from_bytes(&raw);
    if r.magic != IPC_MAGIC
        || r.ids[0] < -1
        || r.ids[1] < -1
        || (r.key_owned != 0 && r.key_owned != 1)
    {
        return Err(io::Error::from_raw_os_error(libc::EPROTO));
    }
    Ok(Some(r))
}

pub fn sysv_write(fd: RawFd, r: &SysvRecord) -> io::Result<()> {
    pio_write(fd, &r.to_bytes(), 0)
}

#[repr(C)]
#[allow(dead_code)]
pub union SemUn {
    pub val: libc::c_int,
    pub buf: *mut libc::semid_ds,
    pub array: *mut libc::c_ushort,
}

fn verify_sysv_id(got: i32, expected: i32) -> io::Result<bool> {
    if got < 0 {
        let e = io::Error::last_os_error();
        return if e.raw_os_error() == Some(libc::ENOENT) {
            Ok(false)
        } else {
            Err(e)
        };
    }
    if got != expected {
        return Err(io::Error::from_raw_os_error(libc::EEXIST));
    }
    Ok(true)
}

fn check_rmid(rc: i32) -> io::Result<()> {
    if rc < 0 {
        let e = io::Error::last_os_error();
        if !matches!(e.raw_os_error(), Some(libc::EINVAL) | Some(libc::EIDRM)) {
            return Err(e);
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn mq_verify_owner(key: libc::key_t, expected_id: i32) -> io::Result<bool> {
    if !verify_sysv_id(unsafe { libc::msgget(key, 0) }, expected_id)? {
        return Ok(false);
    }
    let mut ds: libc::msqid_ds = unsafe { std::mem::zeroed() };
    if unsafe { libc::msgctl(expected_id, libc::IPC_STAT, &mut ds) } < 0 {
        return Err(io::Error::last_os_error());
    }
    if ds.msg_perm.cuid != unsafe { libc::geteuid() } {
        return Err(io::Error::from_raw_os_error(libc::EPERM));
    }
    Ok(true)
}

#[cfg(target_os = "linux")]
fn mq_rmid(id: i32) -> io::Result<()> {
    check_rmid(unsafe { libc::msgctl(id, libc::IPC_RMID, std::ptr::null_mut()) })
}

#[cfg(not(target_os = "linux"))]
fn mq_verify_owner(_key: libc::key_t, _expected_id: i32) -> io::Result<bool> {
    Err(io::Error::from_raw_os_error(libc::ENOTSUP))
}

#[cfg(not(target_os = "linux"))]
fn mq_rmid(_id: i32) -> io::Result<()> {
    Err(io::Error::from_raw_os_error(libc::ENOTSUP))
}

pub fn sysv_remove(kind: SysvKind, r: &SysvRecord) -> io::Result<()> {
    let mut present = [false; 2];
    let euid = unsafe { libc::geteuid() };
    for i in 0..2 {
        if r.ids[i] < 0 {
            continue;
        }
        present[i] = match kind {
            SysvKind::Mq => mq_verify_owner(r.keys[i], r.ids[i])?,
            SysvKind::Shm if i == 0 => {
                if !verify_sysv_id(unsafe { libc::shmget(r.keys[0], 0, 0) }, r.ids[0])? {
                    continue;
                }
                let mut ds: libc::shmid_ds = unsafe { std::mem::zeroed() };
                if unsafe { libc::shmctl(r.ids[0], libc::IPC_STAT, &mut ds) } < 0 {
                    return Err(io::Error::last_os_error());
                }
                let cuid = ds.shm_perm.cuid;
                if cuid != euid {
                    return Err(io::Error::from_raw_os_error(libc::EPERM));
                }
                true
            }
            SysvKind::Shm => {
                if !verify_sysv_id(unsafe { libc::semget(r.keys[1], 0, 0) }, r.ids[1])? {
                    continue;
                }
                let mut ds: libc::semid_ds = unsafe { std::mem::zeroed() };
                let arg = SemUn { buf: &mut ds };
                if unsafe { libc::semctl(r.ids[1], 0, libc::IPC_STAT, arg) } < 0 {
                    return Err(io::Error::last_os_error());
                }
                let cuid = ds.sem_perm.cuid;
                if cuid != euid {
                    return Err(io::Error::from_raw_os_error(libc::EPERM));
                }
                true
            }
        };
    }
    for i in 0..2 {
        if !present[i] {
            continue;
        }
        match kind {
            SysvKind::Mq => mq_rmid(r.ids[i])?,
            SysvKind::Shm if i == 0 => {
                check_rmid(unsafe { libc::shmctl(r.ids[0], libc::IPC_RMID, std::ptr::null_mut()) })?
            }
            SysvKind::Shm => check_rmid(unsafe { libc::semctl(r.ids[1], 0, libc::IPC_RMID) })?,
        }
    }
    Ok(())
}

/// Opens and prepares the SysV ownership record, returning its fd.
pub fn sysv_prepare(
    kind: SysvKind,
    key: &str,
    record_path: &str,
    r: &mut SysvRecord,
) -> io::Result<RawFd> {
    let c_key = c_path(key)?;
    let key_fd = unsafe {
        libc::open(
            c_key.as_ptr(),
            libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY,
            0o600 as libc::c_uint,
        )
    };
    if key_fd >= 0 {
        r.key_owned = 1;
        close_fd(key_fd)?;
    } else {
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::EEXIST) {
            return Err(e);
        }
    }
    let c_rec = c_path(record_path)?;
    let rec_fd = unsafe {
        libc::open(
            c_rec.as_ptr(),
            libc::O_CREAT | libc::O_RDWR | libc::O_NOFOLLOW,
            0o600 as libc::c_uint,
        )
    };
    if rec_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    match sysv_read(rec_fd) {
        Ok(Some(old)) => {
            if old.keys != r.keys {
                let _ = close_fd(rec_fd);
                return Err(io::Error::from_raw_os_error(libc::EEXIST));
            }
            if let Err(e) = sysv_remove(kind, &old) {
                let _ = close_fd(rec_fd);
                return Err(e);
            }
            r.key_owned |= old.key_owned;
        }
        Ok(None) => {}
        Err(e) => {
            let _ = close_fd(rec_fd);
            return Err(e);
        }
    }
    if let Err(e) = sysv_write(rec_fd, r) {
        let _ = close_fd(rec_fd);
        return Err(e);
    }
    Ok(rec_fd)
}

pub(crate) fn sysv_destroy(
    kind: SysvKind,
    key: &str,
    record_path: &str,
    record_fd: RawFd,
    resources: &mut SysvRecord,
) -> bool {
    if sysv_remove(kind, resources).is_err() {
        return false;
    }
    resources.ids = [-1, -1];
    if record_fd >= 0 && unlink_path(record_path).is_err() {
        return false;
    }
    if resources.key_owned != 0 && unlink_path(key).is_err() {
        return false;
    }
    meta::remove(key).is_ok()
}

// --- POSIX SHM ownership record ---

pub const PSHM_NAME_CAP: usize = 96;
pub const PSHM_RECORD_SIZE: usize = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PshmRecord {
    pub magic: u32,
    pub reserved: u32,
    pub device: u64,
    pub inode: u64,
    pub name: [u8; PSHM_NAME_CAP],
}

impl Default for PshmRecord {
    fn default() -> Self {
        Self {
            magic: IPC_MAGIC,
            reserved: 0,
            device: 0,
            inode: 0,
            name: [0u8; PSHM_NAME_CAP],
        }
    }
}

impl PshmRecord {
    pub fn name_str(&self) -> Option<&str> {
        let nul = self.name.iter().position(|&b| b == 0)?;
        std::str::from_utf8(&self.name[..nul]).ok()
    }

    pub fn set_name(&mut self, name: &str) -> io::Result<()> {
        let b = name.as_bytes();
        if b.len() >= PSHM_NAME_CAP {
            return Err(io::Error::from_raw_os_error(libc::ENAMETOOLONG));
        }
        self.name = [0u8; PSHM_NAME_CAP];
        self.name[..b.len()].copy_from_slice(b);
        Ok(())
    }

    fn to_bytes(self) -> [u8; PSHM_RECORD_SIZE] {
        let mut out = [0u8; PSHM_RECORD_SIZE];
        out[0..4].copy_from_slice(&self.magic.to_ne_bytes());
        out[4..8].copy_from_slice(&self.reserved.to_ne_bytes());
        out[8..16].copy_from_slice(&self.device.to_ne_bytes());
        out[16..24].copy_from_slice(&self.inode.to_ne_bytes());
        out[24..120].copy_from_slice(&self.name);
        out
    }

    fn from_bytes(raw: &[u8; PSHM_RECORD_SIZE]) -> Self {
        let mut name = [0u8; PSHM_NAME_CAP];
        name.copy_from_slice(&raw[24..120]);
        Self {
            magic: u32::from_ne_bytes(raw[0..4].try_into().unwrap()),
            reserved: u32::from_ne_bytes(raw[4..8].try_into().unwrap()),
            device: u64::from_ne_bytes(raw[8..16].try_into().unwrap()),
            inode: u64::from_ne_bytes(raw[16..24].try_into().unwrap()),
            name,
        }
    }
}

pub fn pshm_name(team: u32) -> io::Result<String> {
    if !(1..=99).contains(&team) {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    Ok(format!("/osproject_{team}_shm"))
}

pub fn pshm_read(fd: RawFd) -> io::Result<Option<PshmRecord>> {
    let st = stat_owned(fd)?;
    if st.st_size == 0 {
        return Ok(None);
    }
    if st.st_size as usize != PSHM_RECORD_SIZE {
        return Err(io::Error::from_raw_os_error(libc::EPROTO));
    }
    let mut raw = [0u8; PSHM_RECORD_SIZE];
    pio_read(fd, &mut raw, 0)?;
    let r = PshmRecord::from_bytes(&raw);
    let eproto = || io::Error::from_raw_os_error(libc::EPROTO);
    if r.magic != IPC_MAGIC || r.reserved != 0 || r.inode == 0 {
        return Err(eproto());
    }
    let name = r.name_str().ok_or_else(eproto)?;
    let rest = name
        .strip_prefix("/osproject_")
        .and_then(|s| s.strip_suffix("_shm"))
        .ok_or_else(eproto)?;
    if rest.is_empty() || rest.starts_with('0') || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return Err(eproto());
    }
    let team: u32 = rest.parse().map_err(|_| eproto())?;
    if !(1..=99).contains(&team) {
        return Err(eproto());
    }
    Ok(Some(r))
}

pub fn pshm_write(fd: RawFd, r: &PshmRecord) -> io::Result<()> {
    pio_write(fd, &r.to_bytes(), 0)
}

#[allow(clippy::unnecessary_cast)]
pub fn pshm_check(fd: RawFd, r: &PshmRecord) -> io::Result<()> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let euid = unsafe { libc::geteuid() };
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG
        || st.st_uid != euid
        || st.st_dev as u64 != r.device
        || st.st_ino as u64 != r.inode
    {
        return Err(io::Error::from_raw_os_error(libc::EEXIST));
    }
    Ok(())
}

pub fn pshm_remove(r: &PshmRecord) -> io::Result<()> {
    let name = r
        .name_str()
        .ok_or_else(|| io::Error::from_raw_os_error(libc::EPROTO))?;
    let c = c_path(name)?;
    let fd = unsafe { libc::shm_open(c.as_ptr(), libc::O_RDONLY, 0 as libc::c_uint) };
    if fd < 0 {
        let e = io::Error::last_os_error();
        return if e.raw_os_error() == Some(libc::ENOENT) {
            Ok(())
        } else {
            Err(e)
        };
    }
    let res = match pshm_check(fd, r) {
        Ok(()) => {
            if unsafe { libc::shm_unlink(c.as_ptr()) } < 0 {
                let e = io::Error::last_os_error();
                if e.raw_os_error() == Some(libc::ENOENT) {
                    Ok(())
                } else {
                    Err(e)
                }
            } else {
                Ok(())
            }
        }
        Err(e) => Err(e),
    };
    let close_res = close_fd(fd);
    res.and(close_res)
}
