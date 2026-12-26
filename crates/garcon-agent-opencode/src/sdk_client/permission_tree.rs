use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
};

use futures::{StreamExt, TryStreamExt, stream};
use garcon_base::{event_loop::EventLoopSteps, panic_containment::defer};
use tokio_util::sync::CancellationToken;

use super::{
    AbortSignal, ExecutorResult, Map, OpenCodeRequest as Op, OpenCodeSdkClient, Rc, Value, error,
    json, session_params, throw_open_code_result_error,
};

pub(super) const CHILD_LIMIT: usize = 10_000;

pub(crate) type PermissionWrites = Rc<RefCell<HashMap<String, PermissionWrite>>>;

pub(crate) enum PermissionWrite {
    Pending,
    Unconfirmed(Value),
}

pub(super) struct Tree {
    pub(super) changed: CancellationToken,
    agents: RefCell<Vec<Value>>,
    dirty: std::cell::Cell<bool>,
    requested: Value,
    agent: RefCell<Value>,
    observed: RefCell<HashMap<String, Value>>,
    members: RefCell<HashMap<String, Rc<Value>>>,
    ready: std::cell::Cell<bool>,
}

impl Tree {
    pub(super) fn confirmed(&self) -> bool {
        self.ready.get() && !self.dirty.get()
    }

    fn matches_agent(&self, root: &str, selected: &Value) -> bool {
        if self
            .requested
            .as_array()
            .is_some_and(|rules| agent_independent(rules))
        {
            return true;
        }
        let agents = self.agents.borrow();
        let Some(agent) = agents
            .iter()
            .find(|a| selected.is_string() && a["id"] == *selected)
        else {
            return false;
        };
        effective_rules(&self.requested, agent, &agents).is_ok_and(|rules| {
            self.members
                .borrow()
                .get(root)
                .is_some_and(|current| same_rules(current, &rules))
        })
    }
}

#[derive(Default)]
pub(super) struct PermissionTrees {
    entries: RefCell<HashMap<String, Rc<Tree>>>,
    checking_idle: RefCell<HashSet<String>>,
}

impl PermissionTrees {
    fn begin(&self, id: &str, requested: &Value) -> Rc<Tree> {
        let mut entries = self.entries.borrow_mut();
        if let Some(tree) = entries
            .get(id)
            .filter(|t| t.confirmed() && t.requested == *requested)
        {
            tree.ready.set(false);
            return tree.clone();
        }
        if entries.len() >= 64 {
            entries.retain(|_, tree| Rc::strong_count(tree) > 1);
        }
        let tree = Rc::new(Tree {
            requested: requested.clone(),
            agent: RefCell::default(),
            observed: RefCell::default(),
            members: RefCell::default(),
            ready: Default::default(),
            dirty: Default::default(),
            changed: CancellationToken::new(),
            agents: RefCell::default(),
        });
        entries.insert(id.to_owned(), tree.clone());
        tree
    }

    pub(super) fn observe(&self, event: &Value) {
        let data = &event["data"];
        let kind = event["type"].as_str();
        if kind == Some("session.execution.started")
            && let Some(id) = data["sessionID"].as_str()
        {
            self.checking_idle.borrow_mut().remove(id);
            return;
        }
        for (root, tree) in self.entries.borrow().iter() {
            match kind {
                Some("server.connected" | "agent.updated") => {
                    tree.dirty.set(true);
                    tree.agents.borrow_mut().clear();
                }
                Some("session.agent.selected") if data["sessionID"] == *root => {
                    tree.dirty.set(true);
                    if !tree.matches_agent(root, &data["agent"]) {
                        tree.changed.cancel();
                    }
                }
                Some("session.created" | "session.permissions") => {
                    let Some(id) = data["sessionID"].as_str() else {
                        continue;
                    };
                    if !tree.ready.get() {
                        tree.observed
                            .borrow_mut()
                            .insert(id.into(), data["permissions"].clone());
                    }
                    let mut members = tree.members.borrow_mut();
                    if kind == Some("session.created") {
                        let Some(parent) = data["parentID"].as_str() else {
                            continue;
                        };
                        if parent == root || members.contains_key(parent) {
                            tree.dirty.set(true);
                        }
                        if tree.ready.get()
                            && let Some(inherited) = members.get(parent).cloned()
                        {
                            members.insert(id.into(), child_rules(id, data, &inherited));
                        }
                    }
                    if members
                        .get(id)
                        .is_some_and(|expected| !same_rules(&data["permissions"], expected))
                    {
                        tree.dirty.set(true);
                        tree.changed.cancel();
                    }
                }
                _ => {}
            }
        }
    }
}

pub(super) fn pending_write() -> Box<dyn std::error::Error> {
    error(
        "Error",
        "OpenCode permissions are still being updated. Retry the turn.",
    )
}

pub(super) fn native_rules(input: &[Value]) -> Value {
    Value::Array(input.iter().map(|rule|{
        json!({"action":rule["permission"],"resource":rule["pattern"],"effect":rule["action"]})
    }).collect())
}

fn invalid() -> Box<dyn std::error::Error> {
    error("Error", "Could not confirm OpenCode session permissions")
}

fn browser_grant(rule: &Value) -> bool {
    rule["effect"] == "allow"
        && matches!(
            (rule["action"].as_str(), rule["resource"].as_str()),
            (Some("browser"), Some("*")) | (Some("skill"), Some("browser"))
        )
}

fn same_rules(actual: &Value, expected: &Value) -> bool {
    let (Some(actual), Some(expected)) = (actual.as_array(), expected.as_array()) else {
        return false;
    };
    let managed = |rule: &&Value| !browser_grant(rule);
    actual
        .iter()
        .filter(managed)
        .eq(expected.iter().filter(managed))
}

pub(super) fn preserve_browser_grants(mut rules: Value, current: &Value) -> Value {
    if let Some(target) = rules.as_array_mut() {
        target.retain(|rule| !browser_grant(rule));
        if let Some(current) = current.as_array() {
            target.extend(current.iter().filter(|rule| browser_grant(rule)).cloned());
        }
    }
    rules
}

fn matches_action(pattern: &str, action: &str) -> bool {
    let action: Vec<_> = action.replace('\\', "/").chars().collect();
    let mut matched = vec![false; action.len() + 1];
    matched[0] = true;
    let pattern = pattern.replace('\\', "/");
    for (offset, token) in pattern.char_indices() {
        if &pattern[offset..] == " *" && matched[action.len()] {
            return true;
        }
        if token == '*' {
            for i in 1..matched.len() {
                matched[i] |= matched[i - 1];
            }
        } else {
            for (i, ch) in action.iter().enumerate().rev() {
                matched[i + 1] = matched[i]
                    && (token == '?'
                        || token == *ch
                        || (cfg!(windows) && token.eq_ignore_ascii_case(ch)));
            }
            matched[0] = false;
        }
    }
    matched[action.len()]
}

fn universal(rule: &Value) -> bool {
    rule["resource"].as_str().is_some_and(|pattern| {
        let stars = pattern.strip_suffix(" *").unwrap_or(pattern);
        !stars.is_empty() && stars.bytes().all(|b| b == b'*')
    })
}

fn applies(rule: &Value, action: &str) -> bool {
    rule["action"]
        .as_str()
        .is_some_and(|pattern| matches_action(pattern, action))
}

fn folder_exception(rule: &Value) -> Value {
    json!({"action":"external_directory","resource":rule["resource"],"effect":rule["effect"]})
}

fn active_folders(permissions: &[Value]) -> Vec<&Value> {
    let start = permissions
        .iter()
        .rposition(|rule| applies(rule, "external_directory") && universal(rule))
        .unwrap_or_default();
    permissions[start..]
        .iter()
        .filter(|rule| applies(rule, "external_directory"))
        .collect()
}

fn folder_prefix(rule: &Value) -> String {
    let resource = rule["resource"].as_str().unwrap_or_default();
    resource
        .split(['*', '?'])
        .next()
        .unwrap_or_default()
        .replace('\\', "/")
        .to_lowercase()
}

fn overlaps(a: &Value, b: &Value) -> bool {
    let left = folder_prefix(a);
    let right = folder_prefix(b);
    left.starts_with(&right) || right.starts_with(&left)
}

fn folder_rules(base: &[Value], agent: &Value, agents: &[Value]) -> ExecutorResult<Vec<Value>> {
    let folders = |rule: &&Value| applies(rule, "external_directory");
    let mut rules: Vec<_> = base
        .iter()
        .skip(1)
        .filter(folders)
        .map(folder_exception)
        .collect();
    let mine = active_folders(base);
    let mut restrict_grants = false;
    let mut extra = Vec::new();
    for other in agents
        .iter()
        .filter(|other| other["mode"] != "primary" && other["id"] != agent["id"])
    {
        let permissions = other["permissions"].as_array().ok_or_else(invalid)?;
        let theirs = active_folders(permissions);
        let shared = mine
            .iter()
            .zip(&theirs)
            .take_while(|(a, b)| {
                a["effect"] == b["effect"]
                    && (a["resource"] == b["resource"] || universal(a) && universal(b))
            })
            .count();
        for (index, rule) in theirs.into_iter().enumerate() {
            if rule["effect"] == "allow" {
                continue;
            }
            if index < shared
                && !mine[shared..]
                    .iter()
                    .any(|later| later["effect"] != "deny" && overlaps(rule, later))
            {
                continue;
            }
            if universal(rule) || rule["effect"] == "ask" {
                restrict_grants = true;
            } else {
                let restriction = folder_exception(rule);
                if !extra.contains(&restriction) {
                    extra.push(restriction);
                }
            }
        }
    }
    if restrict_grants {
        for rule in &mut rules {
            if rule["effect"] == "allow" {
                rule["effect"] = json!("ask");
            }
        }
    }
    rules.extend(extra);
    Ok(rules)
}

fn agent_independent(input: &[Value]) -> bool {
    input
        .iter()
        .any(|r| r["permission"] == "*" || r["permission"] == "shell" && r["action"] == "allow")
}

fn effective_rules(requested: &Value, agent: &Value, agents: &[Value]) -> ExecutorResult<Value> {
    let base = agent["permissions"]
        .as_array()
        .ok_or_else(|| error("Error", "Missing OpenCode agent rules"))?;
    if base.first() != Some(&json!({"action":"*","resource":"*","effect":"allow"})) {
        return Err(error("Error", "Unrecognized OpenCode agent permissions"));
    }
    let mut result = Vec::new();
    for rule in requested.as_array().ok_or_else(invalid)? {
        let action = rule["permission"].as_str().ok_or_else(invalid)?;
        let effect = &rule["action"];
        if effect == "allow"
            && base
                .iter()
                .rev()
                .filter(|item| applies(item, action))
                .take_while(|item| item["effect"] == "allow")
                .any(universal)
        {
            continue;
        }
        result.push(json!({"action":action,"resource":rule["pattern"],"effect":effect}));
        if action == "external_directory" && effect == "ask" {
            result.extend(folder_rules(base, agent, agents)?);
        }
    }
    Ok(Value::Array(result))
}

fn child_rules(id: &str, child: &Value, parent: &Rc<Value>) -> Rc<Value> {
    let marker = &child["metadata"]["codemodeAgent"];
    if marker["childID"] == id && (marker["structured"] == true || marker["kind"] == "worker") {
        let mut rules = parent.as_array().cloned().unwrap_or_default();
        rules.push(json!({"action":"structured_output","resource":"*","effect":"allow"}));
        return Rc::new(Value::Array(rules));
    }
    parent.clone()
}

impl OpenCodeSdkClient {
    async fn ensure_rules(
        &self,
        id: &str,
        parent: Option<&str>,
        current: Option<&Value>,
        observed: Option<&Value>,
        rules: &Value,
        signal: &AbortSignal,
    ) -> ExecutorResult<()> {
        signal.throw_if_aborted()?;
        let unchanged = current.map_or_else(
            || rules.as_array().is_some_and(Vec::is_empty),
            |value| same_rules(value, rules),
        );
        let changed_after_loss = match self.writes.borrow().get(id) {
            None if unchanged && observed.is_none_or(|latest| same_rules(latest, rules)) => {
                return Ok(());
            }
            None => false,
            Some(PermissionWrite::Pending) => return Err(pending_write()),
            Some(PermissionWrite::Unconfirmed(previous)) => !same_rules(previous, rules),
        };
        let child = parent.is_some();
        let client = self.clone();
        let key = id.to_owned();
        let mut target =
            preserve_browser_grants(rules.clone(), observed.or(current).unwrap_or(&Value::Null));
        let prior = self
            .writes
            .borrow_mut()
            .insert(key.clone(), PermissionWrite::Pending);
        let task = tokio::task::spawn_local(async move {
            let restore = defer(|| {
                let mut writes = client.writes.borrow_mut();
                writes.remove(&key);
                if let Some(old) = prior {
                    writes.insert(key.clone(), old);
                }
            });
            if changed_after_loss {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                let latest = tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    client.successful(Op::SessionGet, session_params(&key), &AbortSignal::new()),
                )
                .await??;
                if latest["id"] != key {
                    return Err(invalid());
                }
                target = preserve_browser_grants(target, &latest["permissions"]);
            }
            let mut params = session_params(&key);
            params.insert("permissions".into(), target.clone());
            let mut headers = client.headers(true).await?;
            headers.insert(
                super::header::CONNECTION,
                super::header::HeaderValue::from_static("close"),
            );
            if child {
                let checking = &client.trees.checking_idle;
                checking.borrow_mut().insert(key.clone());
                let _clear = defer(|| {
                    checking.borrow_mut().remove(&key);
                });
                tokio::time::timeout(
                    std::time::Duration::from_secs(10),
                    client.check_inactive(&key, &AbortSignal::new()),
                )
                .await??;
                if !checking.borrow().contains(&key) {
                    return Err(super::native_work_pending());
                }
            }
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                client.send(Op::SessionUpdate, params, headers, &AbortSignal::new()),
            )
            .await;
            restore.disarm();
            if result
                .as_ref()
                .is_ok_and(|reply| reply.as_ref().is_ok_and(|r| r.get("response").is_some()))
            {
                client.writes.borrow_mut().remove(&key);
            } else {
                client
                    .writes
                    .borrow_mut()
                    .insert(key.clone(), PermissionWrite::Unconfirmed(target));
            }
            let result = result??;
            throw_open_code_result_error(&result, "OpenCode permission update failed")?;
            if result["response"]["status"] != 204 {
                return Err(error(
                    "Error",
                    "Unexpected OpenCode permission update status",
                ));
            }
            Ok(())
        });
        tokio::select! {
            biased;
            () = signal.token().cancelled() => return Err(signal.abort_reason().into()),
            result = task => result??,
        }
        signal.throw_if_aborted()
    }

    pub(super) async fn session_rules(
        &self,
        id: &str,
        source: &Value,
        requested: &Value,
        signal: &AbortSignal,
    ) -> ExecutorResult<(Value, Vec<Value>)> {
        if source["id"] != id {
            return Err(error("Error", "Unexpected OpenCode session identity"));
        }
        let input = requested.as_array().ok_or_else(invalid)?;
        if agent_independent(input) {
            return Ok((native_rules(input), Vec::new()));
        }
        let params = Map::from_iter([(
            "location[directory]".into(),
            source["location"]["directory"].clone(),
        )]);
        let agents = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let plugins = self.successful(Op::Plugins, params.clone(), signal).await?;
                if let Some(config) = plugins
                    .as_array()
                    .ok_or_else(invalid)?
                    .iter()
                    .find(|plugin| plugin["id"] == "opencode.config.agent")
                {
                    if config["state"]["status"] != "active" {
                        return Err(invalid());
                    }
                    return self.successful(Op::Agents, params, signal).await;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await??;
        let Value::Array(entries) = agents else {
            return Err(invalid());
        };
        let agent = match source["agent"].as_str() {
            Some(key) => entries.iter().find(|a| a["id"] == key),
            None => entries.first(),
        }
        .ok_or_else(|| error("Error", "OpenCode session agent is unavailable"))?;
        Ok((effective_rules(requested, agent, &entries)?, entries))
    }

    pub(super) async fn prepare_session(
        &self,
        id: &str,
        params: &Map<String, Value>,
        requested: Option<&Value>,
        signal: &AbortSignal,
    ) -> ExecutorResult<(Value, Option<String>, Option<Rc<Tree>>)> {
        for _ in 0..3 {
            let tree = requested.map(|rules| self.trees.begin(id, rules));
            let cleanup = defer(|| {
                if let Some(current) = &tree {
                    self.trees
                        .entries
                        .borrow_mut()
                        .retain(|_, entry| !Rc::ptr_eq(entry, current));
                }
            });
            let source = self.session_source(id, params, signal).await?;
            let notice = self.check_idle(id, &source, signal).await?;
            if let Some(tree) = &tree {
                self.confirm_permissions(id, &source, tree, signal).await?;
                if tree.dirty.get() {
                    continue;
                }
                tree.observed.borrow_mut().clear();
                tree.ready.set(true);
            }
            cleanup.disarm();
            drop(cleanup);
            return Ok((source, notice, tree));
        }
        Err(error(
            "Error",
            "OpenCode permissions kept changing during verification. Retry the turn.",
        ))
    }

    async fn install_rules(
        &self,
        id: &str,
        source: &Value,
        rules: &Rc<Value>,
        tree: &Tree,
        signal: &AbortSignal,
    ) -> ExecutorResult<()> {
        if tree
            .members
            .borrow_mut()
            .insert(id.into(), rules.clone())
            .is_some()
        {
            return Err(error("Error", "Invalid OpenCode child session"));
        }
        let observed = tree.observed.borrow_mut().remove(id);
        self.ensure_rules(
            id,
            source["parentID"].as_str(),
            source.get("permissions"),
            observed.as_ref(),
            rules,
            signal,
        )
        .await
    }

    async fn confirm_permissions(
        &self,
        id: &str,
        source: &Value,
        tree: &Tree,
        signal: &AbortSignal,
    ) -> ExecutorResult<()> {
        if source["id"] != id {
            return Err(invalid());
        }
        if tree
            .members
            .borrow()
            .get(id)
            .is_some_and(|rules| same_rules(&source["permissions"], rules))
            && *tree.agent.borrow() == source["agent"]
            && !self.writes.borrow().contains_key(id)
        {
            return Ok(());
        }
        tree.agent.replace(source["agent"].clone());
        tree.members.borrow_mut().clear();
        let (rules, agents) = self
            .session_rules(id, source, &tree.requested, signal)
            .await?;
        tree.agents.replace(agents);
        let rules = Rc::new(rules);
        self.install_rules(id, source, &rules, tree, signal).await?;
        let mut queue = VecDeque::from([(id.to_owned(), rules)]);
        let mut steps = EventLoopSteps::new("opencode-session-permissions");
        const CONCURRENCY: usize = 4;
        while !queue.is_empty() {
            steps.next().await;
            let batch = queue
                .drain(..queue.len().min(CONCURRENCY))
                .collect::<Vec<_>>();
            let pages = stream::iter(batch)
                .map(|(parent, inherited)| self.reconcile_children(parent, inherited, tree, signal))
                .buffered(CONCURRENCY);
            futures::pin_mut!(pages);
            while let Some(children) = pages.try_next().await? {
                steps
                    .for_each(children, |child| queue.push_back(child))
                    .await;
            }
        }
        Ok(())
    }

    async fn reconcile_children(
        &self,
        parent: String,
        inherited: Rc<Value>,
        tree: &Tree,
        signal: &AbortSignal,
    ) -> ExecutorResult<Vec<(String, Rc<Value>)>> {
        let mut children = Vec::new();
        let mut steps = EventLoopSteps::new("opencode-child-permissions");
        let params = Map::from_iter([
            ("parentID".into(), json!(parent)),
            ("limit".into(), json!(CHILD_LIMIT)),
        ]);
        let mut page = self.successful(Op::Children, params, signal).await?;
        let rows = page["data"].as_array_mut().ok_or_else(invalid)?;
        for child in rows.drain(..) {
            steps.next().await;
            let key = child["id"]
                .as_str()
                .filter(|k| !k.is_empty())
                .ok_or_else(invalid)?;
            if child["parentID"] != parent {
                return Err(invalid());
            }
            let desired = child_rules(key, &child, &inherited);
            self.install_rules(key, &child, &desired, tree, signal)
                .await?;
            children.push((key.to_owned(), desired));
        }
        Ok(children)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk_client::tests::serve_json;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn active_child_keeps_its_rules() -> ExecutorResult<()> {
        tokio::task::LocalSet::new()
            .run_until(async {
                let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
                let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
                let child = json!({"parentID":"root","permissions":[]});
                let desired = json!([{"action":"*","resource":"*","effect":"ask"}]);
                let signal = AbortSignal::new();
                let (result, ()) = tokio::join!(
                    client.ensure_rules(
                        "child",
                        child["parentID"].as_str(),
                        child.get("permissions"),
                        None,
                        &desired,
                        &signal
                    ),
                    serve_json(&listener, "GET /session/active ", r#"{"child":{}}"#)
                );
                assert!(result.is_err());
                assert!(client.writes.borrow().is_empty());
                Ok(())
            })
            .await
    }

    #[test]
    fn asks_and_denies_are_inherited_even_when_the_parent_agent_already_enforces_them()
    -> ExecutorResult<()> {
        let requested = json!([
            {"permission":"shell","pattern":"*","action":"ask"},
            {"permission":"edit","pattern":"/*","action":"ask"},
            {"permission":"edit","pattern":"?:/*","action":"ask"},
            {"permission":"webfetch","pattern":"*","action":"deny"}
        ]);
        let agent = json!({"permissions":[{"action":"*","resource":"*","effect":"allow"},
            {"action":"shell","resource":"*","effect":"ask"},
            {"action":"webfetch","resource":"*","effect":"deny"}]});
        assert_eq!(
            effective_rules(&requested, &agent, &[])?,
            native_rules(requested.as_array().ok_or_else(invalid)?)
        );
        Ok(())
    }

    #[tokio::test]
    async fn agent_change_cannot_reuse_a_confirmed_folder_allow() -> ExecutorResult<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
        let requested = json!([{"permission":"external_directory","pattern":"*","action":"ask"}]);
        let granted =
            json!([{"action":"external_directory","resource":"/data/*","effect":"allow"}]);
        let tree = client.trees.begin("root", &requested);
        tree.members
            .borrow_mut()
            .insert("root".into(), Rc::new(granted.clone()));
        tree.ready.set(true);
        let source = json!({"id":"root","agent":"reader","permissions":granted,"location":{"directory":"/fixture"}});
        let signal = AbortSignal::new();
        let check = client.confirm_permissions("root", &source, &tree, &signal);
        tokio::select! {
            _ = crate::sdk_client::tests::accept_request(&listener,"GET /plugin") => Ok(()),
            _ = check => Err(invalid()),
        }
    }

    #[test]
    fn selecting_the_chat_agent_invalidates_checks_and_cached_rules() {
        let trees = PermissionTrees::default();
        for ready in [false, true] {
            let tree = trees.begin("root", &json!([]));
            tree.ready.set(ready);
            trees.observe(&json!({"type":"session.agent.selected","data":{"sessionID":"other","agent":"reader"}}));
            assert!(!tree.dirty.get());
            trees.observe(&json!({"type":"session.agent.selected","data":{"sessionID":"root","agent":"reader"}}));
            assert!(tree.dirty.get());
        }
    }

    fn folder(resource: &str, effect: &str) -> Value {
        json!({"action":"external_directory","resource":resource,"effect":effect})
    }

    #[test]
    fn folder_overlap_ignores_path_case_on_any_executor() -> ExecutorResult<()> {
        let deny = folder("/Users/demo/Private/*", "deny");
        let allow = folder("/Users/demo/private/shared/*", "allow");
        let base = json!({"action":"*","resource":"*","effect":"allow"});
        let other = json!({"id":"general","permissions":[base,deny]});
        let actual = folder_rules(
            &[base, deny.clone(), allow.clone()],
            &json!({"id":"build"}),
            &[other],
        )?;
        assert_eq!(actual, vec![deny.clone(), allow, deny]);
        Ok(())
    }

    enum AgentChange {
        Equal,
        Denied,
        Missing,
        SwitchBack,
        Updated,
    }

    async fn select_agent_during_turn(change: AgentChange) -> ExecutorResult<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
        let signal = AbortSignal::new();
        let mut params = session_params("root");
        params.insert(
            "parts".into(),
            json!([{"id":"prt_input","type":"text","text":"test"}]),
        );
        params.insert(
            "permission".into(),
            json!([{"permission":"external_directory","pattern":"*","action":"ask"}]),
        );
        let agent = |id: &str, action: &str| json!({"id":id,"mode":"primary","permissions":[{"action":"*","resource":"*","effect":"allow"},folder("/data/*",action)]});
        let mut agents = vec![agent("build", "allow")];
        match change {
            AgentChange::Missing => {}
            AgentChange::Equal | AgentChange::Updated => agents.push(agent("reader", "allow")),
            AgentChange::Denied | AgentChange::SwitchBack => agents.push(agent("reader", "deny")),
        }
        let agents = serde_json::to_string(&agents)?;
        let native = async {
            let session = json!({"id":"root","agent":"build","permissions":[folder("*","ask"),folder("/data/*","allow")]});
            serve_json(&listener, "GET /session/root ", &session.to_string()).await;
            serve_json(&listener, "GET /session/active ", "{}").await;
            serve_json(&listener, "GET /session/root/inbox ", "[]").await;
            serve_json(
                &listener,
                "GET /plugin",
                r#"[{"id":"opencode.config.agent","state":{"status":"active"}}]"#,
            )
            .await;
            serve_json(&listener, "GET /agent", &agents).await;
            serve_json(&listener, "GET /session?parentID=root", r#"{"data":[]}"#).await;
            serve_json(
                &listener,
                "POST /session/root/prompt ",
                r#"{"id":"msg_input","sessionID":"root"}"#,
            )
            .await;
            let event = |kind: &str, mut data: Value| {
                data["sessionID"] = json!("root");
                let wire = json!({"type":format!("session.{kind}"),"id":format!("evt_{kind}"),"data":data});
                client.trees.observe(&wire);
                client.feed.project(wire)
            };
            event("execution.started", json!({}))?;
            event(
                "inbox.delivered",
                json!({"inboxID":"msg_input","item":{"type":"user"}}),
            )?;
            if matches!(change, AgentChange::Updated) {
                client.trees.observe(&json!({"type":"agent.updated"}));
            }
            event("agent.selected", json!({"agent":"reader"}))?;
            event("step.started", json!({"assistantMessageID":"msg_read"}))?;
            if matches!(change, AgentChange::SwitchBack) {
                client.trees.observe(&json!({"type":"session.agent.selected","data":{"sessionID":"root","agent":"build"}}));
            }
            assert_eq!(
                client.trees.entries.borrow()["root"].changed.is_cancelled(),
                !matches!(change, AgentChange::Equal)
            );
            event(
                "tool.input.started",
                json!({"assistantMessageID":"msg_read","name":"read","id":"call_read"}),
            )?;
            event(
                "tool.called",
                json!({"assistantMessageID":"msg_read","id":"call_read","input":{"filePath":"/data/test.txt"}}),
            )?;
            if !matches!(change, AgentChange::Equal) {
                serve_json(&listener, "POST /session/root/interrupt ", "{}").await;
                event("execution.interrupted", json!({}))?;
                serve_json(&listener, "POST /experimental/session/root/wait ", "{}").await;
            } else {
                event(
                    "tool.success",
                    json!({"assistantMessageID":"msg_read","id":"call_read","metadata":{}}),
                )?;
                event(
                    "text.ended",
                    json!({"assistantMessageID":"msg_read","ordinal":0,"text":"answer"}),
                )?;
                event("execution.succeeded", json!({}))?;
            }
            ExecutorResult::Ok(())
        };
        let (result, server) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            tokio::join!(client.submit(Op::SessionPrompt, params, &signal), native)
        })
        .await?;
        server?;
        if !matches!(change, AgentChange::Equal) {
            assert!(
                result
                    .err()
                    .is_some_and(|e| e.to_string().contains("permissions changed"))
            );
        } else {
            assert_eq!(result?["data"]["parts"][0]["text"], "answer");
        }
        assert!(!client.trees.entries.borrow()["root"].confirmed());
        Ok(())
    }

    #[tokio::test]
    async fn selected_agent_deny_stops_the_next_step() -> ExecutorResult<()> {
        select_agent_during_turn(AgentChange::Denied).await
    }

    #[tokio::test]
    async fn unavailable_selected_agent_stops_the_turn() -> ExecutorResult<()> {
        select_agent_during_turn(AgentChange::Missing).await
    }

    #[tokio::test]
    async fn selected_agent_with_equal_rules_keeps_the_turn_running() -> ExecutorResult<()> {
        select_agent_during_turn(AgentChange::Equal).await
    }

    #[tokio::test]
    async fn switching_back_does_not_hide_an_intervening_restricted_step() -> ExecutorResult<()> {
        select_agent_during_turn(AgentChange::SwitchBack).await
    }

    #[tokio::test]
    async fn selection_after_agent_update_cannot_trust_old_rules() -> ExecutorResult<()> {
        select_agent_during_turn(AgentChange::Updated).await
    }

    #[test]
    fn bypass_does_not_need_the_agent_list_on_selection() {
        let trees = PermissionTrees::default();
        let tree = trees.begin(
            "root",
            &json!([{"permission":"shell","pattern":"*","action":"allow"}]),
        );
        tree.ready.set(true);
        trees.observe(&json!({"type":"agent.updated"}));
        trees.observe(
            &json!({"type":"session.agent.selected","data":{"sessionID":"root","agent":"reader"}}),
        );
        assert!(!tree.changed.is_cancelled());
        assert!(!tree.confirmed());
    }

    #[test]
    fn a_later_question_cannot_weaken_a_shared_folder_deny() -> ExecutorResult<()> {
        let deny = folder("*private*", "deny");
        let ask = folder("*private-shared*", "ask");
        let base = json!({"action":"*","resource":"*","effect":"allow"});
        let other = json!({"id":"general","permissions":[base,deny]});
        let actual = folder_rules(
            &[base, deny.clone(), ask.clone()],
            &json!({"id":"build"}),
            &[other],
        )?;
        assert_eq!(actual, vec![deny.clone(), ask, deny]);
        Ok(())
    }

    #[test]
    fn shared_exceptions_survive_a_disjoint_grant_and_explores_blanket_allow() -> ExecutorResult<()>
    {
        let deny = folder("/data/*", "deny");
        let ok = folder("/data/ok/*", "allow");
        let tmp = folder("/tmp/*", "allow");
        let base = json!({"action":"*","resource":"*","effect":"allow"});
        let general = json!({"id":"general","permissions":[base,deny,ok]});
        let explore = json!({"id":"explore","permissions":[{"action":"*","resource":"*","effect":"deny"},folder("** *","allow")]});
        let actual = folder_rules(
            &[base, deny.clone(), ok.clone(), tmp.clone()],
            &json!({"id":"build"}),
            &[general, explore],
        )?;
        assert_eq!(actual, vec![deny, ok, tmp]);
        Ok(())
    }

    #[test]
    fn child_question_never_weakens_a_broader_folder_deny() -> ExecutorResult<()> {
        let agent = json!({"id":"build","permissions":[
            {"action":"*","resource":"*","effect":"allow"},
            {"action":"external_directory","resource":"/data/*","effect":"deny"},
            {"action":"external_directory","resource":"/ok/*","effect":"allow"}]});
        let child = json!({"id":"general","mode":"subagent","permissions":[
            {"action":"external_directory","resource":"/data/x/*","effect":"ask"}]});
        let requested = json!([{"permission":"external_directory","pattern":"*","action":"ask"}]);
        assert_eq!(
            effective_rules(&requested, &agent, &[child])?,
            json!([
            {"action":"external_directory","resource":"*","effect":"ask"},
            {"action":"external_directory","resource":"/data/*","effect":"deny"},
            {"action":"external_directory","resource":"/ok/*","effect":"ask"}])
        );
        Ok(())
    }

    #[tokio::test]
    async fn stale_active_child_refuses_the_turn() -> ExecutorResult<()> {
        tokio::task::LocalSet::new().run_until(async {
            let listener=TcpListener::bind(("127.0.0.1",0)).await?;
            let client=OpenCodeSdkClient::new(&format!("http://{}",listener.local_addr()?));
            let desired=Rc::new(json!([{"action":"shell","resource":"*","effect":"ask"}]));
            let child=json!({"id":"child","parentID":"root","permissions":*desired});
            let tree=client.trees.begin("root",&desired);
            client.trees.observe(&json!({"type":"session.permissions","data":{"sessionID":"child","permissions":[]}}));
            let signal=AbortSignal::new();
            let (result,())=tokio::join!(client.install_rules("child",&child,&desired,&tree,&signal),
                serve_json(&listener,"GET /session/active ",r#"{"child":{}}"#));
            assert!(result.err().is_some_and(|e|e.to_string().contains("active or pending")));
            assert!(client.writes.borrow().is_empty());
            Ok(())
        }).await
    }

    #[test]
    fn wildcard_actions_match_opencode() {
        assert!(matches_action("external_directory *", "external_directory"));
        assert!(matches_action("a?b", "aéb"));
        assert!(matches_action("a\\b", "a/b"));
    }

    #[tokio::test]
    async fn child_start_during_activity_check_prevents_write() -> ExecutorResult<()> {
        use tokio::io::AsyncWriteExt;
        tokio::task::LocalSet::new().run_until(async {
            let listener=TcpListener::bind(("127.0.0.1",0)).await?;
            let client=OpenCodeSdkClient::new(&format!("http://{}",listener.local_addr()?));
            let desired=Rc::new(json!([]));
            let child=json!({"id":"child","parentID":"root","permissions":[{}]});
            let tree=client.trees.begin("root",&desired);
            let signal=AbortSignal::new();
            let server=async {
                let mut socket=crate::sdk_client::tests::accept_request(&listener,"GET /session/active ").await;
                client.trees.observe(&json!({"type":"session.execution.started","data":{"sessionID":"child"}}));
                socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await?;
                listener.accept().await?;
                Err(error("Error","unexpected request after child started"))
            };
            tokio::select! {
                result=client.install_rules("child",&child,&desired,&tree,&signal)=>{
                    assert!(result.err().is_some_and(|e|e.to_string().contains("active or pending")));
                    Ok(())
                },
                result=server=>result,
            }
        }).await
    }

    #[tokio::test]
    async fn blanket_child_deny_turns_an_exception_into_a_question_in_place() -> ExecutorResult<()>
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
        let source = json!({"id":"root","agent":"build","location":{"directory":"/fixture"}});
        let requested = json!([{"permission":"external_directory","pattern":"*","action":"ask"}]);
        let signal = AbortSignal::new();
        let server = async {
            serve_json(
                &listener,
                "GET /plugin",
                r#"[{"id":"opencode.config.agent","state":{"status":"active"}}]"#,
            )
            .await;
            serve_json(
                &listener,
                "GET /agent",
                r#"[
                {"id":"build","mode":"primary","permissions":[
                  {"action":"*","resource":"*","effect":"allow"},
                  {"action":"external_directory","resource":"*","effect":"deny"},
                  {"action":"external_directory","resource":"/ok/*","effect":"allow"}]},
                {"id":"reader","hidden":true,"mode":"all","permissions":[
                  {"action":"*","resource":"** *","effect":"deny"}]}]"#,
            )
            .await;
        };
        let (result, ()) = tokio::join!(
            client.session_rules("root", &source, &requested, &signal),
            server
        );
        assert_eq!(
            result?.0,
            json!([
          {"action":"external_directory","resource":"*","effect":"ask"},
          {"action":"external_directory","resource":"*","effect":"deny"},
          {"action":"external_directory","resource":"/ok/*","effect":"ask"}])
        );
        Ok(())
    }

    async fn event_during_read(target: &str) -> ExecutorResult<()> {
        use crate::sdk_client::tests::accept_request;
        use tokio::io::AsyncWriteExt;
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
        let signal = AbortSignal::new();
        let mut params = session_params("root");
        params.insert(
            "permission".into(),
            json!([{"permission":"shell","pattern":"*","action":"allow"}]),
        );
        let server = async {
            let rules = json!([{"action":"shell","resource":"*","effect":"allow"}]);
            let root = json!({"id":"root","permissions":rules});
            let child = json!({"id":"child","parentID":"root","permissions":rules});
            for (path, body) in [
                ("GET /session/root", root),
                ("GET /session/active", json!({})),
                ("GET /session/root/inbox", json!([])),
                ("GET /session?parentID=root", json!({"data":[child]})),
            ] {
                if target == "root" && path.contains('?') {
                    break;
                }
                let mut socket = accept_request(&listener, path).await;
                if (target == "root" && path == "GET /session/root")
                    || (target == "child" && path.contains('?'))
                {
                    client.trees.observe(&json!({"type":"session.permissions","data":{"sessionID":target,"permissions":[]}}));
                }
                let body = body.to_string();
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await?;
            }
            if target == "child" {
                serve_json(&listener, "GET /session/active ", "{}").await;
            }
            let _held = accept_request(&listener, &format!("PATCH /session/{target} ")).await;
            Ok(())
        };
        tokio::select! {
            result = server => result,
            _ = client.submit(Op::SessionPrompt,params,&signal) => Err(invalid()),
        }
    }

    #[tokio::test]
    async fn watches_the_root_before_reading_it() -> ExecutorResult<()> {
        tokio::task::LocalSet::new()
            .run_until(event_during_read("root"))
            .await
    }

    #[tokio::test]
    async fn watches_children_before_listing_them() -> ExecutorResult<()> {
        tokio::task::LocalSet::new()
            .run_until(event_during_read("child"))
            .await
    }

    #[test]
    fn only_desktop_browser_grants_can_change_during_a_turn() {
        let trees = PermissionTrees::default();
        let rules = json!([{"action":"shell","resource":"*","effect":"ask"}]);
        let tree = trees.begin("root", &rules);
        tree.members
            .borrow_mut()
            .insert("root".into(), Rc::new(rules.clone()));
        tree.ready.set(true);
        let grants = json!([
            {"action":"browser","resource":"*","effect":"allow"},
            {"action":"skill","resource":"browser","effect":"allow"}
        ]);
        let with_grants = preserve_browser_grants(rules.clone(), &grants);
        trees.observe(&json!({"type":"session.permissions","data":{"sessionID":"root","permissions":with_grants}}));
        assert!(tree.confirmed());
        trees.observe(&json!({"type":"session.created","data":{"parentID":"root","sessionID":"child","permissions":with_grants}}));
        trees.observe(
            &json!({"type":"session.permissions","data":{"sessionID":"child","permissions":rules}}),
        );
        assert!(!tree.changed.is_cancelled());
        let other = json!([rules[0],grants[0],grants[1],{"action":"skill","resource":"browser-extra","effect":"allow"}]);
        trees.observe(
            &json!({"type":"session.permissions","data":{"sessionID":"child","permissions":other}}),
        );
        assert!(tree.changed.is_cancelled());
    }

    #[test]
    fn new_children_are_checked_at_creation_and_on_later_writes() {
        for same in [true, false] {
            let trees = PermissionTrees::default();
            let rules = json!([{"action":"shell","resource":"*","effect":"ask"}]);
            let active = trees.begin("root", &rules);
            active
                .members
                .borrow_mut()
                .insert("root".into(), Rc::new(rules.clone()));
            active.ready.set(true);
            let actual = if same { rules } else { json!([]) };
            trees.observe(&json!({"type":"session.created","data":{"parentID":"root","sessionID":"child","permissions":actual}}));
            assert!(!active.confirmed());
            assert_eq!(active.changed.is_cancelled(), !same);
            trees.observe(&json!({"type":"session.permissions","data":{"sessionID":"child","permissions":[]}}));
            assert!(active.changed.is_cancelled());
        }
    }

    #[tokio::test]
    async fn retries_an_unapplied_lost_write_for_the_same_or_a_different_mode() -> ExecutorResult<()>
    {
        use crate::sdk_client::tests::accept_request;
        use tokio::io::AsyncWriteExt;
        tokio::task::LocalSet::new()
            .run_until(async {
                for same in [true, false] {
                    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
                    let client =
                        OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
                    let signal = AbortSignal::new();
                    let old = json!({"id":"root","permissions":[]});
                    let desired = json!([{"action":"shell","resource":"*","effect":"allow"}]);
                    let lost = async {
                        drop(accept_request(&listener, "PATCH /session/root").await);
                    };
                    let (result, ()) = tokio::join!(
                        client.ensure_rules(
                            "root",
                            None,
                            old.get("permissions"),
                            None,
                            &desired,
                            &signal
                        ),
                        lost
                    );
                    assert!(result.is_err());
                    let next = if same {
                        desired
                    } else {
                        json!([{"action":"shell","resource":"*","effect":"ask"}])
                    };
                    let serve = async {
                        if !same {
                            serve_json(&listener, "GET /session/root", &old.to_string()).await;
                        }
                        let mut socket = accept_request(&listener, "PATCH /session/root").await;
                        socket
                            .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                            .await?;
                        Ok::<_, Box<dyn std::error::Error>>(())
                    };
                    tokio::time::timeout(std::time::Duration::from_secs(3), async {
                        tokio::try_join!(
                            client.ensure_rules(
                                "root",
                                None,
                                old.get("permissions"),
                                None,
                                &next,
                                &signal
                            ),
                            serve
                        )
                    })
                    .await??;
                    assert!(client.writes.borrow().is_empty());
                }
                Ok(())
            })
            .await
    }

    #[tokio::test]
    async fn stopping_a_turn_does_not_wait_for_or_release_its_pending_write() -> ExecutorResult<()>
    {
        use tokio::io::AsyncWriteExt;
        tokio::task::LocalSet::new().run_until(async{
            let listener=TcpListener::bind(("127.0.0.1",0)).await?;
            let client=OpenCodeSdkClient::new(&format!("http://{}",listener.local_addr()?));
            let signal=AbortSignal::new();
            let old=json!({"permissions":[]});
            let desired=json!([{"action":"*","resource":"*","effect":"allow"}]);
            let mut first=Box::pin(client.ensure_rules("root",None,old.get("permissions"),None,&desired,&signal));
            let mut response=tokio::select!{
                socket=crate::sdk_client::tests::accept_request(&listener,"PATCH /session/root")=>socket,
                _=&mut first=>return Err(invalid()),
            };
            signal.abort(crate::errors::shared_error("AbortError","Stopped"));
            assert!(tokio::time::timeout(std::time::Duration::from_secs(1),first).await?.is_err());
            let signal=AbortSignal::new();
            assert!(matches!(client.writes.borrow().get("root"),Some(PermissionWrite::Pending)));
            assert!(client.ensure_rules("root",None,old.get("permissions"),None,&json!([]),&signal).await.is_err());
            response.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n").await?;
            tokio::time::timeout(std::time::Duration::from_secs(2),async{
                while !client.writes.borrow().is_empty(){tokio::task::yield_now().await;}
            }).await?;
            assert!(client.ensure_rules("root",None,Some(&desired),None,&desired,&signal).await.is_ok());
            Ok(())
        }).await
    }

    #[test]
    fn redundant_agent_allows_do_not_override_a_child_deny() -> ExecutorResult<()> {
        let input = json!([{"permission":"edit","pattern":"*","action":"allow"}]);
        let mut agent = json!({"permissions":[{"action":"*","resource":"*","effect":"allow"},{"action":"edit","resource":"src/*","effect":"allow"}]});
        assert_eq!(effective_rules(&input, &agent, &[])?, json!([]));
        agent["permissions"][1]["effect"] = json!("deny");
        assert_eq!(
            effective_rules(&input, &agent, &[])?,
            json!([{"action":"edit","resource":"*","effect":"allow"}])
        );
        Ok(())
    }

    #[tokio::test]
    async fn dirty_checks_retry_at_most_three_times() -> ExecutorResult<()> {
        for changes in [2, 3] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
            let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
            let signal = AbortSignal::new();
            let params = session_params("root");
            let requested = json!([{"permission":"shell","pattern":"*","action":"allow"}]);
            let source = json!({"id":"root","permissions":native_rules(requested.as_array().ok_or_else(invalid)?)});
            let serve = async {
                for round in 0..3 {
                    serve_json(&listener, "GET /session/root ", &source.to_string()).await;
                    serve_json(&listener, "GET /session/active ", "{}").await;
                    serve_json(&listener, "GET /session/root/inbox ", "[]").await;
                    if round < changes {
                        client.trees.observe(&json!({"type":"agent.updated"}));
                    }
                    serve_json(&listener, "GET /session?parentID=root", r#"{"data":[]}"#).await;
                }
            };
            let check = client.prepare_session("root", &params, Some(&requested), &signal);
            let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
                tokio::join!(check, serve)
            })
            .await?;
            assert_eq!(result.is_ok(), changes == 2);
            assert_eq!(
                client.trees.entries.borrow().contains_key("root"),
                changes == 2
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn checks_a_thousand_children_in_bounded_steps_and_refuses_a_full_list()
    -> ExecutorResult<()> {
        use std::{future::poll_fn, time::Instant};
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
        let signal = AbortSignal::new();
        let rules = Rc::new(json!([{"action":"edit","resource":"*","effect":"ask"}]));
        for count in [1000, 10000] {
            let rows:Vec<_>=(0..count).map(|i|json!({"id":format!("child{i}"),"parentID":"root","permissions":*rules,"title":"synthetic","location":{"directory":"/fixture"}})).collect();
            let body = json!({"data":rows}).to_string();
            let tree = client.trees.begin("root", &rules);
            let mut request =
                Box::pin(client.reconcile_children("root".into(), rules.clone(), &tree, &signal));
            let mut longest = std::time::Duration::ZERO;
            let measure = poll_fn(|cx| {
                let start = Instant::now();
                let result = request.as_mut().poll(cx);
                longest = longest.max(start.elapsed());
                result
            });
            let (result, ()) = tokio::join!(
                measure,
                serve_json(&listener, "GET /session?parentID=root&limit=10000 ", &body)
            );
            if count == 1000 {
                assert_eq!(result?.len(), count);
                eprintln!("Longest loop step with 1000 children {longest:?}");
                assert!(longest < std::time::Duration::from_millis(50));
            } else {
                assert!(
                    result
                        .err()
                        .is_some_and(|e| e.to_string().contains("10,000"))
                );
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn reads_children_once_and_reuses_only_a_confirmed_tree() -> ExecutorResult<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let client = OpenCodeSdkClient::new(&format!("http://{}", listener.local_addr()?));
        let requested = json!([{"permission":"shell","pattern":"*","action":"ask"}]);
        let source = json!({"id":"root","location":{"directory":"/fixture"},"permissions":[{"action":"shell","resource":"*","effect":"ask"}]});
        let signal = AbortSignal::new();
        let read = async || {
            serve_json(&listener, "GET /session/root ", &source.to_string()).await;
            serve_json(&listener, "GET /session/active ", "{}").await;
            serve_json(&listener, "GET /session/root/inbox ", "[]").await;
        };
        let params = session_params("root");
        let check = || client.prepare_session("root", &params, Some(&requested), &signal);
        let serve = async {
            read().await;
            serve_json(
                &listener,
                "GET /plugin",
                r#"[{"id":"opencode.config.agent","state":{"status":"active"}}]"#,
            )
            .await;
            serve_json(&listener,"GET /agent",r#"[{"id":"build","mode":"primary","permissions":[{"action":"*","resource":"*","effect":"allow"}]}]"#).await;

            let rows:Vec<_>=(0..201).map(|i|json!({"id":format!("child{i}"),"parentID":"root","permissions":source["permissions"]})).collect();
            serve_json(
                &listener,
                "GET /session?parentID=root&limit=10000 ",
                &json!({"data":rows}).to_string(),
            )
            .await;
            for _ in 0..201 {
                serve_json(
                    &listener,
                    "GET /session?parentID=child",
                    r#"{"data":[],"cursor":{}}"#,
                )
                .await;
            }
        };
        let (result, ()) = tokio::join!(check(), serve);
        result?;
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::join!(check(), read())
        })
        .await?;
        let active = result?.2.ok_or_else(invalid)?;
        client
            .trees
            .observe(&json!({"type":"session.permissions","data":{"sessionID":"child200"}}));
        assert!(!active.confirmed());
        Ok(())
    }

    #[test]
    fn keeps_only_the_output_grant_owned_by_the_child() {
        let marker = json!({"metadata":{"codemodeAgent":{"childID":"child","structured":true}},"id":"child"});
        let parent = json!([{"action":"shell","resource":"*","effect":"ask"}]);
        let parent = Rc::new(parent);
        let rules = child_rules("child", &marker, &parent);
        assert_eq!(
            rules[1],
            json!({"action":"structured_output","resource":"*","effect":"allow"})
        );
        assert_eq!(child_rules("other", &marker, &parent), parent);
    }
}
