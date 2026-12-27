//! What Waldo may spend on the person's own Gemini API key, and what he has
//! spent on it this month.
//!
//! This is Waldo's own count, not Google's. It adds up every call as it lands,
//! from Google's list prices, and it holds before the next call goes out. So
//! it is an estimate, and Google's bill is the real one. It knows nothing of
//! what else uses the key. It covers Gemini keys only: Waldo has no price list
//! for the other providers. A run on a Claude Code or Antigravity login is on
//! that plan, and is not counted.
//!
//! One small file, `spend.json`, holds the month, the total, and the two
//! limits: one for the month, and one for a single job.

use crate::{session::FileLock, state};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

/// US dollars, until the person sets their own with `waldo budget 25`. Low on
/// purpose: someone who has just added a key should meet Waldo's limit before
/// they meet a bill.
pub const MONTH_LIMIT: f64 = 10.0;
/// US dollars, until the person sets their own with `waldo budget --job 2`. A
/// job that reaches it asks before it goes on.
pub const JOB_LIMIT: f64 = 1.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Spend {
    /// The month counted, as `2026-12`.
    pub month: String,
    pub usd: f64,
    pub month_limit: f64,
    pub job_limit: f64,
}

pub fn path() -> PathBuf {
    state::dir().join("spend.json")
}

fn this_month() -> String {
    state::now().chars().take(7).collect()
}

fn read(v: &Value, month: String) -> Spend {
    let money = |k: &str, or: f64| v[k].as_f64().filter(|n| n.is_finite() && *n >= 0.0).unwrap_or(or);
    let same = v["month"].as_str() == Some(month.as_str());
    Spend {
        usd: if same { money("usd", 0.0) } else { 0.0 },
        month,
        month_limit: money("month_limit", MONTH_LIMIT),
        job_limit: money("job_limit", JOB_LIMIT),
    }
}

/// This month's total and the limits. A new month starts from nothing.
pub fn load() -> Spend {
    let v = std::fs::read_to_string(path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    read(&v, this_month())
}

fn update(change: impl FnOnce(&mut Spend)) -> Spend {
    let _turn = FileLock::exclusive_timeout(&path().with_extension("lock"), Duration::from_secs(2));
    let mut s = load();
    change(&mut s);
    let v = json!({ "month": s.month, "usd": s.usd, "month_limit": s.month_limit, "job_limit": s.job_limit });
    let tmp = path().with_extension("writing");
    if std::fs::write(&tmp, format!("{v}\n")).is_ok() {
        let _ = std::fs::rename(&tmp, path());
    }
    s
}

/// Counts one call.
pub fn add(usd: f64) -> Spend {
    update(|s| s.usd += usd.max(0.0))
}

/// Sets the limits. A limit left out stays as it was.
pub fn set_limits(month: Option<f64>, job: Option<f64>) -> Spend {
    let s = update(|s| {
        if let Some(m) = month {
            s.month_limit = m;
        }
        if let Some(j) = job {
            s.job_limit = j;
        }
    });
    state::audit(json!({ "event": "spend_limits", "month_limit": s.month_limit, "job_limit": s.job_limit }));
    s
}

impl Spend {
    /// True once the month's limit is reached.
    pub fn over(&self) -> bool {
        self.usd >= self.month_limit
    }

    /// "US$0.42 of US$10 this month"
    pub fn line(&self) -> String {
        format!("{} of {} this month", dollars(self.usd), dollars(self.month_limit))
    }
}

/// US dollars, as short as they stay true: US$0.42, US$3, US$100.
pub fn dollars(usd: f64) -> String {
    if usd > 0.0 && usd < 0.01 {
        "under US$0.01".into()
    } else if usd.fract().abs() < 0.005 {
        format!("US${usd:.0}")
    } else {
        format!("US${usd:.2}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_counts_the_month_and_keeps_the_limits() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-spend-{}", std::process::id()));
        std::env::set_var("WALDO_HOME", &home);
        let _ = std::fs::create_dir_all(&home);
        let s = load();
        assert_eq!((s.usd, s.month_limit, s.job_limit), (0.0, MONTH_LIMIT, JOB_LIMIT));
        add(0.25);
        add(0.17);
        let s = load();
        assert!((s.usd - 0.42).abs() < 1e-9 && !s.over());
        assert_eq!(s.line(), "US$0.42 of US$10 this month");
        assert!(set_limits(Some(0.4), None).over(), "a lower limit holds at once");
        assert_eq!(load().job_limit, JOB_LIMIT, "the limit left out stays");
        // Last month's total does not count against this one. The limits stay.
        let old = json!({ "month": "2001-01", "usd": 99.0, "month_limit": 50.0, "job_limit": 1.0 });
        assert_eq!(read(&old, "2026-12".into()), Spend { month: "2026-12".into(), usd: 0.0, month_limit: 50.0, job_limit: 1.0 });
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn money_reads_plainly() {
        assert_eq!(dollars(0.0), "US$0");
        assert_eq!(dollars(0.004), "under US$0.01");
        assert_eq!(dollars(3.0), "US$3");
        assert_eq!(dollars(12.5), "US$12.50");
    }
}
