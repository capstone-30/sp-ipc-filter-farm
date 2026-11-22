use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use ipc_filter_farm::bqueue::{BoundedQueue, PermitPool};
use ipc_filter_farm::filter::{apply, apply_gray_inplace};
use ipc_filter_farm::ipc::sysv_mq::{
    AssembleStatus, CHUNK_PAYLOAD, MqAssembler, MqChunk, mq_msgsz,
};
use ipc_filter_farm::metrics::{format_stats, now_ns};
use ipc_filter_farm::options::{parse_app_options, valid_payload};
use ipc_filter_farm::ppm::{ppm_gen, ppm_load, ppm_save};
use ipc_filter_farm::proto::{
    APP_SLOTS, BASIC_SLOTS, Filter, IPC_MAGIC, MAX_PAYLOAD, MSG_BYE, MSG_HDR_SIZE, MSG_REQ,
    MSG_RESP, MsgHdr, fnv1a32,
};
use ipc_filter_farm::tools::run_aggregate;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("ipcff-unit-{tag}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn proto_header_and_fnv1a32() {
    assert_eq!(fnv1a32(b""), 0x811c_9dc5);
    assert_eq!(fnv1a32(b"foobar"), 0xbf9c_f968);

    let h = MsgHdr {
        magic: IPC_MAGIC,
        msg_type: MSG_REQ,
        client_id: 2,
        seq: 42,
        filter: Filter::Edge as u32,
        width: 512,
        height: 512,
        channels: 3,
        payload_len: 512 * 512 * 3,
        checksum: 0xdead_beef,
        t_send_ns: 0x0123_4567_89ab_cdef,
    };
    let raw = h.to_bytes();
    assert_eq!(raw.len(), MSG_HDR_SIZE);
    assert_eq!(MsgHdr::from_bytes(&raw), h);
}

#[test]
fn filters_match_hand_calculations_and_inplace_gray() {
    // 1) GRAY rounding: 0.299*100 + 0.587*150 + 0.114*200 = 140.75 -> 141
    let mut src = [0u8; 27];
    let mut dst = [0u8; 27];
    for p in src.as_chunks_mut::<3>().0 {
        p.copy_from_slice(&[100, 150, 200]);
    }
    apply(Filter::Gray, &src, &mut dst, 3, 3).unwrap();
    assert!(dst.iter().all(|&b| b == 141));

    // In-place GRAY matches separate-buffer GRAY on varied RGB pixels.
    let mut orig = vec![0u8; 256 * 3];
    for i in 0..256 {
        orig[i * 3] = i as u8;
        orig[i * 3 + 1] = (255 - i) as u8;
        orig[i * 3 + 2] = (i.wrapping_mul(73)) as u8;
    }
    let mut sep = vec![0u8; orig.len()];
    let mut inp = orig.clone();
    apply(Filter::Gray, &orig, &mut sep, 256, 1).unwrap();
    apply_gray_inplace(&mut inp, 256, 1).unwrap();
    assert_eq!(sep, inp);

    // 2) BLUR 3x3 center 90 -> every pixel sees center once -> 10
    src.fill(0);
    src[12..15].copy_from_slice(&[90, 90, 90]);
    apply(Filter::Blur, &src, &mut dst, 3, 3).unwrap();
    assert!(dst.iter().all(|&b| b == 10));

    // 2x1 border replication & edge saturation
    let two = [0, 0, 0, 255, 255, 255];
    let mut out6 = [0u8; 6];
    apply(Filter::Blur, &two, &mut out6, 2, 1).unwrap();
    assert_eq!(out6, [85, 85, 85, 170, 170, 170]);
    apply(Filter::Edge, &two, &mut out6, 2, 1).unwrap();
    assert_eq!(out6, [255; 6]);

    // 3) EDGE uniform -> 0; diagonal gradient matches exact hand values
    src.fill(128);
    apply(Filter::Edge, &src, &mut dst, 3, 3).unwrap();
    assert!(dst.iter().all(|&b| b == 0));

    for y in 0..3 {
        for x in 0..3 {
            let v = ((x + y) * 10) as u8;
            let o = (y * 3 + x) * 3;
            src[o..o + 3].fill(v);
        }
    }
    let expected = [57u8, 89, 57, 89, 113, 89, 57, 89, 57];
    apply(Filter::Edge, &src, &mut dst, 3, 3).unwrap();
    for (i, &exp) in expected.iter().enumerate() {
        assert_eq!(&dst[i * 3..i * 3 + 3], &[exp, exp, exp]);
    }

    // Synthetic 64x64 image: sqrt-based EDGE matches exact half-integer thresholds
    let img = ppm_gen(64, 64).unwrap();
    let mut edge_out = vec![0u8; img.len()];
    apply(Filter::Edge, &img, &mut edge_out, 64, 64).unwrap();
    let kx = [-1., 0., 1., -2., 0., 2., -1., 0., 1.];
    let ky = [-1., -2., -1., 0., 0., 0., 1., 2., 1.];
    for y in 0..64usize {
        for x in 0..64usize {
            let (mut gx, mut gy) = (0.0f64, 0.0f64);
            for dy in -1i32..=1 {
                let row = (y as i32 + dy).clamp(0, 63) as usize;
                for dx in -1i32..=1 {
                    let col = (x as i32 + dx).clamp(0, 63) as usize;
                    let p = &img[(row * 64 + col) * 3..][..3];
                    let v =
                        0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]);
                    let k = ((dy + 1) * 3 + (dx + 1)) as usize;
                    gx += kx[k] * v;
                    gy += ky[k] * v;
                }
            }
            let norm2 = gx * gx + gy * gy;
            let (mut lo, mut hi) = (0u16, 255u16);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let t = f64::from(mid) + 0.5;
                if norm2 < t * t {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            assert_eq!(edge_out[(y * 64 + x) * 3], lo as u8);
        }
    }

    // Invalid lengths and overflow rejected
    assert!(apply(Filter::Gray, &[], &mut [], 0, 0).is_err());
    assert!(apply(Filter::Blur, &[0; 3], &mut [0; 2], 1, 1).is_err());
    assert!(apply(Filter::Edge, &[0; 3], &mut [0; 3], usize::MAX, 2).is_err());
}

#[test]
fn ppm_roundtrip_comments_and_rejections() {
    let dir = TempDir::new("ppm");
    let path = dir.0.join("img.ppm");
    let src = ppm_gen(37, 23).unwrap();
    ppm_save(&path, &src, 37, 23).unwrap();
    let (w, h, back) = ppm_load(&path).unwrap();
    assert_eq!((w, h), (37, 23));
    assert_eq!(src, back);

    let pixels = [b'\n', b'#', 0u8];
    for (header, valid) in [
        ("P6\n1 1\n255\n", true),
        ("P6\n# comment\n1\t1\n255 ", true),
        ("P61 1\n255\n", false),
        ("P6\n1x1\n255\n", false),
        ("P6\n1 1\n255x", false),
        ("P6\n0 1\n255\n", false),
        ("P6\n2049 1\n255\n", false),
        ("P6\n1 2049\n255\n", false),
        ("P6\n4294967296 1\n255\n", false),
        ("P6\n99999999999999999999999 1\n255\n", false),
        ("P6\n1 1\n256\n", false),
        ("P6\n2 1\n255\n", false),
        ("P3\n1 1\n255\n", false),
    ] {
        let mut raw = header.as_bytes().to_vec();
        raw.extend_from_slice(&pixels);
        fs::write(&path, &raw).unwrap();
        let res = ppm_load(&path);
        if valid {
            let (lw, lh, px) = res.unwrap();
            assert_eq!((lw, lh, px.as_slice()), (1, 1, pixels.as_slice()));
        } else {
            assert_eq!(res.unwrap_err().raw_os_error(), Some(libc::EINVAL));
        }
    }
    assert_eq!(
        ppm_gen(u32::MAX, u32::MAX).unwrap_err().raw_os_error(),
        Some(libc::EINVAL)
    );
}

#[test]
fn bounded_queue_and_permit_pool() {
    assert_eq!(
        BoundedQueue::<u64>::new(0).err().unwrap().raw_os_error(),
        Some(libc::EINVAL)
    );
    let q = Arc::new(BoundedQueue::<u64>::new(16).unwrap());
    let sum = Arc::new(AtomicU64::new(0));
    let per_producer = 25_000u64;
    let mut producers = Vec::new();
    for p in 0..4u64 {
        let qp = Arc::clone(&q);
        producers.push(thread::spawn(move || {
            for i in 0..per_producer {
                qp.push(p * per_producer + i + 1).unwrap();
            }
        }));
    }
    let mut consumers = Vec::new();
    for _ in 0..4 {
        let qc = Arc::clone(&q);
        let sc = Arc::clone(&sum);
        consumers.push(thread::spawn(move || {
            let mut local = 0u64;
            while let Ok(v) = qc.pop() {
                local += v;
            }
            sc.fetch_add(local, Ordering::Relaxed);
        }));
    }
    for h in producers {
        h.join().unwrap();
    }
    q.close();
    assert_eq!(q.push(1).unwrap_err().raw_os_error(), Some(libc::ECANCELED));
    for h in consumers {
        h.join().unwrap();
    }
    let n = 4 * per_producer;
    assert_eq!(sum.load(Ordering::Relaxed), n * (n + 1) / 2);

    let pool = PermitPool::new(1);
    pool.acquire(|| false).unwrap();
    assert_eq!(
        pool.acquire(|| true).unwrap_err().raw_os_error(),
        Some(libc::ECANCELED)
    );
    pool.release();
    pool.acquire(|| false).unwrap();
}

#[test]
fn metrics_nearest_rank_and_monotonic_clock() {
    let t0 = now_ns().unwrap();
    let t1 = now_ns().unwrap();
    assert!(t1 >= t0);

    assert_eq!(format_stats(&mut [], 2_000_000, 2.0), "stats: 표본 없음");
    assert_eq!(
        format_stats(&mut [7000], 2_000_000, 2.0),
        "n=1  p50=7.0us p95=7.0us p99=7.0us max=7.0us mean=7.0us  1.0MB/s  0.5img/s"
    );
    let mut hundred: Vec<u64> = (1..=100).rev().map(|i| i * 1000).collect();
    assert_eq!(
        format_stats(&mut hundred, 2_000_000, 2.0),
        "n=100  p50=50.0us p95=95.0us p99=99.0us max=100.0us mean=50.5us  1.0MB/s  50.0img/s"
    );
    assert_eq!(
        format_stats(&mut [3000, 2000, 1000], 2_000_000, 2.0),
        "n=3  p50=2.0us p95=3.0us p99=3.0us max=3.0us mean=2.0us  1.0MB/s  1.5img/s"
    );
}

#[test]
fn options_bounds_duplicates_roles_and_payloads() {
    let s = |v: &[&str]| -> Vec<String> { v.iter().map(|x| (*x).to_string()).collect() };

    let o = parse_app_options(
        &s(&[
            "--ipc=fifo",
            "--id=1",
            "--filter=gray",
            "--count=4294967294",
            "--warmup=1",
            "--quiet",
        ]),
        false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(o.count + o.warmup, u32::MAX);
    assert!(o.quiet && o.ipc.warmup == 1 && o.ipc.slot_count == APP_SLOTS);

    // count + warmup overflow
    assert!(
        parse_app_options(
            &s(&[
                "--ipc=fifo",
                "--id=1",
                "--filter=gray",
                "--count=4294967295",
                "--warmup=1",
            ]),
            false
        )
        .is_err()
    );
    // warmup=0 allowed, duplicate rejected, "00" rejected
    assert!(
        parse_app_options(
            &s(&[
                "--ipc=fifo",
                "--id=1",
                "--filter=gray",
                "--count=4294967295",
                "--warmup=0",
            ]),
            false
        )
        .is_ok()
    );
    assert!(
        parse_app_options(
            &s(&[
                "--ipc=fifo",
                "--id=1",
                "--filter=gray",
                "--count=1",
                "--warmup=00",
            ]),
            false
        )
        .is_err()
    );
    assert!(parse_app_options(&s(&["--ipc=fifo", "--ipc=pipe"]), true).is_err());
    assert!(parse_app_options(&s(&["--ipc=fifo", "--quiet", "--quiet"]), true).is_err());
    // --basic unlocks 8 slots and --bytes
    let bo = parse_app_options(
        &s(&[
            "--basic",
            "--ipc=fifo",
            "--id=8",
            "--count=1",
            "--bytes=1048576",
        ]),
        false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(bo.ipc.slot_count, BASIC_SLOTS);
    assert_eq!(bo.ipc.payload_bytes, 1_048_576);
    // --bytes rejected outside --basic, --inplace-gray rejected in --basic
    assert!(parse_app_options(&s(&["--ipc=fifo", "--bytes=64"]), true).is_err());
    assert!(parse_app_options(&s(&["--basic", "--ipc=fifo", "--inplace-gray"]), true).is_err());
    // wrong-role options rejected
    assert!(
        parse_app_options(
            &s(&[
                "--ipc=fifo",
                "--id=1",
                "--filter=gray",
                "--count=1",
                "--workers=2"
            ]),
            false
        )
        .is_err()
    );
    assert!(parse_app_options(&s(&["--ipc=fifo", "--id=1"]), true).is_err());
    // --cpu-csv requires warmup, clients, count
    assert!(parse_app_options(&s(&["--ipc=fifo", "--cpu-csv=/tmp/a.csv"]), true).is_err());
    assert!(
        parse_app_options(
            &s(&[
                "--ipc=fifo",
                "--clients=1",
                "--count=1",
                "--warmup=1",
                "--cpu-csv=/tmp/a.csv"
            ]),
            true
        )
        .is_ok()
    );

    // Payload header validation across all 9 corrupted fields
    let mut opt = parse_app_options(&s(&["--ipc=fifo", "--size=2048"]), true)
        .unwrap()
        .unwrap();
    let base = MsgHdr {
        magic: IPC_MAGIC,
        msg_type: MSG_REQ,
        client_id: APP_SLOTS,
        width: 2048,
        height: 2048,
        channels: 3,
        payload_len: MAX_PAYLOAD as u32,
        ..MsgHdr::default()
    };
    assert!(valid_payload(&base, MSG_REQ, &opt));
    for field in 0..9 {
        let mut bad = base;
        match field {
            0 => bad.magic = 0,
            1 => bad.msg_type = MSG_RESP,
            2 => bad.client_id = 0,
            3 => bad.client_id = APP_SLOTS + 1,
            4 => bad.width = u32::MAX,
            5 => bad.height -= 1,
            6 => bad.channels = 4,
            7 => bad.payload_len -= 1,
            _ => bad.payload_len += 1,
        }
        assert!(!valid_payload(&bad, MSG_REQ, &opt), "field {field}");
    }
    opt.ipc.payload_bytes = 64;
    let mut basic_hdr = base;
    basic_hdr.payload_len = 64;
    basic_hdr.filter = Filter::Blur as u32;
    assert!(!valid_payload(&basic_hdr, MSG_REQ, &opt));
}

#[test]
fn mq_assembler_reorders_and_rejects_malformed_chunks() {
    let payload: Vec<u8> = (0..9000usize).map(|i| (i * 7) as u8).collect();
    let make_chunk = |seq: u32, idx: u32| -> MqChunk {
        let hdr = MsgHdr {
            magic: IPC_MAGIC,
            msg_type: MSG_REQ,
            client_id: 1,
            seq,
            payload_len: payload.len() as u32,
            checksum: fnv1a32(&payload),
            ..MsgHdr::default()
        };
        let mut c = MqChunk {
            mtype: 1,
            client_id: 1,
            seq,
            chunk_idx: idx,
            chunk_cnt: 2,
            bytes: 0,
            data: [0u8; CHUNK_PAYLOAD],
        };
        if idx == 0 {
            c.bytes = CHUNK_PAYLOAD as u32;
            c.data[..MSG_HDR_SIZE].copy_from_slice(&hdr.to_bytes());
            c.data[MSG_HDR_SIZE..CHUNK_PAYLOAD]
                .copy_from_slice(&payload[..CHUNK_PAYLOAD - MSG_HDR_SIZE]);
        } else {
            let rem = MSG_HDR_SIZE + payload.len() - CHUNK_PAYLOAD;
            c.bytes = rem as u32;
            c.data[..rem].copy_from_slice(&payload[CHUNK_PAYLOAD - MSG_HDR_SIZE..]);
        }
        c
    };

    // Reordered interleaved seqs: (1,1), (0,0), (1,0), (0,1)
    let mut asm = MqAssembler::new(2);
    let mut out = vec![0u8; payload.len()];
    let mut completed = Vec::new();
    for &(seq, idx) in &[(1, 1), (0, 0), (1, 0), (0, 1)] {
        let c = make_chunk(seq, idx);
        let len = mq_msgsz(c.bytes as usize);
        let mut body = [0u8; mq_msgsz(CHUNK_PAYLOAD)];
        assert_eq!(c.encode_body(&mut body), len);
        let decoded = MqChunk::decode_body(1, &body[..len]).unwrap();
        match asm.assemble(&decoded, len, &mut out, 100) {
            AssembleStatus::Incomplete => {}
            AssembleStatus::Complete(h, false) => {
                assert_eq!(out, payload);
                completed.push(h.seq);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }
    assert_eq!(completed, vec![1, 0]);

    // All 11 malformed cases
    for mode in 0..11 {
        let mut a = MqAssembler::new(2);
        let mut c = make_chunk(0, 0);
        let mut n = mq_msgsz(c.bytes as usize);
        let mut hdr = MsgHdr::from_bytes(c.data[..MSG_HDR_SIZE].try_into().unwrap());
        match mode {
            0 => {
                assert_eq!(a.assemble(&c, n, &mut out, 10), AssembleStatus::Incomplete);
            }
            1 => c.chunk_idx = 2,
            2 => c.chunk_cnt = 0,
            3 => c.bytes = (CHUNK_PAYLOAD + 1) as u32,
            4 => {
                hdr.client_id = 2;
                c.data[..MSG_HDR_SIZE].copy_from_slice(&hdr.to_bytes());
            }
            5 => {
                hdr.seq = 9;
                c.data[..MSG_HDR_SIZE].copy_from_slice(&hdr.to_bytes());
            }
            6 => {
                hdr.payload_len = (MAX_PAYLOAD + 1) as u32;
                c.data[..MSG_HDR_SIZE].copy_from_slice(&hdr.to_bytes());
            }
            7 => n -= 1,
            8 => c.chunk_cnt = u32::MAX,
            9 => {
                assert_eq!(a.assemble(&c, n, &mut out, 10), AssembleStatus::Incomplete);
                let c1 = make_chunk(1, 0);
                assert_eq!(
                    a.assemble(&c1, mq_msgsz(c1.bytes as usize), &mut out, 10),
                    AssembleStatus::Incomplete
                );
                c = make_chunk(2, 0);
                n = mq_msgsz(c.bytes as usize);
            }
            _ => n = 8,
        }
        assert_eq!(
            a.assemble(&c, n, &mut out, 10),
            AssembleStatus::Malformed,
            "mode {mode} should fail"
        );
    }

    // Stale detection and BYE chunk detection
    let mut a = MqAssembler::new(2);
    let c = make_chunk(0, 0);
    assert_eq!(
        a.assemble(&c, mq_msgsz(c.bytes as usize), &mut out, 1_000),
        AssembleStatus::Incomplete
    );
    assert!(!a.has_stale(1, 29_999, 30_000));
    assert!(a.has_stale(1, 31_000, 30_000));

    let bye_hdr = MsgHdr {
        magic: IPC_MAGIC,
        msg_type: MSG_BYE,
        client_id: 1,
        seq: 5,
        ..MsgHdr::default()
    };
    let mut bye = MqChunk {
        mtype: 1,
        client_id: 1,
        seq: 5,
        chunk_idx: 0,
        chunk_cnt: 1,
        bytes: MSG_HDR_SIZE as u32,
        data: [0u8; CHUNK_PAYLOAD],
    };
    bye.data[..MSG_HDR_SIZE].copy_from_slice(&bye_hdr.to_bytes());
    assert!(bye.is_bye(mq_msgsz(MSG_HDR_SIZE)));
}

#[test]
fn aggregate_computes_nearest_rank_sums_and_rejects_duplicate_seq() {
    let dir = TempDir::new("agg");
    fs::write(
        dir.0.join("server.cpu.csv"),
        "ru_utime_ms,ru_stime_ms,nvcsw,nivcsw,rss_start_kib,rss_end_kib,first_send_ns,last_recv_ns\n\
         1,2,3,4,100,120,0,0\n",
    )
    .unwrap();
    fs::write(
        dir.0.join("client-1.csv.cpu.csv"),
        "ru_utime_ms,ru_stime_ms,nvcsw,nivcsw,rss_start_kib,rss_end_kib,first_send_ns,last_recv_ns\n\
         2,3,4,5,200,220,100,1000000100\n",
    )
    .unwrap();
    fs::write(
        dir.0.join("client-1.csv"),
        "client_id,seq,rtt_ns,payload_bytes\n1,3,4000,64\n1,2,1000,64\n",
    )
    .unwrap();
    let out_csv = dir.0.join("result.csv");
    let args: Vec<String> = [
        dir.0.to_str().unwrap(),
        "pipe",
        "basic",
        "64",
        "1",
        "gray",
        "1",
        "2",
        "2",
        "1",
        "latency",
        "64",
        out_csv.to_str().unwrap(),
    ]
    .into_iter()
    .map(String::from)
    .collect();
    run_aggregate(&args).unwrap();
    let content = fs::read_to_string(&out_csv).unwrap();
    let cols: Vec<&str> = content.trim().split(',').collect();
    assert_eq!(cols.len(), 25);
    assert_eq!(cols[7].parse::<f64>().unwrap(), 1.0);
    assert_eq!(cols[9].parse::<f64>().unwrap(), 4.0);
    assert_eq!(cols[11].parse::<f64>().unwrap(), 2.5);
    assert!((cols[12].parse::<f64>().unwrap() - 0.000128).abs() < 1e-9);
    assert_eq!(cols[13].parse::<f64>().unwrap(), 2.0);
    assert_eq!(cols[14].parse::<f64>().unwrap(), 3.0);
    assert_eq!(cols[15].parse::<f64>().unwrap(), 5.0);
    assert_eq!(cols[16], "7");
    assert_eq!(cols[17], "9");
    assert_eq!(cols[18], "300");
    assert_eq!(cols[19], "340");
    assert_eq!(cols[24].parse::<f64>().unwrap(), 2.0);

    // Duplicate seq must fail without appending a row
    fs::write(
        dir.0.join("client-1.csv"),
        "client_id,seq,rtt_ns,payload_bytes\n1,3,4000,64\n1,2,1000,64\n1,3,4000,64\n",
    )
    .unwrap();
    assert!(run_aggregate(&args).is_err());
    assert_eq!(fs::read_to_string(&out_csv).unwrap().lines().count(), 1);
}
