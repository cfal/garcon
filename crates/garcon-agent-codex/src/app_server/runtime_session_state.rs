use std::{collections::HashSet, rc::Rc};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use super::operation_routes::CodexOperation;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunningStatus {
    Running,
    Interrupting,
    Completing,
    Completed,
    Failed,
    Aborted,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FinishSessionOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed_message: Option<String>,
    #[serde(default)]
    pub aborted: bool,
    #[serde(default)]
    pub emit_finished_on_abort: bool,
}

#[must_use = "drop displaced operations only after releasing the borrow that holds the routes"]
pub struct DisplacedOperations(
    #[expect(
        dead_code,
        reason = "the operations are held only so they drop after the routes borrow is released"
    )]
    Vec<Rc<CodexOperation>>,
);

impl DisplacedOperations {
    fn of(operations: impl IntoIterator<Item = Rc<CodexOperation>>) -> Self {
        Self(operations.into_iter().collect())
    }
}

pub struct CodexTurnRoutes {
    source_operation: Rc<CodexOperation>,
    next_operation: Option<Rc<CodexOperation>>,
    last_operation: Option<Rc<CodexOperation>>,
    active_turn_id: Option<String>,
    operations: IndexMap<String, Rc<CodexOperation>>,
    terminal_turn_ids: HashSet<String>,
}

impl CodexTurnRoutes {
    pub fn new(operation: Rc<CodexOperation>) -> Self {
        Self {
            source_operation: operation.clone(),
            next_operation: Some(operation),
            last_operation: None,
            active_turn_id: None,
            operations: IndexMap::new(),
            terminal_turn_ids: HashSet::new(),
        }
    }

    pub fn reactivate(&mut self, operation: Rc<CodexOperation>) -> DisplacedOperations {
        self.active_turn_id = None;
        let source = std::mem::replace(&mut self.source_operation, operation.clone());
        DisplacedOperations::of(
            [
                Some(source),
                self.next_operation.replace(operation),
                self.last_operation.take(),
            ]
            .into_iter()
            .flatten(),
        )
    }

    pub fn expect_turn(&mut self, operation: Rc<CodexOperation>) -> DisplacedOperations {
        DisplacedOperations::of(self.next_operation.replace(operation))
    }

    pub fn operation_for_start(&self) -> Rc<CodexOperation> {
        self.next_operation
            .as_ref()
            .unwrap_or(&self.source_operation)
            .clone()
    }

    pub(super) fn source_operation(&self) -> Rc<CodexOperation> {
        self.source_operation.clone()
    }

    pub(super) fn last_or_source_operation(&self) -> Rc<CodexOperation> {
        self.last_operation
            .as_ref()
            .unwrap_or(&self.source_operation)
            .clone()
    }

    pub(super) fn mark_active_completion(
        &mut self,
        operation: Rc<CodexOperation>,
    ) -> DisplacedOperations {
        DisplacedOperations::of(self.last_operation.replace(operation))
    }

    pub fn operation_for_turn(&self, turn_id: &str) -> Option<&Rc<CodexOperation>> {
        self.operations.get(turn_id)
    }

    pub fn active_turn_id(&self) -> Option<&str> {
        self.active_turn_id.as_deref()
    }

    pub fn route_turn(
        &mut self,
        turn_id: &str,
        operation: Rc<CodexOperation>,
    ) -> Option<DisplacedOperations> {
        if self.operations.contains_key(turn_id) {
            return None;
        }
        self.operations.insert(turn_id.into(), operation.clone());
        self.active_turn_id = Some(turn_id.into());
        let expected = self
            .next_operation
            .as_ref()
            .is_some_and(|next| Rc::ptr_eq(next, &operation));
        Some(DisplacedOperations::of(
            expected.then(|| self.next_operation.take()).flatten(),
        ))
    }

    pub fn mark_terminal(&mut self, turn_id: &str) -> bool {
        self.terminal_turn_ids.insert(turn_id.into())
    }

    pub fn finish_active_turn(&mut self) {
        self.active_turn_id = None;
    }

    pub fn retire(&mut self) -> DisplacedOperations {
        self.terminal_turn_ids.clear();
        self.active_turn_id = None;
        DisplacedOperations::of(
            std::mem::take(&mut self.operations)
                .into_values()
                .chain(self.next_operation.take()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_server::operation_routes::codex_operation;

    fn operation(id: &str) -> Rc<CodexOperation> {
        codex_operation("chat", id, Rc::new(|_| {}))
    }

    #[test]
    fn retained_writer_keeps_each_native_turn_bound_to_its_original_run() {
        let first = operation("first");
        let second = operation("second");
        let mut routes = CodexTurnRoutes::new(first.clone());
        assert!(routes.route_turn("turn-1", first.clone()).is_some());
        assert!(routes.mark_terminal("turn-1"));
        assert!(!routes.mark_terminal("turn-1"));
        routes.finish_active_turn();
        drop(routes.reactivate(second.clone()));
        assert!(routes.route_turn("turn-1", second.clone()).is_none());
        assert_eq!(routes.active_turn_id(), None);
        assert!(routes.route_turn("turn-2", second.clone()).is_some());
        assert_eq!(routes.active_turn_id(), Some("turn-2"));
        assert!(Rc::ptr_eq(
            routes.operation_for_turn("turn-1").unwrap(),
            &first
        ));
        assert!(Rc::ptr_eq(
            routes.operation_for_turn("turn-2").unwrap(),
            &second
        ));
        drop(routes.retire());
        assert!(routes.operation_for_turn("turn-1").is_none());
        assert!(routes.operation_for_turn("turn-2").is_none());
    }
}
