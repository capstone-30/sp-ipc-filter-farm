//! POSIX shared memory + process-shared unnamed semaphore IPC backend (Linux).

#[cfg(target_os = "linux")]
mod platform {
    use std::io;
    use std::os::fd::RawFd;

    use crate::ipc::owned::{
        PshmRecord, pshm_check, pshm_name, pshm_read, pshm_remove, pshm_write,
    };
    use crate::ipc::shm_ring::{SEM_PER_SLOT, SEM_REQ_FULL, SHM_HDR_SIZE, ShmRing, align_up};
    use crate::ipc::{IpcConfig, c_path, close_fd, meta, unlink_path};
    use crate::proto::MsgHdr;

    fn sem_base_offset() -> usize {
        align_up(SHM_HDR_SIZE, align_of::<libc::sem_t>())
    }

    fn header_bytes(slot_count: u32) -> usize {
        let total =
            sem_base_offset() + (slot_count as usize) * SEM_PER_SLOT * size_of::<libc::sem_t>();
        align_up(total, align_of::<MsgHdr>())
    }

    pub struct PosixShmChannel {
        ring: ShmRing,
        fd: RawFd,
        record_fd: RawFd,
        owned: bool,
        created: bool,
        record_owned: bool,
        initialized: usize,
        key: String,
        record_path: String,
        resource: PshmRecord,
    }

    impl PosixShmChannel {
        pub fn open_server(key: &str, cfg: &IpcConfig) -> io::Result<Self> {
            Self::open(key, 0, cfg)
        }

        pub fn open_client(key: &str, id: u32, cfg: &IpcConfig) -> io::Result<Self> {
            if id == 0 {
                return Err(io::Error::from_raw_os_error(libc::EINVAL));
            }
            Self::open(key, id, cfg)
        }

        fn sem_ptr(&self, id: u32, which: usize) -> *mut libc::sem_t {
            let idx = (id - 1) as usize * SEM_PER_SLOT + which;
            let off = sem_base_offset() + idx * size_of::<libc::sem_t>();
            unsafe { self.ring.mem.add(off).cast::<libc::sem_t>() }
        }

        fn open(key: &str, id: u32, cfg: &IpcConfig) -> io::Result<Self> {
            if key.is_empty() || !cfg.is_valid() || id > cfg.slot_count {
                return Err(io::Error::from_raw_os_error(libc::EINVAL));
            }
            if key.len() >= 496 {
                return Err(io::Error::from_raw_os_error(libc::ENAMETOOLONG));
            }
            let hdr_bytes = header_bytes(cfg.slot_count);
            let ring = ShmRing::new(id, cfg, hdr_bytes, true)?;
            let mut resource = PshmRecord::default();
            let name = pshm_name(cfg.team)?;
            resource.set_name(&name)?;
            let mut ch = Self {
                ring,
                fd: -1,
                record_fd: -1,
                owned: false,
                created: false,
                record_owned: false,
                initialized: 0,
                key: key.to_string(),
                record_path: format!("{key}.pshm"),
                resource,
            };

            let init = (|| -> io::Result<()> {
                ch.ring.meta_fd = meta::open(key)?;
                meta::trylock(ch.ring.meta_fd, id)?;
                ch.owned = ch.ring.server;
                let mut m = meta::begin(ch.ring.meta_fd, id, "posix_shm", cfg)?;
                if ch.ring.server {
                    let c_rec = c_path(&ch.record_path)?;
                    let rfd = unsafe {
                        libc::open(
                            c_rec.as_ptr(),
                            libc::O_CREAT | libc::O_RDWR | libc::O_NOFOLLOW,
                            0o600 as libc::c_uint,
                        )
                    };
                    if rfd < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    ch.record_fd = rfd;
                    if let Some(old) = pshm_read(ch.record_fd)? {
                        if old.name_str() != ch.resource.name_str() {
                            return Err(io::Error::from_raw_os_error(libc::EEXIST));
                        }
                        pshm_remove(&old)?;
                    }
                    ch.record_owned = true;
                    let c_name = c_path(&name)?;
                    let sfd = unsafe {
                        libc::shm_open(
                            c_name.as_ptr(),
                            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
                            0o600,
                        )
                    };
                    if sfd < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    ch.fd = sfd;
                    let mut st: libc::stat = unsafe { std::mem::zeroed() };
                    if unsafe { libc::fstat(ch.fd, &mut st) } < 0 {
                        let e = io::Error::last_os_error();
                        let _ = unsafe { libc::shm_unlink(c_name.as_ptr()) };
                        return Err(e);
                    }
                    #[allow(clippy::unnecessary_cast)]
                    {
                        ch.resource.device = st.st_dev as u64;
                        ch.resource.inode = st.st_ino as u64;
                    }
                    ch.created = true;
                    pshm_write(ch.record_fd, &ch.resource)?;
                    if unsafe { libc::ftruncate(ch.fd, ch.ring.bytes as libc::off_t) } < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    let rc =
                        unsafe { libc::posix_fallocate(ch.fd, 0, ch.ring.bytes as libc::off_t) };
                    if rc != 0 {
                        return Err(io::Error::from_raw_os_error(rc));
                    }
                } else {
                    ch.ring.server_pid = m.server_pid;
                    let c_rec = c_path(&ch.record_path)?;
                    let rfd =
                        unsafe { libc::open(c_rec.as_ptr(), libc::O_RDONLY | libc::O_NOFOLLOW) };
                    if rfd < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    ch.record_fd = rfd;
                    let Some(saved) = pshm_read(ch.record_fd)? else {
                        return Err(io::Error::from_raw_os_error(libc::EPROTO));
                    };
                    if saved.name_str() != ch.resource.name_str() {
                        return Err(io::Error::from_raw_os_error(libc::EPROTO));
                    }
                    ch.resource = saved;
                    let c_name = c_path(&name)?;
                    let sfd = unsafe { libc::shm_open(c_name.as_ptr(), libc::O_RDWR, 0) };
                    if sfd < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    ch.fd = sfd;
                    pshm_check(ch.fd, &ch.resource)?;
                }

                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                if unsafe { libc::fstat(ch.fd, &mut st) } < 0 {
                    return Err(io::Error::last_os_error());
                }
                if st.st_size != ch.ring.bytes as libc::off_t {
                    return Err(io::Error::from_raw_os_error(libc::EINVAL));
                }
                let mem = unsafe {
                    libc::mmap(
                        std::ptr::null_mut(),
                        ch.ring.bytes,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_SHARED,
                        ch.fd,
                        0,
                    )
                };
                if mem == libc::MAP_FAILED {
                    return Err(io::Error::last_os_error());
                }
                ch.ring.mem = mem.cast::<u8>();

                ch.ring.init_or_verify_hdr(cfg)?;
                if ch.ring.server {
                    let sem_count = SEM_PER_SLOT * cfg.slot_count as usize;
                    for i in 0..sem_count {
                        let val = if i % 2 == 1 { 0 } else { cfg.depth };
                        let s = ch.sem_ptr((i / SEM_PER_SLOT + 1) as u32, i % SEM_PER_SLOT);
                        if unsafe { libc::sem_init(s, 1, val) } < 0 {
                            return Err(io::Error::last_os_error());
                        }
                        ch.initialized += 1;
                    }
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

        fn posix_step(&self, id: u32, which: usize, change: i16) -> io::Result<()> {
            let s = self.sem_ptr(id, which);
            if change > 0 {
                return if unsafe { libc::sem_post(s) } < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                };
            }
            if self.ring.server && which == SEM_REQ_FULL {
                return if unsafe { libc::sem_trywait(s) } < 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                };
            }
            let mut ts = libc::timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            // CLOCK_REALTIME is required by POSIX sem_timedwait (R5 exception).
            if unsafe { libc::clock_gettime(libc::CLOCK_REALTIME, &mut ts) } < 0 {
                return Err(io::Error::last_os_error());
            }
            ts.tv_nsec += 100_000_000;
            if ts.tv_nsec >= 1_000_000_000 {
                ts.tv_sec += 1;
                ts.tv_nsec -= 1_000_000_000;
            }
            if unsafe { libc::sem_timedwait(s, &ts) } < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }

        pub fn send(&self, hdr: &MsgHdr, payload: &[u8]) -> io::Result<()> {
            self.ring
                .send(hdr, payload, |id, w, c| self.posix_step(id, w, c))
        }

        pub fn recv(&self, out: &mut [u8]) -> io::Result<MsgHdr> {
            self.ring.recv(out, |id, w, c| self.posix_step(id, w, c))
        }

        pub fn destroy(&mut self) {
            if !self.ring.server || !self.owned {
                return;
            }
            if self.record_fd >= 0 && !self.record_owned {
                return;
            }
            let mut exclusive = true;
            for id in 1..=self.ring.slots {
                if let Err(e) = meta::trylock(self.ring.meta_fd, id) {
                    if !matches!(e.raw_os_error(), Some(libc::EACCES) | Some(libc::EAGAIN)) {
                        return;
                    }
                    exclusive = false;
                }
            }
            if exclusive && !self.ring.mem.is_null() {
                while self.initialized > 0 {
                    let i = self.initialized - 1;
                    let s = self.sem_ptr((i / SEM_PER_SLOT + 1) as u32, i % SEM_PER_SLOT);
                    if unsafe { libc::sem_destroy(s) } < 0 {
                        return;
                    }
                    self.initialized -= 1;
                }
            }
            if self.created && pshm_remove(&self.resource).is_err() {
                return;
            }
            if self.record_owned && unlink_path(&self.record_path).is_err() {
                return;
            }
            if meta::remove(&self.key).is_err() {
                return;
            }
            self.owned = false;
        }
    }

    impl Drop for PosixShmChannel {
        fn drop(&mut self) {
            if !self.ring.mem.is_null() {
                unsafe {
                    libc::munmap(self.ring.mem.cast(), self.ring.bytes);
                }
            }
            if self.fd >= 0 {
                let _ = close_fd(self.fd);
            }
            if self.record_fd >= 0 {
                let _ = close_fd(self.record_fd);
            }
            if self.ring.meta_fd >= 0 {
                let _ = close_fd(self.ring.meta_fd);
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use std::io;

    use crate::ipc::IpcConfig;
    use crate::proto::MsgHdr;

    pub struct PosixShmChannel;

    impl PosixShmChannel {
        pub fn open_server(_key: &str, _cfg: &IpcConfig) -> io::Result<Self> {
            // shortcut: macOS lacks process-shared sem_init/sem_timedwait/posix_fallocate, run on Linux.
            Err(io::Error::from_raw_os_error(libc::ENOTSUP))
        }

        pub fn open_client(_key: &str, _id: u32, _cfg: &IpcConfig) -> io::Result<Self> {
            Err(io::Error::from_raw_os_error(libc::ENOTSUP))
        }

        pub fn send(&self, _hdr: &MsgHdr, _payload: &[u8]) -> io::Result<()> {
            Err(io::Error::from_raw_os_error(libc::ENOTSUP))
        }

        pub fn recv(&self, _out: &mut [u8]) -> io::Result<MsgHdr> {
            Err(io::Error::from_raw_os_error(libc::ENOTSUP))
        }

        pub fn destroy(&mut self) {}
    }
}

pub use platform::PosixShmChannel;
