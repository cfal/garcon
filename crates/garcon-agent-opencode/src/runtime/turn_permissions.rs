use garcon_contract::chat_modes::PermissionMode;
use garcon_interface::errors::{AgentIntegrationError, AgentIntegrationErrorCode};
use tokio::time::{Instant, timeout_at};
use tokio_util::{sync::CancellationToken, task::AbortOnDropHandle};

use crate::request_control::deadline_delay;

use super::{
    super::{
        operation_routes::Route, permissions::map_permission_mode,
        sdk_result::throw_open_code_result_error,
    },
    sessions::session_params,
    *,
};

pub(super) struct PermissionWrite {
    pub(super) generation: u64,
    deadline: Instant,
    drained: CancellationToken,
    _task: AbortOnDropHandle<()>,
}

impl PermissionWrite {
    pub(super) fn keeps_instance_alive(&self) -> bool {
        Instant::now() < self.deadline
    }
}

fn pending_write() -> Box<dyn Error> {
    AgentIntegrationError::new(
        AgentIntegrationErrorCode::TIMEOUT,
        "OpenCode permission update timed out. Retry after the pending update settles.",
        true,
        None,
    )
    .into()
}

impl OpenCodeRuntime {
    pub(super) fn assert_permission_write_settled(&self, id: &str) -> ExecutorResult<()> {
        if self.state.borrow().permission_writes.contains_key(id) {
            return Err(pending_write());
        }
        Ok(())
    }

    pub(super) async fn wait_for_permission_write(
        &self,
        id: &str,
        signal: &AbortSignal,
    ) -> ExecutorResult<()> {
        let drained = self
            .state
            .borrow()
            .permission_writes
            .get(id)
            .map(|write| write.drained.clone());
        if let Some(drained) = drained {
            tokio::select! {
                () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
                result = tokio::time::timeout(deadline_delay(self.options.request_timeout), drained.cancelled()) => result.map_err(|_| pending_write())?,
            }
        }
        Ok(())
    }

    pub(super) async fn install_turn_permissions(
        self: &Rc<Self>,
        instance: &Rc<OpenCodeInstance>,
        route: &Route,
        scope: &OpenCodeRequestScope,
        signal: &AbortSignal,
    ) -> ExecutorResult<()> {
        let id = &route.session_id;
        let current = || {
            self.assert_instance_current(instance)?;
            self.assert_permission_write_settled(id)?;
            self.session(id)
                .filter(|session| {
                    let data = session.borrow();
                    data.turn == route.turn
                        && data.status == SessionStatus::Running
                        && data.aborting != Some(true)
                        && data.directory == scope.directory
                })
                .ok_or_else(|| error("Error", "OpenCode session changed during permission update"))
        };
        let session = current()?;
        let generation = self.generation();
        let mode = route.permission_mode;
        let installed = session
            .borrow()
            .installed_permissions
            .filter(|(owner, _)| *owner == generation);
        if installed.is_some_and(|(_, prior)| prior == mode) {
            return Ok(());
        }
        let fresh = map_permission_mode(mode.as_str());
        if installed.is_some_and(|(_, prior)| map_permission_mode(prior.as_str()) == fresh) {
            return Ok(());
        }
        let fresh = fresh
            .into_iter()
            .map(|rule| json!(rule))
            .collect::<Vec<_>>();
        let read = async |operation, label, params| -> ExecutorResult<Value> {
            current()?;
            let result = self
                .scoped_request(
                    label,
                    instance.client.clone(),
                    operation,
                    params,
                    scope,
                    OpenCodeRequestControl {
                        signal: Some(signal.clone()),
                        ..Default::default()
                    },
                )
                .await?;
            throw_open_code_result_error(&result, label)?;
            result.into_data().ok_or_else(invalid_rules)
        };
        let desired = Some((generation, mode));
        let existing = if installed.is_none() {
            let data = read(
                OpenCodeRequest::SessionGet,
                "OpenCode session permissions",
                session_params(id),
            )
            .await?;
            if session_rules(&data, id)? == fresh {
                current()?.borrow_mut().installed_permissions = desired;
                return signal.throw_if_aborted();
            }
            Some(data)
        } else {
            None
        };
        let rules = if mode == PermissionMode::BypassPermissions {
            fresh
        } else {
            let config = read(
                OpenCodeRequest::ConfigGet,
                "OpenCode configuration",
                Map::new(),
            )
            .await?;
            let agents = read(OpenCodeRequest::AgentList, "OpenCode agents", Map::new()).await?;
            restored_rules(&config, &agents, fresh)?
        };
        signal.throw_if_aborted()?;
        if let Some(data) = existing
            && session_rules(&data, id)?.ends_with(&rules)
        {
            current()?.borrow_mut().installed_permissions = desired;
            return Ok(());
        }
        current()?.borrow_mut().installed_permissions = None;
        self.write_turn_permissions(instance, route, scope, &rules)
            .await?;
        current()?.borrow_mut().installed_permissions = desired;
        signal.throw_if_aborted()
    }

    async fn write_turn_permissions(
        self: &Rc<Self>,
        instance: &Rc<OpenCodeInstance>,
        route: &Route,
        scope: &OpenCodeRequestScope,
        rules: &[Value],
    ) -> ExecutorResult<()> {
        let id = &route.session_id;
        let mut params = session_params(id);
        params.insert("permission".to_owned(), Value::Array(rules.to_vec()));
        let parameters = with_open_code_request_scope(params, scope);
        let deadline = Instant::now() + deadline_delay(self.options.request_timeout);
        let receive = self.start_permission_write(instance, id, parameters, deadline)?;
        let update = timeout_at(deadline, receive)
            .await
            .map_err(|_| pending_write())?
            .map_err(|_| error("Error", "OpenCode server ended during permission update"))??;
        throw_open_code_result_error(&update, "Failed to update OpenCode session permissions")?;
        if !session_rules(&update["data"], id)?.ends_with(rules) {
            return Err(invalid_rules());
        }
        Ok(())
    }

    fn start_permission_write(
        self: &Rc<Self>,
        instance: &OpenCodeInstance,
        id: &str,
        parameters: Map<String, Value>,
        deadline: Instant,
    ) -> ExecutorResult<oneshot::Receiver<ExecutorResult<OpenCodeSdkResult>>> {
        let drained = CancellationToken::new();
        let done = drained.clone().drop_guard();
        let owner = Rc::downgrade(self);
        let key = id.to_owned();
        let client = instance.client.clone();
        let termination = instance
            .server
            .as_ref()
            .and_then(|server| server.termination.clone());
        let (send, receive) = oneshot::channel();
        self.assert_permission_write_settled(id)?;
        let generation = self.generation();
        let task = spawn_local(async move {
            let _done = done;
            let _remove = defer(|| {
                if let Some(runtime) = owner.upgrade() {
                    runtime
                        .state
                        .borrow_mut()
                        .permission_writes
                        .shift_remove(&key);
                }
            });
            let signal = AbortSignal::new();
            let exited = async {
                if let Some(termination) = termination {
                    termination.await;
                } else {
                    futures::future::pending::<()>().await;
                }
            };
            tokio::pin!(exited);
            let result = tokio::select! {
                () = &mut exited => return,
                result = client.request(OpenCodeRequest::SessionUpdate, parameters, &signal) => result,
            };
            let replied = result
                .as_ref()
                .is_ok_and(|result| result.get("response").is_some());
            if !replied
                && let Some(runtime) = owner.upgrade()
                && let Some(write) = runtime.state.borrow_mut().permission_writes.get_mut(&key)
            {
                write.deadline = Instant::now();
            }
            let _ = send.send(result);
            if !replied {
                exited.await;
            }
        });
        self.state.borrow_mut().permission_writes.insert(
            id.to_owned(),
            PermissionWrite {
                generation,
                deadline,
                drained,
                _task: AbortOnDropHandle::new(task),
            },
        );
        Ok(receive)
    }
}

pub(super) fn confirm_created_permissions(
    result: &OpenCodeSdkResult,
    expected: &Value,
) -> ExecutorResult<()> {
    if result["data"]["permission"] != *expected {
        return Err(error(
            "Error",
            "OpenCode did not confirm new session permissions",
        ));
    }
    Ok(())
}

fn invalid_rules() -> Box<dyn Error> {
    error("Error", "OpenCode did not confirm session permissions")
}

fn session_rules<'a>(session: &'a Value, id: &str) -> ExecutorResult<&'a [Value]> {
    if session["id"] != id {
        return Err(invalid_rules());
    }
    match session.get("permission") {
        None => Ok(&[]),
        Some(Value::Array(rules)) => Ok(rules),
        _ => Err(invalid_rules()),
    }
}

fn default_agent<'a>(config: &'a Value, agents: &'a Value) -> ExecutorResult<&'a Value> {
    let config = config.as_object().ok_or_else(invalid_rules)?;
    let agents = agents.as_array().ok_or_else(invalid_rules)?;
    let configured = config.get("agent").and_then(Value::as_object);
    let requested = match config.get("default_agent") {
        None | Some(Value::Null) => None,
        Some(Value::String(key)) if key.is_empty() => None,
        Some(Value::String(key)) => Some(key.as_str()),
        Some(_) => return Err(invalid_rules()),
    };
    let builtins = [
        "build",
        "plan",
        "general",
        "explore",
        "compaction",
        "title",
        "summary",
    ];
    let mut keys = builtins.map(str::to_owned).to_vec();
    if let Some(entries) = configured {
        keys.extend(
            entries
                .keys()
                .filter(|key| !builtins.contains(&key.as_str()))
                .cloned(),
        );
    }
    garcon_js::sort_object_keys(&mut keys);
    let lookup = |key: &str| -> ExecutorResult<Option<&Value>> {
        let entry = configured.and_then(|entries| entries.get(key));
        if entry.is_some_and(|agent| agent["disable"] == true)
            || (entry.is_none() && !builtins.contains(&key))
        {
            return Ok(None);
        }
        let name = entry
            .and_then(|agent| agent["name"].as_str())
            .unwrap_or(key);
        let mut matches = agents.iter().filter(|agent| agent["name"] == name);
        let found = matches.next();
        if matches.next().is_some() {
            return Err(invalid_rules());
        }
        Ok(found)
    };
    for key in keys {
        if requested.is_some_and(|name| name != key) {
            continue;
        }
        let Some(agent) = lookup(&key)? else {
            continue;
        };
        if agent["hidden"] == true || agent["mode"] == "subagent" {
            continue;
        }
        let message_agent = agent["name"].as_str().ok_or_else(invalid_rules)?;
        return lookup(message_agent)?.ok_or_else(invalid_rules);
    }
    Err(invalid_rules())
}

fn restored_rules(
    config: &Value,
    agents: &Value,
    overrides: Vec<Value>,
) -> ExecutorResult<Vec<Value>> {
    let rules = default_agent(config, agents)?["permission"]
        .as_array()
        .ok_or_else(invalid_rules)?;
    if !rules
        .iter()
        .any(|rule| rule["permission"] == "*" && rule["pattern"] == "*")
        || rules.iter().any(|rule| {
            !rule["permission"].is_string()
                || !rule["pattern"].is_string()
                || !matches!(rule["action"].as_str(), Some("allow" | "deny" | "ask"))
        })
    {
        return Err(invalid_rules());
    }
    let mut restored = rules.clone();
    restored.extend(overrides);
    Ok(restored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_the_selected_agents_ordered_rules_before_mode_overrides() -> ExecutorResult<()> {
        let rules = json!([
            {"permission":"*","pattern":"*","action":"allow"},
            {"permission":"read","pattern":"*.env","action":"ask"},
            {"permission":"read","pattern":"*private.txt","action":"deny"},
            {"permission":"external_directory","pattern":"*","action":"ask"}
        ]);
        let agents = json!([{"name":"build"}, {"name":"custom","permission":rules}]);
        let result = restored_rules(
            &json!({"default_agent":"custom","agent":{"custom":{}}}),
            &agents,
            map_permission_mode("default")
                .into_iter()
                .map(|rule| json!(rule))
                .collect(),
        )?;
        assert_eq!(
            json!(result),
            json!([
                rules[0], rules[1], rules[2], rules[3],
                {"permission":"edit","pattern":"*","action":"ask"},
                {"permission":"bash","pattern":"*","action":"ask"},
                {"permission":"webfetch","pattern":"*","action":"ask"}
            ])
        );
        Ok(())
    }

    #[test]
    fn selects_visible_primary_agents_in_native_order() -> ExecutorResult<()> {
        let agents = json!([
            {"name":"alpha","mode":"primary"},
            {"name":"zulu","mode":"primary"},
            {"name":"general","mode":"subagent"},
            {"name":"build","mode":"primary","hidden":true},
            {"name":"plan","mode":"primary"}
        ]);
        let config = json!({"agent":{"zulu":{}, "alpha":{}}});
        assert_eq!(default_agent(&config, &agents)?["name"], "plan");
        let custom = json!([agents[0], agents[1], agents[2]]);
        assert_eq!(default_agent(&config, &custom)?["name"], "zulu");
        for name in ["general", "build", "missing"] {
            assert!(default_agent(&json!({"default_agent":name}), &agents).is_err());
        }
        Ok(())
    }

    #[test]
    fn resolves_display_names_and_js_key_order_for_default_agents() -> ExecutorResult<()> {
        let agents = json!([{"name":"custom"},{"name":"1"},{"name":"builder"},{"name":"build"},{"name":"plan"}]);
        for unset in [Value::Null, json!("")] {
            let config = json!({"default_agent":unset,"agent":{"build":{"name":"builder"},"builder":{"name":"build"}}});
            assert_eq!(default_agent(&config, &agents)?["name"], "build");
        }
        let mut config = json!({"agent":{"build":{"name":"builder"},"builder":{"name":"build"},"1":{"name":"custom"},"custom":{"name":"1"}}});
        assert_eq!(default_agent(&config, &agents)?["name"], "1");
        config["default_agent"] = json!("build");
        assert_eq!(default_agent(&config, &agents)?["name"], "build");
        config["default_agent"] = json!(1);
        assert!(default_agent(&config, &agents).is_err());
        Ok(())
    }

    #[test]
    fn rejects_missing_disabled_or_ambiguous_message_agents() -> ExecutorResult<()> {
        let mut config = json!({"agent":{"build":{"name":"alias"}}});
        let agents = json!([{"name":"alias"},{"name":"plan"}]);
        assert!(default_agent(&config, &agents).is_err());
        config["agent"]["alias"] = json!({"name":"other","disable":true});
        assert!(default_agent(&config, &agents).is_err());
        config["agent"]["alias"] = json!({"name":"other"});
        let duplicates = json!([{"name":"alias"},{"name":"other"},{"name":"other"}]);
        assert!(default_agent(&config, &duplicates).is_err());
        config["agent"]["build"]["disable"] = json!(true);
        assert_eq!(default_agent(&config, &agents)?["name"], "plan");
        Ok(())
    }

    #[test]
    fn rejects_missing_or_malformed_agent_rules() {
        for agents in [
            json!([]),
            json!([{"name":"build","permission":[{}]}]),
            json!([{"name":"build","permission":[{"permission":"read","pattern":"*","action":"allow"}]}]),
        ] {
            assert!(restored_rules(&json!({}), &agents, Vec::new()).is_err());
        }
    }
}
