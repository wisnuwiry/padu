use chrono::{Datelike as _, Timelike as _};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PlanUsage {
    pub plan_label: Option<String>,
    /// Logged-in account identity (email preferred, else username or account
    /// id) when the provider payload exposes one. `None` means unknown, and
    /// clients hide the account row rather than guessing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    pub windows: Vec<PlanWindow>,
    /// Included-plan breakdown for the Cursor account quota card. Cursor CLI
    /// and Grok Build currently bill the same account, so both providers carry
    /// this. Absent for every other plan fetcher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub included: Option<IncludedQuota>,
    /// On-demand spend sitting beside the included allowance. The sidebar card
    /// shows it only when the included remainder is nearly gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_demand: Option<OnDemandQuota>,
}

/// Included allowance of a Cursor / Grok Build account. Percents are already
/// consumed, 0–100, matching [`PlanWindow::percent`].
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct IncludedQuota {
    pub used_percent: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_used_percent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_used_percent: Option<f64>,
    /// Unix seconds when this allowance resets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum OnDemandKind {
    Fixed,
    Unlimited,
    Disabled,
    Unavailable,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct OnDemandQuota {
    pub kind: OnDemandKind,
    pub used_dollars: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_dollars: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_dollars: Option<f64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PlanWindow {
    pub label: String,
    pub percent: f64,
    pub resets_at: Option<i64>,
}

pub fn format_tokens(tokens: u64) -> String {
    if tokens >= 999_500 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

pub fn reset_label(resets_at: i64, now: i64) -> String {
    let delta = resets_at - now;
    if delta <= 0 {
        return tr!("usage.resets_soon");
    }
    let minutes = (delta + 59) / 60;
    if minutes < 60 {
        return tr!("usage.resets_in_minutes", count = minutes);
    }
    if minutes < 24 * 60 {
        let hours = minutes / 60;
        return match minutes % 60 {
            0 => tr!("usage.resets_in_hours", count = hours),
            remainder => tr!(
                "usage.resets_in_hours_minutes",
                hours = hours,
                minutes = remainder
            ),
        };
    }
    use chrono::TimeZone as _;
    match chrono::Local.timestamp_opt(resets_at, 0) {
        chrono::LocalResult::Single(date) if crate::i18n::uses_east_asian_date_format() => tr!(
            "usage.resets_date",
            date = format!(
                "{}月{}日 {}",
                date.month(),
                date.day(),
                date.format("%H:%M")
            )
        ),
        chrono::LocalResult::Single(date) => tr!(
            "usage.resets_date",
            date = date.format("%a %-I:%M %p").to_string()
        ),
        _ => tr!("usage.resets_soon"),
    }
}

/// Remaining allowance as `54%`, or `<1%` when a sliver is left.
pub fn format_remaining_percent(used_percent: f64) -> String {
    let remaining = (100.0 - used_percent).clamp(0.0, 100.0);
    if remaining > 0.0 && remaining < 1.0 {
        return "<1%".to_owned();
    }
    format!("{remaining:.0}%")
}

pub fn format_quota_dollars(dollars: f64) -> String {
    let rounded = (dollars * 100.0).round() / 100.0;
    if (rounded - rounded.round()).abs() < 0.001 {
        format!("${:.0}", rounded.round())
    } else {
        format!("${rounded:.2}")
    }
}

/// One line for the on-demand row. `None` when the account didn't report a
/// usable on-demand state.
pub fn on_demand_summary(quota: &OnDemandQuota) -> Option<String> {
    match quota.kind {
        OnDemandKind::Fixed => {
            let limit = quota.limit_dollars.unwrap_or(0.0);
            let remaining = quota
                .remaining_dollars
                .unwrap_or_else(|| (limit - quota.used_dollars).max(0.0));
            Some(tr!(
                "usage.quota_on_demand_remaining",
                remaining = format_quota_dollars(remaining),
                limit = format_quota_dollars(limit)
            ))
        }
        OnDemandKind::Unlimited if quota.used_dollars > 0.0 => Some(tr!(
            "usage.quota_on_demand_unlimited_used",
            used = format_quota_dollars(quota.used_dollars)
        )),
        OnDemandKind::Unlimited => Some(tr!("usage.quota_on_demand_unlimited")),
        OnDemandKind::Disabled if quota.used_dollars > 0.0 => Some(tr!(
            "usage.quota_on_demand_disabled_used",
            used = format_quota_dollars(quota.used_dollars)
        )),
        OnDemandKind::Disabled => Some(tr!("usage.quota_on_demand_disabled")),
        OnDemandKind::Unavailable => None,
    }
}

/// `12/19 03:14 重置` / `Resets 12/19 03:14`. Past timestamps collapse to the
/// shared "resets soon" line.
pub fn quota_reset_header(resets_at: i64, now: i64) -> String {
    if resets_at <= now {
        return tr!("usage.resets_soon");
    }
    let Some(stamp) = local_quota_stamp(resets_at) else {
        return tr!("usage.resets_soon");
    };
    tr!("usage.quota_resets_short", when = stamp)
}

fn local_quota_stamp(resets_at: i64) -> Option<String> {
    use chrono::TimeZone as _;
    match chrono::Local.timestamp_opt(resets_at, 0) {
        chrono::LocalResult::Single(date) => Some(format!(
            "{}/{} {:02}:{:02}",
            date.month(),
            date.day(),
            date.hour(),
            date.minute()
        )),
        _ => None,
    }
}
