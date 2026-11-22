//! Anonymous pipe launcher: creates per-client pipe pairs and spawns server & clients.

use std::fmt::Write as _;
use std::fs::{DirBuilder, OpenOptions};
use std::io;
use std::os::fd::RawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::ipc::close_fd;
use crate::options::parse_pos_u32;
use crate::proto::{APP_SLOTS, BASIC_SLOTS, Filter, MAX_SLOTS};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    INTERRUPTED.store(true, Ordering::Release);
}

pub fn run(args: &[String]) -> io::Result<()> {
    let einval = || io::Error::from_raw_os_error(libc::EINVAL);
    let mut clients = 0u32;
    let mut basic = false;
    let mut output: Option<String> = None;
    let mut filters_raw = "gray".to_string();
    let mut warmup = "0".to_string();
    let mut server_args: Vec<String> = Vec::new();
    let mut client_args: Vec<String> = Vec::new();
    let mut have_key = false;

    for arg in args {
        if arg == "--help" {
            println!(
                "usage: ipc-filter-farm pipe-run [--basic] --clients=N [--output=dir] \
                 [--filter=gray,edge] --count=N [--warmup=N] [--size=N|--bytes=N] [--depth=N] \
                 [--team=N] [--quiet] [--no-save] [--workers=N] [--inplace-gray] [--key=path]"
            );
            return Ok(());
        }
        if arg == "--basic" {
            basic = true;
            continue;
        }
        if let Some(v) = arg.strip_prefix("--clients=") {
            if clients != 0 {
                return Err(einval());
            }
            clients = parse_pos_u32(v, BASIC_SLOTS).ok_or_else(einval)?;
            continue;
        }
        if let Some(v) = arg.strip_prefix("--output=") {
            if output.is_some() || v.is_empty() {
                return Err(einval());
            }
            output = Some(v.to_string());
            continue;
        }
        if let Some(v) = arg.strip_prefix("--filter=") {
            filters_raw = v.to_string();
            continue;
        }
        if arg == "--no-save" {
            client_args.push(arg.clone());
            continue;
        }
        if arg.starts_with("--workers=") || arg == "--inplace-gray" || arg.starts_with("--cpu-csv=")
        {
            server_args.push(arg.clone());
            continue;
        }
        if arg.starts_with("--count=")
            || arg.starts_with("--warmup=")
            || arg.starts_with("--team=")
            || arg.starts_with("--size=")
            || arg.starts_with("--bytes=")
            || arg.starts_with("--depth=")
            || arg.starts_with("--key=")
            || arg == "--quiet"
        {
            if arg.starts_with("--key=") {
                have_key = true;
            }
            if let Some(v) = arg.strip_prefix("--warmup=") {
                warmup = v.to_string();
            }
            server_args.push(arg.clone());
            client_args.push(arg.clone());
            continue;
        }
        return Err(einval());
    }

    let slots = if basic { BASIC_SLOTS } else { APP_SLOTS };
    if clients == 0 || clients > slots {
        return Err(einval());
    }
    if !have_key {
        let key = format!("--key=/tmp/ipcff-pipe-{}", std::process::id());
        server_args.push(key.clone());
        client_args.push(key);
    }

    let filters: Vec<&str> = filters_raw.split(',').filter(|s| !s.is_empty()).collect();
    if filters.is_empty()
        || (filters.len() != 1 && filters.len() != clients as usize)
        || filters.iter().any(|f| Filter::parse(f).is_none())
    {
        return Err(einval());
    }

    if let Some(ref dir) = output {
        match DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        if warmup != "0" {
            server_args.push(format!("--cpu-csv={dir}/server.cpu.csv"));
        }
    }

    let exe = std::env::current_exe()?;
    INTERRUPTED.store(false, Ordering::Release);
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = on_signal as *const () as usize;
        if libc::sigemptyset(&mut sa.sa_mask) < 0
            || libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut()) < 0
            || libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut()) < 0
        {
            return Err(io::Error::last_os_error());
        }
    }

    // Create 2 anonymous pipes per client: [req_r, req_w, resp_r, resp_w].
    let mut fds = [[-1 as RawFd; 4]; MAX_SLOTS];
    let mut failed = false;
    for slot in fds.iter_mut().take(clients as usize) {
        let mut req = [-1 as RawFd; 2];
        let mut resp = [-1 as RawFd; 2];
        if unsafe { libc::pipe(req.as_mut_ptr()) } < 0 {
            failed = true;
            break;
        }
        slot[0] = req[0];
        slot[1] = req[1];
        if unsafe { libc::pipe(resp.as_mut_ptr()) } < 0 {
            failed = true;
            break;
        }
        slot[2] = resp[0];
        slot[3] = resp[1];
    }

    let mut children: Vec<Option<Child>> = Vec::with_capacity(clients as usize + 1);
    if !failed {
        for id in 0..=clients {
            if INTERRUPTED.load(Ordering::Acquire) {
                failed = true;
                break;
            }
            let mut cmd = Command::new(&exe);
            cmd.arg(if id == 0 { "server" } else { "client" });
            if basic {
                cmd.arg("--basic");
            }
            cmd.arg("--ipc=pipe");
            if id == 0 {
                cmd.arg(format!("--clients={clients}")).args(&server_args);
            } else {
                let f = filters[if filters.len() == 1 {
                    0
                } else {
                    (id - 1) as usize
                }];
                cmd.args(&client_args)
                    .arg(format!("--id={id}"))
                    .arg(format!("--filter={f}"));
                if let Some(ref dir) = output {
                    cmd.arg(format!("--csv={dir}/client-{id}.csv"));
                }
            }

            let mut env = String::new();
            for (i, slot) in fds.iter().enumerate().take(slots as usize) {
                let (rd, wr) = if i < clients as usize {
                    if id == 0 {
                        (slot[0], slot[3])
                    } else if i == (id - 1) as usize {
                        (slot[2], slot[1])
                    } else {
                        (-1, -1)
                    }
                } else {
                    (-1, -1)
                };
                let _ = write!(env, "{rd}:{wr},");
            }
            cmd.env("IPCFF_PIPE_FDS", &env);

            if let Some(ref dir) = output {
                let name = if id == 0 {
                    "server".to_string()
                } else {
                    format!("client-{id}")
                };
                let open_log = |ext: &str| {
                    OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(format!("{dir}/{name}.{ext}"))
                };
                let (Ok(out_f), Ok(err_f)) = (open_log("log"), open_log("err")) else {
                    failed = true;
                    break;
                };
                cmd.stdout(Stdio::from(out_f)).stderr(Stdio::from(err_f));
            }

            let id_u = id as usize;
            let n_clients = clients as usize;
            // SAFETY: pre_exec only calls async-signal-safe libc::close on stack-copied FDs.
            unsafe {
                cmd.pre_exec(move || {
                    for (i, slot) in fds.iter().enumerate().take(n_clients) {
                        let (keep_rd, keep_wr) = if id_u == 0 {
                            (slot[0], slot[3])
                        } else if i == id_u - 1 {
                            (slot[2], slot[1])
                        } else {
                            (-1, -1)
                        };
                        for &fd in slot {
                            if fd >= 0 && fd != keep_rd && fd != keep_wr {
                                libc::close(fd);
                            }
                        }
                    }
                    Ok(())
                });
            }

            match cmd.spawn() {
                Ok(child) => children.push(Some(child)),
                Err(_) => {
                    failed = true;
                    break;
                }
            }
        }
    }

    for slot in fds.iter().take(clients as usize) {
        for &fd in slot {
            if fd >= 0 && close_fd(fd).is_err() {
                failed = true;
            }
        }
    }

    let mut remaining = children.len();
    let mut stopping = 0u32;
    while remaining > 0 {
        if (failed || INTERRUPTED.load(Ordering::Acquire)) && stopping == 0 {
            for child in children.iter().flatten() {
                if unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGINT) } < 0
                    && io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
                {
                    failed = true;
                }
            }
            stopping = 1;
        }
        for slot in &mut children {
            let Some(child) = slot.as_mut() else {
                continue;
            };
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        failed = true;
                    }
                    *slot = None;
                    remaining -= 1;
                }
                Ok(None) => {}
                Err(_) => {
                    failed = true;
                    *slot = None;
                    remaining -= 1;
                }
            }
        }
        if stopping > 0 {
            stopping += 1;
            if stopping == 501 {
                for child in children.iter_mut().flatten() {
                    if let Err(e) = child.kill()
                        && e.raw_os_error() != Some(libc::ESRCH)
                    {
                        failed = true;
                    }
                }
            }
        }
        if remaining > 0 {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    if failed || INTERRUPTED.load(Ordering::Acquire) {
        Err(io::Error::from_raw_os_error(libc::EIO))
    } else {
        Ok(())
    }
}
