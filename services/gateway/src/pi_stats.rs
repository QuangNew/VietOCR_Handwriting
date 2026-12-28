//! Lightweight Linux `/proc` and `/sys` telemetry sampler for the Raspberry Pi TFT monitor.
//! Pure safe Rust with zero subprocesses and graceful non-Linux defaults for host tests.
use std::{fs, time::Instant};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PiSnapshot {
    pub cpu_total: f32,
    pub cpu_cores: [f32; 4],
    pub freq_mhz: Option<u32>,
    pub temp_c: Option<f32>,
    pub mem_used_mib: u32,
    pub mem_total_mib: u32,
    pub mem_percent: f32,
    pub swap_used_mib: u32,
    pub swap_total_mib: u32,
    pub swap_percent: f32,
    pub load_1m: f32,
    pub load_5m: f32,
    pub procs_total: u32,
    pub uptime_secs: u64,
    pub net_rx_bps: u64,
    pub net_tx_bps: u64,
    pub cam_raw_up: bool,
    pub cam_a4_up: bool,
    pub tunnel_up: bool,
    pub active_viewers: u16,
    pub tick: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CpuTimes {
    pub total: u64,
    pub idle: u64,
}

#[derive(Default)]
pub struct PiCollector {
    prev_cpu: Option<[CpuTimes; 5]>,
    prev_net: Option<(u64, u64, Instant)>,
    tick: u64,
}

impl PiCollector {
    pub fn sample(&mut self, active_viewers: u16) -> PiSnapshot {
        self.tick = self.tick.wrapping_add(1);
        let now = Instant::now();
        let mut snap = PiSnapshot {
            active_viewers,
            tick: self.tick,
            ..Default::default()
        };

        if let Ok(stat) = fs::read_to_string("/proc/stat") {
            let cur = parse_proc_stat(&stat);
            if let Some(prev) = self.prev_cpu {
                snap.cpu_total = cpu_usage(prev[0], cur[0]);
                for i in 0..4 {
                    snap.cpu_cores[i] = cpu_usage(prev[i + 1], cur[i + 1]);
                }
            }
            self.prev_cpu = Some(cur);
        }

        if let Ok(mem) = fs::read_to_string("/proc/meminfo") {
            let (mu, mt, mp, su, st, sp) = parse_meminfo(&mem);
            snap.mem_used_mib = mu;
            snap.mem_total_mib = mt;
            snap.mem_percent = mp;
            snap.swap_used_mib = su;
            snap.swap_total_mib = st;
            snap.swap_percent = sp;
        }

        if let Ok(load) = fs::read_to_string("/proc/loadavg") {
            let (l1, l5, procs) = parse_loadavg(&load);
            snap.load_1m = l1;
            snap.load_5m = l5;
            snap.procs_total = procs;
        }

        if let Ok(up) = fs::read_to_string("/proc/uptime") {
            snap.uptime_secs = parse_uptime(&up);
        }

        if let Ok(temp) = fs::read_to_string("/sys/class/thermal/thermal_zone0/temp")
            && let Ok(milli) = temp.trim().parse::<i32>()
            && (0..=150_000).contains(&milli)
        {
            snap.temp_c = Some(milli as f32 / 1000.0);
        }

        if let Ok(freq) =
            fs::read_to_string("/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq")
            && let Ok(khz) = freq.trim().parse::<u32>()
            && khz > 0
        {
            snap.freq_mhz = Some(khz / 1000);
        }

        if let Ok(net) = fs::read_to_string("/proc/net/dev") {
            let (rx, tx) = parse_net_dev(&net);
            if let Some((prx, ptx, at)) = self.prev_net {
                let dt = now.saturating_duration_since(at).as_secs_f64();
                if dt >= 0.1 {
                    snap.net_rx_bps = ((rx.saturating_sub(prx)) as f64 / dt) as u64;
                    snap.net_tx_bps = ((tx.saturating_sub(ptx)) as f64 / dt) as u64;
                }
            }
            self.prev_net = Some((rx, tx, now));
        }

        for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
            if let Ok(tcp) = fs::read_to_string(path) {
                let (raw, a4) = parse_camera_ports(&tcp);
                snap.cam_raw_up |= raw;
                snap.cam_a4_up |= a4;
            }
        }

        snap.tunnel_up =
            fs::read_to_string("/sys/fs/cgroup/system.slice/vietocr-tunnel.service/cgroup.procs")
                .is_ok_and(|s| !s.trim().is_empty());

        snap
    }
}

fn cpu_usage(prev: CpuTimes, cur: CpuTimes) -> f32 {
    let dt = cur.total.saturating_sub(prev.total);
    if dt == 0 {
        return 0.0;
    }
    let di = cur.idle.saturating_sub(prev.idle);
    let busy = dt.saturating_sub(di);
    (busy as f32 * 100.0 / dt as f32).clamp(0.0, 100.0)
}

pub fn parse_proc_stat(text: &str) -> [CpuTimes; 5] {
    let mut out = [CpuTimes::default(); 5];
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(tag) = parts.next() else {
            continue;
        };
        let slot = match tag {
            "cpu" => 0,
            "cpu0" => 1,
            "cpu1" => 2,
            "cpu2" => 3,
            "cpu3" => 4,
            _ => continue,
        };
        let vals = parts
            .take(8)
            .filter_map(|v| v.parse::<u64>().ok())
            .collect::<Vec<_>>();
        if vals.len() >= 4 {
            let idle = vals[3].saturating_add(vals.get(4).copied().unwrap_or(0));
            let total = vals.iter().copied().fold(0u64, u64::saturating_add);
            out[slot] = CpuTimes { total, idle };
        }
    }
    out
}

pub fn parse_meminfo(text: &str) -> (u32, u32, f32, u32, u32, f32) {
    let mut mem_total = 0u64;
    let mut mem_avail = None;
    let mut mem_free = 0u64;
    let mut buffers = 0u64;
    let mut cached = 0u64;
    let mut swap_total = 0u64;
    let mut swap_free = 0u64;

    for line in text.lines() {
        let mut it = line.split_whitespace();
        let Some(key) = it.next() else { continue };
        let Some(val) = it.next().and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        match key {
            "MemTotal:" => mem_total = val,
            "MemAvailable:" => mem_avail = Some(val),
            "MemFree:" => mem_free = val,
            "Buffers:" => buffers = val,
            "Cached:" => cached = val,
            "SwapTotal:" => swap_total = val,
            "SwapFree:" => swap_free = val,
            _ => {}
        }
    }
    let avail =
        mem_avail.unwrap_or_else(|| mem_free.saturating_add(buffers).saturating_add(cached));
    let used = mem_total.saturating_sub(avail);
    let mem_pct = if mem_total > 0 {
        (used as f32 * 100.0 / mem_total as f32).clamp(0.0, 100.0)
    } else {
        0.0
    };
    let swap_used = swap_total.saturating_sub(swap_free);
    let swap_pct = if swap_total > 0 {
        (swap_used as f32 * 100.0 / swap_total as f32).clamp(0.0, 100.0)
    } else {
        0.0
    };
    (
        (used / 1024) as u32,
        (mem_total / 1024) as u32,
        mem_pct,
        (swap_used / 1024) as u32,
        (swap_total / 1024) as u32,
        swap_pct,
    )
}

pub fn parse_loadavg(text: &str) -> (f32, f32, u32) {
    let mut it = text.split_whitespace();
    let l1 = it.next().and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
    let l5 = it.next().and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
    let _l15 = it.next();
    let procs = it
        .next()
        .and_then(|s| s.split_once('/'))
        .and_then(|(_, total)| total.parse::<u32>().ok())
        .unwrap_or(0);
    (l1, l5, procs)
}

pub fn parse_uptime(text: &str) -> u64 {
    text.split_whitespace()
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map_or(0, |n| n as u64)
}

pub fn parse_net_dev(text: &str) -> (u64, u64) {
    let mut rx_sum = 0u64;
    let mut tx_sum = 0u64;
    for line in text.lines().skip(2) {
        let Some((iface_raw, rest)) = line.split_once(':') else {
            continue;
        };
        let iface = iface_raw.trim();
        if iface == "lo"
            || iface.starts_with("tailscale")
            || iface.starts_with("tun")
            || iface.starts_with("docker")
            || iface.starts_with("veth")
            || iface.starts_with("br-")
        {
            continue;
        }
        let cols = rest.split_whitespace().collect::<Vec<_>>();
        if cols.len() >= 9
            && let (Ok(rx), Ok(tx)) = (cols[0].parse::<u64>(), cols[8].parse::<u64>())
        {
            rx_sum = rx_sum.saturating_add(rx);
            tx_sum = tx_sum.saturating_add(tx);
        }
    }
    (rx_sum, tx_sum)
}

pub fn parse_camera_ports(text: &str) -> (bool, bool) {
    let mut raw = false;
    let mut a4 = false;
    for line in text.lines().skip(1) {
        let cols = line.split_whitespace().collect::<Vec<_>>();
        if cols.len() < 4 || cols[3] != "0A" {
            continue;
        }
        if let Some((_, port_hex)) = cols[1].split_once(':')
            && let Ok(port) = u16::from_str_radix(port_hex, 16)
        {
            if port == 8080 {
                raw = true;
            } else if port == 18080 {
                a4 = true;
            }
        }
    }
    (raw, a4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_metrics_cleanly() {
        let s1 = "cpu  100 0 50 850 0 0 0 0\ncpu0 25 0 25 200 0 0 0 0\n";
        let s2 = "cpu  200 0 100 1700 0 0 0 0\ncpu0 75 0 25 250 0 0 0 0\n";
        let a = parse_proc_stat(s1);
        let b = parse_proc_stat(s2);
        assert!((cpu_usage(a[0], b[0]) - 15.0).abs() < 0.01);
        assert!((cpu_usage(a[1], b[1]) - 50.0).abs() < 0.01);

        let (mu, mt, mp, su, st, _) = parse_meminfo(
            "MemTotal: 3886848 kB\nMemFree: 500000 kB\nMemAvailable: 2862848 kB\nSwapTotal: 204800 kB\nSwapFree: 102400 kB\n",
        );
        assert_eq!(mt, 3795);
        assert_eq!(mu, 1000);
        assert!(mp > 26.0 && mp < 27.0);
        assert_eq!(st, 200);
        assert_eq!(su, 100);

        assert_eq!(
            parse_loadavg("0.58 0.45 0.33 1/325 3392"),
            (0.58, 0.45, 325)
        );
        assert_eq!(parse_uptime("1851.94 7175.81"), 1851);

        let net = "Inter-|\n face |bytes\n  lo: 999 0 0 0 0 0 0 0 999 0\n wlan0: 2048 1 0 0 0 0 0 0 1024 1\n tailscale0: 500 0 0 0 0 0 0 0 500 0\n";
        assert_eq!(parse_net_dev(net), (2048, 1024));

        let tcp = "  sl  local_address rem_address   st\n   0: 0100007F:1F90 00000000:0000 0A\n   1: 0100007F:46A0 00000000:0000 0A\n";
        assert_eq!(parse_camera_ports(tcp), (true, true));
    }
}
