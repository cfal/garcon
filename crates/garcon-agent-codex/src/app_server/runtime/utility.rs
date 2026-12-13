use std::{cell::RefCell, error::Error, future::Future, rc::Rc, time::Duration};

use futures::{
    FutureExt,
    future::{LocalBoxFuture, Shared},
};
use garcon_agents_common::lifecycle::process_exit_fence::UnconfirmedProcessExit;
use garcon_base::{
    errors::NamedError,
    panic_containment::{contain_future, defer, test_fault},
};
use garcon_interface::{host::AgentLogger, resources::ExecutorResult};
use garcon_js::json::Opaque;
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::json;
use tokio::{sync::Mutex, time::sleep};

use super::super::{
    approvals::is_approval_request,
    client::{CodexAppServerClient, CodexAppServerEvent, CodexAppServerExit, shared_error},
    durability::accessible_thread_path,
    native_path_discovery_refresh::NativePathDiscoveryRefreshLimiter,
    runtime_support::is_utility_overload,
};
use super::{deny_unowned_approval, reject_unsupported_request, wire_client};

const THREAD_LIST_SITE: &str = "codex.utility.thread_list";
const THREAD_LIST_SETTLE_SITE: &str = "codex.utility.thread_list_settle";

type Threads = Rc<IndexMap<String, Opaque>>;
#[derive(Clone)]
struct ThreadList {
    threads: Threads,
    complete: bool,
}
type ThreadListTask = Shared<LocalBoxFuture<'static, Result<ThreadList, Rc<dyn Error>>>>;

struct UtilityState {
    client: Option<(u64, CodexAppServerClient)>,
    thread_lists: IndexMap<bool, (u64, ThreadListTask)>,
    refresh: NativePathDiscoveryRefreshLimiter,
    next_generation: u64,
    closed: bool,
}

struct Utility {
    create_client: Rc<dyn Fn() -> ExecutorResult<CodexAppServerClient>>,
    logger: Rc<dyn AgentLogger>,
    queue: Mutex<()>,
    state: RefCell<UtilityState>,
}

#[derive(Clone)]
pub struct CodexAppServerUtility(Rc<Utility>);

impl CodexAppServerUtility {
    pub fn new(
        create_client: Rc<dyn Fn() -> ExecutorResult<CodexAppServerClient>>,
        logger: Rc<dyn AgentLogger>,
        refresh: NativePathDiscoveryRefreshLimiter,
    ) -> Self {
        Self(Rc::new(Utility {
            create_client,
            logger,
            queue: Mutex::new(()),
            state: RefCell::new(UtilityState {
                client: None,
                thread_lists: IndexMap::new(),
                refresh,
                next_generation: 0,
                closed: false,
            }),
        }))
    }

    pub async fn resolve_native_path(
        &self,
        agent_session_id: Option<&str>,
    ) -> ExecutorResult<Option<String>> {
        let Some(id) = agent_session_id.filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        let threads = self.get_thread_list_cache(false).await?;
        let path = threads.get(id).and_then(|thread| thread["path"].as_str());
        Ok(accessible_thread_path(path).await.map(str::to_owned))
    }

    pub fn request_native_path_discovery_refresh(&self, agent_session_id: &str) -> bool {
        let mut state = self.0.state.borrow_mut();
        if !state.refresh.accept(agent_session_id) {
            return false;
        }
        state.thread_lists.shift_remove(&false);
        true
    }

    pub fn clear_thread_list_caches(&self) {
        self.0.state.borrow_mut().thread_lists.clear();
    }

    pub async fn get_thread_list_cache(&self, use_state_db_only: bool) -> ExecutorResult<Threads> {
        Ok(self.thread_list(use_state_db_only).await?.threads)
    }

    pub(super) async fn session_path(&self, id: &str) -> ExecutorResult<Option<String>> {
        let cached = self.0.state.borrow().thread_lists.contains_key(&false);
        let fresh = self.request_native_path_discovery_refresh(id)
            || !cached
            || self.0.state.borrow().refresh.recently_refreshed(id);
        let list = self.thread_list(false).await?;
        let complete = fresh && list.complete;
        let Some(thread) = list.threads.get(id) else {
            if complete {
                return Ok(None);
            }
            return Err(std::io::Error::other("Incomplete thread discovery").into());
        };
        let path = thread["path"]
            .as_str()
            .filter(|path| !path.is_empty())
            .ok_or_else(|| std::io::Error::other("Missing rollout path"))?;
        match tokio::fs::metadata(path).await {
            Ok(metadata) if metadata.is_file() => Ok(Some(path.to_owned())),
            Ok(_) => Err(std::io::Error::other("Invalid rollout path").into()),
            Err(error) if complete && error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    async fn thread_list(&self, use_state_db_only: bool) -> ExecutorResult<ThreadList> {
        let task = {
            let mut state = self.0.state.borrow_mut();
            if state.closed {
                return Err(closed_error());
            }
            if let Some((_, client)) = &state.client {
                client.require_exit_observation()?;
            }
            if let Some((_, task)) = state.thread_lists.get(&use_state_db_only) {
                task.clone()
            } else {
                let utility = self.clone();
                let generation = state.next_generation;
                state.next_generation += 1;
                let forget = defer({
                    let utility = Rc::downgrade(&self.0);
                    move || {
                        if let Some(utility) = utility.upgrade()
                            && let Ok(mut state) = utility.state.try_borrow_mut()
                            && state
                                .thread_lists
                                .get(&use_state_db_only)
                                .is_some_and(|(id, _)| *id == generation)
                        {
                            state.thread_lists.shift_remove(&use_state_db_only);
                        }
                    }
                });
                let logger = self.0.logger.clone();
                let task = contain_future(THREAD_LIST_SITE, async move {
                    let result = utility
                        .load_thread_list_cache(use_state_db_only)
                        .await
                        .map_err(Rc::from);
                    test_fault::maybe_panic(THREAD_LIST_SETTLE_SITE);
                    if result.is_ok() {
                        forget.disarm();
                    }
                    result
                })
                .map(move |contained| {
                    contained.unwrap_or_else(|report| {
                        report.log_agent(logger.as_ref(), "Codex thread list load panicked", &[]);
                        Err(Rc::new(NamedError {
                            name: "Error".to_owned(),
                            message: report.summary(),
                            code: None,
                        }) as Rc<dyn Error>)
                    })
                })
                .boxed_local()
                .shared();
                state
                    .thread_lists
                    .insert(use_state_db_only, (generation, task.clone()));
                tokio::task::spawn_local(task.clone());
                task
            }
        };
        task.await.map_err(shared_error)
    }

    pub async fn with_utility_client<T, Fut>(
        &self,
        mut operation: impl FnMut(CodexAppServerClient) -> Fut,
    ) -> ExecutorResult<T>
    where
        Fut: Future<Output = ExecutorResult<T>>,
    {
        let _queued = self.0.queue.lock().await;
        let mut attempt = 0;
        loop {
            let client = self.utility_client().await?;
            match operation(client).await {
                Err(error) if attempt < 3 && is_utility_overload(error.as_ref()) => {
                    attempt += 1;
                    sleep(Duration::from_millis(25 * attempt)).await;
                }
                result => return result,
            }
        }
    }

    pub async fn shutdown(&self) -> Result<(), UnconfirmedProcessExit> {
        let (client, lists) = {
            let mut state = self.0.state.borrow_mut();
            state.closed = true;
            (
                state.client.clone(),
                std::mem::take(&mut state.thread_lists),
            )
        };
        drop(lists);
        if let Some((generation, client)) = client {
            let shutdown = client.shutdown().await;
            if let Err(error) = shutdown {
                self.0.logger.warn(
                    "Codex app-server shutdown failed",
                    Some(&IndexMap::from([(
                        "error".into(),
                        Opaque::from_value(json!(error.to_string())),
                    )])),
                );
            } else {
                self.remove_client(generation);
            }
            if client.has_unconfirmed_exit() {
                return Err(UnconfirmedProcessExit::new(vec![
                    "app-server utility".to_owned(),
                ]));
            }
        }
        Ok(())
    }

    async fn utility_client(&self) -> ExecutorResult<CodexAppServerClient> {
        let (generation, client) = {
            let mut state = self.0.state.borrow_mut();
            if state.closed {
                return Err(closed_error());
            }
            if let Some((generation, client)) = &state.client {
                (*generation, client.clone())
            } else {
                let client = (self.0.create_client)()?;
                client.retire_on_confirmed_exit();
                let generation = state.next_generation;
                state.next_generation += 1;
                let utility = Rc::downgrade(&self.0);
                wire_client(&client, self.0.logger.clone(), move |client, event| {
                    if let CodexAppServerEvent::ServerRequest(request) = event
                        && let Some(utility) = utility.upgrade()
                    {
                        return if is_approval_request(request) {
                            deny_unowned_approval(client, utility.logger.as_ref(), request)
                        } else {
                            reject_unsupported_request(client, request)
                        };
                    }
                    if matches!(
                        event,
                        CodexAppServerEvent::Exit(CodexAppServerExit::Exited(_))
                    ) && let Some(utility) = utility.upgrade()
                    {
                        Self(utility).remove_client(generation);
                    }
                    Ok(())
                });
                state.client = Some((generation, client.clone()));
                (generation, client)
            }
        };
        client.connect().await?;
        let state = self.0.state.borrow();
        if state.closed
            || state
                .client
                .as_ref()
                .is_none_or(|(id, _)| *id != generation)
        {
            return Err(closed_error());
        }
        Ok(client)
    }

    fn remove_client(&self, generation: u64) {
        let removed = {
            let mut state = self.0.state.borrow_mut();
            if state
                .client
                .as_ref()
                .is_some_and(|(id, _)| *id == generation)
            {
                state.client.take()
            } else {
                None
            }
        };
        drop(removed);
    }

    async fn load_thread_list_cache(&self, use_state_db_only: bool) -> ExecutorResult<ThreadList> {
        test_fault::maybe_panic(THREAD_LIST_SITE);
        let mut threads = IndexMap::new();
        let mut valid = true;
        let mut cursor = None;
        for _ in 0..20 {
            let parameters = Rc::new(ThreadListRequest {
                cursor,
                limit: 500,
                sort_key: "updated_at",
                sort_direction: "desc",
                archived: false,
                use_state_db_only,
            });
            let response = self
                .with_utility_client(|client| {
                    let parameters = parameters.clone();
                    async move {
                        client
                            .request("thread/list", Some(&*parameters), None)
                            .await
                    }
                })
                .await?;
            if let Some(page) = response["data"].as_array() {
                for thread in page {
                    if let Some(id) = thread["id"].as_str() {
                        threads.insert(id.into(), Opaque::from_value(thread.clone()));
                    } else {
                        valid = false;
                    }
                }
            } else {
                valid = false;
            }
            valid &= response["nextCursor"].is_null() || response["nextCursor"].is_string();
            cursor = response["nextCursor"]
                .as_str()
                .filter(|cursor| !cursor.is_empty())
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        Ok(ThreadList {
            threads: Rc::new(threads),
            complete: valid && cursor.is_none(),
        })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ThreadListRequest {
    cursor: Option<String>,
    limit: u16,
    sort_key: &'static str,
    sort_direction: &'static str,
    archived: bool,
    use_state_db_only: bool,
}

fn closed_error() -> Box<dyn Error> {
    Box::new(std::io::Error::other(
        "Codex app-server client is shut down",
    ))
}
