use std::collections::BTreeMap;
use std::sync::Arc;

use tokio::sync::Mutex;

use crate::common::human::human_bytes;
use crate::http::dto::CgroupMetricsDto;
use crate::orchestration::TimeProvider;

type CpuCacheEntry = (chrono::DateTime<chrono::Utc>, u64, f64);

/// How long the last CPU sample of a process is kept. A sample is only needed
/// for the next poll of the same process: one poll per second keeps an entry
/// alive, anything polled less often is dropped again.
const CPU_SAMPLE_TTL: chrono::Duration = chrono::Duration::seconds(60);

/// Provider of process and cgroup metrics with cached CPU percentage (window ~100ms).
pub struct MetricsProvider {
    /// Cache by PID: pid -> (ts, total_cpu_usecs, percent)
    pub(crate) proc_cpu_cache: Mutex<BTreeMap<i32, CpuCacheEntry>>,
    /// Cache by cgroup path: path -> (ts, cpu_usage_usec, percent)
    pub(crate) cgroup_cpu_cache: Mutex<BTreeMap<String, CpuCacheEntry>>,
    /// Time provider
    pub(crate) time: Arc<dyn TimeProvider>,
}

impl MetricsProvider {
    pub fn new(time: Arc<dyn TimeProvider>) -> Self {
        Self {
            proc_cpu_cache: Mutex::new(BTreeMap::new()),
            cgroup_cpu_cache: Mutex::new(BTreeMap::new()),
            time,
        }
    }

    /// Returns (vm_rss, vm_hwm, cpu_ticks, cpu_percent) for a process `pid` including all children.
    /// CPU% is calculated using the delta between calls with cache (window >=100ms).
    pub async fn get_process_metrics(&self, pid: i32) -> (u64, u64, u64, f64) {
        use crate::common::env::get_proc_root;
        use crate::common::proc as p;
        let now = self.time.now_utc();
        let proc_root = get_proc_root();

        let mem = p::proc_status_mem(pid, &proc_root).unwrap_or_default();
        let ticks = p::proc_stat_cpu_ticks(pid, &proc_root)
            .map(|t| t.total_ticks)
            .unwrap_or(0);

        // Try to use cache for CPU percentage (if <100ms passed, reuse the last %)
        if let Some((ts, _last_usecs, last_pct)) =
            self.proc_cpu_cache.lock().await.get(&pid).cloned()
            && (now - ts).num_microseconds().unwrap_or(0) < 100_000
        {
            return (mem.vm_rss_bytes, mem.vm_hwm_bytes, ticks, last_pct);
        }

        let total_usecs = p::ticks_to_usecs(ticks);

        let mut pct = 0.0f64;
        {
            let mut cache = self.proc_cpu_cache.lock().await;
            // Every process that was ever part of a process group used to get a
            // permanent entry here (all connections of a database, over days).
            cache.retain(|_, (ts, _, _)| now - *ts < CPU_SAMPLE_TTL);
            if let Some((prev_ts, prev_usecs, prev_pct)) = cache.get(&pid).cloned() {
                let dt_us = (now - prev_ts).num_microseconds().unwrap_or(0);
                let du_us = total_usecs.saturating_sub(prev_usecs) as i128;
                if dt_us > 0 {
                    pct = (du_us as f64) / (dt_us as f64) * 100.0;
                } else {
                    pct = prev_pct;
                }
            }
            cache.insert(pid, (now, total_usecs, pct));
        }
        (mem.vm_rss_bytes, mem.vm_hwm_bytes, ticks, pct)
    }

    /// Returns (vm_rss, vm_hwm) for a process `pid` only (without children).
    pub fn get_process_metrics_self(&self, pid: i32) -> (u64, u64) {
        use crate::common::env::get_proc_root;
        use crate::common::proc as p;
        let proc_root = get_proc_root();

        let mem = p::proc_status_mem_self(pid, &proc_root).unwrap_or_default();
        (mem.vm_rss_bytes, mem.vm_hwm_bytes)
    }

    /// Returns aggregated (vm_rss, vm_hwm, cpu_ticks, cpu_percent) for all processes in a process group.
    /// Finds all PIDs belonging to the given PGID and sums their metrics.
    pub async fn get_process_group_metrics(&self, pgid: i32) -> (u64, u64, u64, f64) {
        use crate::common::env::get_proc_root;
        use crate::common::proc as p;
        let proc_root = get_proc_root();

        // Find all PIDs in the process group
        let pids = p::find_pids_in_process_group(pgid, &proc_root);
        if pids.is_empty() {
            return (0, 0, 0, 0.0);
        }

        // Aggregate metrics from all processes in the group
        let mut total_rss: u64 = 0;
        let mut total_hwm: u64 = 0;
        let mut total_ticks: u64 = 0;
        let mut total_cpu_pct: f64 = 0.0;

        for pid in pids {
            let (rss, hwm, ticks, cpu_pct) = self.get_process_metrics(pid).await;
            total_rss = total_rss.saturating_add(rss);
            total_hwm = total_hwm.saturating_add(hwm);
            total_ticks = total_ticks.saturating_add(ticks);
            total_cpu_pct += cpu_pct;
        }

        (total_rss, total_hwm, total_ticks, total_cpu_pct)
    }

    /// Returns cgroup metrics and a summary string.
    pub async fn get_cgroup_metrics(&self, path: &str) -> (CgroupMetricsDto, String) {
        use crate::cgroup::io::{
            read_cgroup_cpu_stat, read_cgroup_mem_stat, read_cgroup_memory_pressure,
        };
        let p = std::path::Path::new(path);
        let mem = read_cgroup_mem_stat(p);
        let press = read_cgroup_memory_pressure(p);
        let cpu = read_cgroup_cpu_stat(p);
        let now = self.time.now_utc();

        let mut cpu_pct = 0.0f64;
        {
            let mut cache = self.cgroup_cpu_cache.lock().await;
            cache.retain(|_, (ts, _, _)| now - *ts < CPU_SAMPLE_TTL);
            if let Some((prev_ts, prev_usecs, prev_pct)) = cache.get(path).cloned() {
                let dt_us = (now - prev_ts).num_microseconds().unwrap_or(0);
                let du_us = cpu.usage_usec.saturating_sub(prev_usecs) as i128;
                if dt_us > 0 {
                    cpu_pct = (du_us as f64) / (dt_us as f64) * 100.0;
                } else {
                    cpu_pct = prev_pct;
                }
            }
            cache.insert(path.to_string(), (now, cpu.usage_usec, cpu_pct));
        }

        let metrics = CgroupMetricsDto {
            pressure_some_avg10: press.some,
            pressure_full_avg10: press.full,
            mem_anon: mem.anon_bytes,
            mem_file: mem.file_bytes,
            mem_other: mem.other_bytes,
        };
        let summary = format!(
            "cpu: {:.0}%, mem: {}/{}, press: Some:{:.2}/Full:{:.2}",
            cpu_pct,
            human_bytes(metrics.mem_anon),
            human_bytes(metrics.mem_file),
            metrics.pressure_some_avg10,
            metrics.pressure_full_avg10
        );
        (metrics, summary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_cpu_samples_are_evicted() {
        let mut cache: BTreeMap<i32, CpuCacheEntry> = BTreeMap::new();
        let now = chrono::Utc::now();
        for pid in 1..=5 {
            let age = chrono::Duration::seconds(pid as i64 * 20);
            cache.insert(pid, (now - age, 0, 0.0));
        }
        // 20 s and 40 s old samples are kept; pid 3 is exactly 60 s old, 4 and 5 are older.
        cache.retain(|_, (ts, _, _)| now - *ts < CPU_SAMPLE_TTL);
        assert_eq!(cache.keys().cloned().collect::<Vec<i32>>(), vec![1, 2]);
    }
}
