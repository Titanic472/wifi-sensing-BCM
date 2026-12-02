//! Wykres oceny nagrania jako samodzielny plik SVG (bez zaleznosci).
//!
//! Dwa panele jak w wersji Python (matplotlib): etykieta kontra decyzja
//! detektora (niebieskie tlo = kalibracja, kropkowane linie = falszywe alarmy)
//! oraz wyniki detektora (ruch, odchylenie) na tle progu 1.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::metrics::Counts;
use crate::replay::EvalReplay;

const WIDTH: f64 = 1400.0;
const HEIGHT: f64 = 700.0;
const LEFT: f64 = 170.0;
const RIGHT: f64 = 30.0;
const TOP1: f64 = 40.0;
const BOTTOM1: f64 = 330.0;
const TOP2: f64 = 370.0;
const BOTTOM2: f64 = 640.0;

const RED: &str = "#d62728";
const ORANGE: &str = "#ff7f0e";
const BLUE: &str = "#1f77b4";

/// Poziom stanu na osi Y gornego panelu.
fn level(state: &str) -> Option<f64> {
    match state {
        "PUSTO" => Some(0.0),
        "OBECNOSC_BEZ_RUCHU" => Some(1.0),
        "OBECNOSC_RUCH" => Some(2.0),
        _ => None,
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// "Ladne" podzialki osi: krok 1, 2 albo 5 razy potega 10.
fn nice_ticks(lo: f64, hi: f64, target: usize) -> Vec<f64> {
    if hi.is_nan() || lo.is_nan() || hi <= lo {
        return vec![lo];
    }
    let raw = (hi - lo) / target.max(1) as f64;
    let mag = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0].iter().map(|m| m * mag).find(|s| *s >= raw).unwrap_or(10.0 * mag);
    let mut t = (lo / step).ceil() * step;
    let mut out = Vec::new();
    while t <= hi + step * 1e-9 {
        out.push(if t.abs() < step * 1e-9 { 0.0 } else { t });
        t += step;
    }
    out
}

fn tick_label(v: f64) -> String {
    if (v - v.round()).abs() < 1e-9 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.1}")
    }
}

struct Axis {
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
    top: f64,
    bottom: f64,
}

impl Axis {
    fn px(&self, x: f64) -> f64 {
        LEFT + (x - self.x0) / (self.x1 - self.x0) * (WIDTH - LEFT - RIGHT)
    }
    fn py(&self, y: f64) -> f64 {
        self.bottom - (y - self.y0) / (self.y1 - self.y0) * (self.bottom - self.top)
    }
}

/// Linia schodkowa (where="post"); None przerywa linie.
fn step_path(ax: &Axis, t: &[f64], y: &[Option<f64>]) -> String {
    let mut d = String::new();
    let mut open = false;
    for i in 0..t.len() {
        match y[i] {
            Some(v) => {
                let (x, yy) = (ax.px(t[i]), ax.py(v));
                if open {
                    let _ = write!(d, "V{yy:.1}");
                } else {
                    let _ = write!(d, "M{x:.1},{yy:.1}");
                    open = true;
                }
                let x_next = if i + 1 < t.len() { ax.px(t[i + 1]) } else { x };
                let _ = write!(d, "H{x_next:.1}");
            }
            None => open = false,
        }
    }
    d
}

/// Zwykla linia; None przerywa linie.
fn line_path(ax: &Axis, t: &[f64], y: &[Option<f64>]) -> String {
    let mut d = String::new();
    let mut open = false;
    for (ti, yi) in t.iter().zip(y) {
        match yi {
            Some(v) if v.is_finite() => {
                let _ = write!(d, "{}{:.1},{:.1}", if open { "L" } else { "M" }, ax.px(*ti), ax.py(*v));
                open = true;
            }
            _ => open = false,
        }
    }
    d
}

fn frame_and_grid(svg: &mut String, ax: &Axis, yticks: &[(f64, String)], xticks: &[f64], show_x_labels: bool) {
    let (l, r) = (LEFT, WIDTH - RIGHT);
    for (v, label) in yticks {
        let y = ax.py(*v);
        let _ = write!(
            svg,
            r##"<line x1="{l}" y1="{y:.1}" x2="{r}" y2="{y:.1}" stroke="#000" stroke-opacity="0.12"/><text x="{:.1}" y="{:.1}" text-anchor="end" font-size="12">{}</text>"##,
            l - 6.0,
            y + 4.0,
            escape(label)
        );
    }
    for x in xticks {
        let px = ax.px(*x);
        let _ = write!(
            svg,
            r##"<line x1="{px:.1}" y1="{:.1}" x2="{px:.1}" y2="{:.1}" stroke="#000" stroke-opacity="0.12"/>"##,
            ax.top, ax.bottom
        );
        if show_x_labels {
            let _ = write!(
                svg,
                r#"<text x="{px:.1}" y="{:.1}" text-anchor="middle" font-size="12">{}</text>"#,
                ax.bottom + 16.0,
                tick_label(*x)
            );
        }
    }
    let _ = write!(
        svg,
        r##"<rect x="{l}" y="{}" width="{}" height="{}" fill="none" stroke="#333"/>"##,
        ax.top,
        r - l,
        ax.bottom - ax.top
    );
}

fn legend(svg: &mut String, ax: &Axis, items: &[(&str, &str, f64, &str)]) {
    let (x, mut y) = (LEFT + 10.0, ax.top + 10.0);
    let h = 18.0 * items.len() as f64 + 8.0;
    let _ = write!(
        svg,
        r##"<rect x="{x}" y="{y}" width="230" height="{h}" fill="#fff" fill-opacity="0.85" stroke="#ccc"/>"##
    );
    y += 16.0;
    for (label, color, width, dash) in items {
        let _ = write!(
            svg,
            r#"<line x1="{:.1}" y1="{:.1}" x2="{:.1}" y2="{:.1}" stroke="{color}" stroke-width="{width}" stroke-dasharray="{dash}"/><text x="{:.1}" y="{:.1}" font-size="12">{}</text>"#,
            x + 8.0,
            y - 4.0,
            x + 36.0,
            y - 4.0,
            x + 44.0,
            y,
            escape(label)
        );
        y += 18.0;
    }
}

/// Zapisuje SVG: etykieta kontra decyzja detektora i wyniki detektora na tle
/// progu. Zwraca sciezke albo None, gdy nagranie nie ma probek.
pub fn save_plot(replay: &EvalReplay, counts: &Counts, path: &Path) -> std::io::Result<Option<PathBuf>> {
    let samples = &replay.trace.samples;
    if samples.is_empty() {
        return Ok(None);
    }
    let t0 = replay.start;
    let t: Vec<f64> = samples.iter().map(|s| s.t - t0).collect();
    let truth: Vec<Option<f64>> = samples.iter().map(|s| s.label.as_deref().and_then(level)).collect();
    let decision: Vec<Option<f64>> = samples.iter().map(|s| s.state.and_then(|st| level(st.as_str()))).collect();
    let motion: Vec<Option<f64>> = samples.iter().map(|s| s.motion_score).collect();
    let deviation: Vec<Option<f64>> = samples.iter().map(|s| s.deviation_score).collect();

    let mut x0 = t.iter().copied().fold(f64::INFINITY, f64::min);
    let mut x1 = t.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if x1.is_nan() || x0.is_nan() || x1 <= x0 {
        x0 -= 0.5;
        x1 += 0.5;
    }
    let ymax2 = motion
        .iter()
        .chain(&deviation)
        .flatten()
        .copied()
        .filter(|v| v.is_finite())
        .fold(1.0f64, f64::max)
        * 1.05;
    let ax1 = Axis { x0, x1, y0: -0.5, y1: 2.5, top: TOP1, bottom: BOTTOM1 };
    let ax2 = Axis { x0, x1, y0: 0.0, y1: ymax2, top: TOP2, bottom: BOTTOM2 };
    let xticks = nice_ticks(x0, x1, 12);

    let name = path_name(&replay.path);
    let mut svg = String::new();
    let _ = write!(
        svg,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{HEIGHT}" viewBox="0 0 {WIDTH} {HEIGHT}" font-family="sans-serif"><rect width="100%" height="100%" fill="#fff"/>"##
    );
    let _ = write!(
        svg,
        r#"<text x="{:.1}" y="24" text-anchor="middle" font-size="15">{}</text>"#,
        (LEFT + WIDTH - RIGHT) / 2.0,
        escape(&format!("{name}  (niebieskie tlo = kalibracja, kropkowane = falszywe alarmy)"))
    );

    // Przedzialy kalibracji (oba panele)
    for (a, b) in &replay.trace.calibration_intervals {
        for ax in [&ax1, &ax2] {
            let (xa, xb) = (ax.px((a - t0).max(x0)), ax.px((b - t0).min(x1)));
            if xb > xa {
                let _ = write!(
                    svg,
                    r#"<rect x="{xa:.1}" y="{:.1}" width="{:.1}" height="{:.1}" fill="{BLUE}" fill-opacity="0.1"/>"#,
                    ax.top,
                    xb - xa,
                    ax.bottom - ax.top
                );
            }
        }
    }

    // Panel 1: etykieta i decyzja detektora
    let yticks1: Vec<(f64, String)> = [("PUSTO", 0.0), ("OBECNOSC_BEZ_RUCHU", 1.0), ("OBECNOSC_RUCH", 2.0)]
        .iter()
        .map(|(n, v)| (*v, n.to_string()))
        .collect();
    frame_and_grid(&mut svg, &ax1, &yticks1, &xticks, false);
    let _ = write!(
        svg,
        r##"<path d="{}" fill="none" stroke="#000" stroke-opacity="0.4" stroke-width="3"/>"##,
        step_path(&ax1, &t, &truth)
    );
    let _ = write!(
        svg,
        r#"<path d="{}" fill="none" stroke="{RED}" stroke-width="1.5"/>"#,
        step_path(&ax1, &t, &decision)
    );
    for tf in &counts.false_alarm_times {
        let x = ax1.px(tf - t0);
        let _ = write!(
            svg,
            r#"<line x1="{x:.1}" y1="{TOP1}" x2="{x:.1}" y2="{BOTTOM1}" stroke="{RED}" stroke-opacity="0.8" stroke-dasharray="2,3"/>"#
        );
    }
    legend(&mut svg, &ax1, &[("Etykieta (prawda)", "#888", 3.0, "none"), ("Detektor", RED, 1.5, "none")]);

    // Panel 2: wyniki detektora / prog
    let yticks2: Vec<(f64, String)> = nice_ticks(0.0, ymax2, 6).into_iter().map(|v| (v, tick_label(v))).collect();
    frame_and_grid(&mut svg, &ax2, &yticks2, &xticks, true);
    let _ = write!(svg, r#"<path d="{}" fill="none" stroke="{RED}" stroke-width="1.2"/>"#, line_path(&ax2, &t, &motion));
    let _ = write!(
        svg,
        r#"<path d="{}" fill="none" stroke="{ORANGE}" stroke-width="1.2"/>"#,
        line_path(&ax2, &t, &deviation)
    );
    let y1 = ax2.py(1.0);
    let _ = write!(
        svg,
        r##"<line x1="{LEFT}" y1="{y1:.1}" x2="{:.1}" y2="{y1:.1}" stroke="#000" stroke-opacity="0.7" stroke-dasharray="6,4"/>"##,
        WIDTH - RIGHT
    );
    legend(
        &mut svg,
        &ax2,
        &[("Ruch", RED, 1.5, "none"), ("Odchylenie od pustego pokoju", ORANGE, 1.5, "none"), ("Prog", "#000", 1.0, "6,4")],
    );
    let _ = write!(
        svg,
        r#"<text x="18" y="{:.1}" transform="rotate(-90 18 {:.1})" text-anchor="middle" font-size="13">Wartosc / prog</text>"#,
        (TOP2 + BOTTOM2) / 2.0,
        (TOP2 + BOTTOM2) / 2.0
    );
    let _ = write!(
        svg,
        r#"<text x="{:.1}" y="{:.1}" text-anchor="middle" font-size="13">Czas od poczatku nagrania (s)</text></svg>"#,
        (LEFT + WIDTH - RIGHT) / 2.0,
        BOTTOM2 + 40.0
    );
    svg.push('\n');

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, svg)?;
    Ok(Some(path.to_path_buf()))
}

fn path_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_are_nice() {
        assert_eq!(nice_ticks(0.0, 10.0, 5), vec![0.0, 2.0, 4.0, 6.0, 8.0, 10.0]);
        assert_eq!(tick_label(2.0), "2");
        assert_eq!(tick_label(0.5), "0.5");
    }
}
