//! What one job may spend on the person's own Gemini API key.
//!
//! The count is Waldo's own, not Google's. It adds up every call of the job as it
//! lands, from Google's list prices, and it holds before the next call goes
//! out. It is in memory, and gone when the job ends: Waldo keeps no total. So
//! there is no limit for a day or a month here. Set one with Google.
//!
//! It covers Gemini keys only: Waldo has no price list for the other providers. A
//! run on a Claude Code or Antigravity login is on that plan.

use crate::{state, store};
use serde_json::json;
use std::path::PathBuf;

/// US dollars, until the person sets their own with `waldo budget 2`. A job that
/// reaches it asks before it goes on.
pub const JOB_LIMIT: f64 = 1.0;

fn path() -> PathBuf {
    state::dir().join("budget.json")
}

/// The limit for one job. 0 means none.
pub fn job_limit() -> f64 {
    let said = store::read_json(&path()).and_then(|v| v["job_limit"].as_f64());
    said.filter(|n| n.is_finite() && *n >= 0.0).unwrap_or(JOB_LIMIT)
}

pub fn set_job_limit(usd: f64) -> Result<(), String> {
    store::write_json(&path(), &json!({ "job_limit": usd })).map_err(|e| format!("Could not save the limit: {e}"))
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
    fn it_keeps_the_limit_and_no_total() {
        let _turn = state::TEST_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("waldo-budget-{}", std::process::id()));
        std::env::set_var("WALDO_HOME", &home);
        assert_eq!(job_limit(), JOB_LIMIT);
        set_job_limit(2.5).unwrap();
        assert_eq!(job_limit(), 2.5);
        assert_eq!(store::read_json(&path()).unwrap(), json!({ "job_limit": 2.5 }), "one number, and no total");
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
