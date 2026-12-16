//! Evidence for the existing idle CPU metric. The gate still uses the configured interval.

use std::io;

use serde::{Deserialize, Deserializer, Serialize};

use crate::Report;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Candidate,
    Baseline,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub role: Role,
    /// Revision actually built, including the merge commit for a pull request.
    pub revision: String,
    /// Workflow run that supplied this binary.
    pub run_id: u64,
    pub process_cpu_seconds: f64,
    pub sample_seconds: f64,
    /// Wall time including the final process query. For diagnosis only.
    pub elapsed_seconds: f64,
    #[serde(default, deserialize_with = "focus_flag")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_at_start: Option<bool>,
    #[serde(default, deserialize_with = "focus_flag")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_throughout: Option<bool>,
}

// Only an omitted field can represent unknown focus on a legacy baseline.
fn focus_flag<'de, D: Deserializer<'de>>(input: D) -> Result<Option<bool>, D::Error> {
    bool::deserialize(input).map(Some)
}

impl Report {
    pub fn check_idle(&self, expected: Role) -> io::Result<()> {
        let invalid = || io::Error::other(format!("missing or invalid {expected:?} idle sample"));
        let sample = self.idle.as_ref().ok_or_else(invalid)?;
        let percent = self.metrics.get("idle_cpu_percent").ok_or_else(invalid)?;
        let computed = sample.process_cpu_seconds / sample.sample_seconds * 100.;
        let focus = (sample.active_at_start, sample.active_throughout);
        let valid_focus = match focus {
            (None, None) => expected == Role::Baseline,
            (Some(start), Some(throughout)) => start || !throughout,
            _ => false,
        };
        if !valid_focus
            || sample.role != expected
            || sample.revision.len() != 40
            || !sample.revision.bytes().all(|b| b.is_ascii_hexdigit())
            || sample.run_id == 0
            || !sample.process_cpu_seconds.is_finite()
            || sample.process_cpu_seconds < 0.
            || !sample.sample_seconds.is_finite()
            || sample.sample_seconds < 1.
            || !sample.elapsed_seconds.is_finite()
            || sample.elapsed_seconds < sample.sample_seconds
            || !percent.is_finite()
            || *percent < 0.
            || (computed - percent).abs() > 1e-9
        {
            return Err(invalid());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Budgets, METRICS, Verdict, compare, passed};

    fn measured(role: Role, rev: &str, run_id: u64, cpu: f64) -> Report {
        let mut report = Report::new();
        for metric in METRICS {
            report.metrics.insert(metric.name.into(), 0.);
        }
        report
            .metrics
            .insert("idle_cpu_percent".into(), cpu / 30. * 100.);
        report.idle = Some(Sample {
            role,
            revision: rev.repeat(40),
            run_id,
            process_cpu_seconds: cpu,
            sample_seconds: 30.,
            elapsed_seconds: 30.01,
            active_at_start: Some(true),
            active_throughout: Some(true),
        });
        let json = serde_json::to_string(&report).unwrap();
        serde_json::from_str(&json).unwrap()
    }

    #[test]
    fn paired_samples_keep_their_own_binary_and_idle_regressions_still_fail() {
        let base = measured(Role::Baseline, "a", 101, 0.02);
        let now = measured(Role::Candidate, "b", 102, 0.10);
        base.check_idle(Role::Baseline).unwrap();
        now.check_idle(Role::Candidate).unwrap();
        assert!(base.check_idle(Role::Candidate).is_err());
        assert!(now.check_idle(Role::Baseline).is_err());
        let control = base.idle.as_ref().unwrap();
        let candidate = now.idle.as_ref().unwrap();
        assert_eq!(control.revision, "a".repeat(40));
        assert_eq!(control.run_id, 101);
        assert_eq!(candidate.revision, "b".repeat(40));
        assert_eq!(candidate.run_id, 102);
        assert_eq!(candidate.elapsed_seconds, 30.01);
        assert!(passed(&compare(Some(&base), &base, Budgets::Show)));
        let rows = compare(Some(&base), &now, Budgets::Show);
        let idle = rows.iter().find(|r| r.metric.name == "idle_cpu_percent");
        assert_eq!(idle.unwrap().verdict, Verdict::Regressed);
        assert!(!passed(&rows));
    }

    #[test]
    fn missing_malformed_or_inconsistent_idle_evidence_fails() {
        let valid = measured(Role::Candidate, "b", 102, 0.10);
        let mut report = valid.clone();
        report.idle = None;
        assert!(report.check_idle(Role::Candidate).is_err());
        report = valid.clone();
        report.metrics.remove("idle_cpu_percent");
        assert!(report.check_idle(Role::Candidate).is_err());
        let corruptions: &[fn(&mut Sample)] = &[
            |s| s.revision = "z".repeat(40),
            |s| s.run_id = 0,
            |s| s.process_cpu_seconds = -0.1,
            |s| s.process_cpu_seconds = 0.01,
            |s| s.sample_seconds = 0.,
            |s| s.elapsed_seconds = 29.,
            |s| s.elapsed_seconds = f64::NAN,
        ];
        for corrupt in corruptions {
            let mut report = valid.clone();
            corrupt(report.idle.as_mut().unwrap());
            assert!(report.check_idle(Role::Candidate).is_err());
        }
    }
}
