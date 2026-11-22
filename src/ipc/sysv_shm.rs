//! System V shared memory and semaphore set IPC backend.

use std::io;
use std::os::fd::RawFd;

use crate::ipc::owned::{SemUn, SysvKind, SysvRecord, sysv_destroy, sysv_prepare, sysv_write};
use crate::ipc::shm_ring::{SEM_PER_SLOT, SEM_REQ_EMPTY, SEM_RESP_EMPTY, SHM_HDR_SIZE, ShmRing};
use crate::ipc::{IpcConfig, close_fd, meta, team_key};
use crate::proto::MsgHdr;

pub struct SysvShmChannel {
    ring: ShmRing,
    record_fd: RawFd,
    owned: bool,
    key: String,
    record_path: String,
    resources: SysvRecord,
}

#[cfg(target_os = "linux")]
fn check_shm_limits(bytes: usize) -> io::Result<()> {
    let read_u64 = |path: &str| -> io::Result<u64> {
        let s = std::fs::read_to_string(path)?;
        s.trim()
            .parse::<u64>()
            .map_err(|_| io::Error::from_raw_os_error(libc::EIO))
    };
    let max = read_u64("/proc/sys/kernel/shmmax")?;
    let pages = read_u64("/proc/sys/kernel/shmall")?;
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if page <= 0 {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let page = page as u64;
    let needed = (bytes as u64).div_ceil(page);
    if bytes as u64 > max || needed > pages {
        return Err(io::Error::from_raw_os_error(libc::ENOSPC));
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn check_shm_limits(_bytes: usize) -> io::Result<()> {
    Ok(())
}

impl SysvShmChannel {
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
        let ring = ShmRing::new(id, cfg, SHM_HDR_SIZE, false)?;
        let keys = [team_key(cfg.team, 2)?, team_key(cfg.team, 3)?];
        let sem_count = SEM_PER_SLOT * cfg.slot_count as usize;
        let mut ch = Self {
            ring,
            record_fd: -1,
            owned: false,
            key: key.to_string(),
            record_path: format!("{key}.shm"),
            resources: SysvRecord::new(keys),
        };

        let init = (|| -> io::Result<()> {
            ch.ring.meta_fd = meta::open(key)?;
            meta::trylock(ch.ring.meta_fd, id)?;
            ch.owned = ch.ring.server;
            let mut m = meta::begin(ch.ring.meta_fd, id, "sysv_shm", cfg)?;
            if ch.ring.server {
                check_shm_limits(ch.ring.bytes)?;
                ch.record_fd =
                    sysv_prepare(SysvKind::Shm, &ch.key, &ch.record_path, &mut ch.resources)?;
                let shmid = unsafe {
                    libc::shmget(
                        ch.resources.keys[0],
                        ch.ring.bytes,
                        libc::IPC_CREAT | libc::IPC_EXCL | 0o600,
                    )
                };
                if shmid < 0 {
                    return Err(io::Error::last_os_error());
                }
                ch.resources.ids[0] = shmid;
                sysv_write(ch.record_fd, &ch.resources)?;
                let semid = unsafe {
                    libc::semget(
                        ch.resources.keys[1],
                        sem_count as libc::c_int,
                        libc::IPC_CREAT | libc::IPC_EXCL | 0o600,
                    )
                };
                if semid < 0 {
                    return Err(io::Error::last_os_error());
                }
                ch.resources.ids[1] = semid;
                sysv_write(ch.record_fd, &ch.resources)?;
                let mut counts = vec![0 as libc::c_ushort; sem_count];
                for i in 0..(cfg.slot_count as usize) {
                    counts[i * SEM_PER_SLOT + SEM_REQ_EMPTY] = cfg.depth as libc::c_ushort;
                    counts[i * SEM_PER_SLOT + SEM_RESP_EMPTY] = cfg.depth as libc::c_ushort;
                }
                let arg = SemUn {
                    array: counts.as_mut_ptr(),
                };
                if unsafe { libc::semctl(semid, 0, libc::SETALL, arg) } < 0 {
                    return Err(io::Error::last_os_error());
                }
            } else {
                ch.ring.server_pid = m.server_pid;
                let shmid = unsafe { libc::shmget(ch.resources.keys[0], 0, 0) };
                let semid = unsafe { libc::semget(ch.resources.keys[1], 0, 0) };
                if shmid < 0 || semid < 0 {
                    return Err(io::Error::last_os_error());
                }
                ch.resources.ids = [shmid, semid];
            }

            let mut ds: libc::shmid_ds = unsafe { std::mem::zeroed() };
            let mut semds: libc::semid_ds = unsafe { std::mem::zeroed() };
            let arg = SemUn { buf: &mut semds };
            if unsafe { libc::shmctl(ch.resources.ids[0], libc::IPC_STAT, &mut ds) } < 0
                || unsafe { libc::semctl(ch.resources.ids[1], 0, libc::IPC_STAT, arg) } < 0
            {
                return Err(io::Error::last_os_error());
            }
            let segsz = ds.shm_segsz;
            let cpid = ds.shm_cpid;
            let nsems = semds.sem_nsems as usize;
            if segsz != ch.ring.bytes || nsems != sem_count || cpid != m.server_pid {
                return Err(io::Error::from_raw_os_error(libc::EINVAL));
            }
            let mem = unsafe { libc::shmat(ch.resources.ids[0], std::ptr::null(), 0) };
            if mem == (-1isize as *mut libc::c_void) {
                return Err(io::Error::last_os_error());
            }
            ch.ring.mem = mem.cast::<u8>();

            ch.ring.init_or_verify_hdr(cfg)?;
            if ch.ring.server {
                m.ready = 1;
                meta::store(ch.ring.meta_fd, &m)?;
            }
            Ok(())
        })();

        if let Err(e) = init {
            ch.destroy();
            return Err(e);
        }
        Ok(ch)
    }

    fn sem_step(&self, id: u32, which: usize, change: i16) -> io::Result<()> {
        let mut op = libc::sembuf {
            sem_num: ((id - 1) as usize * SEM_PER_SLOT + which) as libc::c_ushort,
            sem_op: change as libc::c_short,
            sem_flg: libc::IPC_NOWAIT as libc::c_short,
        };
        if unsafe { libc::semop(self.resources.ids[1], &mut op, 1) } < 0 {
            let e = io::Error::last_os_error();
            if !self.ring.server
                && matches!(e.raw_os_error(), Some(libc::EIDRM) | Some(libc::EINVAL))
            {
                return Err(io::Error::from_raw_os_error(libc::ECONNRESET));
            }
            return Err(e);
        }
        Ok(())
    }

    pub fn send(&self, hdr: &MsgHdr, payload: &[u8]) -> io::Result<()> {
        self.ring
            .send(hdr, payload, |id, w, c| self.sem_step(id, w, c))
    }

    pub fn recv(&self, out: &mut [u8]) -> io::Result<MsgHdr> {
        self.ring.recv(out, |id, w, c| self.sem_step(id, w, c))
    }

    pub fn destroy(&mut self) {
        if self.ring.server
            && self.owned
            && sysv_destroy(
                SysvKind::Shm,
                &self.key,
                &self.record_path,
                self.record_fd,
                &mut self.resources,
            )
        {
            self.owned = false;
        }
    }
}

impl Drop for SysvShmChannel {
    fn drop(&mut self) {
        if !self.ring.mem.is_null() {
            unsafe {
                libc::shmdt(self.ring.mem.cast());
            }
        }
        if self.ring.meta_fd >= 0 {
            let _ = close_fd(self.ring.meta_fd);
        }
        if self.record_fd >= 0 {
            let _ = close_fd(self.record_fd);
        }
    }
}
