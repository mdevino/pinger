//! Renders the self-contained HTML report.

use std::fmt::Write;

use chrono::{DateTime, Local};

use super::analysis::{Analysis, Incident, Scope, analyze, hourly, lowest_loss, timeline};
use super::data::Dataset;
use super::fmt::{esc, fmt_int, fmt_ms, fmt_pct, fmt_span};
use super::svg::{self, HEAT_BINS, nice_max, scope_class, scope_label};

/// Target number of time buckets in the timeline charts.
const TIMELINE_BUCKETS: i64 = 288;
const MAX_LISTED: usize = 200;

macro_rules! w {
    ($out:expr, $($arg:tt)*) => {{ let _ = write!($out, $($arg)*); }};
}

const STYLE: &str = r#"
:root {
  color-scheme: light;
  --page: #f9f9f9; --surface: #ffffff; --ink: #191919; --ink-2: #666666;
  --grid: #e7e7e7; --axis: #c2c2c2; --border: rgba(11,11,11,.10);
  --series-1: #257de0; --nodata: #f0f0f0; --hover: rgba(25,25,25,.07);
  --critical: #dc3c3d; --serious: #f18a59; --neutral: #9c9c9c;
  --heat-0: #cce3fd; --heat-1: #84b9f3; --heat-2: #338ced; --heat-3: #1b64be; --heat-4: #0e3d7e;
}
@media screen and (prefers-color-scheme: dark) {
  :root {
    color-scheme: dark;
    --page: #0b0b0b; --surface: #191919; --ink: #efefef; --ink-2: #9c9c9c;
    --grid: #303030; --axis: #474747; --border: rgba(255,255,255,.10);
    --series-1: #338ced; --nodata: #242424; --hover: rgba(255,255,255,.08);
    --heat-0: #0e3d7e; --heat-1: #1b64be; --heat-2: #338ced; --heat-3: #84b9f3; --heat-4: #cce3fd;
  }
}
* { box-sizing: border-box; }
body { margin: 0; background: var(--page); color: var(--ink); font: 15px/1.5 system-ui, -apple-system, "Segoe UI", sans-serif; }
main { max-width: 1040px; margin: 0 auto; padding: 32px 20px 48px; }
h1 { font-size: 28px; line-height: 1.2; margin: 0 0 4px; font-weight: 650; }
h2 { font-size: 18px; margin: 0 0 4px; font-weight: 620; }
h3 { font-size: 15px; margin: 18px 0 2px; font-weight: 600; }
p { margin: 0 0 10px; }
.sub, .note, figcaption { color: var(--ink-2); }
.sub { margin-bottom: 24px; }
.note { font-size: 13px; }
section { background: var(--surface); border: 1px solid var(--border); border-radius: 12px; padding: 20px 22px; margin: 0 0 18px; }
figure, .kpi, tr, .legend { break-inside: avoid; }
h2, h3 { break-after: avoid; }
section > .note:first-of-type { margin-top: -2px; }
.lead p { font-size: 16px; }
.kpis { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); gap: 12px; margin: 0 0 18px; }
.kpi { background: var(--surface); border: 1px solid var(--border); border-radius: 12px; padding: 14px 16px; }
.kpi .label { color: var(--ink-2); font-size: 13px; }
.kpi .value { font-size: 26px; font-weight: 620; line-height: 1.3; }
.kpi .detail { color: var(--ink-2); font-size: 13px; }
.scroll { overflow-x: auto; }
table { border-collapse: collapse; width: 100%; font-size: 13.5px; margin-top: 10px; }
th, td { text-align: left; padding: 6px 10px 6px 0; border-bottom: 1px solid var(--grid); vertical-align: top; }
th { color: var(--ink-2); font-weight: 560; white-space: nowrap; }
td.num, th.num { text-align: right; font-variant-numeric: tabular-nums; white-space: nowrap; }
td.time { font-variant-numeric: tabular-nums; white-space: nowrap; }
.status { white-space: nowrap; }
.swatch { display: inline-block; width: 10px; height: 10px; border-radius: 3px; margin-right: 6px; vertical-align: -1px; }
.swatch.internet { background: var(--critical); }
.swatch.home { background: var(--serious); }
.swatch.partial { background: var(--neutral); }
.swatch.nodata { background: var(--nodata); outline: 1px solid var(--grid); }
.swatch.none { background: transparent; outline: 1px solid var(--axis); }
.legend { display: flex; flex-wrap: wrap; gap: 4px 18px; color: var(--ink-2); font-size: 13px; margin: 8px 0 4px; }
.legend .key-line { display: inline-block; width: 16px; height: 2px; background: var(--series-1); margin-right: 6px; vertical-align: 3px; border-radius: 1px; }
.legend .key-band { display: inline-block; width: 16px; height: 10px; background: var(--series-1); opacity: .2; margin-right: 6px; vertical-align: -1px; border-radius: 2px; }
.legend .key-col { display: inline-block; width: 6px; height: 10px; background: var(--series-1); margin-right: 6px; vertical-align: -1px; border-radius: 2px 2px 0 0; }
figure { margin: 16px 0 0; }
figure h3 { margin: 0; }
figcaption { font-size: 13px; }
svg.chart { display: block; width: 100%; height: auto; font: 11px system-ui, -apple-system, "Segoe UI", sans-serif; margin-top: 4px; }
.chart text { fill: var(--ink-2); font-variant-numeric: tabular-nums; }
.chart text.panel { fill: var(--ink-2); font-size: 10.5px; }
.chart line, .chart polyline { vector-effect: non-scaling-stroke; }
.chart .grid { stroke: var(--grid); stroke-width: 1; }
.chart .axis { stroke: var(--axis); stroke-width: 1; }
.chart .nodata { fill: var(--nodata); }
.chart .band { fill: var(--series-1); fill-opacity: .16; }
.chart .median { fill: none; stroke: var(--series-1); stroke-width: 2; stroke-linejoin: round; stroke-linecap: round; }
.chart .dot { fill: var(--series-1); }
.chart .loss { fill: var(--series-1); }
.chart .hit { fill: transparent; }
.chart .hit:hover { fill: var(--hover); }
.chart .out-internet { fill: var(--critical); }
.chart .out-home { fill: var(--serious); }
.chart .out-partial { fill: var(--neutral); }
.chart .cell:hover { stroke: var(--ink); stroke-width: 1.5; }
.heat-0 { fill: var(--heat-0); background: var(--heat-0); } .heat-1 { fill: var(--heat-1); background: var(--heat-1); }
.heat-2 { fill: var(--heat-2); background: var(--heat-2); } .heat-3 { fill: var(--heat-3); background: var(--heat-3); }
.heat-4 { fill: var(--heat-4); background: var(--heat-4); }
.chart .heat-none { fill: transparent; stroke: var(--grid); }
details { margin-top: 12px; }
summary { cursor: pointer; color: var(--ink-2); font-size: 14px; }
code { font: 12.5px ui-monospace, "Cascadia Mono", Consolas, monospace; overflow-wrap: anywhere; }
td code { white-space: nowrap; overflow-wrap: normal; }
ul { margin: 6px 0 10px; padding-left: 20px; }
li { margin: 3px 0; }
footer { color: var(--ink-2); font-size: 13px; text-align: center; margin-top: 24px; }
@media print {
  body { background: #fff; font-size: 12px; }
  main { max-width: none; padding: 0; }
  section, .kpi { border-color: #ddd; }
  .kpis { grid-template-columns: repeat(5, 1fr); }
  .scroll { overflow: visible; }
  table { font-size: 10.5px; }
  th, td { padding-right: 6px; }
  td code { font-size: 10px; }
  .chart .hit:hover { fill: transparent; }
}
"#;

pub fn render(ds: &Dataset, generated: DateTime<Local>) -> String {
    let analysis = analyze(ds);
    let mut out = String::with_capacity(1 << 20);
    let (first, last) = (ds.time(ds.first), ds.time(ds.last));
    let period = if first.date_naive() == last.date_naive() {
        format!("{} to {}", first.format("%a %b %-d, %Y %H:%M"), last.format("%H:%M"))
    } else {
        format!("{} to {}", first.format("%a %b %-d, %Y %H:%M"), last.format("%a %b %-d, %Y %H:%M"))
    };

    w!(
        out,
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>Connection quality report, {}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<main>\n",
        esc(&period)
    );
    w!(out, "<h1>Connection quality report</h1>\n");
    w!(out, "<p class=\"sub\">{} · times in {}</p>\n", esc(&period), utc_label(ds));

    summary(&mut out, ds, &analysis);
    kpis(&mut out, ds, &analysis);
    incidents_section(&mut out, ds, &analysis);
    timeline_section(&mut out, ds, &analysis);
    heatmap_section(&mut out, ds, &analysis);
    targets_section(&mut out, ds, &analysis);
    method_section(&mut out, ds, &analysis);

    w!(
        out,
        "<footer>Generated by pinger {} on {}</footer>\n</main>\n</body>\n</html>\n",
        env!("CARGO_PKG_VERSION"),
        generated.format("%a %b %-d, %Y %H:%M")
    );
    out
}

/// `30 minutes`, `1 hour`, `6 hours`, `1 day`.
fn bucket_size(ms: i64) -> String {
    let minutes = ms / 60_000;
    match minutes {
        m if m % 1440 == 0 => plural((m / 1440) as usize, "day", "days"),
        m if m % 60 == 0 => plural((m / 60) as usize, "hour", "hours"),
        m => plural(m as usize, "minute", "minutes"),
    }
}

fn utc_label(ds: &Dataset) -> String {
    format!("UTC{}", ds.offset).replace('-', "−")
}

fn when(ds: &Dataset, ms: i64) -> String {
    ds.time(ms).format("%a %b %-d %H:%M:%S").to_string()
}

fn names(ds: &Dataset, targets: &[usize]) -> String {
    let names: Vec<String> = targets.iter().map(|&t| esc(&ds.targets[t].name)).collect();
    names.join(", ")
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What a router that kept answering shows. It answers on its home side, so its own internet side
/// can't be ruled out.
const BEYOND_ROUTER: &str = ", so the connection between this computer and the router was working. The problem was \
     further along: the router's internet side, the modem, or the provider's network.";

fn summary(out: &mut String, ds: &Dataset, a: &Analysis) {
    let internet: Vec<&Incident> = a.incidents_of(Scope::Internet).collect();
    let home = a.incidents_of(Scope::HomeNetwork).count();
    let partial = a.incidents_of(Scope::Partial).count();
    let all: Vec<usize> = (0..ds.targets.len()).collect();
    let local: Vec<usize> = all.iter().copied().filter(|&t| ds.targets[t].local).collect();

    w!(out, "<section class=\"lead\">\n<h2>Summary</h2>\n");
    w!(
        out,
        "<p>pinger probed {} ({}) and has data for {} of this period.",
        plural(ds.targets.len(), "target", "targets"),
        names(ds, &all),
        fmt_span(a.coverage)
    );
    if !a.gaps.is_empty() {
        w!(
            out,
            " There {} without data, when the computer was off or asleep or the monitor was not running; {} listed at the end.",
            if a.gaps.len() == 1 { "was 1 period".to_owned() } else { format!("were {} periods", a.gaps.len()) },
            if a.gaps.len() == 1 { "it is" } else { "they are" }
        );
    }
    out.push_str("</p>\n<p>");
    if internet.is_empty() {
        out.push_str("<strong>No outage affected all internet targets at once.</strong>");
    } else {
        let total: i64 = internet.iter().map(|i| i.duration()).sum();
        let longest = internet.iter().max_by_key(|i| i.duration()).expect("not empty");
        w!(
            out,
            "<strong>The internet connection was lost {}, for {} in total.</strong> The longest outage lasted {}, starting {}.",
            plural(internet.len(), "time", "times"),
            fmt_span(total),
            fmt_span(longest.duration()),
            when(ds, longest.start)
        );
        if local.is_empty() {
            out.push_str(
                " The router was not among the monitored targets, so these results alone do not rule out a problem \
                 inside the home network.",
            );
        } else {
            let confirmed = internet.iter().filter(|i| i.up.iter().any(|&t| ds.targets[t].local)).count();
            let router = names(ds, &local);
            if confirmed == internet.len() {
                w!(
                    out,
                    " During {} the router ({router}) kept answering{BEYOND_ROUTER}",
                    if internet.len() == 1 { "it" } else { "all of them" }
                );
            } else if confirmed > 0 {
                w!(out, " During {confirmed} of them the router ({router}) kept answering{BEYOND_ROUTER}");
            }
        }
    }
    out.push_str("</p>\n");
    if home > 0 || partial > 0 {
        out.push_str("<p class=\"note\">");
        if home > 0 {
            w!(
                out,
                "{} also made the router unreachable, which points to the home network; {} listed but not counted above. ",
                plural(home, "other outage", "other outages"),
                if home == 1 { "it is" } else { "they are" }
            );
        }
        if partial > 0 {
            w!(
                out,
                "{} affected only some targets. A single host not answering can be that host's own doing, so {} not counted above.",
                plural(partial, "interruption", "interruptions"),
                if partial == 1 { "it is" } else { "they are" }
            );
        }
        out.push_str("</p>\n");
    }
    if let Some((target, loss)) = a.lowest_internet_loss() {
        let name = esc(&ds.targets[target].name);
        if a.internet_targets.len() > 1 {
            w!(
                out,
                "<p>Overall packet loss was {} to {name}, the best of the internet targets (the others are in the table below).</p>\n",
                fmt_pct(loss)
            );
        } else {
            w!(out, "<p>Overall packet loss to {name} was {}.</p>\n", fmt_pct(loss));
        }
    }
    out.push_str("</section>\n");
}

fn kpis(out: &mut String, ds: &Dataset, a: &Analysis) {
    let tile = |out: &mut String, label: &str, value: &str, detail: &str| {
        w!(
            out,
            "<div class=\"kpi\"><div class=\"label\">{label}</div><div class=\"value\">{value}</div><div class=\"detail\">{detail}</div></div>\n"
        );
    };
    let internet: Vec<&Incident> = a.incidents_of(Scope::Internet).collect();
    out.push_str("<div class=\"kpis\">\n");
    let (first, last) = (ds.time(ds.first), ds.time(ds.last));
    tile(out, "Monitored", &fmt_span(a.coverage), &format!("{} – {}", first.format("%b %-d"), last.format("%b %-d")));
    let total: i64 = internet.iter().map(|i| i.duration()).sum();
    tile(
        out,
        "Internet outages",
        &internet.len().to_string(),
        &if internet.is_empty() { "none detected".into() } else { format!("{} in total", fmt_span(total)) },
    );
    match internet.iter().max_by_key(|i| i.duration()) {
        Some(longest) => tile(
            out,
            "Longest outage",
            &fmt_span(longest.duration()),
            &ds.time(longest.start).format("%a %b %-d, %H:%M").to_string(),
        ),
        None => tile(out, "Longest outage", "–", "none detected"),
    }
    match a.lowest_internet_loss() {
        Some((target, loss)) => tile(
            out,
            "Packet loss",
            &fmt_pct(loss),
            &if a.internet_targets.len() > 1 {
                format!("best target: {}", esc(&ds.targets[target].name))
            } else {
                esc(&ds.targets[target].name)
            },
        ),
        None => tile(out, "Packet loss", "–", "no data"),
    }
    if a.has_local {
        let home = a.incidents_of(Scope::HomeNetwork).count();
        tile(out, "Home network outages", &home.to_string(), "router unreachable too");
    } else {
        tile(out, "Home network outages", "–", "router not monitored");
    }
    out.push_str("</div>\n");
}

fn incident_rows(out: &mut String, ds: &Dataset, incidents: &[&Incident]) {
    out.push_str(
        "<div class=\"scroll\"><table>\n<thead><tr><th>Start</th><th>End</th><th class=\"num\">Duration</th>\
         <th>Where</th><th>Not answering</th><th>Still answering</th><th class=\"num\">Probes lost</th></tr></thead>\n<tbody>\n",
    );
    for incident in incidents.iter().take(MAX_LISTED) {
        let (start, end) = (ds.time(incident.start), ds.time(incident.end));
        let end_text = if start.date_naive() == end.date_naive() {
            end.format("%H:%M:%S").to_string()
        } else {
            end.format("%a %b %-d %H:%M:%S").to_string()
        };
        let mark = if incident.open_ended { " *" } else { "" };
        w!(
            out,
            "<tr><td class=\"time\">{}</td><td class=\"time\">{end_text}{mark}</td><td class=\"num\">{}{mark}</td>\
             <td class=\"status\"><span class=\"swatch {}\"></span>{}</td><td>{}</td><td>{}</td><td class=\"num\">{}</td></tr>\n",
            start.format("%a %b %-d %H:%M:%S"),
            fmt_span(incident.duration()),
            scope_class(incident.scope),
            scope_label(incident.scope),
            names(ds, &incident.down),
            if incident.up.is_empty() { "–".into() } else { names(ds, &incident.up) },
            fmt_int(incident.lost)
        );
    }
    out.push_str("</tbody></table></div>\n");
    if incidents.len() > MAX_LISTED {
        w!(out, "<p class=\"note\">Showing the first {MAX_LISTED} of {}.</p>\n", incidents.len());
    }
    if incidents.iter().take(MAX_LISTED).any(|i| i.open_ended) {
        out.push_str(
            "<p class=\"note\">* The end was not observed: the monitor stopped, the data has a gap, or the outage is still \
             going on. It may have lasted longer.</p>\n",
        );
    }
}

fn incidents_section(out: &mut String, ds: &Dataset, a: &Analysis) {
    let main: Vec<&Incident> = a.incidents.iter().filter(|i| i.scope != Scope::Partial).collect();
    let partial: Vec<&Incident> = a.incidents_of(Scope::Partial).collect();
    out.push_str("<section>\n<h2>Outages</h2>\n");
    out.push_str(
        "<p class=\"note\">Times when targets stopped answering. Only the time when every internet target was \
         unreachable at once counts as an outage; the rest is listed separately. <span class=\"swatch internet\"></span>Internet connection: every internet target was \
         unreachable while the router kept answering. <span class=\"swatch home\"></span>Home network: the router was \
         unreachable too.</p>\n",
    );
    if main.is_empty() {
        out.push_str("<p>No outage affected all internet targets at once.</p>\n");
    } else {
        incident_rows(out, ds, &main);
    }
    if !partial.is_empty() {
        w!(
            out,
            "<details><summary>{} that affected only some targets</summary>\n",
            plural(partial.len(), "interruption", "interruptions")
        );
        incident_rows(out, ds, &partial);
        out.push_str("</details>\n");
    }
    out.push_str("</section>\n");
}

fn timeline_section(out: &mut String, ds: &Dataset, a: &Analysis) {
    let tl = timeline(ds, TIMELINE_BUCKETS);
    let loss_max = nice_max(tl.series.iter().flatten().flatten().map(|b| b.loss_pct()).fold(0.0, f64::max));
    out.push_str("<section>\n<h2>Timeline</h2>\n");
    w!(
        out,
        "<p class=\"note\">Each point covers {}. Hover over a chart to see the figures for that time. \
         Packet loss uses the same scale for every target.</p>\n",
        bucket_size(tl.bucket_ms)
    );
    out.push_str(
        "<div class=\"legend\"><span><span class=\"swatch internet\"></span>Internet connection outage</span>\
         <span><span class=\"swatch home\"></span>Home network outage</span>\
         <span><span class=\"swatch partial\"></span>Some targets only</span></div>\n",
    );
    svg::outage_strip(out, ds, &tl, &a.incidents);
    out.push_str(
        "<div class=\"legend\" style=\"margin-top:16px\"><span><span class=\"key-line\"></span>Median latency</span>\
         <span><span class=\"key-band\"></span>Up to the 95th percentile</span>\
         <span><span class=\"key-col\"></span>Packet loss</span>\
         <span><span class=\"swatch nodata\"></span>No data</span></div>\n",
    );
    for (target, info) in ds.targets.iter().enumerate() {
        w!(
            out,
            "<figure><h3>{} <span class=\"note\">{} · {}</span></h3>\n",
            esc(&info.name),
            esc(&info.address),
            if info.local { "home network" } else { "internet" }
        );
        svg::target_chart(out, ds, &tl, target, loss_max);
        out.push_str("</figure>\n");
    }
    out.push_str("</section>\n");
}

fn heatmap_section(out: &mut String, ds: &Dataset, a: &Analysis) {
    let hours = hourly(ds);
    out.push_str("<section>\n<h2>Packet loss by day and hour</h2>\n");
    w!(
        out,
        "<p class=\"note\">Each cell is one hour, coloured by the lowest loss among the internet targets ({}), \
         so a single host that ignores some pings cannot inflate it. Hover over a cell for every target's figure.</p>\n",
        names(ds, &a.internet_targets)
    );
    out.push_str("<div class=\"legend\">");
    for (bin, label) in HEAT_BINS.iter().enumerate() {
        w!(out, "<span><span class=\"swatch heat-{bin}\"></span>{label}</span>");
    }
    out.push_str("<span><span class=\"swatch none\"></span>No data</span></div>\n");
    svg::heatmap(out, ds, a, &hours);

    // The table view of the same data, plus each target's median latency.
    w!(out, "<details><summary>Hourly data table ({} hours)</summary>\n", hours.len());
    out.push_str("<div class=\"scroll\"><table>\n<thead><tr><th>Hour</th><th class=\"num\">Lowest internet loss</th>");
    for info in &ds.targets {
        let name = esc(&info.name);
        w!(out, "<th class=\"num\">{name} loss</th><th class=\"num\">{name} median</th>");
    }
    out.push_str("</tr></thead>\n<tbody>\n");
    for ((day, hour), buckets) in &hours {
        w!(
            out,
            "<tr><td class=\"time\">{} {hour:02}:00</td><td class=\"num\">{}</td>",
            day.format("%a %b %-d"),
            lowest_loss(buckets, &a.internet_targets).map_or("–".into(), |(_, l)| fmt_pct(l))
        );
        for bucket in buckets {
            let rtt = super::analysis::rtt_summary(&bucket.rtts.iter().map(|&r| f64::from(r)).collect::<Vec<_>>());
            w!(
                out,
                "<td class=\"num\">{}</td><td class=\"num\">{}</td>",
                bucket.loss_pct().map_or("–".into(), fmt_pct),
                rtt.map_or("–".into(), |r| fmt_ms(r.p50))
            );
        }
        out.push_str("</tr>\n");
    }
    out.push_str("</tbody></table></div></details>\n</section>\n");
}

fn targets_section(out: &mut String, ds: &Dataset, a: &Analysis) {
    out.push_str("<section>\n<h2>Targets</h2>\n");
    out.push_str(
        "<p class=\"note\">Totals over the whole period. Latency figures are for replies only; jitter is the average \
         change between consecutive replies.</p>\n",
    );
    out.push_str(
        "<div class=\"scroll\"><table>\n<thead><tr><th>Target</th><th>Address</th><th>Network</th>\
         <th class=\"num\">Probes</th><th class=\"num\">Lost</th><th class=\"num\">Loss</th><th class=\"num\">Outages</th>\
         <th class=\"num\">Downtime</th><th class=\"num\">Longest</th><th class=\"num\">Median</th><th class=\"num\">95th pct</th>\
         <th class=\"num\">Max</th><th class=\"num\">Jitter</th></tr></thead>\n<tbody>\n",
    );
    for (info, s) in ds.targets.iter().zip(&a.summaries) {
        let rtt =
            |f: fn(&crate::stats::RttSummary) -> Option<f64>| s.rtt.as_ref().and_then(f).map_or("–".into(), fmt_ms);
        w!(
            out,
            "<tr><td>{}</td><td><code>{}</code></td><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td>\
             <td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td>\
             <td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td></tr>\n",
            esc(&info.name),
            esc(&info.address),
            if info.local { "home" } else { "internet" },
            fmt_int(s.sent),
            fmt_int(s.lost),
            s.loss_pct().map_or("–".into(), fmt_pct),
            s.outages,
            if s.outages == 0 { "–".into() } else { fmt_span(s.downtime) },
            if s.outages == 0 { "–".into() } else { fmt_span(s.longest) },
            rtt(|r| Some(r.p50)),
            rtt(|r| Some(r.p95)),
            rtt(|r| Some(r.max)),
            rtt(|r| r.jitter),
        );
    }
    out.push_str("</tbody></table></div>\n</section>\n");
}

fn method_section(out: &mut String, ds: &Dataset, a: &Analysis) {
    out.push_str("<section>\n<h2>How the data was collected</h2>\n<ul>\n");
    out.push_str(
        "<li>pinger sent one probe to each target at a fixed interval and recorded every result with a timestamp. \
         ICMP targets were pinged, the same as the <code>ping</code> command; TCP targets measured the time to open a connection.</li>\n\
         <li>A probe counts as lost when no reply arrives within the timeout. A target's outage starts when it misses \
         several probes in a row and ends with its next reply. The interval, timeout and threshold of each monitoring \
         session are listed below.</li>\n\
         <li>Targets with private addresses (the router) are treated as the home network, all others as the internet.</li>\n",
    );
    w!(out, "<li>All times are shown in {}.</li>\n</ul>\n", utc_label(ds));

    w!(out, "<h3>Monitoring sessions ({})</h3>\n", ds.sessions.len());
    if ds.sessions.is_empty() {
        out.push_str("<p class=\"note\">No session records were found for the selected dates.</p>\n");
    } else {
        out.push_str("<ul>\n");
        for session in ds.sessions.iter().take(MAX_LISTED) {
            w!(out, "<li>{}: <code>{}</code></li>\n", when(ds, session.start), esc(&session.details));
        }
        out.push_str("</ul>\n");
    }

    w!(out, "<h3>Periods without data ({})</h3>\n", a.gaps.len());
    if a.gaps.is_empty() {
        out.push_str("<p class=\"note\">None longer than 5 minutes.</p>\n");
    } else {
        out.push_str(
            "<p class=\"note\">Longer than 5 minutes, when the computer was off or asleep or the monitor was not running. \
             They are not counted as outages.</p>\n<div class=\"scroll\"><table>\n<thead><tr><th>From</th><th>To</th>\
             <th class=\"num\">Duration</th></tr></thead>\n<tbody>\n",
        );
        for &(start, end) in a.gaps.iter().take(MAX_LISTED) {
            w!(
                out,
                "<tr><td class=\"time\">{}</td><td class=\"time\">{}</td><td class=\"num\">{}</td></tr>\n",
                when(ds, start),
                when(ds, end),
                fmt_span(end - start)
            );
        }
        out.push_str("</tbody></table></div>\n");
    }
    w!(
        out,
        "<p class=\"note\" style=\"margin-top:12px\">Read from {}.{}</p>\n</section>\n",
        plural(ds.sample_files, "sample file", "sample files"),
        if ds.skipped_rows > 0 {
            format!(" {} unreadable rows were skipped.", fmt_int(ds.skipped_rows))
        } else {
            String::new()
        }
    );
}
