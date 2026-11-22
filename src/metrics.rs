//! CLOCK_MONOTONIC timing, nearest-rank RTT statistics, and resource accounting.

use std::io;
use std::path::Path;

pub fn now_ns() -> io::Result<u64> {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((ts.tv_sec as u64) * 1_000_000_000 + (ts.tv_nsec as u64))
}

pub fn percentile_ns(sorted: &[u64], percent: usize) -> u64 {
    let n = sorted.len();
    let rank = (n / 100) * percent + ((n % 100) * percent).div_ceil(100);
    sorted[rank - 1]
}

pub fn format_stats(samples: &mut [u64], bytes_total: u64, wall_sec: f64) -> String {
    if samples.is_empty() {
        return "stats: 표본 없음".to_string();
    }
    samples.sort_unstable();
    let mean = samples.iter().map(|&v| v as f64).sum::<f64>() / samples.len() as f64;
    let mbps = if wall_sec > 0.0 {
        bytes_total as f64 / 1e6 / wall_sec
    } else {
        0.0
    };
    let imgs = if wall_sec > 0.0 {
        samples.len() as f64 / wall_sec
    } else {
        0.0
    };
    format!(
        "n={}  p50={:.1}us p95={:.1}us p99={:.1}us max={:.1}us mean={:.1}us  {:.1}MB/s  {:.1}img/s",
        samples.len(),
        percentile_ns(samples, 50) as f64 / 1e3,
        percentile_ns(samples, 95) as f64 / 1e3,
        percentile_ns(samples, 99) as f64 / 1e3,
        percentile_ns(samples, 100) as f64 / 1e3,
        mean / 1e3,
        mbps,
        imgs,
    )
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct Sample {
    utime_ms: f64,
    stime_ms: f64,
    nvcsw: i64,
    nivcsw: i64,
    rss_kib: i64,
}

#[derive(Default)]
pub struct Resource {
    start: Option<Sample>,
    end: Option<Sample>,
}

fn tv_ms(tv: libc::timeval) -> f64 {
    tv.tv_sec as f64 * 1000.0 + tv.tv_usec as f64 / 1000.0
}

fn sample_rusage(rss_kib: i64) -> io::Result<Sample> {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Sample {
        utime_ms: tv_ms(ru.ru_utime),
        stime_ms: tv_ms(ru.ru_stime),
        nvcsw: ru.ru_nvcsw as i64,
        nivcsw: ru.ru_nivcsw as i64,
        rss_kib,
    })
}

#[cfg(target_os = "linux")]
fn read_rss_kib() -> io::Result<i64> {
    let text = std::fs::read_to_string("/proc/self/status")?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let mut parts = rest.split_whitespace();
            if let (Some(num), Some("kB")) = (parts.next(), parts.next())
                && let Ok(val) = num.parse::<i64>()
            {
                return Ok(val);
            }
        }
    }
    Err(io::Error::from_raw_os_error(libc::EPROTO))
}

#[cfg(not(target_os = "linux"))]
fn read_rss_kib() -> io::Result<i64> {
    Ok(0)
}

impl Resource {
    pub fn start(&mut self) -> io::Result<()> {
        // Boundary order: RSS outside the getrusage window.
        let rss = read_rss_kib()?;
        self.start = Some(sample_rusage(rss)?);
        Ok(())
    }

    pub fn end(&mut self) -> io::Result<()> {
        if self.start.is_none() {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        let mut sample = sample_rusage(0)?;
        sample.rss_kib = read_rss_kib()?;
        self.end = Some(sample);
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub fn save(&self, path: &Path, first: u64, last: u64) -> io::Result<()> {
        use std::io::Write;
        let (Some(s), Some(e)) = (&self.start, &self.end) else {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        };
        let mut f = std::fs::File::create(path)?;
        write!(
            f,
            "ru_utime_ms,ru_stime_ms,nvcsw,nivcsw,rss_start_kib,rss_end_kib,first_send_ns,last_recv_ns\n\
             {:.6},{:.6},{},{},{},{},{},{}\n",
            e.utime_ms - s.utime_ms,
            e.stime_ms - s.stime_ms,
            e.nvcsw - s.nvcsw,
            e.nivcsw - s.nivcsw,
            s.rss_kib,
            e.rss_kib,
            first,
            last,
        )?;
        f.flush()
    }

    #[cfg(not(target_os = "linux"))]
    pub fn save(&self, _path: &Path, _first: u64, _last: u64) -> io::Result<()> {
        let _ = (&self.start, &self.end);
        Err(io::Error::from_raw_os_error(libc::ENOTSUP))
    }
}
