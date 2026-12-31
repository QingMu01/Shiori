use std::time::{Duration, Instant};

use shiori_api::{ApiClient, DiagnoseJobsParams, GetJobParams, JobView};

const READY_TIMEOUT_BASE: Duration = Duration::from_secs(30);
const STOP_TIMEOUT_BASE: Duration = Duration::from_secs(10);
const JOB_TIMEOUT_BASE: Duration = Duration::from_secs(60);
const CLI_TIMEOUT_BASE: Duration = Duration::from_secs(120);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Scales test deadlines for slower CI runners without changing product
/// timeouts. A malformed or non-positive value falls back to 1.0.
pub fn timeout_scale() -> f64 {
    timeout_scale_from(std::env::var("SHIORI_TEST_TIMEOUT_SCALE").ok().as_deref())
}

fn timeout_scale_from(raw: Option<&str>) -> f64 {
    raw.and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(1.0)
}

pub fn scaled(base: Duration) -> Duration {
    let seconds = base.as_secs_f64() * timeout_scale();
    Duration::from_secs_f64(seconds.clamp(0.05, 24.0 * 60.0 * 60.0))
}

pub fn ready_timeout() -> Duration {
    scaled(READY_TIMEOUT_BASE)
}

pub fn stop_timeout() -> Duration {
    scaled(STOP_TIMEOUT_BASE)
}

pub fn job_timeout() -> Duration {
    scaled(JOB_TIMEOUT_BASE)
}

pub fn cli_timeout() -> Duration {
    scaled(CLI_TIMEOUT_BASE)
}

pub fn poll_interval() -> Duration {
    POLL_INTERVAL
}

#[derive(Clone, Copy, Debug)]
pub struct Deadline {
    started: Instant,
    limit: Duration,
}

impl Deadline {
    pub fn new(limit: Duration) -> Self {
        Self {
            started: Instant::now(),
            limit,
        }
    }

    pub fn after(limit: Duration) -> Self {
        Self::new(limit)
    }

    pub fn remaining(&self) -> Duration {
        self.limit.saturating_sub(self.started.elapsed())
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    pub fn expired(&self) -> bool {
        self.started.elapsed() >= self.limit
    }
}

/// Polls until `probe` returns a value, panicking with `label` and elapsed
/// time when the deadline is exhausted.
pub fn wait_until<T>(label: &str, timeout: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Deadline::new(timeout);
    loop {
        if let Some(value) = probe() {
            return value;
        }
        if deadline.expired() {
            panic!("{label} did not complete within {timeout:?}");
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

pub fn wait_for(label: &str, timeout: Duration, mut predicate: impl FnMut() -> bool) {
    wait_until(label, timeout, || predicate().then_some(()));
}

/// Waits for a Core job to reach a terminal status and returns the final view.
pub fn wait_job_terminal(admin: &mut ApiClient, job_id: &str) -> JobView {
    wait_job_terminal_with_timeout(admin, job_id, job_timeout())
}

pub fn wait_job_terminal_with_timeout(
    admin: &mut ApiClient,
    job_id: &str,
    timeout: Duration,
) -> JobView {
    let deadline = Deadline::new(timeout);
    loop {
        let job = admin
            .jobs_get(&GetJobParams {
                job_id: job_id.to_string(),
            })
            .expect("jobs.get");
        if job.status.is_terminal() {
            return job;
        }
        assert!(
            !deadline.expired(),
            "job {job_id} did not finish within {timeout:?}: {job:?}"
        );
        std::thread::sleep(POLL_INTERVAL);
    }
}

/// Waits until derived outbox, reconcile and jobs are idle and the index
/// generation stays stable across a short window, so paged search cursors
/// are not invalidated by background index bumps.
pub fn wait_index_settled(admin: &mut ApiClient) {
    let timeout = job_timeout();
    let deadline = Deadline::new(timeout);
    loop {
        let diag = admin
            .admin_jobs_diagnose(&DiagnoseJobsParams::default())
            .expect("admin.jobs.diagnose");
        if diag.outbox.pending == 0
            && !diag.reconcile.search_documents_reconcile
            && diag.jobs.is_empty()
        {
            let generation = diag.server.index_generation;
            std::thread::sleep(Duration::from_millis(60));
            let again = admin
                .admin_jobs_diagnose(&DiagnoseJobsParams::default())
                .expect("admin.jobs.diagnose");
            if again.server.index_generation == generation
                && again.outbox.pending == 0
                && !again.reconcile.search_documents_reconcile
                && again.jobs.is_empty()
            {
                return;
            }
        }
        assert!(
            !deadline.expired(),
            "index did not settle within {timeout:?}: {diag:?}"
        );
        std::thread::sleep(POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_scale_parses_valid_values_and_falls_back() {
        assert_eq!(timeout_scale_from(Some("2.5")), 2.5);
        assert_eq!(timeout_scale_from(Some(" 3 ")), 3.0);
        assert_eq!(timeout_scale_from(Some("0")), 1.0);
        assert_eq!(timeout_scale_from(Some("-2")), 1.0);
        assert_eq!(timeout_scale_from(Some("not-a-number")), 1.0);
        assert_eq!(timeout_scale_from(None), 1.0);
    }

    #[test]
    fn wait_until_returns_immediately_when_ready() {
        assert_eq!(wait_until("ready", Duration::from_secs(1), || Some(7)), 7);
    }
}
