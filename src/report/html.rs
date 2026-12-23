//! A single HTML file with the timeline as inline SVG. No external resources.

use std::fmt::Write;

use crate::report::{terminal, Change, Report};
use crate::scan::Kind;
use crate::session::Point;
use crate::text::{duration, percent, plural};

const WIDTH: f64 = 960.0;
const LEFT: f64 = 64.0;
const RIGHT: f64 = 24.0;
const PLOT_HEIGHT: f64 = 260.0;
/// Height of one row of jump labels above the plot.
const LABEL_ROW: f64 = 20.0;

pub fn render(report: &Report) -> String {
    let title = escape(&report.headline());
    let mut body = String::new();
    let _ = write!(
        body,
        "<h1>{title}</h1>\n<p class=\"command\"><code>{}</code></p>\n\
         <p class=\"sub\">{}..{}, measured {} of {}, median of {}</p>\n",
        escape(&report.command),
        escape(&report.since),
        escape(&report.until),
        report.measured(),
        plural(report.commits_in_range, "commit"),
        plural(report.runs, "run"),
    );
    body.push_str(&chart(report));
    let (uncertain, clear): (Vec<&Change>, Vec<&Change>) = report
        .changes
        .iter()
        .partition(|c| c.kind == Kind::Uncertain);
    for change in clear {
        body.push_str(&change_card(change));
    }
    body.push_str(&uncertain_card(&uncertain));
    for note in &report.notes {
        let _ = writeln!(body, "<p class=\"note\">Note: {}</p>", escape(note));
    }
    body.push_str(&table(report));

    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{title}</title>\n<style>{CSS}</style>\n</head>\n<body>\n<main>\n{body}\
         </main>\n<div id=\"tip\" role=\"status\" hidden></div>\n<script>{JS}</script>\n\
         </body>\n</html>\n"
    )
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// A round step that splits `0..max` into three to six parts.
fn tick_step(max: f64) -> f64 {
    let rough = max / 4.0;
    let power = 10f64.powf(rough.log10().floor());
    let factor = match rough / power {
        r if r < 1.5 => 1.0,
        r if r < 3.5 => 2.0,
        r if r < 7.5 => 5.0,
        _ => 10.0,
    };
    factor * power
}

fn tick_label(secs: f64, max: f64) -> String {
    let trimmed = |x: f64| {
        let s = format!("{x:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    if secs == 0.0 {
        "0".to_string()
    } else if max < 1.0 {
        format!("{} ms", trimmed(secs * 1000.0))
    } else {
        format!("{} s", trimmed(secs))
    }
}

fn chart(report: &Report) -> String {
    let main: Vec<&Point> = report
        .commits
        .iter()
        .filter(|p| p.position.is_some())
        .collect();
    let longest = main
        .iter()
        .filter_map(|p| p.level)
        .map(|l| l.median)
        .fold(0.0, f64::max);
    if longest <= 0.0 {
        return String::new();
    }
    let step = tick_step(longest);
    let top = (longest / step).ceil() * step;
    let last = (report.commits_in_range.max(2) - 1) as f64;
    let x = |p: &Point| LEFT + p.position.unwrap_or(0) as f64 / last * (WIDTH - LEFT - RIGHT);

    // Labels go above the plot, in as many rows as needed not to overlap.
    let mut labels: Vec<(f64, usize, String, &Point, bool)> = Vec::new();
    let mut row_ends: Vec<f64> = Vec::new();
    for point in &main {
        let Some(change) = report.changes.iter().find(|c| {
            let here = c.merged_by.as_ref().unwrap_or(&c.commit);
            c.is_step() && here.hash == point.commit.hash
        }) else {
            continue;
        };
        let arrow = if change.slowdown { "▲" } else { "▼" };
        let text = format!("{arrow} {} {}", percent(change.change), change.commit.short);
        let half = text.chars().count() as f64 * 7.2 / 2.0;
        let center = x(point).clamp(LEFT + half, WIDTH - RIGHT - half);
        let row = row_ends
            .iter()
            .position(|end| *end + 12.0 < center - half)
            .unwrap_or(row_ends.len());
        if row == row_ends.len() {
            row_ends.push(0.0);
        }
        row_ends[row] = center + half;
        labels.push((center, row, text, point, change.slowdown));
    }

    let plot_top = 12.0 + row_ends.len() as f64 * LABEL_ROW;
    let plot_bottom = plot_top + PLOT_HEIGHT;
    let height = plot_bottom + 48.0;
    let y = |secs: f64| plot_bottom - secs / top * PLOT_HEIGHT;

    let mut s = String::new();
    let _ = writeln!(
        s,
        "<div class=\"chart\"><svg viewBox=\"0 0 {WIDTH} {height}\" role=\"img\" \
         aria-label=\"Run time per commit, oldest to newest\">"
    );
    for i in 0..=(top / step).round() as usize {
        let secs = i as f64 * step;
        let class = if i == 0 { "axis" } else { "grid" };
        let _ = writeln!(
            s,
            "<line class=\"{class}\" x1=\"{LEFT}\" x2=\"{:.1}\" y1=\"{1:.1}\" y2=\"{1:.1}\"/>\
             <text class=\"tick\" x=\"{2:.1}\" y=\"{3:.1}\" text-anchor=\"end\">{4}</text>",
            WIDTH - RIGHT,
            y(secs),
            LEFT - 10.0,
            y(secs) + 4.0,
            tick_label(secs, top),
        );
    }
    for (center, row, text, point, _) in &labels {
        let base = 8.0 + (*row as f64 + 1.0) * LABEL_ROW - 6.0;
        let at = x(point);
        let _ = writeln!(
            s,
            "<line class=\"lead\" x1=\"{at:.1}\" x2=\"{at:.1}\" y1=\"{:.1}\" y2=\"{:.1}\"/>\
             <text class=\"jump\" x=\"{center:.1}\" y=\"{base:.1}\" \
             text-anchor=\"middle\">{}</text>",
            base + 5.0,
            y(point.level.map_or(0.0, |l| l.median)) - 7.0,
            escape(text),
        );
    }
    let line: Vec<String> = main
        .iter()
        .filter_map(|p| Some(format!("{:.1},{:.1}", x(p), y(p.level?.median))))
        .collect();
    let _ = writeln!(
        s,
        "<polyline class=\"line\" points=\"{}\"/>",
        line.join(" ")
    );
    for p in &main {
        let at = x(p);
        let mark = match p.level {
            Some(level) => {
                let class = labels
                    .iter()
                    .find(|l| l.3.commit.hash == p.commit.hash)
                    .map_or("dot", |l| if l.4 { "dot slow" } else { "dot fast" });
                format!(
                    "<circle class=\"{class}\" cx=\"{at:.1}\" cy=\"{:.1}\" r=\"{}\"/>",
                    y(level.median),
                    if class == "dot" { 4 } else { 6 },
                )
            }
            None => format!(
                "<path class=\"skip\" d=\"M{0:.1} {2:.1}L{1:.1} {3:.1}M{0:.1} {3:.1}L{1:.1} \
                 {2:.1}\"/>",
                at - 4.0,
                at + 4.0,
                plot_bottom - 14.0,
                plot_bottom - 6.0,
            ),
        };
        let value = match (&p.level, &p.failure) {
            (Some(l), _) => format!("{} ± {}", duration(l.median), duration(l.mad)),
            (None, Some(f)) => format!("skipped: {}", f.reason),
            (None, None) => String::new(),
        };
        let _ = writeln!(
            s,
            "<g class=\"point\" tabindex=\"0\" data-x=\"{at:.1}\" data-value=\"{0}\" \
             data-name=\"{1} {2}\" data-who=\"{3}, {4}\" aria-label=\"{1} {2}: {0}\">\
             {mark}</g>",
            escape(&value),
            escape(&p.commit.short),
            escape(&p.commit.subject),
            escape(&p.commit.author),
            escape(&p.commit.date),
        );
    }
    let ends = [
        (main.first(), LEFT, "start"),
        (main.last(), WIDTH - RIGHT, "end"),
    ];
    for (p, at, anchor) in ends {
        let Some(p) = p else { continue };
        let _ = writeln!(
            s,
            "<text class=\"tick\" x=\"{at}\" y=\"{:.1}\" text-anchor=\"{anchor}\">{} {}</text>",
            plot_bottom + 22.0,
            escape(&p.commit.short),
            escape(&p.commit.date),
        );
    }
    let key = if main.iter().any(|p| p.level.is_none()) {
        "commits, oldest to newest (✕ skipped, the command failed)"
    } else {
        "commits, oldest to newest"
    };
    let _ = writeln!(
        s,
        "<text class=\"tick\" x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\">{key}</text>\n\
         <line id=\"cross\" class=\"lead\" y1=\"{plot_top:.1}\" y2=\"{plot_bottom:.1}\" \
         visibility=\"hidden\"/>\n</svg></div>",
        (LEFT + WIDTH - RIGHT) / 2.0,
        plot_bottom + 40.0,
    );
    s
}

fn change_card(c: &Change) -> String {
    let mut s = String::new();
    let (class, word) = match c.slowdown {
        true => ("slow", "▲ Slower"),
        false => ("fast", "▼ Faster"),
    };
    let place = if c.is_pinned() {
        c.commit.short.clone()
    } else {
        format!("{}..{}", c.previous.short, c.commit.short)
    };
    let _ = writeln!(
        s,
        "<section class=\"{class}\"><h2>{word}: <code>{}</code> {} → {} ({})</h2>",
        escape(&place),
        duration(c.before.median),
        duration(c.after.median),
        percent(c.change),
    );
    let _ = match c.kind {
        Kind::Gradual => writeln!(
            s,
            "<p>It changed bit by bit over {}; no single one stands out.</p>",
            plural(c.suspects.len(), "commit")
        ),
        Kind::Step if c.is_pinned() => writeln!(
            s,
            "<p><strong>{}</strong><br>{}, {}</p>",
            escape(&c.commit.subject),
            escape(&c.commit.author),
            escape(&c.commit.date)
        ),
        _ => {
            let items: String = c
                .suspects
                .iter()
                .map(|s| {
                    format!(
                        "<li><code>{}</code> {}</li>",
                        escape(&s.short),
                        escape(&s.subject)
                    )
                })
                .collect();
            writeln!(
                s,
                "<p>One of these commits; the ones in between could not be measured:</p>\
                 <ul>{items}</ul>"
            )
        }
    };
    if let Some(merge) = &c.merged_by {
        let _ = writeln!(
            s,
            "<p>Merged by <code>{}</code> {}</p>",
            escape(&merge.short),
            escape(&merge.subject)
        );
    }
    if let Some(now) = &c.now {
        let _ = writeln!(s, "<p>{}</p>", escape(&terminal::now_line(now)));
    }
    if !c.files.is_empty() {
        s.push_str("<ul class=\"files\">");
        for f in c.files.iter().take(terminal::MAX_FILES) {
            let counts = match (f.added, f.removed) {
                (Some(a), Some(r)) => format!("+{a} −{r}"),
                _ => "binary".to_string(),
            };
            let _ = write!(s, "<li><code>{}</code> {counts}</li>", escape(&f.path));
        }
        if c.files.len() > terminal::MAX_FILES {
            let _ = write!(
                s,
                "<li>and {} more</li>",
                c.files.len() - terminal::MAX_FILES
            );
        }
        s.push_str("</ul>\n");
    }
    s.push_str("</section>\n");
    s
}

fn uncertain_card(changes: &[&Change]) -> String {
    if changes.is_empty() {
        return String::new();
    }
    let items: String = changes
        .iter()
        .map(|c| {
            format!(
                "<li><code>{}..{}</code> {} → {} ({}), spread up to {}</li>",
                escape(&c.previous.short),
                escape(&c.commit.short),
                duration(c.before.median),
                duration(c.after.median),
                percent(c.change),
                duration(c.before.mad.max(c.after.mad)),
            )
        })
        .collect();
    format!(
        "<section><h2>Uncertain</h2><p>The runs vary too much here to name a commit.</p>\
         <ul>{items}</ul></section>\n"
    )
}

fn table(report: &Report) -> String {
    let mut s = String::from(
        "<h2>All measurements</h2>\n<div class=\"scroll\"><table>\n<tr><th>Commit</th>\
         <th>Date</th><th class=\"num\">Median</th><th class=\"num\">Spread</th>\
         <th>Subject</th></tr>\n",
    );
    for p in &report.commits {
        let (median, spread) = match (&p.level, &p.failure) {
            (Some(l), _) => (duration(l.median), duration(l.mad)),
            (None, Some(f)) => ("skipped".to_string(), f.reason.clone()),
            (None, None) => Default::default(),
        };
        let _ = writeln!(
            s,
            "<tr><td><code>{}</code></td><td>{}</td><td class=\"num\">{median}</td>\
             <td class=\"num\">{}</td><td>{}</td></tr>",
            escape(&p.commit.short),
            escape(&p.commit.date),
            escape(&spread),
            escape(&p.commit.subject),
        );
    }
    s.push_str("</table></div>\n");
    s
}

const CSS: &str = "
:root { color-scheme: light dark; --page: #f9f9f9; --surface: #ffffff; --ink: #191919;
  --muted: #666666; --grid: #e7e7e7; --axis: #c2c2c2; --series: #257de0; --slow: #dc3c3d;
  --fast: #0aac23; }
@media (prefers-color-scheme: dark) { :root { --page: #0b0b0b; --surface: #191919;
  --ink: #efefef; --muted: #9c9c9c; --grid: #303030; --axis: #474747; --series: #338ced; } }
* { box-sizing: border-box; }
body { margin: 0; background: var(--page); color: var(--ink);
  font: 15px/1.5 system-ui, -apple-system, 'Segoe UI', sans-serif; }
main { max-width: 1000px; margin: 0 auto; padding: 32px 16px 64px; }
h1 { font-size: 26px; line-height: 1.25; margin: 0 0 8px; }
h2 { font-size: 17px; margin: 0 0 6px; }
p { margin: 0 0 8px; }
code { font: 0.92em ui-monospace, Menlo, Consolas, monospace; overflow-wrap: anywhere; }
.sub, .note { color: var(--muted); }
.chart, section, .scroll { background: var(--surface); border-radius: 8px; margin: 20px 0;
  padding: 16px; overflow-x: auto; }
.chart svg { display: block; width: 100%; min-width: 640px; }
.grid, .axis { stroke: var(--grid); }
.axis { stroke: var(--axis); }
.tick { fill: var(--muted); font-size: 12px; font-variant-numeric: tabular-nums; }
.jump { fill: var(--ink); font-size: 13px; font-weight: 600; }
.lead { stroke: var(--axis); }
.line { fill: none; stroke: var(--series); stroke-width: 2; stroke-linejoin: round; }
.dot { fill: var(--series); stroke: var(--surface); stroke-width: 2; paint-order: stroke; }
.dot.slow { fill: var(--slow); }
.dot.fast { fill: var(--fast); }
.skip { stroke: var(--muted); stroke-width: 2; }
.point { outline: none; }
.point:focus-visible .dot, .point.on .dot { stroke: var(--ink); }
section { border-left: 4px solid var(--axis); }
section.slow { border-left-color: var(--slow); }
section.fast { border-left-color: var(--fast); }
ul { margin: 0; padding-left: 20px; }
table { border-collapse: collapse; width: 100%; }
th, td { text-align: left; padding: 5px 12px 5px 0; border-bottom: 1px solid var(--grid); }
th { color: var(--muted); font-weight: 500; }
.num { text-align: right; font-variant-numeric: tabular-nums; white-space: nowrap; }
#tip { position: fixed; max-width: 320px; padding: 8px 12px; border-radius: 6px;
  background: var(--surface); box-shadow: 0 2px 12px rgba(0,0,0,.25); pointer-events: none; }
#tip span { display: block; color: var(--muted); }
";

const JS: &str = "
const svg = document.querySelector('.chart svg'), tip = document.getElementById('tip');
if (svg) {
  const cross = document.getElementById('cross');
  const points = [...svg.querySelectorAll('.point')];
  let on = null;
  const hide = () => { tip.hidden = true; cross.setAttribute('visibility', 'hidden');
    if (on) on.classList.remove('on'); on = null; };
  const show = p => {
    if (on) on.classList.remove('on');
    on = p; p.classList.add('on');
    cross.setAttribute('x1', p.dataset.x); cross.setAttribute('x2', p.dataset.x);
    cross.setAttribute('visibility', 'visible');
    const value = document.createElement('strong'); value.textContent = p.dataset.value;
    const lines = [p.dataset.name, p.dataset.who].map(t => {
      const s = document.createElement('span'); s.textContent = t; return s; });
    tip.replaceChildren(value, ...lines); tip.hidden = false;
    const r = p.getBoundingClientRect(), w = tip.offsetWidth, h = tip.offsetHeight;
    let left = r.right + 12;
    if (left + w > innerWidth - 8) left = Math.max(8, r.left - w - 12);
    tip.style.left = left + 'px';
    tip.style.top = Math.min(Math.max(8, r.top - h / 2), innerHeight - h - 8) + 'px';
  };
  svg.addEventListener('pointermove', e => {
    const at = new DOMPoint(e.clientX, e.clientY).matrixTransform(svg.getScreenCTM().inverse()).x;
    let best = points[0];
    for (const p of points)
      if (Math.abs(p.dataset.x - at) < Math.abs(best.dataset.x - at)) best = p;
    show(best);
  });
  svg.addEventListener('pointerleave', hide);
  points.forEach(p => { p.addEventListener('focus', () => show(p));
    p.addEventListener('blur', hide); });
}
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_are_round() {
        assert!((tick_step(0.358) - 0.1).abs() < 1e-12);
        assert!((tick_step(12.0) - 2.0).abs() < 1e-12);
        assert_eq!(tick_label(0.0, 0.4), "0");
        assert_eq!(tick_label(0.1, 0.4), "100 ms");
        assert_eq!(tick_label(1.5, 3.0), "1.5 s");
    }

    #[test]
    fn markup_in_commit_messages_is_escaped() {
        assert_eq!(
            escape("<script>\"x\" & 'y'"),
            "&lt;script&gt;&quot;x&quot; &amp; &#39;y&#39;"
        );
    }
}
