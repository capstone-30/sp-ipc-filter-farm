//! Auxiliary CLI subcommands: clean-ipc, inspect, and aggregate.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt};
use std::time::Duration;

use crate::ipc::owned::{SysvKind, pshm_name, pshm_read, pshm_remove, sysv_read, sysv_remove};
use crate::ipc::{meta, stat_owned, unlink_path};
use crate::metrics::percentile_ns;
use crate::proto::{APP_SLOTS, BASIC_SLOTS, IPC_MAGIC, MAX_PAYLOAD};

// --- clean-ipc ---

fn clean_records(key: &str, backend: &str, team: u32) -> io::Result<bool> {
    let target = match backend {
        "sysv_mq" => Some("mq"),
        "sysv_shm" => Some("shm"),
        "posix_shm" => Some("pshm"),
        "fifo" | "pipe" => None,
        _ => return Err(io::Error::from_raw_os_error(libc::EINVAL)),
    };
    for suf in ["mq", "shm", "pshm"] {
        if Some(suf) == target {
            continue;
        }
        let path = format!("{key}.{suf}");
        if path.len() >= 512 {
            return Err(io::Error::from_raw_os_error(libc::ENAMETOOLONG));
        }
        match std::fs::symlink_metadata(&path) {
            Ok(_) => return Err(io::Error::from_raw_os_error(libc::EEXIST)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    let Some(suf) = target else {
        return Ok(false);
    };
    let path = format!("{key}.{suf}");
    if path.len() >= 512 {
        return Err(io::Error::from_raw_os_error(libc::ENAMETOOLONG));
    }
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let key_owned = if suf == "pshm" {
        let p = pshm_read(file.as_raw_fd())?
            .ok_or_else(|| io::Error::from_raw_os_error(libc::EPROTO))?;
        let expected = pshm_name(team)?;
        if p.name_str() != Some(expected.as_str()) {
            return Err(io::Error::from_raw_os_error(libc::EEXIST));
        }
        pshm_remove(&p)?;
        false
    } else {
        let r = sysv_read(file.as_raw_fd())?
            .ok_or_else(|| io::Error::from_raw_os_error(libc::EPROTO))?;
        let sk = if suf == "mq" {
            SysvKind::Mq
        } else {
            SysvKind::Shm
        };
        sysv_remove(sk, &r)?;
        r.key_owned != 0
    };
    drop(file);
    unlink_path(&path)?;
    Ok(key_owned)
}

fn clean_fifos(key: &str, slots: u32) -> io::Result<()> {
    let euid = unsafe { libc::geteuid() };
    let mut paths = Vec::with_capacity(slots as usize * 2);
    for i in 0..(slots * 2) {
        let dir = if i % 2 == 1 { "resp" } else { "req" };
        let path = format!("{key}.{dir}.{}", i / 2 + 1);
        if path.len() >= 512 {
            return Err(io::Error::from_raw_os_error(libc::ENAMETOOLONG));
        }
        match std::fs::symlink_metadata(&path) {
            Ok(st) if !st.file_type().is_fifo() || st.uid() != euid => {
                return Err(io::Error::from_raw_os_error(libc::EPERM));
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        paths.push(path);
    }
    for path in &paths {
        unlink_path(path)?;
    }
    Ok(())
}

pub fn run_clean_ipc(args: &[String]) -> io::Result<()> {
    let mut basic = false;
    let mut key: Option<&str> = None;
    for a in args {
        if a == "--help" {
            println!("usage: ipc-filter-farm clean-ipc [--basic] <key-path> (maximum 495 bytes)");
            return Ok(());
        } else if a == "--basic" && !basic {
            basic = true;
        } else if key.is_none() && !a.is_empty() && !a.starts_with('-') {
            key = Some(a.as_str());
        } else {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
    }
    let Some(key) = key else {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    };
    if key.len() >= 496 {
        return Err(io::Error::from_raw_os_error(libc::ENAMETOOLONG));
    }
    let expected_slots = if basic { BASIC_SLOTS } else { APP_SLOTS };
    let meta_p = format!("{key}.meta");
    let meta_file = match OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&meta_p)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            println!("clean-ipc: meta 없음, 변경 없음");
            return Ok(());
        }
        Err(e) => return Err(e),
    };

    let fd = meta_file.as_raw_fd();
    stat_owned(fd)?;
    for id in 0..=expected_slots {
        meta::trylock(fd, id)?;
    }
    let m = meta::load(fd)?;
    if m.magic != IPC_MAGIC || m.slot_count != expected_slots {
        return Err(io::Error::from_raw_os_error(libc::EPROTO));
    }
    let backend = m.backend_str();
    let key_owned = clean_records(key, backend, m.team)?;
    if backend == "fifo" {
        clean_fifos(key, expected_slots)?;
    }
    if key_owned {
        unlink_path(key)?;
    }
    unlink_path(&meta_p)?;
    drop(meta_file);
    println!("clean-ipc: 소유 자원 회수 완료");
    Ok(())
}

// --- inspect ---

pub fn run_inspect(args: &[String]) -> io::Result<()> {
    if args.len() == 1 && args[0] == "--help" {
        println!("usage: ipc-filter-farm inspect <key-path>");
        return Ok(());
    }
    if args.len() != 1 || args[0].is_empty() {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let path = format!("{}.meta", args[0]);
    if path.len() >= 512 {
        return Err(io::Error::from_raw_os_error(libc::ENAMETOOLONG));
    }
    for _ in 0..500 {
        match File::open(&path) {
            Ok(f) => match meta::load(f.as_raw_fd()) {
                Ok(m) if m.magic == IPC_MAGIC && m.ready == 1 => {
                    println!(
                        "backend={} team={} size={} bytes={} depth={} slots={} warmup={}",
                        m.backend_str(),
                        m.team,
                        m.size,
                        m.payload_bytes,
                        m.depth,
                        m.slot_count,
                        m.warmup
                    );
                    if m.backend_str() == "sysv_mq" {
                        inspect_mq(m.team)?;
                    }
                    return io::stdout().flush();
                }
                Ok(_) => {}
                Err(e) if e.raw_os_error() == Some(libc::EIO) => {}
                Err(e) => return Err(e),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(io::Error::from_raw_os_error(libc::ETIMEDOUT))
}

#[cfg(target_os = "linux")]
fn inspect_mq(team: u32) -> io::Result<()> {
    use crate::ipc::team_key;
    for p in 0..2 {
        let id = unsafe { libc::msgget(team_key(team, p)?, 0) };
        let mut ds: libc::msqid_ds = unsafe { std::mem::zeroed() };
        if id < 0 || unsafe { libc::msgctl(id, libc::IPC_STAT, &mut ds) } < 0 {
            return Err(io::Error::last_os_error());
        }
        println!(
            "mq_{}_id={} msg_qbytes={}",
            if p == 0 { "request" } else { "response" },
            id,
            ds.msg_qbytes
        );
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn inspect_mq(_team: u32) -> io::Result<()> {
    Ok(())
}

// --- aggregate ---

pub const AGGREGATE_HEADER: &str = "backend,scenario,size,clients,filter,depth,count,p50_us,p95_us,p99_us,max_us,mean_us,mbps,imgs,ru_utime_ms,ru_stime_ms,nvcsw,nivcsw,rss_start_kib,rss_end_kib,repeat,warmup,mode,payload_bytes,messages_per_s";

#[derive(Default)]
struct CpuRow {
    user: f64,
    sys: f64,
    nv: u64,
    niv: u64,
    rss0: u64,
    rss1: u64,
    first: u64,
    last: u64,
}

fn parse_u64_strict(s: &str) -> io::Result<u64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    s.parse::<u64>()
        .map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))
}

fn load_cpu(path: &str) -> io::Result<CpuRow> {
    let eproto = || io::Error::from_raw_os_error(libc::EPROTO);
    let mut lines = BufReader::new(File::open(path)?).lines();
    let header = lines.next().ok_or_else(eproto)??;
    if header
        != "ru_utime_ms,ru_stime_ms,nvcsw,nivcsw,rss_start_kib,rss_end_kib,first_send_ns,last_recv_ns"
    {
        return Err(eproto());
    }
    let row = lines.next().ok_or_else(eproto)??;
    if lines.next().is_some() {
        return Err(eproto());
    }
    let cols: Vec<&str> = row.split(',').collect();
    if cols.len() != 8 {
        return Err(eproto());
    }
    let user: f64 = cols[0].parse().map_err(|_| eproto())?;
    let sys: f64 = cols[1].parse().map_err(|_| eproto())?;
    if !user.is_finite() || !sys.is_finite() || user < 0.0 || sys < 0.0 {
        return Err(eproto());
    }
    Ok(CpuRow {
        user,
        sys,
        nv: cols[2].parse().map_err(|_| eproto())?,
        niv: cols[3].parse().map_err(|_| eproto())?,
        rss0: cols[4].parse().map_err(|_| eproto())?,
        rss1: cols[5].parse().map_err(|_| eproto())?,
        first: cols[6].parse().map_err(|_| eproto())?,
        last: cols[7].parse().map_err(|_| eproto())?,
    })
}

pub fn run_aggregate(args: &[String]) -> io::Result<()> {
    if args.len() == 1 && args[0] == "--header" {
        println!("{AGGREGATE_HEADER}");
        return Ok(());
    }
    if args.len() == 1 && args[0] == "--help" {
        println!(
            "usage: ipc-filter-farm aggregate --header | aggregate dir backend scenario size \
             clients filter depth count warmup repeat mode payload output.csv"
        );
        return Ok(());
    }
    if args.len() != 13 {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let dir = &args[0];
    let backend = &args[1];
    let scenario = &args[2];
    let size = parse_u64_strict(&args[3])?;
    let clients = parse_u64_strict(&args[4])?;
    let filter = &args[5];
    let depth = parse_u64_strict(&args[6])?;
    let count = parse_u64_strict(&args[7])?;
    let warmup = parse_u64_strict(&args[8])?;
    let repeat = parse_u64_strict(&args[9])?;
    let mode = &args[10];
    let bytes = parse_u64_strict(&args[11])?;
    let output_csv = &args[12];

    if count == 0
        || clients == 0
        || clients > 8
        || count > u64::from(u32::MAX)
        || warmup > u64::from(u32::MAX) - count
        || bytes > MAX_PAYLOAD as u64
    {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    let total_samples = (count as usize)
        .checked_mul(clients as usize)
        .ok_or_else(|| io::Error::from_raw_os_error(libc::EINVAL))?;
    let mut rtts = Vec::with_capacity(total_samples);
    let mut sum = CpuRow::default();
    let mut first = u64::MAX;
    let mut last = 0u64;
    let eproto = || io::Error::from_raw_os_error(libc::EPROTO);

    for id in 0..=clients {
        let cpu_path = if id == 0 {
            format!("{dir}/server.cpu.csv")
        } else {
            format!("{dir}/client-{id}.csv.cpu.csv")
        };
        let cpu = load_cpu(&cpu_path)?;
        sum.user += cpu.user;
        sum.sys += cpu.sys;
        sum.nv += cpu.nv;
        sum.niv += cpu.niv;
        sum.rss0 += cpu.rss0;
        sum.rss1 += cpu.rss1;
        if id == 0 {
            continue;
        }
        if cpu.first == 0 || cpu.last <= cpu.first {
            return Err(eproto());
        }
        first = first.min(cpu.first);
        last = last.max(cpu.last);

        let csv_path = format!("{dir}/client-{id}.csv");
        let mut lines = BufReader::new(File::open(&csv_path)?).lines();
        let hdr = lines.next().ok_or_else(eproto)??;
        if hdr != "client_id,seq,rtt_ns,payload_bytes" {
            return Err(eproto());
        }
        let mut seen = vec![false; count as usize];
        let mut rows = 0u64;
        for line in lines {
            let line = line?;
            let cols: Vec<&str> = line.split(',').collect();
            if cols.len() != 4 {
                return Err(eproto());
            }
            let cid: u64 = cols[0].parse().map_err(|_| eproto())?;
            let seq: u64 = cols[1].parse().map_err(|_| eproto())?;
            let ns: u64 = cols[2].parse().map_err(|_| eproto())?;
            let pay: u64 = cols[3].parse().map_err(|_| eproto())?;
            if cid != id || seq < warmup || seq - warmup >= count || pay != bytes {
                return Err(eproto());
            }
            let slot = (seq - warmup) as usize;
            if seen[slot] {
                return Err(eproto());
            }
            seen[slot] = true;
            rows += 1;
            rtts.push(ns);
        }
        if rows != count {
            return Err(eproto());
        }
    }

    if rtts.len() != total_samples || last <= first {
        return Err(eproto());
    }
    rtts.sort_unstable();
    let n = rtts.len();
    let sec = (last - first) as f64 / 1e9;
    let mean = rtts
        .iter()
        .map(|&v| v as f64 / 1000.0 / n as f64)
        .sum::<f64>();
    let mbps = n as f64 * bytes as f64 / 1e6 / sec;
    let imgs = n as f64 / sec;
    let mps = if scenario == "basic" { imgs } else { 0.0 };

    let mut out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(output_csv)?;
    writeln!(
        out,
        "{backend},{scenario},{size},{clients},{filter},{depth},{count},\
         {:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{},{},{},{},{},{},{mode},{bytes},{:.6}",
        percentile_ns(&rtts, 50) as f64 / 1000.0,
        percentile_ns(&rtts, 95) as f64 / 1000.0,
        percentile_ns(&rtts, 99) as f64 / 1000.0,
        percentile_ns(&rtts, 100) as f64 / 1000.0,
        mean,
        mbps,
        imgs,
        sum.user,
        sum.sys,
        sum.nv,
        sum.niv,
        sum.rss0,
        sum.rss1,
        repeat,
        warmup,
        mps,
    )?;
    out.flush()
}
