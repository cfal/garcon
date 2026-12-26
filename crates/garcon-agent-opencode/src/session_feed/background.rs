use std::collections::{HashMap, HashSet};

use garcon_interface::resources::ExecutorResult;
use indexmap::IndexMap;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{invalid, required, unsupported_form};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Job {
    pub id: String,
    pub parent: String,
    pub source: String,
}

impl Job {
    pub(crate) fn is_child(&self) -> bool {
        self.source == "subagent"
    }
}

const REMINDER_PROMPT: &str = "You ended without calling structured_output. Call it now with your result, and do nothing else.";

enum CodeModeChild {
    Agent { task: Option<String> },
    Worker,
}

impl CodeModeChild {
    fn accepts(&mut self, item: &Value) -> bool {
        if item["type"] == "synthetic" {
            return true;
        }
        if item["type"] != "user" {
            return false;
        }
        match self {
            Self::Worker => true,
            Self::Agent { task } => {
                let Some(text) = item["payload"]["text"].as_str() else {
                    return false;
                };
                task.get_or_insert_with(|| text.to_owned()) == text || text == REMINDER_PROMPT
            }
        }
    }
}

enum ChildExecution {
    Started,
    Joined,
    Owned,
    Detached,
}

#[derive(Default)]
pub(super) struct Background {
    created: HashMap<String, String>,
    script_children: HashMap<String, CodeModeChild>,
    owned_steps: HashMap<String, HashSet<String>>,
    executions: HashMap<String, ChildExecution>,
    running: IndexMap<String, CancellationToken>,
    child_inputs: HashSet<(String, String)>,
    early: HashMap<String, Job>,
    awaiting: HashSet<String>,
    pub jobs: IndexMap<String, Job>,
    pub pending: HashMap<String, Job>,
    calls: HashMap<(String, String), Call>,
    waiting: HashSet<(String, String)>,
}

#[derive(Clone)]
struct SearchForm {
    event: String,
    id: String,
}

struct Call {
    assistant: String,
    name: String,
    called: bool,
    target: Option<String>,
    progress: Option<String>,
    expected_prompt: Option<String>,
    job_ids: HashSet<String>,
    searching: bool,
    pending_search: Option<SearchForm>,
}

fn child_matches(
    created: &HashMap<String, String>,
    session: &str,
    call: &Call,
    child: &str,
) -> bool {
    child != session
        && match &call.target {
            Some(target) => target == child,
            None => created.get(child).is_some_and(|owner| owner == session),
        }
}

impl Call {
    fn source(&self) -> &str {
        match self.name.as_str() {
            "execute" => "codemode",
            name => name,
        }
    }

    fn can_report(&self, job: &Job) -> bool {
        self.called
            && match self.name.as_str() {
                "execute" => matches!(
                    job.source.as_str(),
                    "codemode" | "generate_image" | "generate_video"
                ),
                "subagent" | "shell" => {
                    self.source() == job.source && self.progress.as_ref() == Some(&job.id)
                }
                "generate_image" | "generate_video" => self.source() == job.source,
                _ => false,
            }
    }

    fn new_script_jobs(&mut self, session: &str, metadata: &Value) -> Vec<Job> {
        let Some(rows) = metadata["toolCalls"].as_array() else {
            return Vec::new();
        };
        self.searching = rows
            .iter()
            .any(|row| row["tool"] == "websearch" && row["status"] == "running");
        rows.iter()
            .filter(|row| matches!(row["status"].as_str(), Some("running" | "completed")))
            .filter_map(|row| {
                let source = row["tool"].as_str()?;
                let result = &row["metadata"];
                let id = match source {
                    "generate_image" | "generate_video" => result["jobID"].as_str()?,
                    _ => return None,
                };
                if id.is_empty() || !self.job_ids.insert(id.into()) {
                    return None;
                }
                Some(Job {
                    id: id.into(),
                    parent: session.into(),
                    source: source.into(),
                })
            })
            .collect()
    }
}

impl Background {
    pub(super) fn search_form(&mut self, session: &str, event: &str, id: &str) -> Option<Value> {
        if let Some((_, call)) = self
            .calls
            .iter()
            .find(|((owner, _), call)| owner == session && call.called && call.searching)
        {
            return Some(unsupported_form(event, session, id, Some(&call.assistant)));
        }
        let form = SearchForm {
            event: event.into(),
            id: id.into(),
        };
        for ((owner, _), call) in &mut self.calls {
            if owner == session && call.called && call.name == "execute" {
                call.pending_search = Some(form.clone());
            }
        }
        None
    }

    pub(super) fn ready_search(&mut self, session: &str) -> Option<Value> {
        let (_, call) = self.calls.iter().find(|((owner, _), call)| {
            owner == session && call.searching && call.pending_search.is_some()
        })?;
        let form = call.pending_search.as_ref()?;
        let decision = unsupported_form(&form.event, session, &form.id, Some(&call.assistant));
        self.clear_search(session, None);
        Some(decision)
    }

    pub(super) fn clear_search(&mut self, session: &str, id: Option<&str>) {
        for ((owner, _), call) in &mut self.calls {
            if owner == session
                && call
                    .pending_search
                    .as_ref()
                    .is_some_and(|form| id.is_none_or(|id| form.id == id))
            {
                call.pending_search = None;
            }
        }
    }

    pub(super) fn has_script(&self, parent: &str) -> bool {
        self.jobs
            .values()
            .any(|job| job.parent == parent && job.source == "codemode")
    }

    pub(super) fn record_child(&mut self, parent: &str, session: &str, data: &Value) {
        self.created.insert(session.into(), parent.into());
        let marker = &data["metadata"]["codemodeAgent"];
        let nested = self.decision_only(parent);
        if nested
            || marker["childID"] == session
                && marker["structured"].is_boolean()
                && (self.calls.iter().any(|((owner, _), call)| {
                    owner == parent && call.called && call.name == "execute"
                }) || self.has_script(parent))
        {
            let child = if nested || marker["kind"] == "worker" && marker["childID"] == session {
                CodeModeChild::Worker
            } else {
                CodeModeChild::Agent { task: None }
            };
            self.script_children.insert(session.into(), child);
        }
    }

    pub(super) fn owns_child(&self, session: &str) -> bool {
        self.running.contains_key(session)
            || self.script_children.contains_key(session)
            || self.owns_subagent(session)
            || self.child_inputs.iter().any(|(child, _)| child == session)
    }

    pub(super) fn can_interrupt(&self, session: &str) -> bool {
        match self.executions.get(session) {
            Some(ChildExecution::Detached) => false,
            Some(ChildExecution::Owned) => true,
            _ => self.created.contains_key(session),
        }
    }

    pub(super) fn controls(&self, session: &str, assistant: Option<&str>) -> bool {
        match assistant {
            Some(id) => self
                .owned_steps
                .get(session)
                .is_some_and(|steps| steps.contains(id)),
            None => self.can_interrupt(session),
        }
    }

    fn decision_only(&self, session: &str) -> bool {
        self.script_children.contains_key(session) && !self.owns_subagent(session)
    }

    fn owns_subagent(&self, session: &str) -> bool {
        self.jobs.get(session).is_some_and(Job::is_child)
            || self.calls.values().any(|call| {
                call.name == "subagent"
                    && (call.progress.as_deref() == Some(session)
                        || call.target.as_deref() == Some(session))
            })
    }

    pub(super) fn running_children(&self) -> impl Iterator<Item = (&str, &CancellationToken)> {
        self.running
            .iter()
            .rev()
            .map(|(id, ended)| (id.as_str(), ended))
    }

    pub(super) fn pending_inputs(&self) -> impl Iterator<Item = (String, String)> {
        self.pending
            .iter()
            .map(|(id, job)| (job.parent.clone(), id.clone()))
            .chain(
                self.child_inputs
                    .iter()
                    .filter(|(session, _)| !self.decision_only(session))
                    .cloned(),
            )
    }

    pub(super) fn is_empty(&self) -> bool {
        self.jobs.is_empty() && self.pending.is_empty()
    }

    pub(super) fn enqueue(
        &mut self,
        session: &str,
        id: &str,
        item: &Value,
        stopping: bool,
    ) -> ExecutorResult<()> {
        let meta = &item["payload"]["metadata"];
        let source = required(&meta["source"])?;
        let key = if source == "subagent" {
            "childID"
        } else {
            "jobID"
        };
        let job = Job {
            id: required(&meta[key])?.into(),
            parent: session.into(),
            source: source.into(),
        };
        if item["type"] != "synthetic"
            || (source == "shell" && meta["shellID"] != job.id)
            || self.pending.contains_key(id)
            || self.early.contains_key(id)
        {
            return Err(invalid());
        }
        let stopping_child = stopping
            && job.is_child()
            && self.created.get(&job.id) == Some(&job.parent)
            && self.executions.contains_key(&job.id);
        if stopping_child
            || (self.jobs.get(&job.id) == Some(&job)
                && (self.awaiting.contains(&job.id) || !self.can_report(&job)))
        {
            self.awaiting.remove(&job.id);
            self.pending.insert(id.into(), job);
        } else if self.can_report(&job) {
            self.early.insert(id.into(), job);
        } else {
            return Err(invalid());
        }
        Ok(())
    }

    fn can_report(&self, job: &Job) -> bool {
        self.calls
            .iter()
            .any(|((session, _), call)| session == &job.parent && call.can_report(job))
    }

    fn start_job(&mut self, job: Job) -> ExecutorResult<()> {
        if self.jobs.get(&job.id).is_some_and(|other| other != &job) {
            return Err(invalid());
        }
        self.awaiting.insert(job.id.clone());
        self.early.retain(|id, early| {
            if early != &job {
                return true;
            }
            self.awaiting.remove(&job.id);
            self.pending.insert(id.clone(), early.clone());
            false
        });
        self.jobs.insert(job.id.clone(), job);
        Ok(())
    }

    pub(super) fn consume(&mut self, session: &str, id: &str) -> bool {
        if !self
            .pending
            .get(id)
            .is_some_and(|job| job.parent == session)
        {
            return false;
        }
        if let Some(job) = self.pending.remove(id)
            && !self.awaiting.contains(&job.id)
            && !self.pending.values().any(|other| other.id == job.id)
            && !self.jobs.values().any(|other| other.parent == job.id)
        {
            self.jobs.shift_remove(&job.id);
            self.created.remove(&job.id);
        }
        true
    }

    fn cancelling_subtree(&self, session: &str) -> bool {
        let mut current = session;
        for _ in 0..self.jobs.len() {
            let Some(child) = self.jobs.get(current).filter(|job| job.is_child()) else {
                return false;
            };
            if self.calls.iter().any(|((owner, _), call)| {
                owner == &child.parent && call.name == "cancel" && call.job_ids.contains(&child.id)
            }) {
                return true;
            }
            current = &child.parent;
        }
        false
    }

    pub(super) fn cancel_input(
        &mut self,
        session: &str,
        id: &str,
        stopping: bool,
    ) -> ExecutorResult<()> {
        if self.pending.contains_key(id) {
            if !stopping
                && !self.cancelling_subtree(session)
                && !self.waiting.iter().any(|(owner, _)| owner == session)
            {
                return Err(invalid());
            }
            if !self.consume(session, id) {
                return Err(invalid());
            }
        }
        Ok(())
    }

    pub(super) fn observe_child(
        &mut self,
        session: &str,
        kind: &str,
        data: &Value,
        stopping: bool,
    ) -> ExecutorResult<()> {
        let worker = self.decision_only(session);
        if matches!(self.executions.get(session), Some(ChildExecution::Detached)) {
            return Ok(());
        }
        match kind {
            "session.execution.succeeded"
            | "session.execution.failed"
            | "session.execution.interrupted" => {
                if let Some(ended) = self.running.shift_remove(session) {
                    ended.cancel();
                }
            }
            "session.execution.started" => {
                if !worker {
                    self.running.entry(session.into()).or_default();
                }
                self.executions
                    .insert(session.into(), ChildExecution::Started);
            }
            "session.deleted" if !worker => {
                return Err(crate::errors::error(
                    "Error",
                    "The OpenCode subagent was deleted before it reported back.",
                ));
            }
            "session.step.started"
                if matches!(
                    self.executions.get(session),
                    Some(ChildExecution::Owned | ChildExecution::Joined)
                ) =>
            {
                self.owned_steps
                    .entry(session.into())
                    .or_default()
                    .insert(required(&data["assistantMessageID"])?.into());
                self.executions
                    .insert(session.into(), ChildExecution::Owned);
            }
            "session.inbox.enqueued" if worker => {
                if self
                    .script_children
                    .get_mut(session)
                    .is_some_and(|child| child.accepts(&data["item"]))
                {
                    self.child_inputs
                        .insert((session.into(), required(&data["inboxID"])?.into()));
                }
            }
            "session.inbox.delivered" => {
                let id = required(&data["inboxID"])?;
                if self.consume(session, id) {
                    if self.jobs.get(session).is_some_and(Job::is_child) {
                        self.awaiting.insert(session.into());
                    }
                } else if !self.child_inputs.remove(&(session.into(), id.into())) {
                    if worker {
                        self.executions
                            .insert(session.into(), ChildExecution::Detached);
                        return Ok(());
                    }
                    return Err(crate::errors::error(
                        "Error",
                        "OpenCode delivered unrecognized input to a subagent. Garcon stopped following it. Native work may continue.",
                    ));
                }
                if !worker {
                    self.running.entry(session.into()).or_default();
                }
                let execution = if self.can_interrupt(session)
                    || matches!(self.executions.get(session), Some(ChildExecution::Started))
                {
                    ChildExecution::Owned
                } else {
                    ChildExecution::Joined
                };
                self.executions.insert(session.into(), execution);
            }
            "session.inbox.cancelled" => {
                let id = required(&data["inboxID"])?;
                self.child_inputs.remove(&(session.into(), id.into()));
                self.cancel_input(session, id, stopping)?;
            }
            _ if worker => return Ok(()),
            "session.inbox.enqueued" if data["item"]["type"] == "synthetic" => {
                self.enqueue(
                    session,
                    required(&data["inboxID"])?,
                    &data["item"],
                    stopping,
                )?;
            }
            "session.inbox.enqueued" if data["item"]["type"] == "user" => {
                let mut calls = self.calls.values_mut().filter(|call| {
                    call.name == "subagent"
                        && call.progress.as_deref() == Some(session)
                        && call.expected_prompt.is_some()
                });
                if let Some(call) = calls.next()
                    && calls.next().is_none()
                {
                    let expected = call.expected_prompt.take();
                    if data["item"]["payload"]["text"].as_str() != expected.as_deref() {
                        return Ok(());
                    }
                    self.child_inputs
                        .insert((session.into(), required(&data["inboxID"])?.into()));
                }
            }
            _ if self.controls(session, data["assistantMessageID"].as_str()) => {
                self.observe_tool(session, kind, data)?
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn observe_tool(
        &mut self,
        session: &str,
        kind: &str,
        data: &Value,
    ) -> ExecutorResult<()> {
        if !matches!(
            kind,
            "session.tool.input.started"
                | "session.tool.called"
                | "session.tool.progress"
                | "session.tool.success"
                | "session.tool.failed"
        ) {
            return Ok(());
        }
        let key = (session.to_owned(), required(&data["id"])?.to_owned());
        let assistant = required(&data["assistantMessageID"])?;
        if kind == "session.tool.input.started" {
            let name = match required(&data["name"])? {
                "bash" | "Bash" => "shell",
                name => name,
            };
            if matches!(
                name,
                "shell"
                    | "subagent"
                    | "execute"
                    | "generate_image"
                    | "generate_video"
                    | "websearch"
                    | "cancel"
                    | "wait"
            ) {
                self.calls.insert(
                    key,
                    Call {
                        assistant: assistant.into(),
                        name: name.into(),
                        called: false,
                        target: None,
                        progress: None,
                        expected_prompt: None,
                        job_ids: HashSet::new(),
                        searching: name == "websearch",
                        pending_search: None,
                    },
                );
            }
            return Ok(());
        }
        let Some(call) = self.calls.get_mut(&key) else {
            return Ok(());
        };
        if call.assistant != assistant {
            return Err(invalid());
        }
        if kind == "session.tool.called" {
            call.called = true;
            match call.name.as_str() {
                "wait" => {
                    self.waiting.insert(key);
                }
                "cancel" => {
                    call.job_ids = data["input"]["ids"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                }
                "subagent" => {
                    call.target = data["input"]["sessionID"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned);
                    if let Some(target) = &call.target
                        && !self.running.contains_key(target)
                        && !self.jobs.contains_key(target)
                        && !self.script_children.contains_key(target)
                    {
                        self.executions.remove(target);
                    }
                    call.expected_prompt = data["input"]["prompt"].as_str().map(|prompt| {
                        if call.target.is_some() {
                            prompt.to_owned()
                        } else {
                            format!("You are a subagent spawned by another session.\n{prompt}")
                        }
                    });
                }
                _ => {}
            }
            return Ok(());
        }
        let metadata = &data["metadata"];
        if call.called && call.name == "execute" {
            for job in call.new_script_jobs(session, metadata) {
                self.start_job(job)?;
            }
            if kind == "session.tool.progress" {
                return Ok(());
            }
        } else if kind == "session.tool.progress" {
            let id = match call.name.as_str() {
                "subagent" => metadata["sessionID"].as_str(),
                "shell" => metadata["shellID"].as_str(),
                _ => None,
            };
            if let Some(id) = id {
                if !call.called
                    || id.is_empty()
                    || (call.name == "subagent" && !child_matches(&self.created, session, call, id))
                    || call
                        .progress
                        .as_deref()
                        .is_some_and(|previous| previous != id)
                {
                    return Err(invalid());
                }
                call.progress = Some(id.into());
            }
            return Ok(());
        }
        self.waiting.remove(&key);
        let call = self.calls.remove(&key).ok_or_else(invalid)?;
        if kind == "session.tool.success" {
            self.complete_call(session, &call, data)?;
        }
        if self
            .early
            .values()
            .any(|job| job.parent == session && !self.can_report(job))
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn complete_call(&mut self, session: &str, call: &Call, data: &Value) -> ExecutorResult<()> {
        let metadata = &data["metadata"];
        let id = match call.name.as_str() {
            "subagent" => {
                let child = required(&metadata["sessionID"])?;
                if !child_matches(&self.created, session, call, child) {
                    return Err(invalid());
                }
                Some(child)
            }
            "shell" => metadata["shellID"].as_str(),
            "execute" | "generate_image" | "generate_video" => metadata["jobID"].as_str(),
            "wait" | "cancel" => {
                self.resolve_inline(session, call, data);
                None
            }
            _ => None,
        };
        if let Some(id) = id.filter(|id| !id.is_empty()) {
            if call
                .progress
                .as_deref()
                .is_some_and(|previous| previous != id)
            {
                return Err(invalid());
            }
            self.start_job(Job {
                id: id.into(),
                parent: session.into(),
                source: call.source().into(),
            })?;
        }
        Ok(())
    }

    fn resolve_inline(&mut self, session: &str, call: &Call, data: &Value) {
        for text in data["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["text"].as_str())
        {
            self.resolve_inline_results(session, call, text);
        }
    }

    fn resolve_inline_results(&mut self, session: &str, call: &Call, text: &str) {
        let running = text
            .rsplit("\n\n")
            .next()
            .and_then(|section| section.strip_prefix("Still running:\n"))
            .unwrap_or_default();
        let active: HashSet<_> = running
            .lines()
            .filter_map(|line| {
                let (id, details) = line.strip_prefix("- ")?.split_once(" (")?;
                details.contains(", running for ").then_some(id)
            })
            .collect();
        for section in if call.name == "cancel" {
            text.split("\n")
        } else {
            text.split("\n\n")
        } {
            let Some(line) = section.lines().next() else {
                continue;
            };
            if call.name == "cancel" {
                if let Some(id) = line
                    .strip_prefix("Cancelled ")
                    .and_then(|id| id.strip_suffix('.'))
                    && call.job_ids.contains(id)
                    && self.jobs.get(id).is_some_and(|job| job.parent == session)
                {
                    self.remove_tree(id);
                }
            } else if let Some((id, rest)) = line
                .strip_prefix("Job ")
                .and_then(|line| line.split_once(" ("))
                && rest.ends_with("):")
                && !active.contains(id)
                && matches!(
                    rest.split([',', ')']).next(),
                    Some("completed" | "cancelled" | "error")
                )
                && self
                    .jobs
                    .get(id)
                    .is_some_and(|job| job.parent == session && !job.is_child())
                && !self.pending.values().any(|job| job.id == id)
            {
                self.awaiting.remove(id);
                self.jobs.shift_remove(id);
            }
        }
    }

    fn remove_tree(&mut self, id: &str) {
        let mut work = vec![id.to_owned()];
        while let Some(id) = work.pop() {
            self.jobs.shift_remove(&id);
            self.created.remove(&id);
            self.awaiting.remove(&id);
            self.script_children.remove(&id);
            self.owned_steps.remove(&id);
            self.early.retain(|_, job| job.id != id && job.parent != id);
            self.pending
                .retain(|_, job| job.id != id && job.parent != id);
            self.calls.retain(|(session, _), _| session != &id);
            self.waiting.retain(|(session, _)| session != &id);
            work.extend(
                self.jobs
                    .values()
                    .filter(|job| job.parent == id)
                    .map(|job| job.id.clone()),
            );
        }
    }
}
