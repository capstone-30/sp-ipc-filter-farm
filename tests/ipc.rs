use std::fs;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use ipc_filter_farm::ipc::owned::{PshmRecord, pshm_name, pshm_read, pshm_write};
use ipc_filter_farm::ipc::{
    BackendKind, IpcConfig, close_fd, meta, nap, pio_read, pio_write, stat_owned, team_key,
    unlink_path,
};
use ipc_filter_farm::proto::{APP_SLOTS, IPC_MAGIC, MSG_BYE, MSG_REQ, MSG_RESP, MsgHdr, fnv1a32};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("ipcff-ipc-{tag}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn key(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_string()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn reap_ok(pid: libc::pid_t) {
    let mut status: libc::c_int = 0;
    assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
    assert!(
        libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0,
        "child exited abnormally: {status}"
    );
}

#[test]
fn ipc_util_hardlink_pio_and_nap() {
    let dir = TempDir::new("util");
    let path = dir.0.join("file");
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let fd = f.as_raw_fd();
    assert_eq!(stat_owned(fd).unwrap().st_size, 0);

    // Hard link (nlink > 1) must be rejected with EPERM
    let link = dir.0.join("file.link");
    fs::hard_link(&path, &link).unwrap();
    assert_eq!(
        stat_owned(fd).unwrap_err().raw_os_error(),
        Some(libc::EPERM)
    );
    fs::remove_file(&link).unwrap();
    assert!(stat_owned(fd).is_ok());

    let out = 0x0123_4567_89ab_cdefu64.to_ne_bytes();
    let mut buf = [0u8; 8];
    pio_write(fd, &out, 0).unwrap();
    pio_read(fd, &mut buf, 0).unwrap();
    assert_eq!(buf, out);

    let mut big = [0u8; 16];
    assert_eq!(
        pio_read(fd, &mut big, 0).unwrap_err().raw_os_error(),
        Some(libc::EIO)
    );

    // Pipe fd rejected as non-regular file
    let mut pfd = [0; 2];
    assert_eq!(unsafe { libc::pipe(pfd.as_mut_ptr()) }, 0);
    assert_eq!(
        stat_owned(pfd[0]).unwrap_err().raw_os_error(),
        Some(libc::EPERM)
    );
    close_fd(pfd[0]).unwrap();
    close_fd(pfd[1]).unwrap();
    drop(f);

    let ps = path.to_str().unwrap();
    unlink_path(ps).unwrap();
    unlink_path(ps).unwrap();

    // Test nap cancellation in an isolated child so global STOP never races sibling tests.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        ipc_filter_farm::reset_stop();
        assert!(nap().is_ok());
        ipc_filter_farm::request_stop();
        assert_eq!(nap().unwrap_err().raw_os_error(), Some(libc::ECANCELED));
        unsafe { libc::_exit(0) };
    }
    reap_ok(pid);
}

#[test]
fn team_keys_and_pshm_record_validation() {
    for team in 1..=99u32 {
        for purpose in 0..4u32 {
            assert_eq!(
                team_key(team, purpose).unwrap(),
                (60_000 + team * 10 + purpose) as libc::key_t
            );
        }
        assert_eq!(pshm_name(team).unwrap(), format!("/osproject_{team}_shm"));
    }
    assert_eq!(
        team_key(0, 0).unwrap_err().raw_os_error(),
        Some(libc::EINVAL)
    );
    assert_eq!(
        team_key(100, 0).unwrap_err().raw_os_error(),
        Some(libc::EINVAL)
    );
    assert_eq!(
        team_key(1, 4).unwrap_err().raw_os_error(),
        Some(libc::EINVAL)
    );
    assert_eq!(pshm_name(0).unwrap_err().raw_os_error(), Some(libc::EINVAL));
    assert_eq!(
        pshm_name(100).unwrap_err().raw_os_error(),
        Some(libc::EINVAL)
    );

    let dir = TempDir::new("pshm-rec");
    let path = dir.0.join("rec");
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let fd = f.as_raw_fd();
    let mut rec = PshmRecord {
        magic: IPC_MAGIC,
        inode: 1,
        ..PshmRecord::default()
    };
    rec.set_name(&pshm_name(99).unwrap()).unwrap();
    pshm_write(fd, &rec).unwrap();
    assert_eq!(
        pshm_read(fd).unwrap().unwrap().name_str(),
        Some("/osproject_99_shm")
    );

    for bad in [
        "/osproject_0_shm",
        "/osproject_100_shm",
        "/osproject_01_shm",
        "/osproject_+1_shm",
        "/osproject_1_shm/other",
        "/osproject_1_shm.extra",
        "/other",
    ] {
        rec.set_name(bad).unwrap();
        pshm_write(fd, &rec).unwrap();
        assert_eq!(
            pshm_read(fd).unwrap_err().raw_os_error(),
            Some(libc::EPROTO),
            "expected EPROTO for {bad}"
        );
    }
    rec.name.fill(b'x');
    pshm_write(fd, &rec).unwrap();
    assert_eq!(
        pshm_read(fd).unwrap_err().raw_os_error(),
        Some(libc::EPROTO)
    );
}

#[test]
fn meta_claim_retire_and_startup_handshake() {
    let dir = TempDir::new("meta");
    let path = dir.0.join("m");
    let f = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let fd = f.as_raw_fd();
    assert_eq!(meta::load(fd).unwrap_err().raw_os_error(), Some(libc::EIO));
    pio_write(fd, b"keep", 0).unwrap();
    let cfg = IpcConfig {
        size: 1,
        depth: 1,
        team: 51,
        payload_bytes: 0,
        slot_count: APP_SLOTS,
        warmup: 0,
    };
    let m = meta::begin(fd, 0, "fifo", &cfg).unwrap();
    assert_eq!(meta::load(fd).unwrap(), m);
    meta::claim_id(fd, 1, APP_SLOTS).unwrap();
    meta::claim_id(fd, 2, APP_SLOTS).unwrap();
    assert_eq!(
        meta::claim_id(fd, 1, APP_SLOTS).unwrap_err().raw_os_error(),
        Some(libc::EADDRINUSE)
    );
    assert!(!meta::id_retired(fd, 1, APP_SLOTS).unwrap());
    meta::retire_id(fd, 1, APP_SLOTS).unwrap();
    assert!(meta::id_retired(fd, 1, APP_SLOTS).unwrap());
    assert!(!meta::id_retired(fd, 2, APP_SLOTS).unwrap());
    let mut prefix = [0u8; 4];
    pio_read(fd, &mut prefix, 0).unwrap();
    assert_eq!(&prefix, b"keep");

    // Stale ready=1 without an active server lock must time out
    let mut stale = m;
    stale.ready = 1;
    meta::store(fd, &stale).unwrap();
    assert_eq!(
        meta::wait_ready(fd, 40).unwrap_err().raw_os_error(),
        Some(libc::ETIMEDOUT)
    );
}

fn run_loopback_and_team_isolation(kind: BackendKind, team_a: u32, team_b: u32) {
    let dir = TempDir::new(kind.as_str());
    let key_a = dir.key("one");
    let key_b = dir.key("two");
    let cfg_a = IpcConfig {
        size: 16,
        depth: 2,
        team: team_a,
        payload_bytes: 0,
        slot_count: APP_SLOTS,
        warmup: 0,
    };
    let mut cfg_b = cfg_a;
    cfg_b.team = team_b;

    let mut srv_a = kind.open_server(&key_a, &cfg_a).unwrap();
    if kind != BackendKind::Fifo {
        assert_eq!(
            kind.open_server(&key_b, &cfg_a)
                .err()
                .unwrap()
                .raw_os_error(),
            Some(libc::EEXIST)
        );
    }
    let mut srv_b = kind.open_server(&key_b, &cfg_b).unwrap();

    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        drop(srv_a);
        drop(srv_b);
        // Mismatched team/warmup/payload_bytes must fail without consuming client ID 1
        assert!(kind.open_client(&key_a, 1, &cfg_b).is_err());
        let mut wrong = cfg_a;
        wrong.warmup = 1;
        assert!(kind.open_client(&key_a, 1, &wrong).is_err());
        wrong = cfg_a;
        wrong.payload_bytes = 64;
        assert!(kind.open_client(&key_a, 1, &wrong).is_err());

        let payload: Vec<u8> = (0..cfg_a.payload_size()).map(|i| (i * 13) as u8).collect();
        let sum = fnv1a32(&payload);
        let mut hdr = MsgHdr {
            magic: IPC_MAGIC,
            msg_type: MSG_REQ,
            client_id: 1,
            seq: 7,
            payload_len: payload.len() as u32,
            checksum: sum,
            ..MsgHdr::default()
        };
        let mut rx = vec![0u8; payload.len()];
        for (k, cfg) in [(&key_a, &cfg_a), (&key_b, &cfg_b)] {
            let cli = kind.open_client(k, 1, cfg).unwrap();
            hdr.msg_type = MSG_REQ;
            cli.send(&hdr, &payload).unwrap();
            let resp = cli.recv(&mut rx).unwrap();
            assert_eq!(resp.msg_type, MSG_RESP);
            assert_eq!(resp.seq, 7);
            assert_eq!(rx, payload);
            let bye = MsgHdr {
                magic: IPC_MAGIC,
                msg_type: MSG_BYE,
                client_id: 1,
                checksum: fnv1a32(&[]),
                ..MsgHdr::default()
            };
            cli.send(&bye, &[]).unwrap();
        }
        unsafe { libc::_exit(0) };
    }

    for srv in [&mut srv_a, &mut srv_b] {
        let mut buf = vec![0u8; cfg_a.payload_size()];
        let mut h = srv.recv(&mut buf).unwrap();
        assert_eq!(h.msg_type, MSG_REQ);
        assert_eq!(h.seq, 7);
        h.msg_type = MSG_RESP;
        srv.send(&h, &buf).unwrap();
        let bye = srv.recv(&mut buf).unwrap();
        assert_eq!(bye.msg_type, MSG_BYE);
    }
    reap_ok(pid);
    srv_b.destroy();
    srv_a.destroy();
}

#[test]
fn fifo_loopback_and_team_isolation() {
    run_loopback_and_team_isolation(BackendKind::Fifo, 52, 53);
}

#[test]
fn pipe_protocol_partial_eof_and_spoofed_id_isolation() {
    use ipc_filter_farm::options::ignore_sigpipe;
    use ipc_filter_farm::proto::MSG_HDR_SIZE;

    ignore_sigpipe().unwrap();
    for spoof in [false, true] {
        let dir = TempDir::new(if spoof { "pipe-spoof" } else { "pipe-eof" });
        let key = dir.key("k");
        let cfg = IpcConfig {
            size: 1,
            depth: 1,
            team: 1,
            payload_bytes: 64,
            slot_count: APP_SLOTS,
            warmup: 0,
        };
        let mut fds = [[0 as libc::c_int; 4]; 2];
        for slot in &mut fds {
            assert_eq!(unsafe { libc::pipe(slot[0..2].as_mut_ptr()) }, 0);
            assert_eq!(unsafe { libc::pipe(slot[2..4].as_mut_ptr()) }, 0);
        }
        let make_env = |id: usize| -> String {
            let mut s = String::new();
            for i in 0..APP_SLOTS as usize {
                let (rd, wr) = match fds.get(i) {
                    Some(slot) if id == 0 => (slot[0], slot[3]),
                    Some(slot) if i == id - 1 => (slot[2], slot[1]),
                    _ => (-1, -1),
                };
                s.push_str(&format!("{rd}:{wr},"));
            }
            s
        };
        let env0 = std::ffi::CString::new(make_env(0)).unwrap();
        let env1 = std::ffi::CString::new(make_env(1)).unwrap();
        let env2 = std::ffi::CString::new(make_env(2)).unwrap();
        let env_k = std::ffi::CString::new("IPCFF_PIPE_FDS").unwrap();

        let mut children = [0; 2];
        for (idx, env_v) in [&env1, &env2].iter().enumerate() {
            let id = (idx + 1) as u32;
            let pid = unsafe { libc::fork() };
            assert!(pid >= 0);
            if pid == 0 {
                for (i, slot) in fds.iter().enumerate() {
                    let (keep_rd, keep_wr) = if i == idx {
                        (slot[2], slot[1])
                    } else {
                        (-1, -1)
                    };
                    for &fd in slot {
                        if fd != keep_rd && fd != keep_wr {
                            unsafe { libc::close(fd) };
                        }
                    }
                }
                unsafe { libc::setenv(env_k.as_ptr(), env_v.as_ptr(), 1) };
                let ch = BackendKind::Pipe.open_client(&key, id, &cfg).unwrap();
                let mut data = [42u8; 64];
                let mut h = MsgHdr {
                    magic: IPC_MAGIC,
                    msg_type: MSG_REQ,
                    client_id: id,
                    seq: 3,
                    payload_len: 64,
                    checksum: fnv1a32(&data),
                    ..MsgHdr::default()
                };
                if id == 1 {
                    h.client_id = 2;
                    let raw = h.to_bytes();
                    let n = if spoof { MSG_HDR_SIZE } else { 7 };
                    assert_eq!(
                        unsafe { libc::write(fds[0][1], raw.as_ptr().cast(), n) },
                        n as isize
                    );
                } else {
                    ch.send(&h, &data).unwrap();
                    data.fill(0);
                    let resp = ch.recv(&mut data).unwrap();
                    assert_eq!(resp.msg_type, MSG_RESP);
                    assert_eq!(resp.client_id, id);
                    assert_eq!(fnv1a32(&data), resp.checksum);
                    assert_eq!(data[0], 42);
                }
                drop(ch);
                unsafe { libc::_exit(0) };
            }
            children[idx] = pid;
        }
        // Run server side in a forked child so parent env stays untouched
        let srv_pid = unsafe { libc::fork() };
        assert!(srv_pid >= 0);
        if srv_pid == 0 {
            for slot in &fds {
                for &fd in slot {
                    if fd != slot[0] && fd != slot[3] {
                        unsafe { libc::close(fd) };
                    }
                }
            }
            unsafe { libc::setenv(env_k.as_ptr(), env0.as_ptr(), 1) };
            let mut srv = BackendKind::Pipe.open_server(&key, &cfg).unwrap();
            let mut buf = [0u8; 64];
            let mut h = srv.recv(&mut buf).unwrap();
            assert_eq!(h.client_id, 2);
            assert_eq!(h.seq, 3);
            h.msg_type = MSG_RESP;
            srv.send(&h, &buf).unwrap();
            // Wait until client 2 closes its read end before verifying EPIPE
            for _ in 0..100 {
                if srv.send(&h, &buf).is_err() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            ipc_filter_farm::request_stop();
            assert_eq!(
                srv.recv(&mut buf).unwrap_err().raw_os_error(),
                Some(libc::ECANCELED)
            );
            srv.destroy();
            unsafe { libc::_exit(0) };
        }
        for slot in &fds {
            for &fd in slot {
                close_fd(fd).unwrap();
            }
        }
        reap_ok(children[0]);
        reap_ok(children[1]);
        reap_ok(srv_pid);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn sysv_shm_loopback_reverse_and_collision() {
    run_loopback_and_team_isolation(BackendKind::SysvShm, 54, 55);

    // Reverse out-of-order responses with odd 27B stride (depth=4)
    let dir = TempDir::new("shm-rev");
    let key = dir.key("rev");
    let cfg = IpcConfig {
        size: 3,
        depth: 4,
        team: 56,
        payload_bytes: 0,
        slot_count: APP_SLOTS,
        warmup: 0,
    };
    let mut srv = BackendKind::SysvShm.open_server(&key, &cfg).unwrap();
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        drop(srv);
        let cli = BackendKind::SysvShm.open_client(&key, 1, &cfg).unwrap();
        for base in (0..40u32).step_by(4) {
            for j in 0..4u32 {
                let data = [(base + j) as u8; 27];
                let h = MsgHdr {
                    magic: IPC_MAGIC,
                    msg_type: MSG_REQ,
                    client_id: 1,
                    seq: base + j,
                    width: 3,
                    height: 3,
                    channels: 3,
                    payload_len: 27,
                    checksum: fnv1a32(&data),
                    ..MsgHdr::default()
                };
                cli.send(&h, &data).unwrap();
            }
            for j in 0..4u32 {
                let mut rx = [0u8; 27];
                let h = cli.recv(&mut rx).unwrap();
                assert_eq!(h.msg_type, MSG_RESP);
                assert_eq!(h.seq, base + 3 - j);
                assert_eq!(rx, [(base + 3 - j) as u8; 27]);
            }
        }
        let bye = MsgHdr {
            magic: IPC_MAGIC,
            msg_type: MSG_BYE,
            client_id: 1,
            checksum: fnv1a32(&[]),
            ..MsgHdr::default()
        };
        cli.send(&bye, &[]).unwrap();
        unsafe { libc::_exit(0) };
    }
    let mut batch_h = [MsgHdr::default(); 4];
    let mut batch_d = [[0u8; 27]; 4];
    let mut cnt = 0usize;
    loop {
        let mut buf = [0u8; 27];
        let h = srv.recv(&mut buf).unwrap();
        if h.msg_type == MSG_BYE {
            break;
        }
        batch_h[cnt] = h;
        batch_d[cnt] = buf;
        cnt += 1;
        if cnt == 4 {
            for k in (0..4).rev() {
                batch_h[k].msg_type = MSG_RESP;
                srv.send(&batch_h[k], &batch_d[k]).unwrap();
            }
            cnt = 0;
        }
    }
    reap_ok(pid);
    srv.destroy();

    // Unrecorded foreign semaphore is preserved on collision and partial SHM is cleaned up
    let col_key = dir.key("col");
    fs::write(&col_key, b"").unwrap();
    let sk = team_key(57, 2).unwrap();
    let ek = team_key(57, 3).unwrap();
    let foreign_sem = unsafe { libc::semget(ek, 16, libc::IPC_CREAT | libc::IPC_EXCL | 0o600) };
    assert!(foreign_sem >= 0);
    let col_cfg = IpcConfig {
        size: 3,
        depth: 1,
        team: 57,
        payload_bytes: 0,
        slot_count: APP_SLOTS,
        warmup: 0,
    };
    assert_eq!(
        BackendKind::SysvShm
            .open_server(&col_key, &col_cfg)
            .err()
            .unwrap()
            .raw_os_error(),
        Some(libc::EEXIST)
    );
    assert!(unsafe { libc::semctl(foreign_sem, 0, libc::GETVAL) } >= 0);
    assert_eq!(unsafe { libc::shmget(sk, 0, 0) }, -1);
    assert_eq!(unsafe { libc::semctl(foreign_sem, 0, libc::IPC_RMID) }, 0);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_sysv_mq_and_posix_shm_loopback() {
    run_loopback_and_team_isolation(BackendKind::SysvMq, 58, 59);
    run_loopback_and_team_isolation(BackendKind::PosixShm, 60, 61);
}
