use std::{
    cell::RefCell,
    collections::HashMap,
    error::Error,
    fmt,
    future::Future,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
    time::Duration,
};

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use garcon_base::{
    detached_failures::DetachedFailures,
    log::create_logger,
    panic_containment::{contain_future, defer},
};
use garcon_contract::{
    agents::{AgentCatalog, AgentCatalogEntry},
    api_providers::ApiProviderCatalogEntry,
    executors::effective_executor_id,
    model_catalog::ModelCatalogResponse,
};
use garcon_js::clock::Clock;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::types::{ExecutionOperationResult, execution_error_input};

const MODEL_CATALOG_RESPONSE_CACHE_TTL: Duration = Duration::from_secs(60);
const MODEL_CATALOG_RESPONSE_MAX_STALE: Duration = Duration::from_secs(5 * 60);

fn snapshot_age_ms(created_at: i64, now: i64) -> u64 {
    now.saturating_sub(created_at).max(0) as u64
}

fn snapshot_is_fresh(created_at: i64, now: i64) -> bool {
    Duration::from_millis(snapshot_age_ms(created_at, now)) < MODEL_CATALOG_RESPONSE_CACHE_TTL
}

fn snapshot_can_revalidate(created_at: i64, now: i64) -> bool {
    Duration::from_millis(snapshot_age_ms(created_at, now)) < MODEL_CATALOG_RESPONSE_MAX_STALE
}

#[async_trait(?Send)]
pub trait ModelCatalog {
    async fn get_agent_catalog_entries(
        &self,
        executor_id: &str,
        confirming_agents: Option<&[String]>,
    ) -> ExecutionOperationResult<Vec<AgentCatalogEntry>>;
    fn get_catalog(
        &self,
        executor_id: &str,
    ) -> ExecutionOperationResult<Vec<ApiProviderCatalogEntry>>;
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalogSnapshot {
    pub body: ModelCatalogResponse,
    pub etag: String,
    pub created_at: i64,
}

pub fn create_catalog_etag(body: &ModelCatalogResponse) -> ExecutionOperationResult<String> {
    let mut body = body.clone();
    body.catalog
        .agents
        .sort_by(|left, right| left.id.cmp(&right.id));
    for agent in &mut body.catalog.agents {
        agent
            .models
            .sort_by(|left, right| left.value.cmp(&right.value));
    }
    body.catalog
        .api_providers
        .sort_by(|left, right| left.id.cmp(&right.id));
    for provider in &mut body.catalog.api_providers {
        provider
            .endpoints
            .sort_by(|left, right| left.id.cmp(&right.id));
        for endpoint in &mut provider.endpoints {
            endpoint
                .models
                .sort_by(|left, right| left.value.cmp(&right.value));
        }
    }
    let canonical = canonical_catalog_json(garcon_js::json::to_value(&body)?);
    let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(canonical.as_bytes()));
    Ok(format!(r#"W/"model-catalog:{digest}""#))
}

fn canonical_catalog_json(value: Value) -> String {
    let canonical = garcon_js::json::stable_stringify(&value);
    garcon_js::json::drop_value(value);
    canonical
}

pub async fn build_catalog_response(
    catalog: &dyn ModelCatalog,
    executor_id: &str,
    confirming_agents: Option<&[String]>,
    clock: &dyn Clock,
) -> ExecutionOperationResult<ModelCatalogSnapshot> {
    let body = ModelCatalogResponse {
        catalog: AgentCatalog {
            agents: catalog
                .get_agent_catalog_entries(executor_id, confirming_agents)
                .await?,
            api_providers: catalog.get_catalog(executor_id)?,
        },
    };
    Ok(ModelCatalogSnapshot {
        etag: create_catalog_etag(&body)?,
        created_at: clock.now_ms(),
        body,
    })
}

#[derive(Debug, Clone)]
pub struct CatalogSnapshotError(Rc<Box<dyn Error>>);

impl CatalogSnapshotError {
    pub fn as_error(&self) -> &(dyn Error + 'static) {
        self.0.as_ref().as_ref()
    }
}

pub fn shared_catalog_failure(error: Box<dyn Error>) -> Result<Rc<Box<dyn Error>>, Box<dyn Error>> {
    error
        .downcast::<CatalogSnapshotError>()
        .map(|snapshot| snapshot.0)
}

impl fmt::Display for CatalogSnapshotError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self.as_error(), formatter)
    }
}

impl Error for CatalogSnapshotError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.as_error())
    }
}

type SnapshotResult = Result<Rc<ModelCatalogSnapshot>, CatalogSnapshotError>;
type SnapshotReceiver = watch::Receiver<Option<SnapshotResult>>;

struct ExecutorCatalog {
    instance_id: Option<String>,
    cached: RefCell<Option<Rc<ModelCatalogSnapshot>>>,
    inflight: RefCell<Option<SnapshotReceiver>>,
}

pub struct ModelCatalogResponseCache {
    executors: RefCell<HashMap<String, Rc<ExecutorCatalog>>>,
    clock: Rc<dyn Clock>,
    detached_failures: Rc<DetachedFailures>,
}

impl ModelCatalogResponseCache {
    pub fn new(clock: Rc<dyn Clock>, detached_failures: Rc<DetachedFailures>) -> Self {
        Self {
            executors: RefCell::default(),
            clock,
            detached_failures,
        }
    }

    pub async fn get_snapshot(
        self: &Rc<Self>,
        catalog: Rc<dyn ModelCatalog>,
        executor_id: Option<&str>,
        instance_id: Option<&str>,
    ) -> SnapshotResult {
        let executor_id = effective_executor_id(executor_id);
        let entry = self.entry(&executor_id, instance_id);
        let cached = entry.cached.borrow().clone();
        if let Some(snapshot) = cached
            .as_ref()
            .filter(|snapshot| snapshot_is_fresh(snapshot.created_at, self.clock.now_ms()))
        {
            return Ok(snapshot.clone());
        }

        let inflight = entry.inflight.borrow().clone();
        let mut receiver = inflight.unwrap_or_else(|| self.start(catalog, executor_id, entry));
        if let Some(snapshot) = cached
            .as_ref()
            .filter(|snapshot| snapshot_can_revalidate(snapshot.created_at, self.clock.now_ms()))
        {
            drop(receiver);
            return Ok(snapshot.clone());
        }
        let value = receiver
            .wait_for(Option::is_some)
            .await
            .map_err(|closed| CatalogSnapshotError(Rc::new(Box::new(closed))))?;
        value.as_ref().expect("catalog load finished").clone()
    }

    pub fn clear(&self, executor_id: Option<&str>) {
        if let Some(executor_id) = executor_id {
            self.executors.borrow_mut().remove(executor_id);
        } else {
            self.executors.borrow_mut().clear();
        }
    }

    fn entry(&self, executor_id: &str, instance_id: Option<&str>) -> Rc<ExecutorCatalog> {
        let mut executors = self.executors.borrow_mut();
        if let Some(entry) = executors.get(executor_id)
            && entry.instance_id.as_deref() == instance_id
        {
            return entry.clone();
        }
        let entry = Rc::new(ExecutorCatalog {
            instance_id: instance_id.map(str::to_owned),
            cached: RefCell::default(),
            inflight: RefCell::default(),
        });
        executors.insert(executor_id.into(), entry.clone());
        entry
    }

    fn start(
        self: &Rc<Self>,
        catalog: Rc<dyn ModelCatalog>,
        executor_id: String,
        entry: Rc<ExecutorCatalog>,
    ) -> SnapshotReceiver {
        let (resolved, receiver) = watch::channel(None);
        *entry.inflight.borrow_mut() = Some(receiver.clone());
        let release = defer({
            let owner = self.clone();
            let entry = entry.clone();
            let executor_id = executor_id.clone();
            move || {
                entry.inflight.borrow_mut().take();
                let mut executors = owner.executors.borrow_mut();
                if executors
                    .get(&executor_id)
                    .is_some_and(|current| Rc::ptr_eq(current, &entry))
                {
                    executors.remove(&executor_id);
                }
            }
        });
        let mut load = contain_future("model_catalog.load", {
            let clock = self.clock.clone();
            let executor_id = executor_id.clone();
            async move {
                build_catalog_response(catalog.as_ref(), &executor_id, None, clock.as_ref()).await
            }
        });
        let first = Pin::new(&mut load).poll(&mut Context::from_waker(Waker::noop()));
        let owner = self.clone();
        tokio::task::spawn_local(async move {
            let loaded = match first {
                Poll::Ready(result) => result,
                Poll::Pending => load.await,
            };
            let result = loaded
                .unwrap_or_else(|report| {
                    report.log(&create_logger("model-catalog"), "Catalog load panicked");
                    Err(report.summary().into())
                })
                .map(Rc::new)
                .map_err(|error| CatalogSnapshotError(Rc::new(error)));
            if let Ok(snapshot) = &result {
                if owner
                    .executors
                    .borrow()
                    .get(&executor_id)
                    .is_some_and(|current| Rc::ptr_eq(current, &entry))
                {
                    *entry.cached.borrow_mut() = Some(snapshot.clone());
                }
                entry.inflight.borrow_mut().take();
                release.disarm();
            } else {
                release.run_now();
            }
            if let Err(error) = &result
                && resolved.receiver_count() == 0
            {
                owner
                    .detached_failures
                    .report(execution_error_input(error.as_error()));
            }
            resolved.send_replace(Some(result));
        });
        receiver
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_freshness_preserves_clock_rollback_and_expires_at_the_deadline() {
        assert!(snapshot_is_fresh(12, 60_011));
        assert!(!snapshot_is_fresh(12, 60_012));
        assert!(snapshot_is_fresh(i64::MAX, i64::MIN));
        assert!(!snapshot_is_fresh(i64::MIN, i64::MAX));
        assert!(snapshot_can_revalidate(12, 300_011));
        assert!(!snapshot_can_revalidate(12, 300_012));
        assert!(snapshot_can_revalidate(i64::MAX, i64::MIN));
    }
    use garcon_js::{
        clock::ManualClock,
        json::{MAX_JSON_DEPTH, from_str},
    };
    use std::cell::Cell;
    use tokio::task::LocalSet;

    #[test]
    fn only_a_snapshot_failure_unwraps_to_its_shared_cause() {
        let shared: Rc<Box<dyn Error>> =
            Rc::new(std::io::Error::other("synthetic catalog failure").into());
        let snapshot: Box<dyn Error> = Box::new(CatalogSnapshotError(shared.clone()));
        let Ok(unwrapped) = shared_catalog_failure(snapshot) else {
            panic!("a snapshot failure unwraps to its shared cause");
        };
        assert!(Rc::ptr_eq(&unwrapped, &shared));
        let other: Box<dyn Error> = std::io::Error::other("synthetic read failure").into();
        let Err(kept) = shared_catalog_failure(other) else {
            panic!("any other error comes back unchanged");
        };
        assert!(kept.is::<std::io::Error>());
        assert_eq!(kept.to_string(), "synthetic read failure");
    }

    struct HeldCatalog(Cell<usize>);

    #[async_trait(?Send)]
    impl ModelCatalog for HeldCatalog {
        async fn get_agent_catalog_entries(
            &self,
            _: &str,
            _: Option<&[String]>,
        ) -> ExecutionOperationResult<Vec<AgentCatalogEntry>> {
            let attempt = self.0.replace(self.0.get() + 1);
            if attempt == 0 {
                std::future::pending().await
            } else {
                Ok(Vec::new())
            }
        }

        fn get_catalog(&self, _: &str) -> ExecutionOperationResult<Vec<ApiProviderCatalogEntry>> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn dropping_the_catalog_loader_releases_its_inflight_claim() {
        let cache = Rc::new(ModelCatalogResponseCache::new(
            Rc::new(ManualClock::new(0)),
            Rc::new(garcon_base::detached_failures::DetachedFailures::new(
                Rc::new(create_logger("test")),
            )),
        ));
        let catalog = Rc::new(HeldCatalog(Cell::new(0)));
        LocalSet::new()
            .run_until(async {
                let mut held = Box::pin(cache.get_snapshot(catalog.clone(), None, None));
                assert!(futures::poll!(held.as_mut()).is_pending());
            })
            .await;
        LocalSet::new()
            .run_until(async {
                cache
                    .get_snapshot(catalog.clone(), None, None)
                    .await
                    .expect("a dropped loader must not leave a closed receiver in the cache");
                assert_eq!(catalog.0.get(), 2);
            })
            .await;
    }

    #[test]
    fn canonicalizes_max_depth_catalog_objects_on_a_two_mib_stack() {
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let outer_depth = MAX_JSON_DEPTH - 2;
                let input = format!(
                    "{}{}{}",
                    r#"{"z":0,"a":"#.repeat(outer_depth),
                    r#"[{"10":true,"__proto__":null,"2":false,"\ue000":1,"\ud800\udc00":2},null]"#,
                    "}".repeat(outer_depth),
                );
                let expected = format!(
                    "{}{}{}",
                    r#"{"a":"#.repeat(outer_depth),
                    "[{\"2\":false,\"10\":true,\"__proto__\":null,\"\u{10000}\":2,\"\u{e000}\":1},null]",
                    r#","z":0}"#.repeat(outer_depth),
                );
                assert_eq!(canonical_catalog_json(from_str(&input).unwrap()), expected);

                let own_proto = format!(
                    r#"{{"__proto__":{}null{},"a":true}}"#,
                    r#"{"x":"#.repeat(MAX_JSON_DEPTH - 1),
                    "}".repeat(MAX_JSON_DEPTH - 1),
                );
                assert_eq!(
                    canonical_catalog_json(from_str(&own_proto).unwrap()),
                    own_proto
                );
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
