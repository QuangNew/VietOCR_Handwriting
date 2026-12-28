//! Hardware-independent `btop`-style 320x240 ILI9341 framebuffer, compiled/tested on host & Pi.
use crate::{
    camera::unix_ms,
    pi_stats::PiSnapshot,
    telemetry::{PanelUpdate, STALE_MS},
};
use embedded_graphics::{
    draw_target::DrawTarget,
    geometry::{OriginDimensions, Point, Size},
    mono_font::{
        MonoTextStyle,
        ascii::{FONT_6X10, FONT_6X12},
    },
    pixelcolor::Rgb565,
    prelude::*,
    primitives::{Line, PrimitiveStyle, PrimitiveStyleBuilder, Rectangle},
    text::{Baseline, Text},
};
use std::{collections::VecDeque, convert::Infallible};

const GRAPH_COLS: usize = 68;

const fn rgb(r: u8, g: u8, b: u8) -> Rgb565 {
    Rgb565::new(r >> 3, g >> 2, b >> 3)
}

const BG_MAIN: Rgb565 = rgb(6, 10, 15);
const BG_TOP: Rgb565 = rgb(13, 23, 35);
const BG_BOX: Rgb565 = rgb(9, 16, 23);
const BG_GRAPH: Rgb565 = rgb(13, 22, 32);
const TRACK_BG: Rgb565 = rgb(24, 36, 48);
const GRID_DIM: Rgb565 = rgb(26, 44, 60);
const DIVIDER: Rgb565 = rgb(26, 45, 62);
const BORDER_PI: Rgb565 = rgb(44, 114, 88);
const BORDER_SRV_OK: Rgb565 = rgb(46, 120, 176);
const BORDER_SRV_WARN: Rgb565 = rgb(185, 145, 45);
const BORDER_SRV_OFF: Rgb565 = rgb(92, 80, 52);
const BORDER_ALERT: Rgb565 = rgb(235, 55, 60);

const TXT_WHITE: Rgb565 = rgb(232, 240, 246);
const TXT_MUTED: Rgb565 = rgb(132, 160, 182);
const TXT_CYAN: Rgb565 = rgb(85, 225, 255);
const TXT_GREEN: Rgb565 = rgb(80, 235, 145);
const TXT_YELLOW: Rgb565 = rgb(250, 205, 65);
const TXT_ORANGE: Rgb565 = rgb(252, 142, 48);
const TXT_RED: Rgb565 = rgb(255, 72, 76);
const TXT_VIOLET: Rgb565 = rgb(205, 150, 255);

fn meter_color(pct: f32) -> Rgb565 {
    if pct >= 85.0 {
        TXT_RED
    } else if pct >= 70.0 {
        TXT_ORANGE
    } else if pct >= 50.0 {
        TXT_YELLOW
    } else {
        TXT_GREEN
    }
}

pub struct PanelCanvas {
    pub pixels: Vec<u8>,
    pi_cpu_hist: VecDeque<u8>,
    srv_cpu_hist: VecDeque<u8>,
    srv_wrk_hist: VecDeque<u8>,
}

impl Default for PanelCanvas {
    fn default() -> Self {
        Self {
            pixels: vec![0; 320 * 240 * 2],
            pi_cpu_hist: VecDeque::with_capacity(GRAPH_COLS),
            srv_cpu_hist: VecDeque::with_capacity(GRAPH_COLS),
            srv_wrk_hist: VecDeque::with_capacity(GRAPH_COLS),
        }
    }
}

impl PanelCanvas {
    /// Deterministic single-argument render kept for contract tests; clears stale server state.
    pub fn render(&mut self, update: &PanelUpdate) {
        self.pi_cpu_hist.clear();
        self.srv_cpu_hist.clear();
        self.srv_wrk_hist.clear();
        self.render_dashboard(update, &PiSnapshot::default());
    }

    /// Live 1 Hz `btop`-style dual-panel render showing both Raspberry Pi and Compute Server telemetry.
    pub fn render_dashboard(&mut self, update: &PanelUpdate, pi: &PiSnapshot) {
        Self::push_hist(&mut self.pi_cpu_hist, pi.cpu_total.round() as u8);

        let now_ms = unix_ms();
        let fresh = update
            .server
            .as_ref()
            .filter(|s| now_ms.saturating_sub(s.sampled_at_unix_ms) <= STALE_MS);

        if let Some(s) = fresh {
            let cpu = s.cpu_percent.unwrap_or(0.0).round().clamp(0.0, 100.0) as u8;
            let wrk = s
                .worker_used_percent()
                .unwrap_or(0.0)
                .round()
                .clamp(0.0, 100.0) as u8;
            Self::push_hist(&mut self.srv_cpu_hist, cpu);
            Self::push_hist(&mut self.srv_wrk_hist, wrk);
        } else {
            // Never retain stale live curves once server telemetry expires.
            self.srv_cpu_hist.clear();
            self.srv_wrk_hist.clear();
        }

        self.fill_rect(0, 0, 320, 240, BG_MAIN);
        self.draw_top_bar(update, pi, fresh.is_some());
        self.draw_pi_box(pi);
        self.draw_server_box(update, pi, fresh, now_ms);
    }

    fn push_hist(buf: &mut VecDeque<u8>, val: u8) {
        if buf.len() >= GRAPH_COLS {
            buf.pop_front();
        }
        buf.push_back(val.min(100));
    }

    fn draw_top_bar(&mut self, update: &PanelUpdate, pi: &PiSnapshot, srv_fresh: bool) {
        self.fill_rect(0, 0, 320, 17, BG_TOP);
        self.hline(0, 319, 17, rgb(36, 66, 94));

        self.text12(4, 2, "VietHandOCR", TXT_CYAN);
        self.text(73, 4, "btop", TXT_GREEN);

        // 1 Hz heartbeat indicator
        let beat_col = if pi.tick % 2 == 1 {
            TXT_GREEN
        } else {
            rgb(25, 85, 55)
        };
        self.fill_rect(101, 7, 3, 3, beat_col);

        // Camera badge
        let (cam_txt, cam_fg, cam_bg) = if pi.active_viewers > 0 {
            (
                format!("CAM:A4 {}v", pi.active_viewers.min(9)),
                TXT_GREEN,
                rgb(16, 54, 36),
            )
        } else if pi.cam_a4_up && pi.cam_raw_up {
            ("CAM:A4 OK".to_string(), TXT_CYAN, rgb(14, 44, 58))
        } else if pi.cam_raw_up {
            ("CAM:RAW".to_string(), TXT_YELLOW, rgb(52, 44, 14))
        } else {
            ("CAM:OFF".to_string(), TXT_MUTED, rgb(24, 32, 40))
        };
        self.pill(109, 2, 62, 13, &cam_txt, cam_fg, cam_bg);

        // Tunnel badge
        let (tun_txt, tun_fg, tun_bg) = if pi.tunnel_up {
            ("TUN:ON", TXT_GREEN, rgb(16, 54, 36))
        } else {
            ("TUN:--", TXT_MUTED, rgb(24, 32, 40))
        };
        self.pill(174, 2, 46, 13, tun_txt, tun_fg, tun_bg);

        // Rightmost pill: Alarm override or Pi uptime
        if srv_fresh && update.alarm_active {
            self.pill(223, 2, 93, 13, "!ALERT >=85%!", TXT_WHITE, rgb(195, 32, 38));
        } else {
            let up = format!("PI {}", fmt_duration(pi.uptime_secs));
            self.pill(223, 2, 93, 13, &up, TXT_WHITE, rgb(20, 34, 48));
        }
    }

    fn draw_pi_box(&mut self, pi: &PiSnapshot) {
        // Box: x=2..317 (w=316), y=23..119 (h=97)
        self.framed_box(2, 23, 316, 97, BG_BOX, BORDER_PI);

        // btop-style embedded top-border tabs
        self.fill_rect(8, 19, 102, 10, BG_MAIN);
        self.text(10, 19, "pi4b", TXT_GREEN);
        self.text(38, 19, "rasp4gb", TXT_WHITE);

        let freq_str = pi.freq_mhz.map_or_else(
            || "--GHz".into(),
            |m| format!("{:.1}GHz", m as f32 / 1000.0),
        );
        let (temp_str, temp_col) = match pi.temp_c {
            Some(t) if t >= 75.0 => (format!("{t:.1}C"), TXT_RED),
            Some(t) if t >= 62.0 => (format!("{t:.1}C"), TXT_YELLOW),
            Some(t) => (format!("{t:.1}C"), TXT_GREEN),
            None => ("--.-C".into(), TXT_MUTED),
        };
        self.fill_rect(188, 19, 124, 10, BG_MAIN);
        self.text(192, 19, &freq_str, TXT_CYAN);
        self.text(240, 19, "|", TXT_MUTED);
        self.text(250, 19, &temp_str, temp_col);

        // Left pane: Total CPU + 4 per-core htop bars (x=8..166)
        self.text(8, 31, "CPU", TXT_MUTED);
        self.segmented_bar(29, 32, 104, 8, pi.cpu_total, None);
        self.text(
            136,
            31,
            &format!("{:3.0}%", pi.cpu_total),
            meter_color(pi.cpu_total),
        );

        for (idx, &core_pct) in pi.cpu_cores.iter().enumerate() {
            let col = idx % 2;
            let row = idx / 2;
            let bx = if col == 0 { 8 } else { 89 };
            let by = if row == 0 { 43 } else { 54 };
            self.text(bx, by, &format!("{idx}"), TXT_CYAN);
            self.mini_bar(bx + 8, by + 2, 42, 6, core_pct);
            self.text(
                bx + 52,
                by,
                &format!("{:2.0}%", core_pct.min(99.0)),
                meter_color(core_pct),
            );
        }

        // Right pane: 68-sample scrolling Pi CPU sparkline (x=172..310, y=31..65)
        self.draw_pi_sparkline(172, 31, 138, 34);
        self.text(175, 33, "cpu", TXT_MUTED);

        // Memory & Swap rows
        self.text(8, 68, "MEM", TXT_MUTED);
        self.segmented_bar(29, 69, 136, 8, pi.mem_percent, None);
        let mem_label = if pi.mem_total_mib > 0 {
            format!(
                "{:.2}/{:.1}G {:2.0}%",
                pi.mem_used_mib as f32 / 1024.0,
                pi.mem_total_mib as f32 / 1024.0,
                pi.mem_percent.min(99.0)
            )
        } else {
            "--/--G  0%".into()
        };
        self.text(169, 68, &mem_label, TXT_WHITE);

        self.text(8, 80, "SWP", TXT_MUTED);
        self.mini_bar(29, 82, 68, 6, pi.swap_percent);
        self.text(
            100,
            80,
            &format!("{:2.0}%", pi.swap_percent.min(99.0)),
            meter_color(pi.swap_percent),
        );
        self.text(124, 80, "LD:", TXT_MUTED);
        self.text(
            143,
            80,
            &format!("{:.2} {:.2}", pi.load_1m, pi.load_5m),
            TXT_WHITE,
        );
        self.text(224, 80, "THR:", TXT_MUTED);
        self.text(249, 80, &format!("{:<4}", pi.procs_total), TXT_WHITE);

        // Network RX / TX footer inside Pi box
        self.hline(7, 312, 93, DIVIDER);
        self.text(8, 97, "NET", TXT_MUTED);
        self.text(
            31,
            97,
            &format!("RX {:>8}", fmt_rate(pi.net_rx_bps)),
            TXT_CYAN,
        );
        self.text(
            124,
            97,
            &format!("TX {:>8}", fmt_rate(pi.net_tx_bps)),
            TXT_VIOLET,
        );
        let (th_lbl, th_col) = match pi.temp_c {
            Some(t) if t >= 75.0 => ("TEMP:HOT!", TXT_RED),
            Some(t) if t >= 62.0 => ("TEMP:WARM", TXT_YELLOW),
            Some(_) => ("TEMP:COOL", TXT_GREEN),
            None => ("TEMP:----", TXT_MUTED),
        };
        self.text(224, 97, th_lbl, th_col);
    }

    fn draw_server_box(
        &mut self,
        update: &PanelUpdate,
        pi: &PiSnapshot,
        fresh: Option<&vietocr_contracts::ServerStats>,
        now_ms: u64,
    ) {
        let border = match fresh {
            Some(_) if update.alarm_active => BORDER_ALERT,
            Some(s) if s.ready => BORDER_SRV_OK,
            Some(_) => BORDER_SRV_WARN,
            None => BORDER_SRV_OFF,
        };
        // Box: x=2..317 (w=316), y=127..237 (h=111)
        self.framed_box(2, 127, 316, 111, BG_BOX, border);

        // Top-border title tabs
        self.fill_rect(8, 123, 126, 10, BG_MAIN);
        self.text(10, 123, "server", TXT_CYAN);
        self.text(52, 123, "ViHOCR_1", TXT_WHITE);

        let (badge_txt, badge_fg, badge_bg) = match fresh {
            Some(_) if update.alarm_active => (" !LOAD >=85% ", TXT_WHITE, rgb(195, 32, 38)),
            Some(s) if s.ready => ("  ONLINE OK  ", TXT_GREEN, rgb(16, 54, 36)),
            Some(_) => ("  NOT READY  ", TXT_YELLOW, rgb(56, 46, 14)),
            None => ("   OFFLINE   ", TXT_YELLOW, rgb(48, 36, 18)),
        };
        self.pill(216, 121, 94, 12, badge_txt, badge_fg, badge_bg);

        let cpu_opt = fresh.and_then(|s| s.cpu_percent).map(|v| v as f32);
        let ram_opt = fresh.and_then(|s| s.ram_used_percent).map(|v| v as f32);
        let wrk_opt = fresh
            .and_then(|s| s.worker_used_percent())
            .map(|v| v as f32);

        for (row_y, lbl, val) in [
            (136, "CPU", cpu_opt),
            (150, "RAM", ram_opt),
            (164, "WRK", wrk_opt),
        ] {
            self.text(8, row_y, lbl, TXT_MUTED);
            self.segmented_bar(29, row_y + 1, 104, 8, val.unwrap_or(0.0), Some(85.0));
            if let Some(v) = val {
                self.text(136, row_y, &format!("{:3.0}%", v), meter_color(v));
            } else {
                self.text(136, row_y, " --%", TXT_MUTED);
            }
        }

        // Worker pool counts row (y=178)
        if let Some(s) = fresh {
            let pool = if s.starting_workers > 0 || s.draining_workers > 0 {
                format!(
                    "W:{}B/{}I +{}S/{}D",
                    s.busy_workers, s.idle_workers, s.starting_workers, s.draining_workers
                )
            } else {
                format!("WORKERS: {}B / {}I", s.busy_workers, s.idle_workers)
            };
            let pcol = if s.busy_workers > 0 {
                TXT_CYAN
            } else {
                TXT_GREEN
            };
            self.text(8, 179, &truncate_ascii(&pool, 26), pcol);
        } else {
            self.text(8, 179, "WORKERS: -- (offline)", TXT_MUTED);
        }

        // Right pane: Server dual sparkline (x=172..310, y=136..190)
        if fresh.is_some() {
            self.draw_server_sparkline(172, 136, 138, 53);
            self.text(175, 138, "cpu", TXT_CYAN);
            self.text(197, 138, "wrk", TXT_ORANGE);
        } else {
            self.framed_box(172, 136, 138, 53, BG_GRAPH, GRID_DIM);
            self.dotted_hline(174, 308, 144, rgb(120, 40, 45));
            self.dotted_hline(174, 308, 162, GRID_DIM);
            self.text(196, 151, "NO TELEMETRY", TXT_YELLOW);
            self.text(193, 165, "Wait Compute", TXT_MUTED);
        }

        // Footer inside Server box (y=194..234)
        self.hline(7, 312, 194, DIVIDER);
        if let Some(s) = fresh {
            let q_col = if s.queued_jobs >= 4 {
                TXT_RED
            } else if s.queued_jobs > 0 {
                TXT_YELLOW
            } else {
                TXT_GREEN
            };
            self.text(8, 199, "QUEUE:", TXT_MUTED);
            self.text(46, 199, &format!("{:<3}", s.queued_jobs), q_col);

            self.text(72, 199, "ID:", TXT_MUTED);
            self.text(91, 199, &truncate_ascii(&s.server_id, 13), TXT_WHITE);

            let up = format!("UP {}", fmt_duration(s.uptime_seconds as u64));
            self.text(222, 199, &up, TXT_CYAN);

            self.text(8, 213, "AI: ViHOCR_1 + BARTpho", TXT_GREEN);
            if update.alarm_active {
                self.text(216, 213, "BUZZER:HIGH!", TXT_RED);
            } else {
                self.text(216, 213, "ALARM:<85%", TXT_MUTED);
            }
        } else {
            let reason = match update.error {
                Some("server_offline") => "PC offline / tunnel closed",
                Some("server_telemetry_stale") => "Telemetry stale (>10s)",
                Some("server_telemetry_rejected") => "Telemetry token rejected",
                Some("server_telemetry_key_missing") => "Telemetry key missing",
                Some("server_telemetry_not_configured") => "Telemetry not configured",
                Some(code) => code,
                None => "Waiting first poll...",
            };
            self.text(8, 199, "STAT:", TXT_MUTED);
            self.text(40, 199, &truncate_ascii(reason, 28), TXT_YELLOW);

            let last = match update.received_unix_ms {
                Some(ts) if now_ms >= ts => {
                    format!("LAST: {} ago", fmt_duration((now_ms - ts) / 1000))
                }
                _ => "LAST: never".into(),
            };
            self.text(8, 213, &last, TXT_MUTED);
            let spin = ["[|]", "[/]", "[-]", "[\\]"][(pi.tick as usize) % 4];
            self.text(214, 213, &format!("POLL 2s {spin}"), TXT_CYAN);
        }
    }

    fn text(&mut self, x: i32, y: i32, s: &str, color: Rgb565) {
        let _ = Text::with_baseline(
            s,
            Point::new(x, y),
            MonoTextStyle::new(&FONT_6X10, color),
            Baseline::Top,
        )
        .draw(self);
    }

    fn text12(&mut self, x: i32, y: i32, s: &str, color: Rgb565) {
        let _ = Text::with_baseline(
            s,
            Point::new(x, y),
            MonoTextStyle::new(&FONT_6X12, color),
            Baseline::Top,
        )
        .draw(self);
    }

    fn fill_rect(&mut self, x: i32, y: i32, w: u32, h: u32, fill: Rgb565) {
        let _ = Rectangle::new(Point::new(x, y), Size::new(w, h))
            .into_styled(PrimitiveStyle::with_fill(fill))
            .draw(self);
    }

    fn framed_box(&mut self, x: i32, y: i32, w: u32, h: u32, fill: Rgb565, stroke: Rgb565) {
        let style = PrimitiveStyleBuilder::new()
            .fill_color(fill)
            .stroke_color(stroke)
            .stroke_width(1)
            .build();
        let _ = Rectangle::new(Point::new(x, y), Size::new(w, h))
            .into_styled(style)
            .draw(self);
    }

    #[allow(clippy::too_many_arguments)]
    fn pill(&mut self, x: i32, y: i32, w: u32, h: u32, label: &str, fg: Rgb565, bg: Rgb565) {
        self.framed_box(x, y, w, h, bg, fg);
        let text_w = (label.len() as i32) * 6;
        let tx = x + ((w as i32 - text_w) / 2).max(2);
        let ty = y + ((h as i32 - 10) / 2).max(1);
        self.text(tx, ty, label, fg);
    }

    fn hline(&mut self, x1: i32, x2: i32, y: i32, color: Rgb565) {
        let _ = Line::new(Point::new(x1, y), Point::new(x2, y))
            .into_styled(PrimitiveStyle::with_stroke(color, 1))
            .draw(self);
    }

    fn dotted_hline(&mut self, x1: i32, x2: i32, y: i32, color: Rgb565) {
        let mut x = x1;
        while x <= x2 {
            self.fill_rect(x, y, 2, 1, color);
            x += 5;
        }
    }

    fn segmented_bar(&mut self, x: i32, y: i32, w: u32, h: u32, pct: f32, threshold: Option<f32>) {
        let clamped = pct.clamp(0.0, 100.0);
        let segs = (w / 4).max(1);
        let lit = ((clamped / 100.0) * segs as f32).round() as u32;
        for i in 0..segs {
            let sx = x + (i * 4) as i32;
            let seg_pct = ((i + 1) as f32 * 100.0) / segs as f32;
            let col = if i < lit {
                meter_color(seg_pct.min(clamped.max(seg_pct)))
            } else {
                TRACK_BG
            };
            self.fill_rect(sx, y, 3, h, col);
        }
        if let Some(th) = threshold {
            let tx = x + ((th.clamp(0.0, 100.0) / 100.0) * (w.saturating_sub(1) as f32)) as i32;
            self.fill_rect(tx, y - 1, 1, h + 2, TXT_RED);
        }
    }

    fn mini_bar(&mut self, x: i32, y: i32, w: u32, h: u32, pct: f32) {
        self.fill_rect(x, y, w, h, TRACK_BG);
        let fill_w = ((pct.clamp(0.0, 100.0) / 100.0) * w as f32).round() as u32;
        if fill_w > 0 {
            self.fill_rect(x, y, fill_w.min(w), h, meter_color(pct));
        }
    }

    fn draw_pi_sparkline(&mut self, x: i32, y: i32, w: u32, h: u32) {
        let mut pri = [0u8; GRAPH_COLS];
        let n = self.pi_cpu_hist.len().min(GRAPH_COLS);
        for (dst, &src) in pri[..n].iter_mut().zip(self.pi_cpu_hist.iter()) {
            *dst = src;
        }
        self.draw_sparkline(x, y, w, h, &pri[..n], None, None);
    }

    fn draw_server_sparkline(&mut self, x: i32, y: i32, w: u32, h: u32) {
        let mut pri = [0u8; GRAPH_COLS];
        let mut sec = [0u8; GRAPH_COLS];
        let np = self.srv_cpu_hist.len().min(GRAPH_COLS);
        let ns = self.srv_wrk_hist.len().min(GRAPH_COLS);
        for (dst, &src) in pri[..np].iter_mut().zip(self.srv_cpu_hist.iter()) {
            *dst = src;
        }
        for (dst, &src) in sec[..ns].iter_mut().zip(self.srv_wrk_hist.iter()) {
            *dst = src;
        }
        self.draw_sparkline(x, y, w, h, &pri[..np], Some(&sec[..ns]), Some(85));
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_sparkline(
        &mut self,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        primary: &[u8],
        secondary: Option<&[u8]>,
        alarm_pct: Option<u8>,
    ) {
        self.framed_box(x, y, w, h, BG_GRAPH, GRID_DIM);
        let inner_h = h.saturating_sub(2) as i32;
        let base_y = y + h as i32 - 2;
        self.dotted_hline(x + 2, x + w as i32 - 3, y + (h as i32 / 2), GRID_DIM);
        if let Some(th) = alarm_pct {
            let ay = base_y - ((i32::from(th) * (inner_h - 1)) / 100);
            self.dotted_hline(x + 2, x + w as i32 - 3, ay, rgb(135, 42, 48));
        }

        let cols = ((w.saturating_sub(2)) / 2) as usize;
        let start_col = cols.saturating_sub(primary.len());
        for (idx, &val) in primary.iter().enumerate() {
            let col_idx = start_col + idx;
            if col_idx >= cols {
                break;
            }
            let cx = x + 1 + (col_idx as i32) * 2;
            let bar_h = ((i32::from(val) * inner_h) / 100).clamp(1, inner_h);
            let top_y = base_y - bar_h + 1;
            let area_col = if secondary.is_some() {
                rgb(20, 68, 104)
            } else {
                rgb(20, 82, 62)
            };
            let crest_col = if secondary.is_some() {
                if val >= 85 { TXT_RED } else { TXT_CYAN }
            } else {
                meter_color(f32::from(val))
            };
            if bar_h > 1 {
                self.fill_rect(cx, top_y + 1, 2, (bar_h - 1) as u32, area_col);
            }
            self.fill_rect(cx, top_y, 2, 1, crest_col);
        }

        if let Some(sec) = secondary {
            let s_start = cols.saturating_sub(sec.len());
            for (idx, &val) in sec.iter().enumerate() {
                let col_idx = s_start + idx;
                if col_idx >= cols {
                    break;
                }
                let cx = x + 1 + (col_idx as i32) * 2;
                let dy = base_y - ((i32::from(val) * (inner_h - 1)) / 100);
                let col = if val >= 85 { TXT_RED } else { TXT_ORANGE };
                self.fill_rect(cx, dy, 2, 2, col);
            }
        }
    }
}

fn truncate_ascii(s: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(max_chars);
    for ch in s.chars().take(max_chars) {
        out.push(if ch.is_ascii() && !ch.is_ascii_control() {
            ch
        } else {
            '?'
        });
    }
    out
}

fn fmt_duration(secs: u64) -> String {
    if secs >= 86_400 {
        format!("{:02}d{:02}h", secs / 86_400, (secs % 86_400) / 3600)
    } else if secs >= 3600 {
        format!("{:02}h{:02}m", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{:02}m{:02}s", secs / 60, secs % 60)
    }
}

fn fmt_rate(bps: u64) -> String {
    if bps >= 1_048_576 {
        format!("{:.1}M/s", bps as f64 / 1_048_576.0)
    } else if bps >= 1024 {
        format!("{:.0}K/s", bps as f64 / 1024.0)
    } else {
        format!("{bps}B/s")
    }
}

impl OriginDimensions for PanelCanvas {
    fn size(&self) -> Size {
        Size::new(320, 240)
    }
}

impl DrawTarget for PanelCanvas {
    type Color = Rgb565;
    type Error = Infallible;
    fn draw_iter<I: IntoIterator<Item = Pixel<Self::Color>>>(
        &mut self,
        pixels: I,
    ) -> Result<(), Self::Error> {
        for Pixel(p, color) in pixels {
            if (0..320).contains(&p.x) && (0..240).contains(&p.y) {
                let offset = (p.y as usize * 320 + p.x as usize) * 2;
                self.pixels[offset..offset + 2]
                    .copy_from_slice(&color.into_storage().to_be_bytes());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vietocr_contracts::ServerStats;

    #[test]
    fn stale_server_cannot_leave_old_live_values_on_tft() {
        let mut canvas = PanelCanvas::default();
        canvas.render(&PanelUpdate::default());
        let offline = canvas.pixels.clone();
        let mut update = PanelUpdate {
            server: Some(ServerStats {
                server_id: "compute-1".into(),
                sampled_at_unix_ms: unix_ms(),
                uptime_seconds: 9.,
                ready: true,
                cpu_percent: Some(85.),
                ram_used_percent: Some(30.),
                idle_workers: 1,
                busy_workers: 1,
                starting_workers: 0,
                draining_workers: 0,
                queued_jobs: 4,
            }),
            ..Default::default()
        };
        canvas.render(&update);
        assert_ne!(canvas.pixels, offline);
        update.server.as_mut().unwrap().sampled_at_unix_ms = unix_ms() - STALE_MS - 1;
        canvas.render(&update);
        assert_eq!(canvas.pixels, offline);
        assert_eq!(canvas.pixels.len(), 153600);
    }

    #[test]
    fn btop_dashboard_renders_pi_and_server_history_within_bounds() {
        let mut canvas = PanelCanvas::default();
        let pi = PiSnapshot {
            cpu_total: 42.0,
            cpu_cores: [15.0, 62.0, 38.0, 88.0],
            freq_mhz: Some(1800),
            temp_c: Some(54.3),
            mem_used_mib: 1150,
            mem_total_mib: 3795,
            mem_percent: 30.3,
            swap_used_mib: 12,
            swap_total_mib: 2048,
            swap_percent: 0.6,
            load_1m: 0.52,
            load_5m: 0.41,
            procs_total: 318,
            uptime_secs: 7540,
            net_rx_bps: 184_320,
            net_tx_bps: 42_500,
            cam_raw_up: true,
            cam_a4_up: true,
            tunnel_up: true,
            active_viewers: 1,
            tick: 1,
        };
        let update = PanelUpdate {
            server: Some(ServerStats {
                server_id: "win-rtx".into(),
                sampled_at_unix_ms: unix_ms(),
                uptime_seconds: 3725.0,
                ready: true,
                cpu_percent: Some(36.0),
                ram_used_percent: Some(64.0),
                idle_workers: 1,
                busy_workers: 1,
                starting_workers: 0,
                draining_workers: 0,
                queued_jobs: 2,
            }),
            alarm_active: false,
            ..Default::default()
        };
        for _ in 0..80 {
            canvas.render_dashboard(&update, &pi);
        }
        assert_eq!(canvas.pi_cpu_hist.len(), GRAPH_COLS);
        assert_eq!(canvas.srv_cpu_hist.len(), GRAPH_COLS);
        assert_eq!(canvas.pixels.len(), 153600);
    }
}
