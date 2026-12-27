//! Inline SVG charts. Colours and strokes come from the page's CSS classes so
//! light and dark mode switch in one place.

use std::fmt::Write;

use chrono::{FixedOffset, Timelike};

use super::analysis::{Analysis, Incident, Scope, Timeline, lowest_loss};
use super::data::{Bucket, Dataset};
use super::fmt::{esc, fmt_int, fmt_ms, fmt_pct, fmt_span};

pub const WIDTH: f64 = 960.0;
const LEFT: f64 = 60.0;
const RIGHT: f64 = 12.0;

struct XScale {
    start: i64,
    end: i64,
}

impl XScale {
    fn x(&self, ms: i64) -> f64 {
        let span = (self.end - self.start).max(1) as f64;
        LEFT + (ms - self.start) as f64 / span * (WIDTH - LEFT - RIGHT)
    }
}

/// Rounds up to 1, 2, 2.5 or 5 times a power of ten.
pub fn nice_max(value: f64) -> f64 {
    if value.is_nan() || value <= 0.0 {
        return 1.0;
    }
    let magnitude = 10f64.powf(value.log10().floor());
    [1.0, 2.0, 2.5, 5.0, 10.0].iter().map(|m| m * magnitude).find(|&v| v >= value * 0.999).unwrap_or(10.0 * magnitude)
}

fn time_ticks(start: i64, end: i64, offset: FixedOffset) -> Vec<(i64, String)> {
    const MIN: i64 = 60_000;
    const DAY: i64 = 1440 * MIN;
    let steps = [10 * MIN, 30 * MIN, 60 * MIN, 120 * MIN, 180 * MIN, 360 * MIN, 720 * MIN, DAY, 2 * DAY, 7 * DAY];
    let step = steps.into_iter().find(|s| (end - start) / s <= 8).unwrap_or(7 * DAY);
    let offset_ms = i64::from(offset.local_minus_utc()) * 1000;
    let mut tick = (start + offset_ms).div_euclid(step) * step - offset_ms;
    if tick < start {
        tick += step;
    }
    let mut ticks = Vec::new();
    while tick <= end {
        let time = chrono::DateTime::from_timestamp_millis(tick).unwrap_or_default().with_timezone(&offset);
        let label = if step >= DAY || (time.hour() == 0 && time.minute() == 0) {
            time.format("%b %-d").to_string()
        } else {
            time.format("%H:%M").to_string()
        };
        ticks.push((tick, label));
        tick += step;
    }
    ticks
}

fn x_axis(out: &mut String, xs: &XScale, y: f64, offset: FixedOffset) {
    for (ms, label) in time_ticks(xs.start, xs.end, offset) {
        let x = xs.x(ms);
        let anchor = if x < LEFT + 24.0 {
            "start"
        } else if x > WIDTH - RIGHT - 24.0 {
            "end"
        } else {
            "middle"
        };
        let _ = write!(
            out,
            r#"<line class="axis" x1="{x:.1}" x2="{x:.1}" y1="{y:.1}" y2="{:.1}"/><text x="{x:.1}" y="{:.1}" text-anchor="{anchor}">{label}</text>"#,
            y + 4.0,
            y + 16.0
        );
    }
}

fn y_label(out: &mut String, y: f64, text: &str) {
    let _ = write!(out, r#"<text x="{:.1}" y="{:.1}" text-anchor="end">{text}</text>"#, LEFT - 8.0, y + 4.0);
}

fn hline(out: &mut String, class: &str, y: f64) {
    let _ = write!(out, r#"<line class="{class}" x1="{LEFT:.1}" x2="{:.1}" y1="{y:.1}" y2="{y:.1}"/>"#, WIDTH - RIGHT);
}

pub fn bucket_label(ds: &Dataset, tl: &Timeline, idx: usize) -> String {
    let (start, end) = (ds.time(tl.bucket_start(idx)), ds.time(tl.bucket_start(idx + 1)));
    if tl.bucket_ms >= 86_400_000 {
        start.format("%a %b %-d").to_string()
    } else {
        format!("{}–{}", start.format("%a %b %-d %H:%M"), end.format("%H:%M"))
    }
}

/// Latency (median line, band up to the 95th percentile) above packet loss
/// (columns), sharing the time axis. Two charts, two y-scales, never one dual axis.
pub fn target_chart(out: &mut String, ds: &Dataset, tl: &Timeline, target: usize, loss_max: f64) {
    const LAT_TOP: f64 = 10.0;
    const LAT_H: f64 = 110.0;
    const LOSS_TOP: f64 = LAT_TOP + LAT_H + 14.0;
    const LOSS_H: f64 = 44.0;
    const BOTTOM: f64 = LOSS_TOP + LOSS_H;
    const HEIGHT: f64 = BOTTOM + 24.0;

    let series = &tl.series[target];
    let xs = XScale { start: tl.start, end: tl.end() };
    let bw = (WIDTH - LEFT - RIGHT) / tl.len().max(1) as f64;
    let lat_max = nice_max(series.iter().flatten().filter_map(|b| b.p95).fold(0.0, f64::max));
    let lat_y = |v: f64| LAT_TOP + LAT_H - (v / lat_max).min(1.0) * LAT_H;
    let name = esc(&ds.targets[target].name);

    let _ = write!(
        out,
        r#"<svg class="chart" viewBox="0 0 {WIDTH} {HEIGHT}" role="img" aria-label="Latency and packet loss over time for {name}">"#
    );

    // Buckets without samples: shaded so "no data" never reads as "no loss".
    let mut idx = 0;
    while idx < series.len() {
        if series[idx].is_none() {
            let run_start = idx;
            while idx < series.len() && series[idx].is_none() {
                idx += 1;
            }
            let _ = write!(
                out,
                r#"<rect class="nodata" x="{:.1}" y="{LAT_TOP:.1}" width="{:.1}" height="{:.1}"/>"#,
                LEFT + run_start as f64 * bw,
                (idx - run_start) as f64 * bw,
                BOTTOM - LAT_TOP
            );
        }
        idx += 1;
    }

    for fraction in [1.0, 0.5] {
        hline(out, "grid", lat_y(lat_max * fraction));
        y_label(out, lat_y(lat_max * fraction), &format!("{} ms", trim_float(lat_max * fraction)));
    }
    hline(out, "axis", lat_y(0.0));
    y_label(out, lat_y(0.0), "0");
    hline(out, "grid", LOSS_TOP);
    y_label(out, LOSS_TOP, &format!("{}%", trim_float(loss_max)));
    hline(out, "axis", BOTTOM);
    y_label(out, BOTTOM, "0%");
    let _ = write!(
        out,
        r#"<text class="panel" x="{:.1}" y="{:.1}">latency</text><text class="panel" x="{:.1}" y="{:.1}">packet loss</text>"#,
        LEFT + 6.0,
        LAT_TOP + 12.0,
        LEFT + 6.0,
        LOSS_TOP + 12.0
    );

    // Latency: contiguous runs of buckets with replies.
    let center = |i: usize| LEFT + (i as f64 + 0.5) * bw;
    let mut runs: Vec<Vec<(usize, f64, f64)>> = Vec::new();
    let mut current = Vec::new();
    for (i, bucket) in series.iter().enumerate() {
        match bucket.and_then(|b| b.p50.zip(b.p95)) {
            Some((p50, p95)) => current.push((i, p50, p95)),
            None if !current.is_empty() => runs.push(std::mem::take(&mut current)),
            None => {}
        }
    }
    if !current.is_empty() {
        runs.push(current);
    }
    for run in &runs {
        if let [(i, p50, _)] = run.as_slice() {
            let _ = write!(out, r#"<circle class="dot" cx="{:.1}" cy="{:.1}" r="2.5"/>"#, center(*i), lat_y(*p50));
            continue;
        }
        let mut band = String::from("M");
        for (i, _, p95) in run {
            let _ = write!(band, "{:.1},{:.1} ", center(*i), lat_y(*p95));
        }
        for (i, p50, _) in run.iter().rev() {
            let _ = write!(band, "{:.1},{:.1} ", center(*i), lat_y(*p50));
        }
        let line: Vec<String> = run.iter().map(|(i, p50, _)| format!("{:.1},{:.1}", center(*i), lat_y(*p50))).collect();
        let _ = write!(
            out,
            r#"<path class="band" d="{}Z"/><polyline class="median" points="{}"/>"#,
            band.trim_end(),
            line.join(" ")
        );
    }

    // Packet loss columns, rounded at the data end, square at the baseline.
    let gap = if bw >= 4.0 { 1.0 } else { 0.0 };
    for (i, bucket) in series.iter().enumerate() {
        let Some(bucket) = bucket.filter(|b| b.lost > 0) else { continue };
        let h = (bucket.loss_pct() / loss_max * LOSS_H).clamp(1.5, LOSS_H);
        let (x, w, top) = (LEFT + i as f64 * bw + gap / 2.0, bw - gap, BOTTOM - h);
        let r = if w >= 6.0 { 2.0f64.min(h) } else { 0.0 };
        let _ = write!(
            out,
            r#"<path class="loss" d="M{x:.1},{BOTTOM:.1}V{:.1}Q{x:.1},{top:.1} {:.1},{top:.1}H{:.1}Q{:.1},{top:.1} {:.1},{:.1}V{BOTTOM:.1}Z"/>"#,
            top + r,
            x + r,
            x + w - r,
            x + w,
            x + w,
            top + r
        );
    }

    x_axis(out, &xs, BOTTOM, ds.offset);

    // Hover targets: one per bucket, spanning both panels.
    for (i, bucket) in series.iter().enumerate() {
        let mut tip = bucket_label(ds, tl, i);
        match bucket {
            None => tip.push_str("\nNo data"),
            Some(b) => {
                match (b.p50, b.p95, b.max) {
                    (Some(p50), Some(p95), Some(max)) => {
                        let _ =
                            write!(tip, "\nMedian {} · 95th pct {} · max {}", fmt_ms(p50), fmt_ms(p95), fmt_ms(max));
                    }
                    _ => tip.push_str("\nNo replies"),
                }
                let _ = write!(
                    tip,
                    "\nLoss {} ({} of {} probes)",
                    fmt_pct(b.loss_pct()),
                    fmt_int(u64::from(b.lost)),
                    fmt_int(u64::from(b.sent))
                );
            }
        }
        let _ = write!(
            out,
            r#"<rect class="hit" x="{:.1}" y="{LAT_TOP:.1}" width="{:.1}" height="{:.1}"><title>{}: {}</title></rect>"#,
            LEFT + i as f64 * bw,
            bw,
            BOTTOM - LAT_TOP,
            name,
            esc(&tip)
        );
    }
    out.push_str("</svg>");
}

pub fn scope_class(scope: Scope) -> &'static str {
    match scope {
        Scope::Internet => "internet",
        Scope::HomeNetwork => "home",
        Scope::Partial => "partial",
    }
}

pub fn scope_label(scope: Scope) -> &'static str {
    match scope {
        Scope::Internet => "Internet connection",
        Scope::HomeNetwork => "Home network",
        Scope::Partial => "Some targets only",
    }
}

/// Every incident on the shared time axis; short ones stay visible at 3px.
pub fn outage_strip(out: &mut String, ds: &Dataset, tl: &Timeline, incidents: &[Incident]) {
    const HEIGHT: f64 = 46.0;
    let xs = XScale { start: tl.start, end: tl.end() };
    let _ =
        write!(out, r#"<svg class="chart" viewBox="0 0 {WIDTH} {HEIGHT}" role="img" aria-label="Outages over time">"#);
    hline(out, "axis", 15.0);
    y_label(out, 11.0, "outages");
    // Draw partial ones first so connection outages stay on top.
    let mut ordered: Vec<&Incident> = incidents.iter().collect();
    ordered.sort_by_key(|i| i.scope != Scope::Partial);
    for incident in ordered {
        let x = xs.x(incident.start);
        let w = (xs.x(incident.end) - x).max(3.0);
        let names: Vec<String> = incident.down.iter().map(|&t| ds.targets[t].name.clone()).collect();
        let tip = format!(
            "{}: {} – {} ({})\nDown: {}",
            scope_label(incident.scope),
            ds.time(incident.start).format("%a %b %-d %H:%M:%S"),
            ds.time(incident.end).format("%H:%M:%S"),
            fmt_span(incident.duration()),
            names.join(", ")
        );
        let _ = write!(
            out,
            r#"<rect class="out-{}" x="{x:.1}" y="6" width="{w:.1}" height="18" rx="2"><title>{}</title></rect>"#,
            scope_class(incident.scope),
            esc(&tip)
        );
    }
    x_axis(out, &xs, 28.0, ds.offset);
    out.push_str("</svg>");
}

pub const HEAT_BINS: [&str; 5] = ["0%", "under 1%", "1–5%", "5–25%", "25% or more"];

pub fn heat_bin(loss: f64) -> usize {
    match loss {
        l if l <= 0.0 => 0,
        l if l < 1.0 => 1,
        l if l < 5.0 => 2,
        l if l < 25.0 => 3,
        _ => 4,
    }
}

/// Days × hours, coloured by the lowest loss among the internet targets.
pub fn heatmap(
    out: &mut String,
    ds: &Dataset,
    analysis: &Analysis,
    hours: &std::collections::BTreeMap<(chrono::NaiveDate, u32), Vec<Bucket>>,
) {
    const LABEL_W: f64 = 92.0;
    const TOP: f64 = 20.0;
    const ROW: f64 = 20.0;
    let (first, last) = (ds.time(ds.first).date_naive(), ds.time(ds.last).date_naive());
    let days: Vec<_> = first.iter_days().take_while(|d| *d <= last).collect();
    let cell_w = (WIDTH - LABEL_W - RIGHT) / 24.0;
    let height = TOP + days.len() as f64 * ROW;
    let _ = write!(
        out,
        r#"<svg class="chart" viewBox="0 0 {WIDTH} {height:.0}" role="img" aria-label="Packet loss by day and hour">"#
    );
    for hour in 0..24 {
        let _ = write!(
            out,
            r#"<text x="{:.1}" y="12" text-anchor="middle">{hour:02}</text>"#,
            LABEL_W + (f64::from(hour) + 0.5) * cell_w
        );
    }
    for (row, day) in days.iter().enumerate() {
        let y = TOP + row as f64 * ROW;
        let _ = write!(
            out,
            r#"<text x="{:.1}" y="{:.1}" text-anchor="end">{}</text>"#,
            LABEL_W - 10.0,
            y + 13.0,
            day.format("%a %b %-d")
        );
        for hour in 0..24u32 {
            let x = LABEL_W + f64::from(hour) * cell_w;
            let label = format!("{} {hour:02}:00–{:02}:00", day.format("%a %b %-d"), (hour + 1) % 24);
            let (class, tip) =
                match hours.get(&(*day, hour)).and_then(|b| lowest_loss(b, &analysis.internet_targets).map(|l| (b, l)))
                {
                    Some((buckets, (_, loss))) => {
                        let detail: Vec<String> = analysis
                            .internet_targets
                            .iter()
                            .filter_map(|&t| {
                                buckets[t].loss_pct().map(|l| format!("{} {}", ds.targets[t].name, fmt_pct(l)))
                            })
                            .collect();
                        (
                            format!("heat-{}", heat_bin(loss)),
                            format!("{label}\nLowest loss {}\n{}", fmt_pct(loss), detail.join(" · ")),
                        )
                    }
                    None => ("heat-none".to_owned(), format!("{label}\nNo data")),
                };
            let _ = write!(
                out,
                r#"<rect class="cell {class}" x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="2"><title>{}</title></rect>"#,
                x + 1.0,
                y + 1.0,
                cell_w - 2.0,
                ROW - 2.0,
                esc(&tip)
            );
        }
    }
    out.push_str("</svg>");
}

fn trim_float(v: f64) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}
