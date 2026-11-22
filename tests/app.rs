use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use ipc_filter_farm::filter::apply;
use ipc_filter_farm::ipc::{BackendKind, IpcConfig};
use ipc_filter_farm::ppm::{ppm_gen, ppm_load};
use ipc_filter_farm::proto::{
    APP_SLOTS, Filter, IPC_MAGIC, MSG_BYE, MSG_ERR, MSG_REQ, MSG_RESP, MsgHdr, fnv1a32,
};

const BIN: &str = env!("CARGO_BIN_EXE_ipc-filter-farm");

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("ipcff-app-{tag}-{}-{id}", std::process::id()));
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

fn has_leftover(dir: &TempDir, prefix: &str) -> bool {
    fs::read_dir(&dir.0)
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(&format!("{prefix}.")))
        })
}

#[test]
fn cli_help_and_invalid_options_single_line_stderr() {
    for sub in [
        "server",
        "client",
        "pipe-run",
        "clean-ipc",
        "inspect",
        "aggregate",
    ] {
        let out = Command::new(BIN).args([sub, "--help"]).output().unwrap();
        assert!(out.status.success(), "{sub} --help failed");
    }
    let out = Command::new(BIN).arg("--help").output().unwrap();
    assert!(out.status.success());

    for bad in [
        "--count=0",
        "--id=0",
        "--size=2049",
        "--depth=17",
        "--filter=bad",
        "--count=4294967296",
        "--warmup=4294967296",
        "--team=0",
        "--team=100",
    ] {
        let out = Command::new(BIN)
            .args([
                "client",
                "--ipc=fifo",
                "--id=1",
                "--filter=gray",
                "--count=10",
                bad,
            ])
            .output()
            .unwrap();
        assert!(!out.status.success(), "expected failure for {bad}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            err.lines().count(),
            1,
            "expected 1-line stderr for {bad}: {err}"
        );
    }

    // Direct pipe client without pipe-run fails
    let out = Command::new(BIN)
        .args([
            "client",
            "--ipc=pipe",
            "--id=1",
            "--filter=gray",
            "--count=1",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn pipe_run_filters_inplace_gray_and_basic_mode() {
    let dir = TempDir::new("pipe-run");
    let key = dir.key("p1");
    let out = Command::new(BIN)
        .current_dir(&dir.0)
        .args([
            "pipe-run",
            "--clients=2",
            "--filter=gray,edge",
            "--size=32",
            "--depth=4",
            "--count=20",
            "--warmup=5",
            "--quiet",
            &format!("--key={key}"),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "pipe-run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!has_leftover(&dir, "p1"));

    // Verify saved PPM outputs match direct filter::apply pixel-for-pixel
    let src = ppm_gen(32, 32).unwrap();
    let (w1, h1, gray_out) = ppm_load(&dir.0.join("client-1-output.ppm")).unwrap();
    let (w2, h2, edge_out) = ppm_load(&dir.0.join("client-2-output.ppm")).unwrap();
    assert_eq!((w1, h1, w2, h2), (32, 32, 32, 32));
    let mut expected_gray = vec![0u8; src.len()];
    let mut expected_edge = vec![0u8; src.len()];
    apply(Filter::Gray, &src, &mut expected_gray, 32, 32).unwrap();
    apply(Filter::Edge, &src, &mut expected_edge, 32, 32).unwrap();
    assert_eq!(gray_out, expected_gray);
    assert_eq!(edge_out, expected_edge);

    // --inplace-gray produces byte-identical GRAY output
    let dir2 = TempDir::new("pipe-inplace");
    let key2 = dir2.key("p2");
    let out2 = Command::new(BIN)
        .current_dir(&dir2.0)
        .args([
            "pipe-run",
            "--clients=1",
            "--filter=gray",
            "--size=32",
            "--depth=8",
            "--count=20",
            "--warmup=5",
            "--quiet",
            "--inplace-gray",
            &format!("--key={key2}"),
        ])
        .output()
        .unwrap();
    assert!(out2.status.success());
    let (_, _, inplace_out) = ppm_load(&dir2.0.join("client-1-output.ppm")).unwrap();
    assert_eq!(inplace_out, expected_gray);

    // --basic echo mode with 4 clients
    let key3 = dir2.key("p3");
    let out3 = Command::new(BIN)
        .current_dir(&dir2.0)
        .args([
            "pipe-run",
            "--basic",
            "--clients=4",
            "--bytes=1024",
            "--depth=4",
            "--count=16",
            "--warmup=2",
            "--quiet",
            &format!("--key={key3}"),
        ])
        .output()
        .unwrap();
    assert!(
        out3.status.success(),
        "pipe-run --basic failed: {}",
        String::from_utf8_lossy(&out3.stderr)
    );
    let stdout3 = String::from_utf8_lossy(&out3.stdout);
    assert!(stdout3.contains("basic: messages/s="));
    assert!(stdout3.contains("matched=16 mismatches=0"));

    // Existing log file in --output dir must fail without overwriting it
    let out_dir = dir2.0.join("existing-out");
    fs::create_dir(&out_dir).unwrap();
    fs::write(out_dir.join("server.log"), b"keep\n").unwrap();
    let out4 = Command::new(BIN)
        .current_dir(&dir2.0)
        .args([
            "pipe-run",
            "--clients=1",
            "--size=16",
            "--count=1",
            "--quiet",
            "--no-save",
            &format!("--key={}", dir2.key("p4")),
            &format!("--output={}", out_dir.display()),
        ])
        .output()
        .unwrap();
    assert!(!out4.status.success());
    assert_eq!(
        fs::read_to_string(out_dir.join("server.log")).unwrap(),
        "keep\n"
    );
}

fn run_server_clients_e2e(backend: &str, team: u32) {
    let dir = TempDir::new(backend);
    let key = dir.key("k");
    let server = Command::new(BIN)
        .current_dir(&dir.0)
        .args([
            "server",
            &format!("--ipc={backend}"),
            &format!("--team={team}"),
            &format!("--key={key}"),
            "--size=32",
            "--depth=4",
            "--clients=2",
            "--count=40",
            "--warmup=5",
            "--quiet",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // inspect waits until ready=1 and prints metadata
    let insp = Command::new(BIN).args(["inspect", &key]).output().unwrap();
    assert!(
        insp.status.success(),
        "inspect failed: {}",
        String::from_utf8_lossy(&insp.stderr)
    );
    let insp_out = String::from_utf8_lossy(&insp.stdout);
    assert!(insp_out.contains(&format!("backend={backend} team={team} size=32")));

    let c1 = Command::new(BIN)
        .current_dir(&dir.0)
        .args([
            "client",
            &format!("--ipc={backend}"),
            &format!("--team={team}"),
            &format!("--key={key}"),
            "--size=32",
            "--depth=4",
            "--id=1",
            "--filter=gray",
            "--count=40",
            "--warmup=5",
            "--quiet",
        ])
        .output();
    let c2 = Command::new(BIN)
        .current_dir(&dir.0)
        .args([
            "client",
            &format!("--ipc={backend}"),
            &format!("--team={team}"),
            &format!("--key={key}"),
            "--size=32",
            "--depth=4",
            "--id=2",
            "--filter=blur",
            "--count=40",
            "--warmup=5",
            "--no-save",
            "--quiet",
        ])
        .output();
    let o1 = c1.unwrap();
    let o2 = c2.unwrap();
    let srv_out = server.wait_with_output().unwrap();

    assert!(
        o1.status.success(),
        "c1: {}",
        String::from_utf8_lossy(&o1.stderr)
    );
    assert!(
        o2.status.success(),
        "c2: {}",
        String::from_utf8_lossy(&o2.stderr)
    );
    assert!(
        srv_out.status.success(),
        "server: {}",
        String::from_utf8_lossy(&srv_out.stderr)
    );
    let s1 = String::from_utf8_lossy(&o1.stdout);
    assert!(s1.contains("matched=40 mismatches=0 warmup=5"));
    for label in ["p50=", "p95=", "p99=", "max=", "mean="] {
        assert!(s1.contains(label), "missing {label} in {s1}");
    }
    assert!(!dir.0.join("client-2-output.ppm").exists());
    assert!(!has_leftover(&dir, "k"));
}

#[test]
fn server_client_end_to_end_fifo() {
    run_server_clients_e2e("fifo", 62);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_server_client_end_to_end_sysv_shm() {
    run_server_clients_e2e("sysv_shm", 63);
}

#[test]
fn server_protocol_errors_and_corrupt_bye() {
    let dir = TempDir::new("app-proto");
    let key = dir.key("p");
    let mut srv = Command::new(BIN)
        .args([
            "server",
            "--ipc=fifo",
            &format!("--key={key}"),
            "--size=16",
            "--clients=1",
            "--quiet",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let cfg = IpcConfig {
        size: 16,
        depth: 1,
        team: 1,
        payload_bytes: 0,
        slot_count: APP_SLOTS,
        warmup: 0,
    };
    let ch = BackendKind::Fifo.open_client(&key, 1, &cfg).unwrap();
    let src: Vec<u8> = (0..16 * 16 * 3).map(|i| i as u8).collect();
    let req = MsgHdr {
        magic: IPC_MAGIC,
        msg_type: MSG_REQ,
        client_id: 1,
        seq: 0,
        filter: Filter::Gray as u32,
        width: 16,
        height: 16,
        channels: 3,
        payload_len: src.len() as u32,
        checksum: fnv1a32(&src),
        t_send_ns: 1,
    };
    let mut rx = vec![0u8; src.len()];
    for i in 0..8u32 {
        let mut bad = req;
        bad.seq = i;
        match i {
            0 => bad.width -= 1,
            1 => bad.height -= 1,
            2 => bad.channels = 4,
            3 => bad.filter = 99,
            4 => bad.msg_type = MSG_RESP,
            5 => bad.payload_len -= 1,
            6 => bad.checksum ^= 1,
            _ => bad.msg_type = MSG_BYE,
        }
        let pay = &src[..bad.payload_len as usize];
        ch.send(&bad, pay).unwrap();
        let resp = ch.recv(&mut rx).unwrap();
        assert_eq!(resp.msg_type, MSG_ERR, "case {i}");
        assert_eq!(resp.payload_len, 0);
        assert_eq!(resp.seq, i);
    }
    // Follow-up valid request succeeds, then clean BYE exits server 0
    let mut ok_req = req;
    ok_req.seq = 8;
    ch.send(&ok_req, &src).unwrap();
    let resp = ch.recv(&mut rx).unwrap();
    assert_eq!(resp.msg_type, MSG_RESP);
    assert_eq!(resp.seq, 8);
    let mut expected = vec![0u8; src.len()];
    apply(Filter::Gray, &src, &mut expected, 16, 16).unwrap();
    assert_eq!(rx, expected);

    let bye = MsgHdr {
        magic: IPC_MAGIC,
        msg_type: MSG_BYE,
        client_id: 1,
        checksum: fnv1a32(&[]),
        ..MsgHdr::default()
    };
    ch.send(&bye, &[]).unwrap();
    drop(ch);
    assert!(srv.wait().unwrap().success());

    // Corrupt BYE checksum must fail the server
    let key2 = dir.key("bad-bye");
    let srv2 = Command::new(BIN)
        .args([
            "server",
            "--ipc=fifo",
            &format!("--key={key2}"),
            "--size=16",
            "--clients=1",
            "--quiet",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let ch2 = BackendKind::Fifo.open_client(&key2, 1, &cfg).unwrap();
    let bad_bye = MsgHdr {
        magic: IPC_MAGIC,
        msg_type: MSG_BYE,
        client_id: 1,
        checksum: fnv1a32(&[]) ^ 1,
        ..MsgHdr::default()
    };
    ch2.send(&bad_bye, &[]).unwrap();
    drop(ch2);
    let out2 = srv2.wait_with_output().unwrap();
    assert!(!out2.status.success());
    assert!(!out2.stderr.is_empty());
}

#[test]
fn client_accepts_reverse_and_rejects_duplicate_unsent_or_tampered_timestamp() {
    let cfg = IpcConfig {
        size: 1,
        depth: 2,
        team: 1,
        payload_bytes: 0,
        slot_count: APP_SLOTS,
        warmup: 0,
    };
    for mode in 0..4u32 {
        let dir = TempDir::new(&format!("cli-proto-{mode}"));
        let key = dir.key("k");
        let mut srv = BackendKind::Fifo.open_server(&key, &cfg).unwrap();
        let mut child = Command::new(BIN)
            .args([
                "client",
                "--ipc=fifo",
                &format!("--key={key}"),
                "--size=1",
                "--depth=2",
                "--id=1",
                "--filter=gray",
                "--count=4",
                "--no-save",
                "--quiet",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let batches = if mode == 0 { 2 } else { 1 };
        for batch in 0..batches {
            let mut hs = [MsgHdr::default(); 2];
            let mut ds = [[0u8; 3]; 2];
            for i in 0..2 {
                hs[i] = srv.recv(&mut ds[i]).unwrap();
                assert_eq!(hs[i].msg_type, MSG_REQ);
                assert_eq!(hs[i].seq, batch * 2 + i as u32);
                hs[i].msg_type = MSG_RESP;
            }
            if mode == 2 {
                hs[1].seq = 2; // unsent seq under W=2
            }
            if mode == 3 {
                hs[1].t_send_ns += 1;
            }
            srv.send(&hs[1], &ds[1]).unwrap();
            if mode == 1 {
                srv.send(&hs[1], &ds[1]).unwrap(); // duplicate seq
            }
            if mode == 0 {
                srv.send(&hs[0], &ds[0]).unwrap();
            }
        }
        if mode == 0 {
            let mut dummy = [0u8; 3];
            assert_eq!(srv.recv(&mut dummy).unwrap().msg_type, MSG_BYE);
        }
        let status = child.wait().unwrap();
        assert_eq!(status.success(), mode == 0, "mode {mode}");
        srv.destroy();
    }
}

#[test]
fn clean_ipc_refuses_active_cleans_after_sigkill_and_preserves_foreign_files() {
    #[cfg(target_os = "linux")]
    let targets: &[(&str, u32)] = &[
        ("fifo", 64),
        ("sysv_mq", 68),
        ("sysv_shm", 65),
        ("posix_shm", 69),
    ];
    #[cfg(not(target_os = "linux"))]
    let targets: &[(&str, u32)] = &[("fifo", 64)];
    for &(backend, team) in targets {
        let dir = TempDir::new(&format!("clean-{backend}"));
        let key = dir.key("k");
        let mut srv = Command::new(BIN)
            .args([
                "server",
                &format!("--ipc={backend}"),
                &format!("--team={team}"),
                &format!("--key={key}"),
                "--size=16",
                "--quiet",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Wait for ready via inspect
        assert!(
            Command::new(BIN)
                .args(["inspect", &key])
                .output()
                .unwrap()
                .status
                .success()
        );

        // Active server must refuse clean-ipc
        assert!(
            !Command::new(BIN)
                .args(["clean-ipc", &key])
                .output()
                .unwrap()
                .status
                .success()
        );

        // SIGKILL server -> clean-ipc reclaims resources -> repeated clean-ipc succeeds
        unsafe { libc::kill(srv.id() as libc::pid_t, libc::SIGKILL) };
        let _ = srv.wait();
        assert!(
            Command::new(BIN)
                .args(["clean-ipc", &key])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(!has_leftover(&dir, "k"));
        assert!(
            Command::new(BIN)
                .args(["clean-ipc", &key])
                .output()
                .unwrap()
                .status
                .success()
        );
    }

    // Foreign regular file replacing a FIFO must abort clean-ipc and be preserved
    let dir = TempDir::new("clean-foreign");
    let key = dir.key("k");
    let mut srv = Command::new(BIN)
        .args([
            "server",
            "--ipc=fifo",
            &format!("--key={key}"),
            "--size=16",
            "--quiet",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert!(
        Command::new(BIN)
            .args(["inspect", &key])
            .output()
            .unwrap()
            .status
            .success()
    );
    unsafe { libc::kill(srv.id() as libc::pid_t, libc::SIGKILL) };
    let _ = srv.wait();
    let req1 = format!("{key}.req.1");
    fs::remove_file(&req1).unwrap();
    fs::write(&req1, b"keep\n").unwrap();
    assert!(
        !Command::new(BIN)
            .args(["clean-ipc", &key])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(fs::read_to_string(&req1).unwrap(), "keep\n");
    fs::remove_file(&req1).unwrap();
    assert!(
        Command::new(BIN)
            .args(["clean-ipc", &key])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn sigint_graceful_shutdown_cleans_resources() {
    let dir = TempDir::new("sigint");
    let key = dir.key("k");
    let mut srv = Command::new(BIN)
        .args([
            "server",
            "--ipc=fifo",
            &format!("--key={key}"),
            "--size=16",
            "--quiet",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert!(
        Command::new(BIN)
            .args(["inspect", &key])
            .output()
            .unwrap()
            .status
            .success()
    );
    let mut cli = Command::new(BIN)
        .args([
            "client",
            "--ipc=fifo",
            &format!("--key={key}"),
            "--size=16",
            "--id=1",
            "--filter=gray",
            "--count=100000",
            "--no-save",
            "--quiet",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(120));
    unsafe { libc::kill(cli.id() as libc::pid_t, libc::SIGINT) };
    assert!(cli.wait().unwrap().success());
    unsafe { libc::kill(srv.id() as libc::pid_t, libc::SIGINT) };
    assert!(srv.wait().unwrap().success());
    assert!(!has_leftover(&dir, "k"));
}

#[cfg(target_os = "linux")]
#[test]
fn linux_full_csv_aggregate_mq_posix_and_thread_counts() {
    for (backend, team) in [("sysv_mq", 66u32), ("posix_shm", 67u32)] {
        run_server_clients_e2e(backend, team);
    }

    // pipe-run with --output writes client CSVs, cpu CSVs, and server.cpu.csv for aggregate
    let dir = TempDir::new("linux-agg");
    let out_dir = dir.0.join("run");
    let key = dir.key("k");
    let out = Command::new(BIN)
        .current_dir(&dir.0)
        .args([
            "pipe-run",
            "--clients=2",
            "--filter=gray,edge",
            "--size=32",
            "--depth=4",
            "--count=20",
            "--warmup=5",
            "--quiet",
            "--no-save",
            &format!("--key={key}"),
            &format!("--output={}", out_dir.display()),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let summary = dir.0.join("summary.csv");
    let agg = Command::new(BIN)
        .args([
            "aggregate",
            out_dir.to_str().unwrap(),
            "pipe",
            "test",
            "32",
            "2",
            "mixed",
            "4",
            "20",
            "5",
            "1",
            "check",
            "3072",
            summary.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        agg.status.success(),
        "{}",
        String::from_utf8_lossy(&agg.stderr)
    );
    assert_eq!(fs::read_to_string(&summary).unwrap().lines().count(), 1);
}
