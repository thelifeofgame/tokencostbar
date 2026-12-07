//! "Will I run out before the reset?" from recorded quota samples: the recent
//! burn rate (last hour) beats the whole-window average when it is available.

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::schema::QuotaWindow;
use crate::store::QuotaSample;

const RECENT_SECS: i64 = 3600;
const MIN_SPAN_SECS: i64 = 600;

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Verdict {
    /// Projected to end the window with plenty left.
    Comfortable,
    /// Projected to land close to the limit.
    Tight,
    /// Projected to hit 100% before the reset.
    RunsOut,
    Unknown,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Forecast {
    pub entry_id: String,
    pub label: String,
    /// Percentage points per hour.
    pub burn_per_hour: Option<f64>,
    pub projected_at_reset: Option<f64>,
    pub runs_out_at: Option<String>,
    pub verdict: Verdict,
    /// Whether the rate came from recent samples (true) or the window average.
    pub recent: bool,
}

/// Samples must belong to the same window cycle (same reset time) to compare.
pub fn forecast(
    entry_id: &str,
    w: &QuotaWindow,
    samples: &[QuotaSample],
    now: DateTime<Utc>,
) -> Forecast {
    let resets_at = w
        .resets_at
        .as_deref()
        .and_then(crate::providers::parse_time);
    let unknown = Forecast {
        entry_id: entry_id.into(),
        label: w.label.clone(),
        burn_per_hour: None,
        projected_at_reset: None,
        runs_out_at: None,
        verdict: Verdict::Unknown,
        recent: false,
    };
    let Some(resets_at) = resets_at.filter(|r| *r > now) else {
        return unknown;
    };
    let hours_left = (resets_at - now).num_seconds() as f64 / 3600.0;
    let used = w.used_percent;
    let resets_ts = resets_at.timestamp();

    let cycle: Vec<&QuotaSample> = samples
        .iter()
        .filter(|s| s.resets_at.is_some_and(|r| (r - resets_ts).abs() <= 120))
        .collect();
    let now_ts = now.timestamp();
    let recent_rate = cycle
        .iter()
        .filter(|s| now_ts - s.ts <= RECENT_SECS)
        .min_by_key(|s| s.ts)
        .filter(|first| now_ts - first.ts >= MIN_SPAN_SECS)
        .map(|first| (used - first.used_percent) / ((now_ts - first.ts) as f64 / 3600.0));
    let average_rate = w.duration_seconds.and_then(|d| {
        let elapsed_h = (d as f64 / 3600.0) - hours_left;
        (elapsed_h > (d as f64 / 3600.0) * 0.05).then(|| used / elapsed_h)
    });
    // A recent rate of zero (idle lately) is still the best guess for the next hours.
    let (rate, recent) = match recent_rate {
        Some(r) => (Some(r.max(0.0)), true),
        None => (average_rate, false),
    };
    let Some(rate) = rate else {
        return unknown;
    };
    let projected = (used + rate * hours_left).min(999.0);
    let runs_out_at = (rate > 0.0 && projected >= 100.0)
        .then(|| now + chrono::Duration::seconds(((100.0 - used).max(0.0) / rate * 3600.0) as i64));
    let verdict = if used >= 100.0 || projected >= 100.0 {
        Verdict::RunsOut
    } else if projected >= 85.0 {
        Verdict::Tight
    } else {
        Verdict::Comfortable
    };
    Forecast {
        entry_id: entry_id.into(),
        label: w.label.clone(),
        burn_per_hour: Some((rate * 100.0).round() / 100.0),
        projected_at_reset: Some((projected * 10.0).round() / 10.0),
        runs_out_at: runs_out_at.map(crate::providers::iso),
        verdict,
        recent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::WindowSpec;
    use crate::schema::WindowId;
    use chrono::Duration;

    fn sample(ts: i64, used: f64, resets: i64) -> QuotaSample {
        QuotaSample {
            provider: "openai".into(),
            account: "".into(),
            window_id: "session_5h".into(),
            ts,
            used_percent: used,
            resets_at: Some(resets),
        }
    }

    #[test]
    fn recent_burn_projects_exhaustion() {
        let now = Utc::now();
        let resets = now + Duration::hours(3);
        let w = WindowSpec::percent(
            WindowId::Session5h,
            "5-hour",
            Some(18_000),
            50.0,
            Some(resets),
        )
        .build(now);
        // +20 points in the last 30 minutes = 40 points/hour.
        let s = vec![sample(now.timestamp() - 1800, 30.0, resets.timestamp())];
        let f = forecast("openai", &w, &s, now);
        assert!(f.recent);
        assert_eq!(f.burn_per_hour, Some(40.0));
        assert_eq!(f.verdict, Verdict::RunsOut);
        let out = crate::providers::parse_time(f.runs_out_at.as_deref().unwrap()).unwrap();
        assert!((out - (now + Duration::minutes(75))).num_seconds().abs() < 5);
    }

    #[test]
    fn falls_back_to_window_average_and_ignores_other_cycles() {
        let now = Utc::now();
        let resets = now + Duration::hours(4);
        // 1 of 5 hours elapsed, 10% used: average 10 points/hour, projects 50%.
        let w = WindowSpec::percent(
            WindowId::Session5h,
            "5-hour",
            Some(18_000),
            10.0,
            Some(resets),
        )
        .build(now);
        let old_cycle = vec![sample(
            now.timestamp() - 1200,
            90.0,
            resets.timestamp() - 18_000,
        )];
        let f = forecast("openai", &w, &old_cycle, now);
        assert!(!f.recent);
        assert_eq!(f.projected_at_reset, Some(50.0));
        assert_eq!(f.verdict, Verdict::Comfortable);
        assert!(f.runs_out_at.is_none());
    }

    #[test]
    fn unknown_without_reset_or_history() {
        let now = Utc::now();
        let w = WindowSpec::percent(WindowId::Monthly, "Credits", None, 10.0, None).build(now);
        assert_eq!(forecast("x", &w, &[], now).verdict, Verdict::Unknown);
    }
}
