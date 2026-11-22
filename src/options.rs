//! CLI option parsing, payload validation, and SIGINT/SIGPIPE management.

use std::collections::HashSet;
use std::io;

use crate::ipc::{BackendKind, IpcConfig};
use crate::proto::{APP_SLOTS, BASIC_SLOTS, Filter, IPC_MAGIC, MsgHdr};

#[derive(Clone, Debug)]
pub struct AppOptions {
    pub backend: BackendKind,
    pub key: String,
    pub csv: Option<String>,
    pub cpu_csv: Option<String>,
    pub ipc: IpcConfig,
    pub workers: u32,
    pub clients: u32,
    pub count: u32,
    pub id: u32,
    pub filter: Filter,
    pub warmup: u32,
    pub no_save: bool,
    pub quiet: bool,
    pub inplace_gray: bool,
    pub basic: bool,
}

pub(crate) fn parse_pos_u32(s: &str, max: u32) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok().filter(|&n| n > 0 && n <= max)
}

fn parse_nonneg_u32(s: &str, max: u32) -> Option<u32> {
    if s == "0" {
        return Some(0);
    }
    parse_pos_u32(s, max)
}

pub fn parse_app_options(args: &[String], server: bool) -> io::Result<Option<AppOptions>> {
    if args.len() == 1 && args[0] == "--help" {
        let role = if server { "server" } else { "client" };
        println!(
            "usage: ipc-filter-farm {role} [--basic] --ipc=<name> [--team=1] [--size=512] [--depth=1] [--key=path] {}",
            if server {
                "[--workers=2] [--clients=N] [--count=N]"
            } else {
                "--id=N --filter=gray|blur|edge --count=N [--no-save] [--csv=path]"
            }
        );
        println!("measurement: --warmup=N --quiet; server: --cpu-csv=path --inplace-gray");
        println!("basic echo (--basic): --bytes=64..1048576; --filter optional; IDs 1..8");
        return Ok(None);
    }

    let basic = args.iter().any(|a| a == "--basic");
    let slot_count = if basic { BASIC_SLOTS } else { APP_SLOTS };
    let mut backend: Option<BackendKind> = None;
    let mut key = "/tmp/ipcff.key".to_string();
    let mut csv: Option<String> = None;
    let mut cpu_csv: Option<String> = None;
    let mut ipc = IpcConfig {
        size: 512,
        depth: 1,
        team: 1,
        payload_bytes: if basic { 64 } else { 0 },
        slot_count,
        warmup: 0,
    };
    let mut workers = 2u32;
    let mut clients = 0u32;
    let mut count = 0u32;
    let mut id = 0u32;
    let mut filter = Filter::Gray;
    let mut warmup = 0u32;
    let mut no_save = basic;
    let mut quiet = false;
    let mut inplace_gray = false;

    let mut seen = HashSet::new();
    let einval = || io::Error::from_raw_os_error(libc::EINVAL);

    for arg in args {
        let flag = arg.split('=').next().unwrap_or(arg);
        if !seen.insert(flag) {
            return Err(einval());
        }
        if arg == "--basic" {
        } else if let Some(v) = arg.strip_prefix("--ipc=") {
            backend = Some(BackendKind::parse(v).ok_or_else(einval)?);
        } else if let Some(v) = arg.strip_prefix("--key=") {
            if v.is_empty() {
                return Err(einval());
            }
            key = v.to_string();
        } else if let Some(v) = arg.strip_prefix("--team=") {
            ipc.team = parse_pos_u32(v, 99).ok_or_else(einval)?;
        } else if let Some(v) = arg.strip_prefix("--size=") {
            ipc.size = parse_pos_u32(v, 2048).ok_or_else(einval)?;
        } else if let Some(v) = arg.strip_prefix("--depth=") {
            ipc.depth = parse_pos_u32(v, 16).ok_or_else(einval)?;
        } else if let Some(v) = arg.strip_prefix("--count=") {
            count = parse_pos_u32(v, u32::MAX).ok_or_else(einval)?;
        } else if server && let Some(v) = arg.strip_prefix("--workers=") {
            workers = parse_pos_u32(v, u32::MAX).ok_or_else(einval)?;
        } else if server && let Some(v) = arg.strip_prefix("--clients=") {
            clients = parse_pos_u32(v, slot_count).ok_or_else(einval)?;
        } else if !server && let Some(v) = arg.strip_prefix("--id=") {
            id = parse_pos_u32(v, slot_count).ok_or_else(einval)?;
        } else if let Some(v) = arg.strip_prefix("--warmup=") {
            warmup = parse_nonneg_u32(v, u32::MAX).ok_or_else(einval)?;
        } else if basic && let Some(v) = arg.strip_prefix("--bytes=") {
            let n = parse_pos_u32(v, 1_048_576).ok_or_else(einval)?;
            if n < 64 {
                return Err(einval());
            }
            ipc.payload_bytes = n;
        } else if !server && let Some(v) = arg.strip_prefix("--filter=") {
            filter = Filter::parse(v).ok_or_else(einval)?;
        } else if !server && arg == "--no-save" {
            no_save = true;
        } else if !server && let Some(v) = arg.strip_prefix("--csv=") {
            if v.is_empty() {
                return Err(einval());
            }
            csv = Some(v.to_string());
        } else if arg == "--quiet" {
            quiet = true;
        } else if server && let Some(v) = arg.strip_prefix("--cpu-csv=") {
            if v.is_empty() {
                return Err(einval());
            }
            cpu_csv = Some(v.to_string());
        } else if server && !basic && arg == "--inplace-gray" {
            inplace_gray = true;
        } else {
            return Err(einval());
        }
    }

    let Some(backend) = backend else {
        return Err(einval());
    };
    if (!server && (count == 0 || id == 0 || (!basic && !seen.contains("--filter"))))
        || (basic && filter != Filter::Gray)
        || u64::from(count) + u64::from(warmup) > u64::from(u32::MAX)
        || (cpu_csv.is_some() && (warmup == 0 || clients == 0 || count == 0))
    {
        return Err(einval());
    }
    ipc.warmup = warmup;
    Ok(Some(AppOptions {
        backend,
        key,
        csv,
        cpu_csv,
        ipc,
        workers,
        clients,
        count,
        id,
        filter,
        warmup,
        no_save,
        quiet,
        inplace_gray,
        basic,
    }))
}

pub fn valid_payload(h: &MsgHdr, msg_type: u32, opt: &AppOptions) -> bool {
    let max_filter = if opt.ipc.payload_bytes != 0 {
        Filter::Gray as u32
    } else {
        Filter::Edge as u32
    };
    h.magic == IPC_MAGIC
        && h.msg_type == msg_type
        && h.client_id >= 1
        && h.client_id <= opt.ipc.slot_count
        && h.width == opt.ipc.size
        && h.height == opt.ipc.size
        && h.channels == 3
        && h.filter <= max_filter
        && h.payload_len as usize == opt.ipc.payload_size()
}

// --- Signal handling (SIGINT finite wait + SIGPIPE ignore) ---

#[cfg(target_os = "linux")]
pub struct SignalMonitor {
    set: libc::sigset_t,
}

#[cfg(target_os = "linux")]
impl SignalMonitor {
    pub fn install() -> io::Result<Self> {
        unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            if libc::sigemptyset(&mut set) < 0 || libc::sigaddset(&mut set, libc::SIGINT) < 0 {
                return Err(io::Error::last_os_error());
            }
            let e = libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
            if e != 0 {
                return Err(io::Error::from_raw_os_error(e));
            }
            ignore_sigpipe()?;
            Ok(Self { set })
        }
    }

    pub fn tick(&self) -> io::Result<bool> {
        let ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 100_000_000,
        };
        let rc = unsafe { libc::sigtimedwait(&self.set, std::ptr::null_mut(), &ts) };
        if rc == libc::SIGINT {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(libc::EAGAIN) | Some(libc::EINTR) => Ok(false),
            _ => Err(err),
        }
    }
}

#[cfg(not(target_os = "linux"))]
static SIGINT_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(not(target_os = "linux"))]
extern "C" fn on_sigint(_: libc::c_int) {
    SIGINT_SEEN.store(true, std::sync::atomic::Ordering::Release);
}

#[cfg(not(target_os = "linux"))]
pub struct SignalMonitor;

#[cfg(not(target_os = "linux"))]
impl SignalMonitor {
    pub fn install() -> io::Result<Self> {
        SIGINT_SEEN.store(false, std::sync::atomic::Ordering::Release);
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_sigint as *const () as usize;
            if libc::sigemptyset(&mut sa.sa_mask) < 0
                || libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut()) < 0
            {
                return Err(io::Error::last_os_error());
            }
            ignore_sigpipe()?;
        }
        Ok(Self)
    }

    pub fn tick(&self) -> io::Result<bool> {
        use std::sync::atomic::Ordering;
        for _ in 0..10 {
            if SIGINT_SEEN.load(Ordering::Acquire) {
                return Ok(true);
            }
            if crate::is_stopped() {
                return Ok(false);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Ok(SIGINT_SEEN.load(Ordering::Acquire))
    }
}

pub fn ignore_sigpipe() -> io::Result<()> {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = libc::SIG_IGN;
        if libc::sigemptyset(&mut sa.sa_mask) < 0
            || libc::sigaction(libc::SIGPIPE, &sa, std::ptr::null_mut()) < 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}
