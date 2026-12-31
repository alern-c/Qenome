use std::io::Write;
use std::time::Instant;

use crate::compare::pair::{Cancellation, QuerySession, report_step_failure};
use crate::compare::verdict::Side;
use crate::contract::ExitCode;
use crate::engine::db::StepControl;

pub const DEFAULT_PROGRESS_INTERVAL_NS: u64 = 1_000_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Timing {
    pub baseline: Vec<u64>,
    pub variant: Vec<u64>,
    pub aa_first: Vec<u64>,
    pub aa_second: Vec<u64>,
}

impl Timing {
    pub fn summary(&self) -> TimeSummary {
        let faster = self
            .baseline
            .iter()
            .zip(self.variant.iter())
            .filter(|(baseline, variant)| variant < baseline)
            .count();
        let evidence = timing_evidence(
            &self.baseline,
            &self.variant,
            &self.aa_first,
            &self.aa_second,
        );
        let mut baseline_sorted = self.baseline.clone();
        let mut variant_sorted = self.variant.clone();
        TimeSummary {
            evidence,
            baseline: summarize(&mut baseline_sorted),
            variant: summarize(&mut variant_sorted),
            rounds: self.baseline.len(),
            variant_faster_rounds: faster,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimingOptions {
    pub runs: u32,
    pub timeout_ms: u64,
    pub progress_interval_ns: u64,
}

impl Default for TimingOptions {
    fn default() -> Self {
        Self {
            runs: 0,
            timeout_ms: 0,
            progress_interval_ns: DEFAULT_PROGRESS_INTERVAL_NS,
        }
    }
}

pub fn time_runs(
    baseline: &mut QuerySession,
    variant: &mut QuerySession,
    options: TimingOptions,
    control: &mut StepControl<'_>,
    cancel: Cancellation<'_>,
    stderr: &mut dyn Write,
) -> Result<Timing, ExitCode> {
    let runs = options.runs as usize;
    let mut timing = Timing {
        baseline: vec![0; runs],
        variant: vec![0; runs],
        aa_first: vec![0; runs],
        aa_second: vec![0; runs],
    };
    let mut last_progress = Instant::now();
    let mut progress_works = true;

    for round in 0..runs {
        let order = if round.is_multiple_of(2) {
            [Side::Baseline, Side::Variant]
        } else {
            [Side::Variant, Side::Baseline]
        };
        for slot in 0..4 {
            let side = if slot < 2 {
                Side::Baseline
            } else {
                order[slot - 2]
            };
            if cancel.is_pending() {
                return Err(cancel.report_interrupted(stderr));
            }
            let session = match side {
                Side::Baseline => &mut *baseline,
                Side::Variant => &mut *variant,
            };
            session.reset();
            let start = Instant::now();
            if let Err(err) = session.step(control) {
                return Err(report_step_failure(
                    err,
                    session,
                    options.timeout_ms,
                    side,
                    Some(round + 1),
                    cancel,
                    stderr,
                ));
            }
            let elapsed = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
            if slot == 0 {
                timing.aa_first[round] = elapsed;
            } else if slot == 1 {
                timing.aa_second[round] = elapsed;
            } else if side == Side::Baseline {
                timing.baseline[round] = elapsed;
            } else {
                timing.variant[round] = elapsed;
            }
        }
        let now = Instant::now();
        if progress_works
            && now.saturating_duration_since(last_progress).as_nanos()
                >= u128::from(options.progress_interval_ns)
        {
            last_progress = now;
            if writeln!(stderr, "progress: timed round {} of {runs} done", round + 1).is_err()
                || stderr.flush().is_err()
            {
                progress_works = false;
            }
        }
    }
    Ok(timing)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    pub median: u64,
    pub p25: u64,
    pub p75: u64,
    pub min: u64,
    pub max: u64,
}

pub fn summarize(samples: &mut [u64]) -> Stats {
    assert!(!samples.is_empty());
    samples.sort_unstable();
    Stats {
        median: quantile(samples, 0.5),
        p25: quantile(samples, 0.25),
        p75: quantile(samples, 0.75),
        min: samples[0],
        max: samples[samples.len() - 1],
    }
}

pub fn quantile(sorted: &[u64], q: f64) -> u64 {
    let position = q * ((sorted.len() - 1) as f64);
    let low = position.floor() as usize;
    let high = (low + 1).min(sorted.len() - 1);
    let low_value = sorted[low] as f64;
    let high_value = sorted[high] as f64;
    (low_value + (high_value - low_value) * (position - position.floor())).round() as u64
}

#[derive(Debug, Clone, PartialEq)]
pub struct TimeSummary {
    pub baseline: Stats,
    pub variant: Stats,
    pub rounds: usize,
    pub variant_faster_rounds: usize,
    pub evidence: Evidence,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConfidenceInterval {
    pub method: &'static str,
    pub level: f64,
    pub coverage: f64,
    pub lower_ns: f64,
    pub upper_ns: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoiseBand {
    pub method: &'static str,
    pub pairs: usize,
    pub threshold_ns: u64,
}

impl Default for NoiseBand {
    fn default() -> Self {
        Self {
            method: "baseline-aa-absolute-difference-p95",
            pairs: 0,
            threshold_ns: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeEffect {
    Faster,
    Slower,
    NoDifference,
    InsufficientSamples,
}

impl TimeEffect {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Faster => "faster",
            Self::Slower => "slower",
            Self::NoDifference => "no-difference",
            Self::InsufficientSamples => "insufficient-samples",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Evidence {
    pub noise_band: NoiseBand,
    pub confidence_interval: Option<ConfidenceInterval>,
    pub median_difference_ns: f64,
    pub effect: TimeEffect,
    pub unavailable_reason: Option<&'static str>,
}

impl Default for Evidence {
    fn default() -> Self {
        Self {
            noise_band: NoiseBand::default(),
            confidence_interval: None,
            median_difference_ns: 0.0,
            effect: TimeEffect::InsufficientSamples,
            unavailable_reason: Some("too-few-rounds"),
        }
    }
}

pub fn timing_evidence(
    baseline: &[u64],
    variant: &[u64],
    aa_first: &[u64],
    aa_second: &[u64],
) -> Evidence {
    assert!(!baseline.is_empty() && baseline.len() <= 1000);
    assert_eq!(baseline.len(), variant.len());
    assert_eq!(baseline.len(), aa_first.len());
    assert_eq!(baseline.len(), aa_second.len());

    let n = baseline.len();
    let mut differences: Vec<f64> = baseline
        .iter()
        .zip(variant.iter())
        .map(|(&b, &v)| (i128::from(v) - i128::from(b)) as f64)
        .collect();
    let mut noise: Vec<u64> = aa_first
        .iter()
        .zip(aa_second.iter())
        .map(|(&first, &second)| first.abs_diff(second))
        .collect();

    differences.sort_by(f64::total_cmp);
    noise.sort_unstable();

    let median = if n.is_multiple_of(2) {
        (differences[n / 2 - 1] + differences[n / 2]) / 2.0
    } else {
        differences[n / 2]
    };

    let mut evidence = Evidence {
        noise_band: NoiseBand {
            method: "baseline-aa-absolute-difference-p95",
            pairs: n,
            threshold_ns: noise[(95 * n).div_ceil(100) - 1],
        },
        median_difference_ns: median,
        confidence_interval: median_interval(&differences),
        effect: TimeEffect::InsufficientSamples,
        unavailable_reason: if n < 6 { Some("too-few-rounds") } else { None },
    };

    for i in 0..n {
        if baseline[i] == 0 || variant[i] == 0 || aa_first[i] == 0 || aa_second[i] == 0 {
            evidence.confidence_interval = None;
            evidence.unavailable_reason = Some("zero-duration");
            break;
        }
    }
    if evidence.unavailable_reason.is_none() && differences[0] == differences[n - 1] {
        evidence.confidence_interval = None;
        evidence.unavailable_reason = Some("no-observed-variation");
    }
    if let Some(interval) = evidence.confidence_interval {
        let threshold = evidence.noise_band.threshold_ns as f64;
        evidence.effect = if median.abs() <= threshold
            || (interval.lower_ns <= 0.0 && interval.upper_ns >= 0.0)
        {
            TimeEffect::NoDifference
        } else if interval.upper_ns < 0.0 {
            TimeEffect::Faster
        } else {
            TimeEffect::Slower
        };
    }
    evidence
}

pub fn median_interval(sorted: &[f64]) -> Option<ConfidenceInterval> {
    let n = sorted.len();
    if n < 6 {
        return None;
    }
    let mut probability = 0.5_f64.powi(n as i32);
    let mut tail = 0.0_f64;
    let mut selected: Option<usize> = None;
    let mut coverage = 0.0_f64;
    for k in 0..(n / 2) {
        let next = tail + probability;
        if next > 0.025 {
            break;
        }
        tail = next;
        selected = Some(k);
        coverage = 1.0 - 2.0 * tail;
        probability *= (n - k) as f64 / (k + 1) as f64;
    }
    let k = selected?;
    Some(ConfidenceInterval {
        method: "paired-sign-median",
        level: 0.95,
        coverage,
        lower_ns: sorted[k],
        upper_ns: sorted[n - k - 1],
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use crate::compare::pair::{Cancellation, QuerySession};
    use crate::compare::verdict::Side;
    use crate::contract::ExitCode;
    use crate::engine::db::{BindArg, BindValue, StepControl, create_test_database};
    use crate::sqlite::test_lock;

    use super::{
        Stats, TimeEffect, TimingOptions, median_interval, summarize, time_runs, timing_evidence,
    };

    const FIXTURE_SCHEMA: &str = "CREATE TABLE t(a INTEGER, b TEXT); INSERT INTO t VALUES (1, 'x'), (2, 'y'); CREATE INDEX idx_b ON t(b);";

    fn unique_db_path(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        std::env::temp_dir().join(format!("qenome-rust-timing-{pid}-{id}-{label}.db"))
    }

    fn run_time_fixture(
        db_path: &std::path::Path,
        select_sql: &str,
        timeout_ms: u64,
        binds: &[BindArg],
        expected_first: Option<i64>,
        cancel: Cancellation<'_>,
        stderr: &mut Vec<u8>,
    ) -> Result<(), ExitCode> {
        let mut cleanup_failed = false;
        let mut baseline = QuerySession::new();
        let mut variant = QuerySession::new();

        let result = (|| {
            baseline.open(db_path, select_sql, binds, Side::Baseline, "", stderr)?;
            variant.open(db_path, select_sql, binds, Side::Variant, "", stderr)?;
            let mut control = StepControl::new(timeout_ms, cancel.flag);
            let timing = time_runs(
                &mut baseline,
                &mut variant,
                TimingOptions {
                    runs: 2,
                    timeout_ms,
                    progress_interval_ns: 0,
                },
                &mut control,
                cancel,
                stderr,
            )?;
            for (&b, &v) in timing.baseline.iter().zip(timing.variant.iter()) {
                assert!(b > 0 && v > 0);
            }
            if let Some(expected) = expected_first {
                assert_eq!(baseline.first_row_int64().unwrap(), Some(expected));
                assert_eq!(variant.first_row_int64().unwrap(), Some(expected));
            }
            Ok(())
        })();

        variant.close(Side::Variant, stderr, &mut cleanup_failed);
        baseline.close(Side::Baseline, stderr, &mut cleanup_failed);
        assert!(!cleanup_failed);
        result
    }

    #[test]
    fn summarize_gives_median_and_quartiles_for_odd_even_and_single() {
        let mut odd = [50, 10, 40, 20, 30];
        assert_eq!(
            summarize(&mut odd),
            Stats {
                median: 30,
                p25: 20,
                p75: 40,
                min: 10,
                max: 50,
            }
        );
        let mut even = [40, 10, 30, 20];
        assert_eq!(
            summarize(&mut even),
            Stats {
                median: 25,
                p25: 18,
                p75: 33,
                min: 10,
                max: 40,
            }
        );
        let mut one = [7];
        assert_eq!(
            summarize(&mut one),
            Stats {
                median: 7,
                p25: 7,
                p75: 7,
                min: 7,
                max: 7,
            }
        );
    }

    #[test]
    fn median_interval_needs_six_observations_and_reports_conservative_coverage() {
        assert!(median_interval(&[1.0, 2.0, 3.0, 4.0, 5.0]).is_none());
        let ci = median_interval(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]).unwrap();
        assert_eq!(ci.lower_ns, 1.0);
        assert_eq!(ci.upper_ns, 6.0);
        assert_eq!(ci.coverage, 0.96875);
        assert_eq!(ci.level, 0.95);
        assert_eq!(ci.method, "paired-sign-median");

        let values: Vec<f64> = (0..1000).map(|i| i as f64).collect();
        let large = median_interval(&values).unwrap();
        assert!(large.coverage >= 0.95 && large.coverage < 0.96);
        assert!(large.lower_ns < 500.0 && large.upper_ns > 500.0);
    }

    #[test]
    fn timing_evidence_uses_paired_differences_and_measured_aa_noise() {
        let b = [100, 200, 300, 400, 500, 600];
        let v = [70, 160, 250, 340, 430, 520];
        let aa = [100, 100, 100, 100, 100, 100];
        let quiet = [101, 101, 101, 101, 101, 101];
        let noisy = [200, 200, 200, 200, 200, 200];

        let faster = timing_evidence(&b, &v, &aa, &quiet);
        assert_eq!(faster.effect, TimeEffect::Faster);
        assert_eq!(faster.median_difference_ns, -55.0);
        assert_eq!(faster.noise_band.threshold_ns, 1);
        assert_eq!(
            timing_evidence(&v, &b, &aa, &quiet).effect,
            TimeEffect::Slower
        );
        assert_eq!(
            timing_evidence(&b, &v, &aa, &noisy).effect,
            TimeEffect::NoDifference
        );
        assert_eq!(b, [100, 200, 300, 400, 500, 600]);

        let crossed = [99, 202, 297, 404, 495, 606];
        assert_eq!(
            timing_evidence(&b, &crossed, &aa, &quiet).effect,
            TimeEffect::NoDifference
        );
    }

    #[test]
    fn timing_evidence_handles_too_few_samples_zero_duration_and_ties() {
        let short = timing_evidence(&[10], &[5], &[10], &[11]);
        assert!(short.confidence_interval.is_none());
        assert_eq!(short.unavailable_reason, Some("too-few-rounds"));

        let b = [10, 20, 30, 40, 50, 60];
        let v = [5, 15, 25, 35, 45, 55];
        let tied = timing_evidence(&b, &v, &b, &b);
        assert!(tied.confidence_interval.is_none());
        assert_eq!(tied.unavailable_reason, Some("no-observed-variation"));

        let zero = timing_evidence(&b, &[0, 1, 2, 3, 4, 5], &b, &b);
        assert!(zero.confidence_interval.is_none());
        assert_eq!(zero.unavailable_reason, Some("zero-duration"));
        assert_eq!(zero.effect, TimeEffect::InsufficientSamples);
    }

    #[test]
    fn paired_median_and_aa_nearest_rank_match_zig() {
        let evidence = timing_evidence(
            &[10, 20, 30, 40, 50, 60],
            &[100, 1, 2, 3, 4, 5],
            &[10, 10, 10, 10, 10, 10],
            &[11, 11, 11, 11, 11, 11],
        );
        assert_eq!(evidence.median_difference_ns, -32.5);

        let baseline = [100u64; 20];
        let mut variant = [0u64; 20];
        for (i, value) in variant.iter_mut().enumerate() {
            *value = 100 + i as u64;
        }
        let ranked = timing_evidence(&baseline, &variant, &baseline, &variant);
        assert_eq!(ranked.noise_band.threshold_ns, 18);

        let timing = super::Timing {
            baseline: vec![100, 200, 300, 400, 500, 600],
            variant: vec![70, 160, 250, 340, 430, 520],
            aa_first: vec![100; 6],
            aa_second: vec![101; 6],
        };
        let summary = timing.summary();
        assert_eq!(summary.rounds, 6);
        assert_eq!(summary.variant_faster_rounds, 6);
        assert_eq!(summary.evidence.effect, TimeEffect::Faster);
        assert_eq!(summary.baseline.min, 100);
        assert_eq!(summary.baseline.max, 600);
        assert_eq!(timing.baseline, vec![100, 200, 300, 400, 500, 600]);
    }

    #[test]
    fn timed_runs_keep_binds_respect_signals_and_timeout() {
        let _guard = test_lock();
        let db_path = unique_db_path("runs");
        create_test_database(&db_path, FIXTURE_SCHEMA).unwrap();

        let cancel_flag = AtomicBool::new(false);
        let cancel = Cancellation::new(&cancel_flag, None);
        let mut stderr = Vec::new();
        let binds = [BindArg {
            number: 1,
            value: BindValue::Int(2),
        }];
        assert!(
            run_time_fixture(
                &db_path,
                "SELECT count(*) FROM t WHERE a = ?1",
                0,
                &binds,
                Some(1),
                cancel,
                &mut stderr,
            )
            .is_ok()
        );
        assert_eq!(
            String::from_utf8(stderr).unwrap(),
            "progress: timed round 1 of 2 done\nprogress: timed round 2 of 2 done\n"
        );

        let sig_flag = AtomicBool::new(true);
        let sig_cancel = Cancellation::new(&sig_flag, None);
        let mut sig_err = Vec::new();
        assert_eq!(
            run_time_fixture(
                &db_path,
                "SELECT count(*) FROM t",
                0,
                &[],
                None,
                sig_cancel,
                &mut sig_err,
            ),
            Err(ExitCode::Interrupted)
        );
        assert_eq!(
            String::from_utf8(sig_err).unwrap(),
            "error: interrupted by SIGINT\n"
        );

        let mut timeout_err = Vec::new();
        let slow_sql = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c WHERE x < 20000000) SELECT count(*) FROM c";
        assert_eq!(
            run_time_fixture(&db_path, slow_sql, 1, &[], None, cancel, &mut timeout_err,),
            Err(ExitCode::Timeout)
        );
        assert_eq!(
            String::from_utf8(timeout_err).unwrap(),
            "error: --select exceeded the time limit of 1 ms on the baseline (timed run 1); raise --timeout-ms, or use --timeout-ms 0 to wait for the SELECT, or use --runs 0 to skip the timing\n"
        );

        let _ = std::fs::remove_file(&db_path);
    }
}
