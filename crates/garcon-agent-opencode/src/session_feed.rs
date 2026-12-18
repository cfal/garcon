use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use garcon_interface::{abort_signal::AbortSignal, resources::ExecutorResult};
use serde_json::{Value, json};
use tokio::sync::oneshot;

use crate::{errors::error, sdk_result::OpenCodeSdkResult};

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct SessionFeed(RefCell<HashMap<String, Execution>>);

pub(super) struct Submission {
    feed: Rc<SessionFeed>,
    session: String,
    input: String,
    terminal: oneshot::Receiver<ExecutorResult<Value>>,
}

impl Drop for Submission {
    fn drop(&mut self) {
        let mut turns = self.feed.0.borrow_mut();
        if turns
            .get(&self.session)
            .is_some_and(|turn| turn.input == self.input)
        {
            turns.remove(&self.session);
        }
    }
}

impl Submission {
    pub(super) async fn wait(mut self, signal: &AbortSignal) -> ExecutorResult<OpenCodeSdkResult> {
        let data = tokio::select! {
            biased;
            ()=signal.token().cancelled()=>return Err(signal.abort_reason().into()),
            result=&mut self.terminal=>result??,
        };
        Ok(OpenCodeSdkResult::success(data, 200))
    }
}

struct Execution {
    input: String,
    part: String,
    manual: bool,
    fork_notice: Option<String>,
    started: bool,
    delivered: bool,
    pending: HashMap<String, String>,
    delivered_steers: Vec<String>,
    parent: String,
    assistant: Option<String>,
    tools: HashMap<String, Value>,
    texts: Vec<Value>,
    children: HashSet<String>,
    reports: HashSet<String>,
    descendants: HashMap<String, (String, String)>,
    compaction: Option<String>,
    completed: Option<String>,
    seq: Option<u64>,
    terminal: Option<oneshot::Sender<ExecutorResult<Value>>>,
}

fn invalid() -> Box<dyn std::error::Error> {
    error(
        "Error",
        "OpenCode execution ownership could not be verified. Reload the session after native work settles.",
    )
}

fn sequence(value: &Value) -> ExecutorResult<u64> {
    garcon_js::json::as_number(value)
        .filter(|n| n.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(n))
        .map(|n| n as u64)
        .ok_or_else(invalid)
}

fn required(value: &Value) -> ExecutorResult<&str> {
    value.as_str().filter(|s| !s.is_empty()).ok_or_else(invalid)
}

fn envelope(id: &str, kind: &str, data: Value) -> Value {
    json!({"payload":{"id":id,"type":kind,"properties":data}})
}

impl SessionFeed {
    pub(super) fn register(
        self: &Rc<Self>,
        session: &str,
        input: &str,
        part: &str,
        manual: bool,
        fork_notice: Option<String>,
    ) -> ExecutorResult<Submission> {
        let mut turns = self.0.borrow_mut();
        if turns.contains_key(session) {
            return Err(invalid());
        }
        let (tx, terminal) = oneshot::channel();
        turns.insert(
            session.into(),
            Execution {
                input: input.into(),
                part: part.into(),
                manual,
                fork_notice,
                started: false,
                delivered: false,
                pending: HashMap::from([(input.into(), part.into())]),
                delivered_steers: Vec::new(),
                parent: input.into(),
                assistant: None,
                tools: HashMap::new(),
                texts: Vec::new(),
                children: HashSet::new(),
                reports: HashSet::new(),
                descendants: HashMap::new(),
                compaction: None,
                completed: None,
                seq: None,
                terminal: Some(tx),
            },
        );
        Ok(Submission {
            feed: self.clone(),
            session: session.into(),
            input: input.into(),
            terminal,
        })
    }

    pub(super) fn check_dispatch(&self, session: &str, id: &str) -> ExecutorResult<()> {
        let turns = self.0.borrow();
        if turns
            .get(session)
            .is_some_and(|turn| turn.terminal.is_some() && turn.pending.contains_key(id))
        {
            return Ok(());
        }
        Err(invalid())
    }

    pub(super) fn steer(&self, session: &str, input: &str, part: &str) -> ExecutorResult<()> {
        let mut turns = self.0.borrow_mut();
        let turn = turns
            .get_mut(session)
            .filter(|t| t.delivered && t.terminal.is_some())
            .ok_or_else(invalid)?;
        turn.pending.insert(input.into(), part.into());
        Ok(())
    }

    pub(super) fn owned_inputs(&self, session: &str) -> ExecutorResult<Vec<String>> {
        let turns = self.0.borrow();
        let turn = turns
            .get(session)
            .filter(|t| t.delivered && t.terminal.is_some())
            .ok_or_else(invalid)?;
        Ok(turn.pending.keys().cloned().collect())
    }

    pub(super) fn project(&self, wire: Value) -> ExecutorResult<Option<Value>> {
        let kind = required(&wire["type"])?;
        let data = &wire["data"];
        if kind == "server.heartbeat" {
            return Ok(Some(envelope("", kind, json!({}))));
        }
        let event = required(&wire["id"])?;
        if !data.is_object() {
            return Err(invalid());
        }
        if kind == "server.connected" {
            required(&data["stream"])?;
            return Ok(Some(envelope(event, kind, data.clone())));
        }
        let mut turns = self.0.borrow_mut();
        let Some(session) = data["sessionID"]
            .as_str()
            .or_else(|| data["form"]["sessionID"].as_str())
        else {
            return Ok(None);
        };
        if kind == "session.created"
            && let Some(parent) = data["parentID"].as_str()
        {
            if let Some(turn) = turns
                .get_mut(parent)
                .filter(|t| t.delivered && t.terminal.is_some())
            {
                turn.children.insert(session.into());
            } else if let Some(turn) = turns.values_mut().find(|t| t.owns_child(parent)) {
                let child = turn
                    .descendants
                    .get(parent)
                    .map_or(parent, |(_, root)| root.as_str())
                    .to_owned();
                turn.descendants
                    .insert(session.into(), (parent.into(), child));
            } else {
                return Ok(None);
            }
            return Ok(Some(envelope(
                event,
                kind,
                json!({"sessionID":session,"info":{"id":session,"parentID":parent}}),
            )));
        }
        if !turns.contains_key(session) {
            if let Some(turn) = turns.values_mut().find(|turn| turn.owns_child(session)) {
                let item = &data["item"];
                let meta = &item["payload"]["metadata"];
                if kind == "session.inbox.enqueued"
                    && item["type"] == "synthetic"
                    && meta["source"] == "subagent"
                    && let Some(child) = meta["childID"].as_str()
                    && turn
                        .descendants
                        .get(child)
                        .is_some_and(|(parent, _)| parent == session)
                    && !turn.has_descendants(child)
                {
                    turn.descendants.remove(child);
                }
                return Ok(decision(event, kind, data, session));
            }
            return Ok(None);
        }
        let turn = turns.get_mut(session).expect("registered session");
        if turn.terminal.is_none() {
            return Ok(None);
        }
        match turn.observe(&wire, session, event, kind, data) {
            Ok(event) => Ok(event),
            Err(failure) => {
                if let Some(tx) = turn.terminal.take() {
                    let _ = tx.send(Err(failure));
                }
                Ok(None)
            }
        }
    }
}

impl Execution {
    fn has_descendants(&self, id: &str) -> bool {
        self.descendants.values().any(|(parent, _)| parent == id)
    }

    fn owns_child(&self, id: &str) -> bool {
        self.terminal.is_some()
            && self.reports.contains(
                self.descendants
                    .get(id)
                    .map_or(id, |(_, root)| root.as_str()),
            )
    }

    fn observe(
        &mut self,
        wire: &Value,
        session: &str,
        event: &str,
        kind: &str,
        data: &Value,
    ) -> ExecutorResult<Option<Value>> {
        if let Some(durable) = wire.get("durable") {
            let seq = sequence(&durable["seq"])?;
            if durable["aggregateID"] != session {
                return Err(invalid());
            }
            if self.seq.is_some_and(|last| seq <= last) {
                return Ok(None);
            }
            self.seq = Some(seq);
        }
        let part = |value: Value| {
            Some(envelope(
                event,
                "message.part.updated",
                json!({"sessionID":session,"part":value}),
            ))
        };
        let message = |info: Value| {
            Some(envelope(
                event,
                "message.updated",
                json!({"sessionID":session,"info":info}),
            ))
        };
        let inbox = || required(&data["inboxID"]);
        match kind {
            "session.inbox.enqueued" => {
                let id = inbox()?;
                let item = &data["item"];
                if let Some(identity) = self.pending.get(id) {
                    if item["type"] != if self.manual { "compaction" } else { "user" } {
                        return Err(invalid());
                    }
                    if id != self.input {
                        return Ok(part(json!({"id":identity,"messageID":id,"type":"text"})));
                    }
                } else {
                    let meta = &item["payload"]["metadata"];
                    if item["type"] != "synthetic"
                        || meta["source"] != "subagent"
                        || !self.reports.contains(required(&meta["childID"])?)
                    {
                        return Err(invalid());
                    }
                    self.pending
                        .insert(id.into(), required(&meta["childID"])?.into());
                }
            }
            "session.execution.started" => {
                if self.started {
                    return Err(invalid());
                }
                self.started = true;
            }
            "session.inbox.delivered" => {
                let id = inbox()?;
                if self.fork_notice.as_deref() == Some(id) {
                    self.fork_notice = None;
                    return Ok(None);
                }
                let owner = self.pending.remove(id).ok_or_else(invalid)?;
                if !self.started {
                    return Err(invalid());
                }
                self.delivered = true;
                if id == self.input {
                    if !self.manual {
                        return Ok(part(json!({"id":self.part,"messageID":id,"type":"text"})));
                    }
                } else if !self.reports.contains(&owner) {
                    self.parent = id.into();
                    self.delivered_steers.push(id.into());
                } else if !self.has_descendants(&owner) {
                    self.reports.remove(&owner);
                }
            }
            "session.inbox.cancelled" if self.pending.contains_key(inbox()?) => {
                self.pending.remove(inbox()?);
            }
            "session.execution.succeeded"
            | "session.execution.failed"
            | "session.execution.interrupted" => {
                if !self.started || !self.delivered {
                    return Err(invalid());
                }
                self.started = false;
                self.delivered = false;
                if kind == "session.execution.succeeded" && !self.reports.is_empty() {
                    return Ok(None);
                }
                if self.compaction.is_some() || self.manual && self.completed.is_none() {
                    return Err(error("Error", "OpenCode compaction did not complete"));
                }
                let id = self
                    .assistant
                    .as_deref()
                    .or(self.completed.as_deref())
                    .unwrap_or(&self.input);
                let mut info = json!({"id":id,"parentID":self.parent,"role":"assistant","finish":"stop","time":{"completed":wire["created"]}});
                if kind == "session.execution.failed" {
                    info["error"] = provider_error(&data["error"]);
                }
                if kind == "session.execution.interrupted" {
                    info["error"] = json!({"name":"MessageAbortedError"});
                }
                if let Some(tx) = self.terminal.take() {
                    let _ = tx.send(Ok(json!({"info":info,"parts":self.texts})));
                }
            }
            "session.step.started" => {
                if !self.delivered || self.compaction.is_some() {
                    return Err(invalid());
                }
                let id = required(&data["assistantMessageID"])?;
                self.assistant = Some(id.into());
                self.texts.clear();
                self.tools.clear();
                return Ok(message(
                    json!({"id":id,"parentID":self.parent,"role":"assistant","deliveredSteers":std::mem::take(&mut self.delivered_steers)}),
                ));
            }
            "session.compaction.started" => {
                if !self.delivered || self.compaction.is_some() {
                    return Err(invalid());
                }
                let id =
                    if self.manual && data["reason"] == "manual" && data["inputID"] == self.input {
                        self.input.clone()
                    } else if !self.manual && data["reason"] == "auto" {
                        format!("msg_{}", event.strip_prefix("evt_").ok_or_else(invalid)?)
                    } else {
                        return Err(invalid());
                    };
                self.compaction = Some(id.clone());
                return Ok(part(
                    json!({"id":id,"messageID":id,"type":"compaction","auto":!self.manual}),
                ));
            }
            "session.compaction.ended" => {
                let id = self.compaction.take().ok_or_else(invalid)?;
                if data["reason"] != if self.manual { "manual" } else { "auto" } {
                    return Err(invalid());
                }
                self.completed = Some(id.clone());
                return Ok(message(
                    json!({"id":id,"parentID":id,"role":"assistant","summary":true,"time":{"completed":wire["created"]},"finish":"stop"}),
                ));
            }
            "session.compaction.failed" => {
                if self.manual {
                    return Err(error("Error", "OpenCode compaction failed"));
                }
                self.compaction.take().ok_or_else(invalid)?;
                if data["error"]["type"] == "compaction.interrupted" {
                    return Ok(None);
                }
                let id = self.assistant.as_ref().unwrap_or(&self.input);
                let info = json!({"id":id,"time":{"completed":wire["created"]},"parentID":self.parent,"role":"assistant","finish":"error","error":{"name":"ProviderError","data":{"message":"OpenCode compaction failed"}}});
                if let Some(tx) = self.terminal.take() {
                    let _ = tx.send(Ok(json!({"info":info,"parts":[]})));
                }
            }
            _ if !self.delivered => {}
            "form.created" | "permission.asked" | "permission.replied" => {
                return Ok(decision(event, kind, data, session));
            }
            _ if data["assistantMessageID"].is_string() => {
                let assistant = required(&data["assistantMessageID"])?;
                if self.assistant.as_deref() != Some(assistant) {
                    return Err(invalid());
                }
                match kind {
                    "session.text.ended" | "session.reasoning.ended" => {
                        let category = if kind == "session.text.ended" {
                            "text"
                        } else {
                            "reasoning"
                        };
                        let ordinal = sequence(&data["ordinal"])?;
                        let value = text_part(assistant, ordinal, category, &data["text"]);
                        if category == "text" {
                            self.texts.push(value.clone());
                        }
                        return Ok(part(value));
                    }
                    "session.tool.input.started" => {
                        let id = required(&data["id"])?;
                        self.tools.insert(
                            id.into(),
                            json!({"type":"tool","name":data["name"],"id":id,"state":{}}),
                        );
                    }
                    "session.tool.called" => {
                        let tool = self
                            .tools
                            .get_mut(required(&data["id"])?)
                            .ok_or_else(invalid)?;
                        tool["state"]["input"] = data["input"].clone();
                    }
                    "session.tool.success" | "session.tool.failed" => {
                        let mut tool = self
                            .tools
                            .remove(required(&data["id"])?)
                            .ok_or_else(invalid)?;
                        if tool["name"] == "subagent"
                            && let Some(child) = data["metadata"]["sessionID"].as_str()
                        {
                            if !self.children.contains(child)
                                && tool["state"]["input"]["sessionID"] != child
                            {
                                return Err(invalid());
                            }
                            self.reports.insert(child.into());
                        }
                        let state = &mut tool["state"];
                        state["status"] = json!(if kind == "session.tool.success" {
                            "completed"
                        } else {
                            "error"
                        });
                        for key in ["content", "metadata", "error"] {
                            state[key] = data[key].clone();
                        }
                        let value = tool_part(assistant, &tool)?;
                        if tool["name"] == "cancel"
                            && let Some(output) = value["state"]["output"].as_str()
                            && let Some(ids) = tool["state"]["input"]["ids"].as_array()
                        {
                            for child in output.lines().filter_map(|line| {
                                line.strip_prefix("Cancelled ")?.strip_suffix('.')
                            }) {
                                if ids.iter().any(|id| id == child) && self.reports.remove(child) {
                                    self.descendants.retain(|_, (_, root)| root != child);
                                }
                            }
                        }
                        return Ok(part(value));
                    }
                    "session.retry.scheduled" => {
                        return Ok(Some(envelope(
                            event,
                            "session.status",
                            json!({"sessionID":session,"status":{"type":"retry","message":reason(&data["error"]),"attempt":data["attempt"],"next":data["at"]}}),
                        )));
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(None)
    }
}
fn decision(event: &str, kind: &str, data: &Value, session: &str) -> Option<Value> {
    let source = &data["source"];
    match kind {
        "permission.asked" => Some(envelope(
            event,
            kind,
            json!({
                "id":data["id"],"sessionID":session,"permission":data["action"],"patterns":data["resources"],
                "always":data["save"],"metadata":data["metadata"],
                "tool":{"messageID":source["messageID"],"callID":source["id"]}
            }),
        )),
        "permission.replied" => Some(envelope(event, kind, data.clone())),
        "form.created" if data["form"]["metadata"]["kind"] == "question" => {
            let form = &data["form"];
            let tool = &form["metadata"]["tool"];
            let questions=form["fields"].as_array().and_then(|fields|fields.iter().enumerate().map(|(index,field)|{
                if field["key"]!=format!("q{index}") || !matches!(field["type"].as_str(),Some("string"|"multiselect")) ||
                    !field["options"].as_array()?.iter().all(|option|option["label"].is_string()&&option["value"]==option["label"]){
                    return None;
                }
                Some(json!({"question":field["description"],"header":field["title"],"multiple":field["type"]=="multiselect","options":field["options"]}))
            }).collect::<Option<Vec<_>>>());
            Some(envelope(
                event,
                "question.asked",
                json!({"id":form["id"],"sessionID":session,
                "tool":{"messageID":tool["messageID"],"callID":tool["id"]},"questions":questions}),
            ))
        }
        _ => None,
    }
}

fn reason(failure: &Value) -> &str {
    failure["message"]
        .as_str()
        .filter(|message| !message.is_empty())
        .unwrap_or("OpenCode session failed")
}

fn provider_error(failure: &Value) -> Value {
    if failure["type"] == "aborted" || failure["type"] == "compaction.interrupted" {
        return json!({"name":"MessageAbortedError"});
    }
    json!({"name":"ProviderError","data":{"message":reason(failure)}})
}

fn text_part(id: &str, ordinal: u64, kind: &str, text: &Value) -> Value {
    json!({"id":format!("{id}/{kind}/{ordinal}"),"messageID":id,"type":kind,"text":text})
}

fn tool_part(id: &str, tool: &Value) -> ExecutorResult<Value> {
    let call = required(&tool["id"])?;
    let mut state = tool["state"].clone();
    if state["status"] == "completed" {
        let output = state["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        state["output"] = json!(output);
    } else if state["status"] == "error" {
        state["error"] = json!(reason(&state["error"]));
    }
    Ok(
        json!({"id":format!("{id}/tool/{call}"),"messageID":id,"type":"tool","tool":required(&tool["name"])?,"callID":call,"state":state}),
    )
}

pub(super) fn stored_message(message: &Value) -> ExecutorResult<Value> {
    let id = required(&message["id"])?;
    let created = &message["time"]["created"];
    let mut info = json!({"id":id,"time":message["time"],"role":"assistant"});
    let mut parts = vec![];
    match required(&message["type"])? {
        "user" => {
            info["role"] = json!("user");
            parts.push(text_part(id, 0, "text", &message["text"]));
            for file in message["files"].as_array().into_iter().flatten() {
                let mime = required(&file["mime"])?;
                let data = required(&file["data"])?;
                parts.push(json!({"type":"file","filename":file["name"],"mime":mime,"url":format!("data:{mime};base64,{data}")}));
            }
        }
        "assistant" => {
            info["finish"] = message["finish"].clone();
            if !message["error"].is_null() {
                info["error"] = provider_error(&message["error"]);
            }
            for (index, item) in message["content"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .enumerate()
            {
                match required(&item["type"])? {
                    "tool" => parts.push(tool_part(id, item)?),
                    kind @ ("text" | "reasoning") => {
                        parts.push(text_part(id, index as u64, kind, &item["text"]))
                    }
                    _ => return Err(invalid()),
                }
            }
        }
        "compaction" => {
            info["summary"] = json!(true);
            info["compactionReason"] = message["reason"].clone();
            if message["status"] == "completed" {
                info["finish"] = json!("stop");
                info["time"]["completed"] = created.clone();
            } else if message["status"] == "failed" {
                info["error"] = provider_error(&message["error"]);
            }
        }
        "idle" | "synthetic" | "skill" | "system" | "agent-switched" | "model-switched"
        | "location-switched" | "shell" => {
            info["hidden"] = json!(true);
        }
        _ => return Err(invalid()),
    }
    Ok(json!({"info":info,"parts":parts}))
}
