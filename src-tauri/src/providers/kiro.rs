//! Kiro monthly credits from the signed-in `kiro-cli`
//! (`kiro-cli chat --no-interactive "/usage" --v2`). The CLI owns the login.

use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};

use super::{
    failed, find_program, ok, run_cli, strip_ansi, CollectContext, FetchError, Plan,
    ProviderCollector, ProviderEntry, WindowSpec,
};
use crate::schema::{DataMode, QuotaWindow, WindowId, WindowUnit};

const KEY: &str = "kiro";

pub struct Kiro;

#[derive(Debug, PartialEq)]
struct Report {
    plan: Option<String>,
    percent: Option<f64>,
    used: Option<f64>,
    total: Option<f64>,
    resets: Option<DateTime<Utc>>,
    bonus: Option<(f64, f64)>,
}

fn number_after<'a>(s: &'a str, marker: &str) -> Option<&'a str> {
    let i = s.find(marker)? + marker.len();
    let rest = s[i..].trim_start_matches(['$', ' ']);
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))
        .unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

fn num(s: &str) -> Option<f64> {
    s.replace(',', "").parse().ok()
}

fn title_case(plan: &str) -> String {
    plan.split_whitespace()
        .map(|w| {
            let lower = w.to_ascii_lowercase();
            let mut c = lower.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse(output: &str) -> Report {
    let text = strip_ansi(output);
    let mut plan = None;
    let mut resets = None;
    let mut percent = None;
    let mut used_total = None;
    let mut bonus = None;
    for line in text.lines().map(str::trim) {
        if let Some(i) = line.find("resets on ") {
            let date = line[i + 10..]
                .split(|c: char| c == '|' || c.is_whitespace())
                .next();
            resets = date
                .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
                .and_then(|d| d.and_hms_opt(0, 0, 0))
                .map(|d| d.and_utc());
            if line.starts_with("Estimated Usage") {
                plan = line.rsplit('|').next().map(|p| p.trim().to_string());
            }
        } else if let Some(rest) = line.strip_prefix("Plan:") {
            plan = Some(rest.split('|').next().unwrap_or(rest).trim().to_string());
        }
        if line.contains('█') {
            percent = line
                .trim_end_matches('%')
                .rsplit(|c: char| !c.is_ascii_digit() && c != '.')
                .next()
                .and_then(num);
        }
        if let Some(i) = line.find(" covered in plan") {
            // "(12.50 of 50 covered in plan)"
            let inner = line[..i].rsplit('(').next().unwrap_or("");
            if let Some((u, t)) = inner.split_once(" of ") {
                used_total = num(u.trim()).zip(num(t.trim()));
            }
        }
        if let Some(b) = number_after(line, "Bonus credits:") {
            let total = line.split('/').nth(1).and_then(|t| number_after(t, ""));
            bonus = num(b).zip(total.and_then(num));
        }
    }
    Report {
        plan: plan.filter(|p| !p.is_empty()).map(|p| title_case(&p)),
        percent,
        used: used_total.map(|u| u.0),
        total: used_total.map(|u| u.1),
        resets,
        bonus,
    }
}

fn windows(r: &Report, now: DateTime<Utc>) -> Vec<QuotaWindow> {
    let mut w = Vec::new();
    match (r.used, r.total) {
        (Some(u), Some(t)) if t > 0.0 => w.push(
            WindowSpec::amount(
                WindowId::Monthly,
                "Monthly credits",
                None,
                u,
                t,
                WindowUnit::Credits,
                r.resets,
            )
            .build(now),
        ),
        _ => {
            if let Some(p) = r.percent {
                w.push(
                    WindowSpec::percent(WindowId::Monthly, "Monthly credits", None, p, r.resets)
                        .build(now),
                );
            }
        }
    }
    if let Some((u, t)) = r.bonus.filter(|b| b.1 > 0.0) {
        w.push(
            WindowSpec::amount(
                WindowId::Credits,
                "Bonus credits",
                None,
                u,
                t,
                WindowUnit::Credits,
                None,
            )
            .build(now),
        );
    }
    w
}

#[async_trait]
impl ProviderCollector for Kiro {
    fn key(&self) -> &'static str {
        KEY
    }

    async fn collect(&self, ctx: &CollectContext<'_>) -> Vec<ProviderEntry> {
        let Some(cli) = find_program("kiro-cli") else {
            return vec![];
        };
        let out = run_cli(
            &cli.to_string_lossy(),
            &["chat", "--no-interactive", "/usage", "--v2"],
            Duration::from_secs(25),
        )
        .await;
        let report = out.as_deref().map(parse);
        let plan_name = report
            .as_ref()
            .and_then(|r| r.plan.clone())
            .unwrap_or_else(|| "Kiro".into());
        let plan = Plan::subscription(&plan_name, None);
        match report.map(|r| windows(&r, ctx.now)) {
            Some(w) if !w.is_empty() => vec![ok(KEY, plan, DataMode::LiveCli, ctx.now, w)],
            _ => vec![failed(
                KEY,
                plan,
                DataMode::LiveCli,
                ctx.now,
                &FetchError::Auth("Kiro CLI didn't report usage. Run `kiro-cli login`".into()),
            )],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_v2_usage_report() {
        let out = "\u{1b}[1mEstimated Usage | resets on 2026-06-01 | KIRO FREE\u{1b}[0m\nCredits (12.50 of 50 covered in plan)\n████████████████████ 25%\nBonus credits: 3.5/100 credits used, expires in 12 days\n";
        let r = parse(out);
        assert_eq!(r.plan.as_deref(), Some("Kiro Free"));
        assert_eq!(r.used, Some(12.5));
        assert_eq!(r.total, Some(50.0));
        assert_eq!(r.percent, Some(25.0));
        assert_eq!(r.bonus, Some((3.5, 100.0)));
        assert_eq!(r.resets.unwrap().to_rfc3339(), "2026-06-01T00:00:00+00:00");
        let w = windows(&r, Utc::now());
        assert_eq!(w.len(), 2);
        assert_eq!(w[0].used_percent, 25.0);

        let newer = parse("Plan: KIRO PRO+ | 1 usage breakdowns\n██████ 61%\n");
        assert_eq!(newer.plan.as_deref(), Some("Kiro Pro+"));
        assert_eq!(windows(&newer, Utc::now())[0].used_percent, 61.0);
        assert!(windows(&parse("nothing useful"), Utc::now()).is_empty());
    }
}
