//! CPU and memory of the app process (the app and mpv share it): Windows `GetProcessTimes` +
//! `GetProcessMemoryInfo`, Linux `/proc/self/stat` + `/proc/self/statm`.

use std::time::Instant;

/// One reading of the process counters.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Reading {
    /// User + kernel CPU time, seconds.
    pub cpu_secs: f64,
    /// Working set / resident memory, bytes.
    pub working_set: Option<f64>,
    /// Private bytes (Windows commit charge), bytes.
    pub private: Option<f64>,
    pub threads: Option<i64>,
    /// Seconds since the process started.
    pub uptime: Option<f64>,
}

/// Derived statistics.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ProcessStats {
    /// Percent of all logical CPUs.
    pub cpu_all: f64,
    /// Percent of one core.
    pub cpu_core: f64,
    pub cores: usize,
    pub working_set: Option<f64>,
    pub private: Option<f64>,
    pub threads: Option<i64>,
    pub uptime: Option<f64>,
}

/// CPU % from two readings `dt` seconds apart on `cores` logical CPUs: (all CPUs, one core).
pub fn cpu_percent(prev_cpu: f64, cpu: f64, dt: f64, cores: usize) -> (f64, f64) {
    if dt <= 0.0 {
        return (0.0, 0.0);
    }
    let core = ((cpu - prev_cpu).max(0.0) / dt * 100.0).max(0.0);
    (core / cores.max(1) as f64, core)
}

/// Samples the process once per second while the panel is open.
#[derive(Default)]
pub struct Sampler {
    last: Option<(Instant, f64)>,
}

impl Sampler {
    pub fn sample(&mut self) -> Option<ProcessStats> {
        let r = read()?;
        let now = Instant::now();
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        let (all, core) = match self.last {
            Some((t, cpu)) => cpu_percent(cpu, r.cpu_secs, now.duration_since(t).as_secs_f64(), cores),
            None => (0.0, 0.0),
        };
        let first = self.last.is_none();
        self.last = Some((now, r.cpu_secs));
        if first {
            return None;
        }
        Some(ProcessStats {
            cpu_all: all,
            cpu_core: core,
            cores,
            working_set: r.working_set,
            private: r.private,
            threads: r.threads,
            uptime: r.uptime,
        })
    }

    pub fn reset(&mut self) {
        self.last = None;
    }
}

#[cfg(windows)]
pub fn read() -> Option<Reading> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let ft = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64;
    // SAFETY: plain queries on the current process with zeroed out-structs.
    unsafe {
        let p = GetCurrentProcess();
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
        if GetProcessTimes(p, &mut created, &mut exited, &mut kernel, &mut user) == 0 {
            return None;
        }
        let mut now = zero;
        GetSystemTimeAsFileTime(&mut now);
        let mut mem: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        mem.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        let ok = GetProcessMemoryInfo(p, &mut mem as *mut _ as *mut PROCESS_MEMORY_COUNTERS, mem.cb) != 0;
        Some(Reading {
            cpu_secs: (ft(kernel) + ft(user)) / 1e7,
            working_set: ok.then_some(mem.WorkingSetSize as f64),
            private: ok.then_some(mem.PrivateUsage as f64),
            threads: None,
            uptime: Some(((ft(now) - ft(created)) / 1e7).max(0.0)),
        })
    }
}

#[cfg(target_os = "linux")]
pub fn read() -> Option<Reading> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let statm = std::fs::read_to_string("/proc/self/statm").ok();
    let status = std::fs::read_to_string("/proc/self/status").ok();
    let uptime = std::fs::read_to_string("/proc/uptime").ok();
    parse_linux(&stat, statm.as_deref(), status.as_deref(), uptime.as_deref(), 100.0, 4096.0)
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn read() -> Option<Reading> {
    None
}

/// Parse `/proc/self/stat` (utime, stime, starttime in clock ticks), `statm` (resident pages),
/// `status` (Threads) and `/proc/uptime`.
#[cfg(any(target_os = "linux", test))]
pub fn parse_linux(stat: &str, statm: Option<&str>, status: Option<&str>, uptime: Option<&str>, ticks: f64, page: f64) -> Option<Reading> {
    // Fields after the parenthesised command name (which may contain spaces).
    let rest = stat.rsplit_once(')')?.1;
    let f: Vec<&str> = rest.split_whitespace().collect();
    // rest starts at field 3 (state): utime = field 14 → index 11, stime → 12, starttime 22 → 19.
    let utime: f64 = f.get(11)?.parse().ok()?;
    let stime: f64 = f.get(12)?.parse().ok()?;
    let start: Option<f64> = f.get(19).and_then(|v| v.parse().ok());
    let resident = statm.and_then(|s| s.split_whitespace().nth(1)?.parse::<f64>().ok()).map(|p| p * page);
    let threads = status.and_then(|s| s.lines().find_map(|l| l.strip_prefix("Threads:")?.trim().parse().ok()));
    let up = uptime.and_then(|u| u.split_whitespace().next()?.parse::<f64>().ok());
    Some(Reading {
        cpu_secs: (utime + stime) / ticks,
        working_set: resident,
        private: None,
        threads,
        uptime: match (up, start) {
            (Some(u), Some(s)) => Some((u - s / ticks).max(0.0)),
            _ => None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_from_two_readings() {
        // 0.5 s of CPU in 1 s on 8 cores: 50 % of one core, 6.25 % of all.
        let (all, core) = cpu_percent(10.0, 10.5, 1.0, 8);
        assert!((core - 50.0).abs() < 1e-9);
        assert!((all - 6.25).abs() < 1e-9);
        assert_eq!(cpu_percent(10.0, 9.0, 1.0, 8), (0.0, 0.0));
    }

    #[test]
    fn linux_proc_parsing() {
        let stat = "4242 (program) S 1 4242 4242 0 -1 4194304 1000 0 0 0 250 50 0 0 20 0 30 0 1000 123456789 5000 18446744073709551615";
        let r = parse_linux(stat, Some("200000 50000 3000 100 0 90000 0"), Some("Name:\tx\nThreads:\t31\n"), Some("110.00 900.00"), 100.0, 4096.0).unwrap();
        assert!((r.cpu_secs - 3.0).abs() < 1e-9);
        assert_eq!(r.working_set, Some(50000.0 * 4096.0));
        assert_eq!(r.threads, Some(31));
        assert!((r.uptime.unwrap() - 100.0).abs() < 1e-9);
    }

    #[test]
    fn this_process_can_be_read() {
        if cfg!(any(windows, target_os = "linux")) {
            let r = read().unwrap();
            assert!(r.cpu_secs >= 0.0);
            assert!(r.working_set.unwrap_or(0.0) > 0.0);
        }
    }
}
