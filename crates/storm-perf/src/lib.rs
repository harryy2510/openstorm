//! The OpenStorm perf harness: runs the app's scripted perf sessions (`OPENSTORM_PERF`, see
//! `storm_app::perf`), turns what they print and what the process costs into a report of named
//! metrics, and compares a report with the SPEC budgets and with main measured on the same
//! machine (D14, D15).

pub mod idle;
pub mod process;
pub mod session;

use std::collections::BTreeMap;
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

/// One harness run: the metrics, the machine they were measured on and the raw samples.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// `<os>-<arch>`, for example `macos-aarch64`.
    pub host: String,
    pub metrics: BTreeMap<String, f64>,
    /// Raw samples behind the metrics, including per-session values used by the gate.
    #[serde(default)]
    pub samples: BTreeMap<String, Vec<f64>>,
    /// Whether this report came from an interleaved side-by-side run.
    #[serde(default)]
    pub paired_launches: bool,
    /// CI provenance for the focused empty-window sample. Older reports and probes omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle: Option<idle::Sample>,
}

impl Report {
    pub fn new() -> Self {
        Self {
            host: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
            ..Self::default()
        }
    }
}

/// A metric the harness reports, with its SPEC budget if it has one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metric {
    pub name: &'static str,
    pub unit: &'static str,
    /// Exclusive SPEC limit, except for zero-count budgets which allow zero.
    pub budget: Option<f64>,
    /// A change smaller than this is measurement noise, not a regression (D14).
    pub noise: f64,
    /// How a rise is told from noise beyond the 5% and the noise floor (D15).
    pub kind: Kind,
}

/// What a metric's value is made of, which decides how a rise is told from noise (D15).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// One figure from many launches (a median) or one sample: the 5% and the floor decide.
    Value,
    /// A launch latency with adjacent samples available from a side-by-side run.
    Launch,
    /// A latency measured over multiple sessions. Every session of the PR must be worse
    /// than main's worst session by 5% and the floor: on the CI VM frame times can move by
    /// about 15% from one session to the next.
    Sessions,
    /// A count of events per session (dropped frames, missed keystrokes), as the mean per
    /// session. The report's samples hold the count per session, and the rise must exceed three
    /// standard deviations of Poisson counting noise.
    Count,
}

/// One frame at 120 Hz, in milliseconds.
pub const FRAME_MS_120HZ: f64 = 1000. / 120.;

/// Every metric a full run reports, in report order.
pub const METRICS: &[Metric] = &[
    Metric {
        name: "cold_start_ms",
        unit: "ms",
        budget: Some(300.),
        noise: 15.,
        kind: Kind::Launch,
    },
    Metric {
        name: "open_to_highlight_ms",
        unit: "ms",
        budget: Some(500.),
        noise: 15.,
        kind: Kind::Launch,
    },
    Metric {
        name: "keystroke_p50_ms",
        unit: "ms",
        budget: None,
        noise: 0.25,
        kind: Kind::Sessions,
    },
    Metric {
        name: "keystroke_p99_ms",
        unit: "ms",
        budget: Some(8.),
        noise: 0.5,
        kind: Kind::Sessions,
    },
    Metric {
        name: "keystroke_missed",
        unit: "",
        budget: Some(0.),
        noise: 1.,
        kind: Kind::Count,
    },
    Metric {
        name: "scroll_p50_ms",
        unit: "ms",
        budget: None,
        noise: 0.25,
        kind: Kind::Sessions,
    },
    Metric {
        name: "scroll_p99_ms",
        unit: "ms",
        budget: None,
        noise: 0.5,
        kind: Kind::Sessions,
    },
    Metric {
        name: "scroll_frames_over_budget",
        unit: "",
        budget: Some(0.),
        noise: 3.,
        kind: Kind::Count,
    },
    Metric {
        name: "idle_cpu_percent",
        unit: "%",
        budget: Some(0.5),
        noise: 0.15,
        kind: Kind::Value,
    },
    Metric {
        name: "empty_window_rss_mb",
        unit: "MB",
        budget: Some(150.),
        noise: 3.,
        kind: Kind::Value,
    },
    Metric {
        name: "search_everywhere_p50_ms",
        unit: "ms",
        budget: None,
        noise: 1.,
        kind: Kind::Sessions,
    },
    Metric {
        name: "search_everywhere_p99_ms",
        unit: "ms",
        budget: Some(30.),
        noise: 1.,
        kind: Kind::Sessions,
    },
    Metric {
        name: "find_in_files_first_ms",
        unit: "ms",
        budget: Some(300.),
        noise: 10.,
        kind: Kind::Sessions,
    },
    Metric {
        name: "analysis_index_cold_ms",
        unit: "ms",
        budget: Some(2000.),
        noise: 25.,
        kind: Kind::Sessions,
    },
    Metric {
        name: "analysis_saved_file_ms",
        unit: "ms",
        budget: Some(10.),
        noise: 1.,
        kind: Kind::Sessions,
    },
];

/// The largest regression, as a fraction of the baseline, that passes.
pub const MAX_REGRESSION: f64 = 0.05;

/// Whether a breach of a SPEC budget fails the comparison.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Budgets {
    /// On the reference MacBook, where SPEC sets the budgets.
    Gate,
    /// On a machine that is not the reference, like the CI VM: a breach is shown, and only a
    /// regression against main fails (D15).
    Show,
}

/// The verdict on one metric.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    /// Over its SPEC budget.
    OverBudget,
    /// Over its SPEC budget on a machine whose budgets are not gated ([`Budgets::Show`]).
    OverBudgetShown,
    /// More than 5% and more than its noise worse than the baseline.
    Regressed,
    /// The report lacks it: the session that measures it broke.
    Missing,
}

/// One row of a comparison.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub metric: Metric,
    pub baseline: Option<f64>,
    pub value: Option<f64>,
    pub verdict: Verdict,
}

/// Checks every metric of `report` against its budget, and against `baseline` when there is
/// one. Lower is better for every metric. A regression outranks a budget that is only shown.
pub fn compare(baseline: Option<&Report>, report: &Report, budgets: Budgets) -> Vec<Row> {
    let baseline_report = baseline;
    METRICS
        .iter()
        .map(|&metric| {
            let value = report.metrics.get(metric.name).copied();
            let baseline = baseline.and_then(|b| b.metrics.get(metric.name).copied());
            let over = |value: f64| {
                metric.budget.is_some_and(|limit| {
                    value > limit || (budgets == Budgets::Gate && limit > 0. && value == limit)
                })
            };
            let verdict = match value {
                None => Verdict::Missing,
                Some(value) if !value.is_finite() || value < 0. => Verdict::Missing,
                Some(value) if budgets == Budgets::Gate && over(value) => Verdict::OverBudget,
                Some(value)
                    if baseline.is_some_and(|base| {
                        regressed(metric, base, value)
                            && beyond_noise(metric, base, baseline_report, value, report)
                    }) =>
                {
                    Verdict::Regressed
                }
                Some(value) if over(value) => Verdict::OverBudgetShown,
                Some(_) => Verdict::Pass,
            };
            Row {
                metric,
                baseline,
                value,
                verdict,
            }
        })
        .collect()
}

fn regressed(metric: Metric, baseline: f64, value: f64) -> bool {
    let worse = value - baseline;
    worse > metric.noise && worse > baseline.abs() * MAX_REGRESSION
}

/// Whether a rise that passed the 5% and the floor also stands out from the noise its
/// [`Kind`] has. Reports without per-session samples rely on the 5% and the floor alone.
fn beyond_noise(
    metric: Metric,
    base: f64,
    baseline: Option<&Report>,
    value: f64,
    report: &Report,
) -> bool {
    fn per_session<'a>(report: Option<&'a Report>, name: &str) -> Option<&'a Vec<f64>> {
        report
            .and_then(|r| r.samples.get(name))
            .filter(|samples| !samples.is_empty())
    }
    match (
        metric.kind,
        per_session(baseline, metric.name),
        per_session(Some(report), metric.name),
    ) {
        (Kind::Value, _, _) | (_, None, _) | (_, _, None) => true,
        (Kind::Launch, Some(base_samples), Some(samples))
            if report.paired_launches
                && baseline.is_some_and(|base| base.paired_launches)
                && base_samples.len() == samples.len()
                && samples.len() >= 5 =>
        {
            let slower = base_samples
                .iter()
                .zip(samples)
                .filter(|&(&base, &sample)| regressed(metric, base, sample))
                .count();
            paired_rise(slower, samples.len())
        }
        (Kind::Launch, _, _) => true,
        (Kind::Sessions, Some(base_sessions), Some(sessions)) => {
            let worst_main = base_sessions.iter().copied().fold(f64::MIN, f64::max);
            sessions
                .iter()
                .all(|&session| regressed(metric, worst_main, session))
        }
        (Kind::Count, Some(base_sessions), Some(sessions)) => counted_rise(
            base,
            base_sessions.len() as f64,
            value,
            sessions.len() as f64,
        ),
    }
}

/// One-sided sign test against equal odds of a pair exceeding the regression threshold.
/// Sum the binomial tail starting at the observed number of slower pairs.
fn paired_rise(slower: usize, total: usize) -> bool {
    if slower <= total / 2 {
        return false;
    }
    let mut term = 0.5_f64.powf(total as f64);
    let mut probability = term;
    for faster in 1..=total - slower {
        term *= (total - faster + 1) as f64 / faster as f64;
        probability += term;
    }
    probability < 0.05
}

/// Whether a count's mean per session rose by more than three standard deviations of counting
/// noise, taking the counts as Poisson: 13 against 16 dropped frames per session over 3
/// sessions each is noise; 0 against 27 in one session is not.
fn counted_rise(base: f64, base_sessions: f64, value: f64, sessions: f64) -> bool {
    let variance = base.max(0.) / base_sessions + value.max(0.) / sessions;
    value - base > 3. * variance.sqrt()
}

/// Whether every row passed. A budget breach that is only shown passes.
pub fn passed(rows: &[Row]) -> bool {
    !rows.is_empty()
        && rows
            .iter()
            .all(|row| matches!(row.verdict, Verdict::Pass | Verdict::OverBudgetShown))
}

/// The comparison as a Markdown table, for the CI job summary.
pub fn markdown(rows: &[Row], baseline_host: Option<&str>, host: &str, budgets: Budgets) -> String {
    let mut out = String::new();
    let base = baseline_host.map_or_else(|| "none".to_string(), |h| format!("main, {h}"));
    writeln!(out, "Perf on {host}; baseline: {base}.\n").ok();
    if budgets == Budgets::Show {
        writeln!(
            out,
            "Budgets are shown, not gated: SPEC sets them on an M-series MacBook. Only a regression against main fails here (D15).\n"
        )
        .ok();
    }
    writeln!(
        out,
        "| Metric | Budget | Baseline | Now | Change | Result |"
    )
    .ok();
    writeln!(out, "| --- | --- | --- | --- | --- | --- |").ok();
    for row in rows {
        let unit = row.metric.unit;
        let show = |v: Option<f64>| v.map_or_else(|| "-".to_string(), |v| format!("{v:.2}{unit}"));
        let change = match (row.baseline, row.value) {
            (Some(base), Some(value)) if base != 0. => {
                format!("{:+.1}%", (value - base) / base * 100.)
            }
            (Some(base), Some(value)) => format!("{:+.2}", value - base),
            _ => "-".to_string(),
        };
        let result = match row.verdict {
            Verdict::Pass => "ok",
            Verdict::OverBudget => "OVER BUDGET",
            Verdict::OverBudgetShown => "over budget (not gated)",
            Verdict::Regressed => "REGRESSED",
            Verdict::Missing => "MISSING",
        };
        writeln!(
            out,
            "| {} | {} | {} | {} | {} | {} |",
            row.metric.name,
            show(row.metric.budget),
            show(row.baseline),
            show(row.value),
            change,
            result
        )
        .ok();
    }
    out
}

/// The value at quantile `q` (0 to 1) of `samples`, by nearest rank. None when empty.
pub fn percentile(samples: &[f64], q: f64) -> Option<f64> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = (q * sorted.len() as f64).ceil() as usize;
    Some(sorted[rank.clamp(1, sorted.len()) - 1])
}

/// The median of `samples`, by nearest rank. None when empty.
pub fn median(samples: &[f64]) -> Option<f64> {
    percentile(samples, 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(pairs: &[(&str, f64)]) -> Report {
        Report {
            host: "test".into(),
            metrics: pairs.iter().map(|&(k, v)| (k.to_string(), v)).collect(),
            ..Report::default()
        }
    }

    fn full(scale: f64) -> Report {
        report(&[
            ("cold_start_ms", 200. * scale),
            ("open_to_highlight_ms", 250. * scale),
            ("keystroke_p50_ms", 1. * scale),
            ("keystroke_p99_ms", 3. * scale),
            ("keystroke_missed", 0.),
            ("scroll_p50_ms", 1. * scale),
            ("scroll_p99_ms", 2. * scale),
            ("scroll_frames_over_budget", 0.),
            ("idle_cpu_percent", 0.2 * scale),
            ("empty_window_rss_mb", 100. * scale),
            ("search_everywhere_p50_ms", 5. * scale),
            ("search_everywhere_p99_ms", 10. * scale),
            ("find_in_files_first_ms", 75. * scale),
            ("analysis_index_cold_ms", 950. * scale),
            ("analysis_saved_file_ms", 4. * scale),
        ])
    }

    fn verdict(rows: &[Row], name: &str) -> Verdict {
        rows.iter()
            .find(|row| row.metric.name == name)
            .expect("every metric has a row")
            .verdict
    }

    #[test]
    fn every_spec_budget_has_a_metric() {
        let budget = |name: &str| {
            METRICS
                .iter()
                .find(|m| m.name == name)
                .and_then(|m| m.budget)
        };
        assert_eq!(budget("cold_start_ms"), Some(300.));
        assert_eq!(budget("open_to_highlight_ms"), Some(500.));
        assert_eq!(budget("keystroke_p99_ms"), Some(8.));
        assert_eq!(budget("scroll_frames_over_budget"), Some(0.));
        assert_eq!(budget("idle_cpu_percent"), Some(0.5));
        assert_eq!(budget("empty_window_rss_mb"), Some(150.));
        assert_eq!(budget("analysis_index_cold_ms"), Some(2000.));
        assert_eq!(budget("analysis_saved_file_ms"), Some(10.));
    }

    #[test]
    fn reference_limits_are_strict_except_for_zero_counts() {
        assert!(!passed(&[]));
        for metric in METRICS {
            let name = metric.name;
            let mut now = full(1.);
            now.metrics.remove(name);
            assert!(!passed(&compare(None, &now, Budgets::Gate)), "{name}");
            let Some(limit) = metric.budget else {
                continue;
            };
            let allowed = if limit == 0. { 0. } else { limit.next_down() };
            now.metrics.insert(name.into(), allowed);
            assert!(passed(&compare(None, &now, Budgets::Gate)), "{name}");
            now.metrics.insert(name.into(), limit);
            let rows = compare(None, &now, Budgets::Gate);
            assert_eq!(passed(&rows), limit == 0., "{name}");
            let hosted = compare(Some(&now), &now, Budgets::Show);
            assert_eq!(verdict(&hosted, name), Verdict::Pass, "{name}");
            let above = if limit == 0. { 1. } else { limit.next_up() };
            now.metrics.insert(name.into(), above);
            let rows = compare(None, &now, Budgets::Gate);
            assert_eq!(verdict(&rows, name), Verdict::OverBudget, "{name}");
            let hosted = compare(Some(&now), &now, Budgets::Show);
            assert_eq!(verdict(&hosted, name), Verdict::OverBudgetShown, "{name}");
            assert!(passed(&hosted));
        }
        let rows = compare(Some(&full(1.)), &full(2.), Budgets::Show);
        assert_eq!(verdict(&rows, "cold_start_ms"), Verdict::Regressed);
    }

    #[test]
    fn a_report_within_budget_and_like_main_passes() {
        let rows = compare(Some(&full(1.)), &full(1.02), Budgets::Gate);
        assert!(passed(&rows), "{rows:?}");
    }

    #[test]
    fn without_a_baseline_only_budgets_count() {
        let rows = compare(None, &full(1.4), Budgets::Gate);
        assert!(passed(&rows), "{rows:?}");
        let rows = compare(None, &full(2.), Budgets::Gate);
        assert_eq!(verdict(&rows, "keystroke_p50_ms"), Verdict::Pass);
        assert_eq!(verdict(&rows, "empty_window_rss_mb"), Verdict::OverBudget);
        assert!(!passed(&rows));
    }

    #[test]
    fn a_regression_over_five_percent_fails() {
        let rows = compare(Some(&full(1.)), &full(1.1), Budgets::Gate);
        assert_eq!(verdict(&rows, "cold_start_ms"), Verdict::Regressed);
        assert_eq!(verdict(&rows, "empty_window_rss_mb"), Verdict::Regressed);
        assert!(!passed(&rows));
    }

    #[test]
    fn a_change_inside_the_noise_is_not_a_regression() {
        // 10% worse, but 0.1 ms is under the keystroke p50 noise of 0.25 ms.
        let base = report(&[("keystroke_p50_ms", 1.)]);
        let now = report(&[("keystroke_p50_ms", 1.1)]);
        assert_eq!(
            verdict(
                &compare(Some(&base), &now, Budgets::Gate),
                "keystroke_p50_ms"
            ),
            Verdict::Pass
        );
    }

    #[test]
    fn an_improvement_passes() {
        assert!(passed(&compare(Some(&full(1.)), &full(0.5), Budgets::Gate)));
    }

    #[test]
    fn a_missing_metric_fails() {
        let mut now = full(1.);
        now.metrics.remove("scroll_p99_ms");
        let rows = compare(Some(&full(1.)), &now, Budgets::Gate);
        assert_eq!(verdict(&rows, "scroll_p99_ms"), Verdict::Missing);
        assert!(!passed(&rows));
    }

    #[test]
    fn one_dropped_frame_or_missed_keystroke_fails() {
        let mut now = full(1.);
        now.metrics.insert("scroll_frames_over_budget".into(), 1.);
        now.metrics.insert("keystroke_missed".into(), 1.);
        let rows = compare(None, &now, Budgets::Gate);
        assert_eq!(
            verdict(&rows, "scroll_frames_over_budget"),
            Verdict::OverBudget
        );
        assert_eq!(verdict(&rows, "keystroke_missed"), Verdict::OverBudget);
    }

    #[test]
    fn on_a_machine_that_is_not_the_reference_only_regressions_fail() {
        // The CI VM: main and the PR are both over budget by the same amount.
        let rows = compare(Some(&full(3.)), &full(3.), Budgets::Show);
        assert_eq!(verdict(&rows, "cold_start_ms"), Verdict::OverBudgetShown);
        assert!(passed(&rows), "{rows:?}");
        // The PR is slower than main: a regression, whatever the budgets say.
        let rows = compare(Some(&full(3.)), &full(3.3), Budgets::Show);
        assert_eq!(verdict(&rows, "cold_start_ms"), Verdict::Regressed);
        assert_eq!(verdict(&rows, "keystroke_p50_ms"), Verdict::Regressed);
        assert!(!passed(&rows));
        // A broken session still fails.
        let mut now = full(1.);
        now.metrics.remove("scroll_p99_ms");
        assert!(!passed(&compare(Some(&full(1.)), &now, Budgets::Show)));
        let table = markdown(&rows, Some("macos-aarch64"), "macos-aarch64", Budgets::Show);
        assert!(table.contains("not gated"));
    }

    #[test]
    fn a_launch_regression_must_repeat_in_adjacent_pairs() {
        let name = "open_to_highlight_ms";
        let with = |samples: Vec<f64>| {
            let mut result = report(&[(name, median(&samples).unwrap())]);
            result.samples.insert(name.to_string(), samples);
            result.paired_launches = true;
            result
        };
        let base = with(vec![580.; 15]);
        let noisy = with([vec![680.; 8], vec![570.; 7]].concat());
        let slower = with([vec![630.; 12], vec![570.; 3]].concat());
        assert_eq!(
            verdict(&compare(Some(&base), &noisy, Budgets::Show), name),
            Verdict::OverBudgetShown
        );
        assert_eq!(
            verdict(&compare(Some(&base), &slower, Budgets::Show), name),
            Verdict::Regressed
        );
        assert!(!paired_rise(11, 15));
        assert!(paired_rise(12, 15));
    }

    #[test]
    fn a_count_must_rise_beyond_counting_noise() {
        let with = |frames: f64, sessions: usize| {
            let mut r = full(1.);
            r.metrics.insert("scroll_frames_over_budget".into(), frames);
            r.samples
                .insert("scroll_frames_over_budget".into(), vec![frames; sessions]);
            r
        };
        // The same commit on the CI VM, twice: 13 then 16.33 per session over 3 sessions.
        let rows = compare(Some(&with(13., 3)), &with(16.33, 3), Budgets::Show);
        assert_eq!(
            verdict(&rows, "scroll_frames_over_budget"),
            Verdict::OverBudgetShown
        );
        // The injected 3 ms slowdown: none dropped, then 27 in one session.
        let rows = compare(Some(&with(0., 1)), &with(27., 1), Budgets::Show);
        assert_eq!(
            verdict(&rows, "scroll_frames_over_budget"),
            Verdict::Regressed
        );
        // A clear rise over several sessions fails too.
        let rows = compare(Some(&with(5., 3)), &with(20., 3), Budgets::Show);
        assert_eq!(
            verdict(&rows, "scroll_frames_over_budget"),
            Verdict::Regressed
        );
    }

    #[test]
    fn a_frame_time_must_be_worse_in_every_session() {
        let with = |p50: f64, sessions: &[f64]| {
            let mut r = full(1.);
            r.metrics.insert("scroll_p50_ms".into(), p50);
            r.samples.insert("scroll_p50_ms".into(), sessions.to_vec());
            r
        };
        // The same commit on the CI VM, twice: 4.98 then 5.34 ms pooled, sessions overlapping.
        let rows = compare(
            Some(&with(4.98, &[4.6, 5.0, 5.4])),
            &with(5.34, &[5.0, 5.3, 5.7]),
            Budgets::Show,
        );
        assert_eq!(verdict(&rows, "scroll_p50_ms"), Verdict::Pass);
        // The injected 3 ms slowdown: every session far worse.
        let rows = compare(
            Some(&with(4.83, &[4.7, 4.8, 5.0])),
            &with(30.1, &[29.5, 30.1, 31.0]),
            Budgets::Show,
        );
        assert_eq!(verdict(&rows, "scroll_p50_ms"), Verdict::Regressed);
        // Without per-session samples the 5% and the floor decide alone.
        let rows = compare(Some(&full(1.)), &full(1.5), Budgets::Show);
        assert_eq!(verdict(&rows, "scroll_p50_ms"), Verdict::Regressed);
    }

    #[test]
    fn percentiles_use_the_nearest_rank() {
        let samples: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&samples, 0.99), Some(99.));
        assert_eq!(percentile(&samples, 1.), Some(100.));
        assert_eq!(percentile(&samples, 0.), Some(1.));
        assert_eq!(median(&[3., 1., 2.]), Some(2.));
        assert_eq!(median(&[]), None);
    }

    #[test]
    fn reports_round_trip_through_json() {
        let mut before = full(1.);
        before.samples.insert("keystroke_ms".into(), vec![1., 2.]);
        let json = serde_json::to_string(&before).expect("a report serializes");
        let after: Report = serde_json::from_str(&json).expect("and parses back");
        assert_eq!(before, after);
        let bare: Report =
            serde_json::from_str(r#"{"host":"x","metrics":{}}"#).expect("samples are optional");
        assert!(bare.samples.is_empty());
    }

    #[test]
    fn the_summary_names_every_failure() {
        let rows = compare(Some(&full(1.)), &full(2.), Budgets::Gate);
        let table = markdown(&rows, Some("macos-aarch64"), "macos-aarch64", Budgets::Gate);
        assert!(table.contains(
            "| cold_start_ms | 300.00ms | 200.00ms | 400.00ms | +100.0% | OVER BUDGET |"
        ));
        assert!(table.contains("REGRESSED"));
        assert!(table.starts_with("Perf on macos-aarch64; baseline: main, macos-aarch64."));
    }
}
