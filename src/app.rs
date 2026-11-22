//! Multithreaded filter server and client pipelines.

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::Duration;

use crate::bqueue::{BoundedQueue, PermitPool};
use crate::filter::{apply, apply_gray_inplace};
use crate::metrics::{Resource, format_stats, now_ns};
use crate::options::{AppOptions, SignalMonitor, valid_payload};
use crate::ppm::{ppm_gen, ppm_save};
use crate::proto::{
    Filter, IPC_MAGIC, MAX_SLOTS, MSG_BYE, MSG_ERR, MSG_REQ, MSG_RESP, MsgHdr, fnv1a32,
};

struct Job {
    hdr: MsgHdr,
    payload: Vec<u8>,
}

fn record_error(err: &AtomicI32, e: io::Error) {
    let code = e.raw_os_error().unwrap_or(libc::EIO);
    if code == libc::ECANCELED && crate::is_stopped() {
        return;
    }
    let code = if code != 0 { code } else { libc::EIO };
    let _ = err.compare_exchange(0, code, Ordering::AcqRel, Ordering::Acquire);
    crate::request_stop();
}

pub fn run_server(opt: AppOptions) -> io::Result<()> {
    crate::reset_stop();
    let signals = SignalMonitor::install()?;
    let capacity = opt.ipc.slot_count as usize * opt.ipc.depth as usize;
    let jobs = BoundedQueue::<Job>::new(capacity)?;
    let done = BoundedQueue::<Job>::new(capacity)?;
    let permits = PermitPool::new(capacity);
    let mut channel = opt.backend.open_server(&opt.key, &opt.ipc)?;

    let error = AtomicI32::new(0);
    let receiver_done = AtomicBool::new(false);
    let responses = AtomicU64::new(0);
    let resources = Mutex::new(Resource::default());

    let fail = |e: io::Error| {
        record_error(&error, e);
        jobs.close();
        done.close();
        permits.wake_all();
    };

    thread::scope(|scope| {
        // Responder thread
        let responder = thread::Builder::new().spawn_scoped(scope, || {
            let run = || -> io::Result<()> {
                let mut held: [Option<Job>; MAX_SLOTS] = std::array::from_fn(|_| None);
                let mut warmed = [0u32; MAX_SLOTS];
                let mut ready = 0u32;
                while !crate::is_stopped() {
                    let Ok(job) = done.pop() else { break };
                    let idx = (job.hdr.client_id - 1) as usize;
                    if opt.cpu_csv.is_some()
                        && job.hdr.seq < opt.warmup
                        && job.hdr.msg_type == MSG_RESP
                    {
                        warmed[idx] += 1;
                        if warmed[idx] == opt.warmup {
                            held[idx] = Some(job);
                            ready += 1;
                            if ready < opt.clients {
                                continue;
                            }
                            resources.lock().unwrap().start()?;
                            for slot in held.iter_mut().take(opt.clients as usize) {
                                if let Some(j) = slot.take() {
                                    let res = channel.send(&j.hdr, &j.payload);
                                    drop(j);
                                    permits.release();
                                    res?;
                                }
                            }
                            continue;
                        }
                    }
                    let hdr = job.hdr;
                    let res = channel.send(&hdr, &job.payload);
                    drop(job);
                    permits.release();
                    match res {
                        Err(e) if e.raw_os_error() == Some(libc::EPIPE) => {}
                        Err(e) => return Err(e),
                        Ok(()) if hdr.seq >= opt.warmup && hdr.msg_type == MSG_RESP => {
                            let n = responses.fetch_add(1, Ordering::AcqRel) + 1;
                            if opt.cpu_csv.is_some()
                                && n == u64::from(opt.clients) * u64::from(opt.count)
                            {
                                resources.lock().unwrap().end()?;
                            }
                        }
                        Ok(()) => {}
                    }
                }
                Ok(())
            };
            if let Err(e) = run() {
                fail(e);
            }
        });
        if let Err(e) = responder {
            fail(e);
        }

        // Worker threads
        for _ in 0..opt.workers {
            if crate::is_stopped() {
                break;
            }
            let w = thread::Builder::new().spawn_scoped(scope, || {
                let run = || -> io::Result<()> {
                    let einval = || io::Error::from_raw_os_error(libc::EINVAL);
                    while !crate::is_stopped() {
                        let Ok(mut job) = jobs.pop() else { break };
                        let reuse = opt.ipc.payload_bytes != 0
                            || (opt.inplace_gray && job.hdr.filter == Filter::Gray as u32);
                        let out = if reuse {
                            if opt.ipc.payload_bytes == 0 {
                                apply_gray_inplace(
                                    &mut job.payload,
                                    job.hdr.width as usize,
                                    job.hdr.height as usize,
                                )
                                .map_err(|_| einval())
                                .inspect_err(|_| permits.release())?;
                            }
                            job.payload
                        } else {
                            let filter = Filter::from_u32(job.hdr.filter)
                                .ok_or_else(einval)
                                .inspect_err(|_| permits.release())?;
                            let mut out = vec![0u8; job.payload.len()];
                            apply(
                                filter,
                                &job.payload,
                                &mut out,
                                job.hdr.width as usize,
                                job.hdr.height as usize,
                            )
                            .map_err(|_| einval())
                            .inspect_err(|_| permits.release())?;
                            out
                        };
                        job.hdr.msg_type = MSG_RESP;
                        job.hdr.checksum = fnv1a32(&out);
                        job.payload = out;
                        done.push(job).inspect_err(|_| permits.release())?;
                    }
                    Ok(())
                };
                if let Err(e) = run() {
                    fail(e);
                }
            });
            if let Err(e) = w {
                fail(e);
            }
        }

        // Receiver thread
        if !crate::is_stopped() {
            let r = thread::Builder::new().spawn_scoped(scope, || {
                let run = || -> io::Result<()> {
                    let mut bye_mask = 0u32;
                    let mut received = [0u64; MAX_SLOTS];
                    let bytes = opt.ipc.payload_size();
                    let empty_sum = fnv1a32(&[]);
                    let total = u64::from(opt.count) + u64::from(opt.warmup);
                    let all_mask = if opt.clients != 0 {
                        (1u32 << opt.clients) - 1
                    } else {
                        0
                    };
                    while !crate::is_stopped() {
                        permits.acquire(crate::is_stopped)?;
                        let mut buf = vec![0u8; bytes];
                        let mut hdr = channel.recv(&mut buf).inspect_err(|_| permits.release())?;
                        let idx = (hdr.client_id - 1) as usize;
                        if hdr.msg_type == MSG_BYE && hdr.payload_len == 0 {
                            permits.release();
                            if hdr.checksum != empty_sum
                                || (opt.clients != 0 && hdr.client_id > opt.clients)
                                || (opt.count != 0 && received[idx] != total)
                            {
                                return Err(io::Error::from_raw_os_error(libc::EPROTO));
                            }
                            bye_mask |= 1u32 << idx;
                            if opt.clients != 0 && (bye_mask & all_mask) == all_mask {
                                receiver_done.store(true, Ordering::Release);
                                break;
                            }
                            continue;
                        }
                        let valid = valid_payload(&hdr, MSG_REQ, &opt)
                            && (opt.clients == 0 || hdr.client_id <= opt.clients)
                            && (opt.count == 0 || u64::from(hdr.seq) < total)
                            && (bye_mask & (1u32 << idx)) == 0;
                        let pay_len = (hdr.payload_len as usize).min(buf.len());
                        if !valid || fnv1a32(&buf[..pay_len]) != hdr.checksum {
                            hdr.msg_type = MSG_ERR;
                            hdr.payload_len = 0;
                            hdr.checksum = empty_sum;
                            done.push(Job {
                                hdr,
                                payload: Vec::new(),
                            })
                            .inspect_err(|_| permits.release())?;
                        } else {
                            received[idx] += 1;
                            jobs.push(Job { hdr, payload: buf })
                                .inspect_err(|_| permits.release())?;
                        }
                    }
                    Ok(())
                };
                if let Err(e) = run() {
                    fail(e);
                }
            });
            if let Err(e) = r {
                fail(e);
            }
        }

        // Main monitor loop
        while !crate::is_stopped() && !receiver_done.load(Ordering::Acquire) {
            match signals.tick() {
                Ok(true) => crate::request_stop(),
                Ok(false) => {}
                Err(e) => fail(e),
            }
        }
        crate::request_stop();
        jobs.close();
        done.close();
        permits.wake_all();
    });

    channel.destroy();
    drop(channel);

    let err_code = error.load(Ordering::Acquire);
    if err_code != 0 {
        return Err(io::Error::from_raw_os_error(err_code));
    }
    if let Some(ref path) = opt.cpu_csv {
        resources
            .into_inner()
            .unwrap()
            .save(Path::new(path), 0, 0)?;
    }
    println!("server: responses={}", responses.load(Ordering::Acquire));
    io::stdout().flush()
}

// --- Client ---

struct ClientState {
    sent: Vec<u64>,
    completed: u32,
    first_send: u64,
    last_recv: u64,
    resources: Resource,
}

struct ClientProgress {
    state: Mutex<ClientState>,
    changed: Condvar,
}

impl ClientProgress {
    fn wait_goal(&self, goal: u32) -> io::Result<bool> {
        let mut s = self
            .state
            .lock()
            .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
        while s.completed < goal && !crate::is_stopped() {
            let (guard, _) = self
                .changed
                .wait_timeout(s, Duration::from_millis(100))
                .map_err(|_| io::Error::from_raw_os_error(libc::EIO))?;
            s = guard;
        }
        Ok(s.completed >= goal && !crate::is_stopped())
    }
}

fn save_client_results(
    opt: &AppOptions,
    bytes: usize,
    input: &[u8],
    output: &[u8],
    rtt: &[u64],
    state: &ClientState,
) -> io::Result<()> {
    if let Some(ref csv) = opt.csv {
        let mut f = BufWriter::new(File::create(csv)?);
        writeln!(f, "client_id,seq,rtt_ns,payload_bytes")?;
        for (i, &ns) in rtt.iter().enumerate() {
            writeln!(
                f,
                "{},{},{},{}",
                opt.id,
                i as u64 + u64::from(opt.warmup),
                ns,
                bytes
            )?;
        }
        f.flush()?;
        let cpu_path = format!("{csv}.cpu.csv");
        state
            .resources
            .save(Path::new(&cpu_path), state.first_send, state.last_recv)?;
    }
    if !opt.no_save {
        ppm_save(
            Path::new(&format!("client-{}-input.ppm", opt.id)),
            input,
            opt.ipc.size,
            opt.ipc.size,
        )?;
        ppm_save(
            Path::new(&format!("client-{}-output.ppm", opt.id)),
            output,
            opt.ipc.size,
            opt.ipc.size,
        )?;
    }
    Ok(())
}

pub fn run_client(opt: AppOptions) -> io::Result<()> {
    crate::reset_stop();
    let signals = SignalMonitor::install()?;
    let total = opt.count + opt.warmup;
    let bytes = opt.ipc.payload_size();
    let input = if opt.ipc.payload_bytes != 0 {
        (0..bytes)
            .map(|i| (i.wrapping_mul(131).wrapping_add(opt.id as usize)) as u8)
            .collect()
    } else {
        ppm_gen(opt.ipc.size, opt.ipc.size)?
    };
    let input_checksum = fnv1a32(&input);
    let mut output = vec![0u8; bytes];
    let mut rtt = vec![0u64; opt.count as usize];

    let channel = opt.backend.open_client(&opt.key, opt.id, &opt.ipc)?;
    let inflight = PermitPool::new(opt.ipc.depth as usize);
    let progress = ClientProgress {
        state: Mutex::new(ClientState {
            sent: vec![0u64; total as usize],
            completed: 0,
            first_send: 0,
            last_recv: 0,
            resources: Resource::default(),
        }),
        changed: Condvar::new(),
    };
    let error = AtomicI32::new(0);
    let sender_done = AtomicBool::new(false);
    let receiver_done = AtomicBool::new(false);
    let meter = opt.csv.is_some();

    let fail = |e: io::Error| {
        record_error(&error, e);
        inflight.wake_all();
        progress.changed.notify_all();
    };

    thread::scope(|scope| {
        // Receiver thread
        let rx_thread = thread::Builder::new().spawn_scoped(scope, || {
            let mut run = || -> io::Result<()> {
                let eproto = || io::Error::from_raw_os_error(libc::EPROTO);
                while !crate::is_stopped() {
                    let hdr = channel.recv(&mut output)?;
                    let pay_len = (hdr.payload_len as usize).min(output.len());
                    let sum = fnv1a32(&output[..pay_len]);
                    if !valid_payload(&hdr, MSG_RESP, &opt)
                        || hdr.client_id != opt.id
                        || hdr.filter != opt.filter as u32
                        || hdr.seq >= total
                        || sum != hdr.checksum
                        || (opt.ipc.payload_bytes != 0 && sum != input_checksum)
                    {
                        return Err(eproto());
                    }
                    let mut s = progress.state.lock().unwrap();
                    let sent_ts = s.sent[hdr.seq as usize];
                    if sent_ts == 0 || hdr.t_send_ns != sent_ts {
                        return Err(eproto());
                    }
                    let finished = now_ns()?;
                    let elapsed = finished.checked_sub(sent_ts).ok_or_else(eproto)?;
                    if hdr.seq >= opt.warmup {
                        rtt[(hdr.seq - opt.warmup) as usize] = elapsed;
                        s.last_recv = finished;
                    }
                    s.sent[hdr.seq as usize] = 0;
                    s.completed += 1;
                    let all = s.completed == total;
                    if meter && opt.warmup > 0 && s.completed == opt.warmup {
                        s.resources.start()?;
                    }
                    if meter && all {
                        s.resources.end()?;
                    }
                    inflight.release();
                    progress.changed.notify_all();
                    drop(s);
                    if all {
                        receiver_done.store(true, Ordering::Release);
                        break;
                    }
                }
                Ok(())
            };
            if let Err(e) = run() {
                fail(e);
            }
        });
        if let Err(e) = rx_thread {
            fail(e);
        }

        // Stats progress thread
        if !crate::is_stopped() {
            let st_thread = thread::Builder::new().spawn_scoped(scope, || {
                let mut next = now_ns().unwrap_or(0).saturating_add(1_000_000_000);
                let mut s = progress.state.lock().unwrap();
                while !crate::is_stopped() && s.completed < total {
                    let (guard, _) = progress
                        .changed
                        .wait_timeout(s, Duration::from_millis(100))
                        .unwrap();
                    s = guard;
                    if !opt.quiet && now_ns().unwrap_or(0) >= next {
                        let count = s.completed.saturating_sub(opt.warmup);
                        drop(s);
                        if writeln!(io::stdout(), "client {}: {}/{}", opt.id, count, opt.count)
                            .is_err()
                        {
                            fail(io::Error::from_raw_os_error(libc::EIO));
                            return;
                        }
                        s = progress.state.lock().unwrap();
                        next = now_ns().unwrap_or(0).saturating_add(1_000_000_000);
                    }
                }
            });
            if let Err(e) = st_thread {
                fail(e);
            }
        }

        // Sender thread
        if !crate::is_stopped() {
            let tx_thread = thread::Builder::new().spawn_scoped(scope, || {
                let run = || -> io::Result<()> {
                    let mut hdr = MsgHdr {
                        magic: IPC_MAGIC,
                        msg_type: MSG_REQ,
                        client_id: opt.id,
                        seq: 0,
                        filter: opt.filter as u32,
                        width: opt.ipc.size,
                        height: opt.ipc.size,
                        channels: 3,
                        payload_len: bytes as u32,
                        checksum: input_checksum,
                        t_send_ns: 0,
                    };
                    for seq in 0..total {
                        if crate::is_stopped() {
                            return Ok(());
                        }
                        if seq == opt.warmup {
                            if !progress.wait_goal(opt.warmup)? {
                                return Ok(());
                            }
                            if meter && opt.warmup == 0 {
                                progress.state.lock().unwrap().resources.start()?;
                            }
                        }
                        inflight.acquire(crate::is_stopped)?;
                        let ts = now_ns()?;
                        hdr.seq = seq;
                        hdr.t_send_ns = ts;
                        {
                            let mut s = progress.state.lock().unwrap();
                            s.sent[seq as usize] = ts;
                            if seq == opt.warmup {
                                s.first_send = ts;
                            }
                        }
                        channel.send(&hdr, &input)?;
                    }
                    if progress.wait_goal(total)? {
                        hdr.msg_type = MSG_BYE;
                        hdr.payload_len = 0;
                        hdr.checksum = fnv1a32(&[]);
                        channel.send(&hdr, &[])?;
                        sender_done.store(true, Ordering::Release);
                    }
                    Ok(())
                };
                if let Err(e) = run() {
                    fail(e);
                }
            });
            if let Err(e) = tx_thread {
                fail(e);
            }
        }

        // Main monitor loop
        while !crate::is_stopped()
            && !(sender_done.load(Ordering::Acquire) && receiver_done.load(Ordering::Acquire))
        {
            match signals.tick() {
                Ok(true) => crate::request_stop(),
                Ok(false) => {}
                Err(e) => fail(e),
            }
        }
        crate::request_stop();
        inflight.wake_all();
        progress.changed.notify_all();
    });

    drop(channel);

    let err_code = error.load(Ordering::Acquire);
    if err_code != 0 {
        return Err(io::Error::from_raw_os_error(err_code));
    }
    let state = progress.state.into_inner().unwrap();
    if sender_done.load(Ordering::Acquire) && receiver_done.load(Ordering::Acquire) {
        save_client_results(&opt, bytes, &input, &output, &rtt, &state)?;
        let elapsed_ns = state.last_recv.saturating_sub(state.first_send);
        let wall_sec = elapsed_ns as f64 / 1e9;
        println!(
            "{}",
            format_stats(&mut rtt, bytes as u64 * u64::from(opt.count), wall_sec)
        );
        if opt.ipc.payload_bytes != 0 {
            let msgs = f64::from(opt.count) * 1e9 / elapsed_ns as f64;
            let bps = bytes as f64 * f64::from(opt.count) * 1e9 / elapsed_ns as f64;
            println!("basic: messages/s={msgs:.6} bytes/s={bps:.6} control_bytes/direction=48");
        }
        println!(
            "client {}: matched={} mismatches=0 warmup={}",
            opt.id, opt.count, opt.warmup
        );
    } else {
        println!(
            "client {}: interrupted, matched={}/{}",
            opt.id,
            state.completed.saturating_sub(opt.warmup),
            opt.count
        );
    }
    io::stdout().flush()
}
