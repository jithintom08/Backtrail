use std::collections::BTreeSet;

use crate::rustic_service::{
    SnapshotInfo, compute_daily_activity, format_bytes, format_relative_age,
};

/// Freshness / connectivity health status for a backup location.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthStatus {
    Unchecked,
    Checking,
    Healthy,
    Warning,
    Stale,
    Error,
}

/// Monitoring summary computed purely from snapshot metadata (no tree/data index needed).
#[derive(Clone, Debug)]
pub struct RepoHealthSummary {
    pub status: HealthStatus,
    pub snapshot_count: usize,
    pub host_count: usize,
    pub hosts: Vec<String>,
    pub last_backup_age: String,
    pub last_backup_time: String,
    pub latest_size_display: String,
    pub latest_delta_display: Option<String>,
    pub latest_error_count: u64,
    pub daily_activity_14d: Vec<u32>,
    pub error_detail: Option<String>,
}

impl Default for RepoHealthSummary {
    fn default() -> Self {
        Self {
            status: HealthStatus::Unchecked,
            snapshot_count: 0,
            host_count: 0,
            hosts: Vec::new(),
            last_backup_age: "Not checked".to_string(),
            last_backup_time: "—".to_string(),
            latest_size_display: "—".to_string(),
            latest_delta_display: None,
            latest_error_count: 0,
            daily_activity_14d: vec![0; 14],
            error_detail: None,
        }
    }
}

impl RepoHealthSummary {
    pub fn checking() -> Self {
        Self {
            status: HealthStatus::Checking,
            last_backup_age: "Checking...".to_string(),
            ..Self::default()
        }
    }

    pub fn failed(err: String) -> Self {
        Self {
            status: HealthStatus::Error,
            last_backup_age: "Error".to_string(),
            error_detail: Some(err),
            ..Self::default()
        }
    }

    pub fn from_snapshots(snapshots: &[SnapshotInfo]) -> Self {
        let mut host_set = BTreeSet::new();
        for s in snapshots {
            if !s.hostname.is_empty() {
                host_set.insert(s.hostname.clone());
            }
        }
        let hosts: Vec<String> = host_set.into_iter().collect();
        let daily_activity_14d = compute_daily_activity(snapshots, 14);

        let Some(latest) = snapshots.first() else {
            return Self {
                status: HealthStatus::Warning,
                snapshot_count: 0,
                host_count: 0,
                hosts,
                last_backup_age: "No snapshots".to_string(),
                last_backup_time: "—".to_string(),
                latest_size_display: "—".to_string(),
                latest_delta_display: None,
                latest_error_count: 0,
                daily_activity_14d,
                error_detail: None,
            };
        };

        let now = chrono::Utc::now().timestamp();
        let age_secs = (now - latest.timestamp_secs).max(0);
        let status = if latest.error_count > 0 || age_secs > 7 * 86_400 {
            HealthStatus::Stale
        } else if age_secs > 86_400 {
            HealthStatus::Warning
        } else {
            HealthStatus::Healthy
        };

        let latest_size_display = latest
            .total_bytes
            .map(format_bytes)
            .unwrap_or_else(|| "—".to_string());

        let latest_delta_display = match (
            latest.files_new,
            latest.files_changed,
            latest.data_added_packed,
        ) {
            (Some(new_f), Some(chg_f), Some(added)) => Some(format!(
                "+{new_f} new • ~{chg_f} changed • +{} packed",
                format_bytes(added)
            )),
            (Some(new_f), Some(chg_f), None) => Some(format!("+{new_f} new • ~{chg_f} changed")),
            _ => None,
        };

        Self {
            status,
            snapshot_count: snapshots.len(),
            host_count: hosts.len(),
            hosts,
            last_backup_age: format_relative_age(latest.timestamp_secs),
            last_backup_time: latest.time_display.clone(),
            latest_size_display,
            latest_delta_display,
            latest_error_count: latest.error_count,
            daily_activity_14d,
            error_detail: None,
        }
    }
}
