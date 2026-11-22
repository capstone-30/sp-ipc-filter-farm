//! System V message queue backend with 8000B chunking and per-client reassembly.

use crate::proto::{IPC_MAGIC, MAX_PAYLOAD, MAX_SLOTS, MSG_BYE, MSG_HDR_SIZE, MsgHdr};

pub const CHUNK_PAYLOAD: usize = 8000;
pub const MQ_META_SIZE: usize = 20;
pub const MAX_CHUNKS: usize = (MSG_HDR_SIZE + MAX_PAYLOAD).div_ceil(CHUNK_PAYLOAD);

pub const fn mq_msgsz(bytes: usize) -> usize {
    MQ_META_SIZE + bytes
}

const _: () = assert!(mq_msgsz(CHUNK_PAYLOAD) == 8020);
const _: () = assert!(CHUNK_PAYLOAD >= MSG_HDR_SIZE);

#[derive(Clone, Debug)]
pub struct MqChunk {
    pub mtype: libc::c_long,
    pub client_id: u32,
    pub seq: u32,
    pub chunk_idx: u32,
    pub chunk_cnt: u32,
    pub bytes: u32,
    pub data: [u8; CHUNK_PAYLOAD],
}

impl Default for MqChunk {
    fn default() -> Self {
        Self {
            mtype: 0,
            client_id: 0,
            seq: 0,
            chunk_idx: 0,
            chunk_cnt: 0,
            bytes: 0,
            data: [0u8; CHUNK_PAYLOAD],
        }
    }
}

impl MqChunk {
    pub fn encode_body(&self, body: &mut [u8]) -> usize {
        let len = (self.bytes as usize).min(CHUNK_PAYLOAD);
        body[0..4].copy_from_slice(&self.client_id.to_ne_bytes());
        body[4..8].copy_from_slice(&self.seq.to_ne_bytes());
        body[8..12].copy_from_slice(&self.chunk_idx.to_ne_bytes());
        body[12..16].copy_from_slice(&self.chunk_cnt.to_ne_bytes());
        body[16..20].copy_from_slice(&self.bytes.to_ne_bytes());
        body[20..20 + len].copy_from_slice(&self.data[..len]);
        MQ_META_SIZE + len
    }

    pub fn decode_body(mtype: libc::c_long, body: &[u8]) -> Option<Self> {
        if body.len() < 4 {
            return None;
        }
        let mut c = Self {
            mtype,
            client_id: u32::from_ne_bytes(body[0..4].try_into().unwrap()),
            ..Self::default()
        };
        if body.len() >= MQ_META_SIZE {
            c.seq = u32::from_ne_bytes(body[4..8].try_into().unwrap());
            c.chunk_idx = u32::from_ne_bytes(body[8..12].try_into().unwrap());
            c.chunk_cnt = u32::from_ne_bytes(body[12..16].try_into().unwrap());
            c.bytes = u32::from_ne_bytes(body[16..20].try_into().unwrap());
            let copy = (body.len() - MQ_META_SIZE).min(CHUNK_PAYLOAD);
            c.data[..copy].copy_from_slice(&body[MQ_META_SIZE..MQ_META_SIZE + copy]);
        }
        Some(c)
    }

    pub fn is_bye(&self, msg_len: usize) -> bool {
        if self.chunk_cnt != 1
            || self.chunk_idx != 0
            || self.bytes as usize != MSG_HDR_SIZE
            || msg_len != mq_msgsz(MSG_HDR_SIZE)
        {
            return false;
        }
        let hdr = MsgHdr::from_bytes(self.data[..MSG_HDR_SIZE].try_into().unwrap());
        hdr.magic == IPC_MAGIC
            && hdr.msg_type == MSG_BYE
            && hdr.payload_len == 0
            && hdr.client_id == self.client_id
            && hdr.seq == self.seq
    }
}

#[derive(Default)]
struct MqPartial {
    active: bool,
    data: Vec<u8>,
    seen: Vec<bool>,
    seq: u32,
    count: u32,
    have: u32,
    total: usize,
    last_ns: u64,
}

impl MqPartial {
    fn clear(&mut self) {
        self.active = false;
        self.data.clear();
        self.seen.clear();
        self.seq = 0;
        self.count = 0;
        self.have = 0;
        self.total = 0;
        self.last_ns = 0;
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AssembleStatus {
    Incomplete,
    Complete(MsgHdr, bool),
    Malformed,
}

pub struct MqAssembler {
    depth: usize,
    partial: [[MqPartial; 16]; MAX_SLOTS],
}

impl MqAssembler {
    pub fn new(depth: usize) -> Self {
        Self {
            depth,
            partial: std::array::from_fn(|_| std::array::from_fn(|_| MqPartial::default())),
        }
    }

    pub fn clear_id(&mut self, id: u32) {
        let slot = (id - 1) as usize;
        for j in 0..self.depth {
            self.partial[slot][j].clear();
        }
    }

    pub fn has_stale(&self, id: u32, now_ns: u64, timeout_ns: u64) -> bool {
        let slot = (id - 1) as usize;
        self.partial[slot]
            .iter()
            .take(self.depth)
            .any(|p| p.active && now_ns.saturating_sub(p.last_ns) >= timeout_ns)
    }

    pub fn assemble(
        &mut self,
        c: &MqChunk,
        msg_len: usize,
        out: &mut [u8],
        now_ns: u64,
    ) -> AssembleStatus {
        let bytes = c.bytes as usize;
        let chunk_cnt = c.chunk_cnt as usize;
        let chunk_idx = c.chunk_idx as usize;
        if msg_len < MQ_META_SIZE
            || bytes == 0
            || bytes > CHUNK_PAYLOAD
            || msg_len != mq_msgsz(bytes)
            || chunk_cnt == 0
            || chunk_cnt > MAX_CHUNKS
            || chunk_idx >= chunk_cnt
            || (chunk_idx + 1 < chunk_cnt && bytes != CHUNK_PAYLOAD)
        {
            return AssembleStatus::Malformed;
        }
        let Some(offset) = chunk_idx.checked_mul(CHUNK_PAYLOAD) else {
            return AssembleStatus::Malformed;
        };
        let limit = MSG_HDR_SIZE + out.len().min(MAX_PAYLOAD);
        let Some(end) = offset.checked_add(bytes) else {
            return AssembleStatus::Malformed;
        };
        let Some(min_start) = (chunk_cnt - 1).checked_mul(CHUNK_PAYLOAD) else {
            return AssembleStatus::Malformed;
        };
        if end > limit || min_start >= limit {
            return AssembleStatus::Malformed;
        }

        let slot = (c.client_id - 1) as usize;
        let mut found = None;
        let mut empty = None;
        for (j, cand) in self.partial[slot].iter().enumerate().take(self.depth) {
            if cand.active && cand.seq == c.seq {
                found = Some(j);
                break;
            }
            if !cand.active && empty.is_none() {
                empty = Some(j);
            }
        }
        let idx = match found {
            Some(j) => j,
            None => {
                let Some(j) = empty else {
                    return AssembleStatus::Malformed;
                };
                let p = &mut self.partial[slot][j];
                let cap = chunk_cnt.saturating_mul(CHUNK_PAYLOAD).min(limit);
                p.data = vec![0u8; cap];
                p.seen = vec![false; chunk_cnt];
                p.active = true;
                p.seq = c.seq;
                p.count = c.chunk_cnt;
                p.have = 0;
                p.total = 0;
                j
            }
        };

        let p = &mut self.partial[slot][idx];
        if p.count != c.chunk_cnt || p.seen[chunk_idx] || end > p.data.len() {
            return AssembleStatus::Malformed;
        }
        if chunk_idx + 1 == chunk_cnt {
            if p.total != 0 && p.total != end {
                return AssembleStatus::Malformed;
            }
            p.total = end;
        }
        if chunk_idx == 0 {
            if bytes < MSG_HDR_SIZE {
                return AssembleStatus::Malformed;
            }
            let head = MsgHdr::from_bytes(c.data[..MSG_HDR_SIZE].try_into().unwrap());
            let total = MSG_HDR_SIZE + head.payload_len as usize;
            let expected_chunks = total.div_ceil(CHUNK_PAYLOAD);
            if head.magic != IPC_MAGIC
                || head.client_id != c.client_id
                || head.seq != c.seq
                || head.payload_len as usize > MAX_PAYLOAD
                || head.payload_len as usize > out.len()
                || expected_chunks != chunk_cnt
                || (p.total != 0 && p.total != total)
            {
                return AssembleStatus::Malformed;
            }
            p.total = total;
        }
        p.data[offset..end].copy_from_slice(&c.data[..bytes]);
        p.seen[chunk_idx] = true;
        p.have += 1;
        p.last_ns = now_ns;
        if p.have != p.count {
            return AssembleStatus::Incomplete;
        }
        let hdr = MsgHdr::from_bytes(p.data[..MSG_HDR_SIZE].try_into().unwrap());
        let pay_len = hdr.payload_len as usize;
        if pay_len > out.len() || MSG_HDR_SIZE + pay_len != p.total {
            return AssembleStatus::Malformed;
        }
        if pay_len > 0 {
            out[..pay_len].copy_from_slice(&p.data[MSG_HDR_SIZE..MSG_HDR_SIZE + pay_len]);
        }
        p.clear();
        let is_bye = hdr.msg_type == MSG_BYE && hdr.payload_len == 0;
        AssembleStatus::Complete(hdr, is_bye)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::io;
    use std::os::fd::RawFd;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{AssembleStatus, CHUNK_PAYLOAD, MQ_META_SIZE, MqAssembler, MqChunk, mq_msgsz};
    use crate::ipc::owned::{SysvKind, SysvRecord, sysv_destroy, sysv_prepare, sysv_write};
    use crate::ipc::{IpcConfig, close_fd, meta, nap, team_key};
    use crate::metrics::now_ns;
    use crate::proto::{MAX_PAYLOAD, MAX_SLOTS, MSG_HDR_SIZE, MsgHdr};

    const PEER_NS: u64 = 100_000_000;
    const ASSEMBLY_NS: u64 = 30_000_000_000;

    #[repr(C)]
    struct RawMsg {
        mtype: libc::c_long,
        // +1 byte headroom drains oversized messages instead of jamming with E2BIG.
        body: [u8; mq_msgsz(CHUNK_PAYLOAD) + 1],
    }

    struct RxState {
        assembler: MqAssembler,
        bye_blocked: [bool; MAX_SLOTS],
    }

    pub struct MqChannel {
        server: bool,
        meta_fd: RawFd,
        record_fd: RawFd,
        owned: bool,
        id: u32,
        slots: u32,
        server_pid: libc::pid_t,
        key: String,
        record_path: String,
        resources: SysvRecord,
        dead: [AtomicBool; MAX_SLOTS],
        tx: Mutex<()>,
        rx: Mutex<RxState>,
    }

    impl MqChannel {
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
            let keys = [team_key(cfg.team, 0)?, team_key(cfg.team, 1)?];
            let server = id == 0;
            let mut ch = Self {
                server,
                meta_fd: -1,
                record_fd: -1,
                owned: false,
                id,
                slots: cfg.slot_count,
                server_pid: 0,
                key: key.to_string(),
                record_path: format!("{key}.mq"),
                resources: SysvRecord::new(keys),
                dead: std::array::from_fn(|_| AtomicBool::new(false)),
                tx: Mutex::new(()),
                rx: Mutex::new(RxState {
                    assembler: MqAssembler::new(cfg.depth as usize),
                    bye_blocked: [false; MAX_SLOTS],
                }),
            };

            let init = (|| -> io::Result<()> {
                ch.meta_fd = meta::open(key)?;
                meta::trylock(ch.meta_fd, id)?;
                ch.owned = server;
                let mut m = meta::begin(ch.meta_fd, id, "sysv_mq", cfg)?;
                if server {
                    ch.record_fd =
                        sysv_prepare(SysvKind::Mq, &ch.key, &ch.record_path, &mut ch.resources)?;
                    for i in 0..2 {
                        let qid = unsafe {
                            libc::msgget(
                                ch.resources.keys[i],
                                libc::IPC_CREAT | libc::IPC_EXCL | 0o600,
                            )
                        };
                        if qid < 0 {
                            return Err(io::Error::last_os_error());
                        }
                        ch.resources.ids[i] = qid;
                        sysv_write(ch.record_fd, &ch.resources)?;
                    }
                    m.ready = 1;
                    meta::store(ch.meta_fd, &m)?;
                } else {
                    ch.server_pid = m.server_pid;
                    for i in 0..2 {
                        let qid = unsafe { libc::msgget(ch.resources.keys[i], 0) };
                        if qid < 0 {
                            return Err(io::Error::last_os_error());
                        }
                        ch.resources.ids[i] = qid;
                    }
                }
                Ok(())
            })();

            if let Err(e) = init {
                ch.destroy();
                return Err(e);
            }
            Ok(ch)
        }

        fn retire_flag(&self, id: u32) -> io::Result<()> {
            self.dead[(id - 1) as usize].store(true, Ordering::Release);
            if self.server {
                meta::retire_id(self.meta_fd, id, self.slots)?;
            }
            Ok(())
        }

        fn check_peers(&self) -> io::Result<()> {
            if !self.server {
                let pid = meta::owner(self.meta_fd, meta::META_LOCK_SERVER)?;
                if pid == 0 || pid != self.server_pid {
                    return Err(io::Error::from_raw_os_error(libc::ECONNRESET));
                }
                if meta::id_retired(self.meta_fd, self.id, self.slots)? {
                    return Err(io::Error::from_raw_os_error(libc::ECONNRESET));
                }
                return Ok(());
            }
            let m = meta::load(self.meta_fd)?;
            let mut garbage = RawMsg {
                mtype: 0,
                body: [0u8; mq_msgsz(CHUNK_PAYLOAD) + 1],
            };
            for id in 1..=self.slots {
                if m.used[(id - 1) as usize] == 0 {
                    continue;
                }
                let pid = meta::owner(self.meta_fd, id)?;
                if pid == 0 {
                    self.retire_flag(id)?;
                }
                if !self.dead[(id - 1) as usize].load(Ordering::Acquire) {
                    continue;
                }
                // Drain abandoned response chunks so dead clients cannot clog the shared queue.
                for _ in 0..64 {
                    if crate::is_stopped() {
                        break;
                    }
                    let n = unsafe {
                        libc::msgrcv(
                            self.resources.ids[1],
                            (&mut garbage as *mut RawMsg).cast(),
                            mq_msgsz(CHUNK_PAYLOAD),
                            id as libc::c_long,
                            libc::IPC_NOWAIT | libc::MSG_NOERROR,
                        )
                    };
                    if n >= 0 {
                        continue;
                    }
                    let e = io::Error::last_os_error();
                    match e.raw_os_error() {
                        Some(libc::EINTR) => continue,
                        Some(libc::ENOMSG) => break,
                        _ => return Err(e),
                    }
                }
            }
            Ok(())
        }

        pub fn send(&self, hdr: &MsgHdr, payload: &[u8]) -> io::Result<()> {
            if hdr.payload_len as usize > MAX_PAYLOAD
                || hdr.client_id == 0
                || hdr.client_id > self.slots
                || (!self.server && hdr.client_id != self.id)
            {
                return Err(io::Error::from_raw_os_error(libc::EINVAL));
            }
            let _guard = self
                .tx
                .lock()
                .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
            let total = MSG_HDR_SIZE + payload.len();
            let chunk_cnt = total.div_ceil(CHUNK_PAYLOAD) as u32;
            let raw_hdr = hdr.to_bytes();
            let mtype = if self.server {
                hdr.client_id as libc::c_long
            } else {
                1
            };
            let qid = self.resources.ids[if self.server { 1 } else { 0 }];
            let mut raw = RawMsg {
                mtype,
                body: [0u8; mq_msgsz(CHUNK_PAYLOAD) + 1],
            };
            let mut checked = 0u64;
            let mut offset = 0usize;
            while offset < total {
                let bytes = (total - offset).min(CHUNK_PAYLOAD);
                let chunk_idx = (offset / CHUNK_PAYLOAD) as u32;
                raw.body[0..4].copy_from_slice(&hdr.client_id.to_ne_bytes());
                raw.body[4..8].copy_from_slice(&hdr.seq.to_ne_bytes());
                raw.body[8..12].copy_from_slice(&chunk_idx.to_ne_bytes());
                raw.body[12..16].copy_from_slice(&chunk_cnt.to_ne_bytes());
                raw.body[16..20].copy_from_slice(&(bytes as u32).to_ne_bytes());
                let dst = &mut raw.body[MQ_META_SIZE..MQ_META_SIZE + bytes];
                if offset == 0 {
                    dst[..MSG_HDR_SIZE].copy_from_slice(&raw_hdr);
                    if bytes > MSG_HDR_SIZE {
                        dst[MSG_HDR_SIZE..].copy_from_slice(&payload[..bytes - MSG_HDR_SIZE]);
                    }
                } else {
                    let start = offset - MSG_HDR_SIZE;
                    dst.copy_from_slice(&payload[start..start + bytes]);
                }
                let msgsz = mq_msgsz(bytes);
                loop {
                    if crate::is_stopped() {
                        return Err(io::Error::from_raw_os_error(libc::ECANCELED));
                    }
                    if self.dead[(hdr.client_id - 1) as usize].load(Ordering::Acquire) {
                        return Err(io::Error::from_raw_os_error(libc::EPIPE));
                    }
                    let now = now_ns()?;
                    if checked == 0 || now.saturating_sub(checked) >= PEER_NS {
                        self.check_peers()?;
                        checked = now;
                        if self.dead[(hdr.client_id - 1) as usize].load(Ordering::Acquire) {
                            return Err(io::Error::from_raw_os_error(libc::EPIPE));
                        }
                    }
                    let rc = unsafe {
                        libc::msgsnd(qid, (&raw as *const RawMsg).cast(), msgsz, libc::IPC_NOWAIT)
                    };
                    if rc == 0 {
                        break;
                    }
                    let e = io::Error::last_os_error();
                    if !matches!(e.raw_os_error(), Some(libc::EAGAIN) | Some(libc::EINTR)) {
                        if !self.server
                            && matches!(e.raw_os_error(), Some(libc::EINVAL) | Some(libc::EIDRM))
                        {
                            return Err(io::Error::from_raw_os_error(libc::ECONNRESET));
                        }
                        return Err(e);
                    }
                    nap()?;
                }
                offset += CHUNK_PAYLOAD;
            }
            Ok(())
        }

        fn sweep(&self, rx: &mut RxState, now: u64) -> io::Result<()> {
            self.check_peers()?;
            for id in 1..=self.slots {
                if self.dead[(id - 1) as usize].load(Ordering::Acquire) {
                    rx.assembler.clear_id(id);
                    continue;
                }
                if rx.assembler.has_stale(id, now, ASSEMBLY_NS) {
                    if self.server {
                        rx.bye_blocked[(id - 1) as usize] = true;
                    }
                    rx.assembler.clear_id(id);
                    self.retire_flag(id)?;
                    if !self.server {
                        return Err(io::Error::from_raw_os_error(libc::ETIMEDOUT));
                    }
                }
            }
            Ok(())
        }

        pub fn recv(&self, out: &mut [u8]) -> io::Result<MsgHdr> {
            let mut rx = self
                .rx
                .lock()
                .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
            let qid = self.resources.ids[if self.server { 0 } else { 1 }];
            let want_type = if self.server {
                1
            } else {
                self.id as libc::c_long
            };
            let mut raw = RawMsg {
                mtype: 0,
                body: [0u8; mq_msgsz(CHUNK_PAYLOAD) + 1],
            };
            let mut checked = 0u64;
            loop {
                if crate::is_stopped() {
                    return Err(io::Error::from_raw_os_error(libc::ECANCELED));
                }
                let now = now_ns()?;
                if checked == 0 || now.saturating_sub(checked) >= PEER_NS {
                    self.sweep(&mut rx, now)?;
                    checked = now;
                }
                let n = unsafe {
                    libc::msgrcv(
                        qid,
                        (&mut raw as *mut RawMsg).cast(),
                        raw.body.len(),
                        want_type,
                        libc::IPC_NOWAIT | libc::MSG_NOERROR,
                    )
                };
                if n < 0 {
                    let e = io::Error::last_os_error();
                    if matches!(e.raw_os_error(), Some(libc::EINTR) | Some(libc::ENOMSG)) {
                        nap()?;
                        continue;
                    }
                    if !self.server
                        && matches!(e.raw_os_error(), Some(libc::EIDRM) | Some(libc::EINVAL))
                    {
                        return Err(io::Error::from_raw_os_error(libc::ECONNRESET));
                    }
                    return Err(e);
                }
                let len = n as usize;
                let Some(chunk) = MqChunk::decode_body(raw.mtype, &raw.body[..len]) else {
                    return Err(io::Error::from_raw_os_error(libc::EPROTO));
                };
                if chunk.client_id == 0
                    || chunk.client_id > self.slots
                    || (!self.server && chunk.client_id != self.id)
                {
                    return Err(io::Error::from_raw_os_error(libc::EPROTO));
                }
                let slot = (chunk.client_id - 1) as usize;
                if self.dead[slot].load(Ordering::Acquire) {
                    if !self.server || rx.bye_blocked[slot] || !chunk.is_bye(len) {
                        continue;
                    }
                    rx.assembler.clear_id(chunk.client_id);
                }
                match rx.assembler.assemble(&chunk, len, out, now) {
                    AssembleStatus::Incomplete => {}
                    AssembleStatus::Complete(hdr, is_bye) => {
                        if is_bye {
                            if self.server {
                                rx.bye_blocked[slot] = true;
                            }
                            rx.assembler.clear_id(hdr.client_id);
                            self.retire_flag(hdr.client_id)?;
                        }
                        return Ok(hdr);
                    }
                    AssembleStatus::Malformed => {
                        if self.server {
                            rx.bye_blocked[slot] = true;
                        }
                        rx.assembler.clear_id(chunk.client_id);
                        self.retire_flag(chunk.client_id)?;
                        if !self.server {
                            return Err(io::Error::from_raw_os_error(libc::EPROTO));
                        }
                    }
                }
            }
        }

        pub fn destroy(&mut self) {
            if self.server
                && self.owned
                && sysv_destroy(
                    SysvKind::Mq,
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

    impl Drop for MqChannel {
        fn drop(&mut self) {
            if self.record_fd >= 0 {
                let _ = close_fd(self.record_fd);
            }
            if self.meta_fd >= 0 {
                let _ = close_fd(self.meta_fd);
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use std::io;

    use crate::ipc::IpcConfig;
    use crate::proto::MsgHdr;

    pub struct MqChannel;

    impl MqChannel {
        pub fn open_server(_key: &str, _cfg: &IpcConfig) -> io::Result<Self> {
            // shortcut: macOS libc crate omits SysV MQ declarations and msgmax=2048B < 8000B chunks, run on Linux.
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

pub use platform::MqChannel;
