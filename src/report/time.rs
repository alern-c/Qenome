use std::fmt::Write as _;

use crate::compare::timing::Evidence;

pub fn write_evidence(out: &mut String, evidence: &Evidence) {
    let median_diff = if evidence.median_difference_ns == 0.0 {
        0.0
    } else {
        evidence.median_difference_ns
    };
    let _ = writeln!(
        out,
        "time-effect: {} (reference only)\ntime-median-difference-ns: {} (variant - baseline, paired rounds)\ntime-noise-band-ns: {} (baseline A/A absolute difference p95; {} pairs; empirical)",
        evidence.effect.as_str(),
        median_diff,
        evidence.noise_band.threshold_ns,
        evidence.noise_band.pairs,
    );
    if let Some(ci) = evidence.confidence_interval {
        let lower = if ci.lower_ns == 0.0 { 0.0 } else { ci.lower_ns };
        let upper = if ci.upper_ns == 0.0 { 0.0 } else { ci.upper_ns };
        let _ = writeln!(
            out,
            "time-confidence-interval-ns: [{}, {}] (paired median difference; nominal 95%, binomial coverage {:.6}; assumes independent identically distributed rounds)",
            lower, upper, ci.coverage,
        );
    } else {
        let _ = writeln!(
            out,
            "time-confidence-interval-ns: unavailable ({})",
            evidence.unavailable_reason.unwrap_or("unavailable")
        );
    }
}
