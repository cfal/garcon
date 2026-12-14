use std::cell::RefCell;
use std::future::Future;
use std::time::Duration;

use garcon_contract::git_diagnostics::{
    GitReviewRouteMetrics, GitReviewRoutePhase, GitReviewRoutePhaseName,
};
use garcon_js::Number;
use tokio::time::Instant;

pub async fn measure_git_review_phase<T, Fut>(
    metrics: Option<&RefCell<GitReviewRouteMetrics>>,
    name: GitReviewRoutePhaseName,
    operation: impl FnOnce() -> Fut,
) -> T
where
    Fut: Future<Output = T>,
{
    let started = Instant::now();
    let result = operation().await;
    record_git_review_phase(metrics, name, started.elapsed());
    result
}

pub fn measure_git_review_phase_sync<T>(
    metrics: Option<&RefCell<GitReviewRouteMetrics>>,
    name: GitReviewRoutePhaseName,
    operation: impl FnOnce() -> T,
) -> T {
    let started = Instant::now();
    let result = operation();
    record_git_review_phase(metrics, name, started.elapsed());
    result
}

fn record_git_review_phase(
    metrics: Option<&RefCell<GitReviewRouteMetrics>>,
    name: GitReviewRoutePhaseName,
    elapsed: Duration,
) {
    let Some(metrics) = metrics else {
        return;
    };
    let duration_ms = elapsed.as_secs_f64() * 1000.0;
    let mut metrics = metrics.borrow_mut();
    if let Some(phase) = metrics.phases.iter_mut().find(|phase| phase.name == name) {
        phase.duration_ms.0 += duration_ms;
    } else {
        metrics.phases.push(GitReviewRoutePhase {
            name,
            duration_ms: Number(duration_ms),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn keeps_fractional_milliseconds_when_a_phase_is_measured_twice() {
        let metrics = RefCell::new(GitReviewRouteMetrics {
            phases: Vec::new(),
            file_count: None,
            row_count: None,
            cache_hits: None,
            batch_count: None,
            bisection_count: None,
        });
        let phase = GitReviewRoutePhaseName::BodyGit;
        for micros in [1_250, 750] {
            measure_git_review_phase(Some(&metrics), phase, || {
                tokio::time::advance(Duration::from_micros(micros))
            })
            .await;
        }
        let result = measure_git_review_phase_sync(
            Some(&metrics),
            GitReviewRoutePhaseName::BodySplit,
            || "split",
        );

        assert_eq!(result, "split");
        let metrics = metrics.into_inner();
        assert_eq!(metrics.phases.len(), 2);
        assert_eq!(metrics.phases[0].name, phase);
        assert_eq!(metrics.phases[0].duration_ms, Number(2.0));
        assert_eq!(metrics.phases[1].name, GitReviewRoutePhaseName::BodySplit);
        assert_eq!(metrics.phases[1].duration_ms, Number(0.0));
    }
}
