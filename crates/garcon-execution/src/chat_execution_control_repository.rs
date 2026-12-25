use std::{cell::RefCell, collections::HashMap, rc::Rc};

use crate::control_state::{StoredChatExecutionControlState, empty_stored_chat_execution_control};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Cannot save execution controls from another server instance")]
pub struct ForeignExecutionControl;

pub trait ChatExecutionControlRepository {
    fn load(&self, chat_id: &str) -> Rc<StoredChatExecutionControlState>;
    fn save(
        &self,
        chat_id: &str,
        control: Rc<StoredChatExecutionControlState>,
    ) -> Result<Rc<StoredChatExecutionControlState>, ForeignExecutionControl>;
    fn delete(&self, chat_id: &str);
}

pub struct InMemoryChatExecutionControlRepository {
    server_instance_id: String,
    controls_by_chat_id: RefCell<HashMap<String, Rc<StoredChatExecutionControlState>>>,
}

impl InMemoryChatExecutionControlRepository {
    pub fn new(server_instance_id: String) -> Self {
        Self {
            server_instance_id,
            controls_by_chat_id: RefCell::new(HashMap::new()),
        }
    }

    pub fn server_instance_id(&self) -> &str {
        &self.server_instance_id
    }
}

impl ChatExecutionControlRepository for InMemoryChatExecutionControlRepository {
    fn load(&self, chat_id: &str) -> Rc<StoredChatExecutionControlState> {
        self.controls_by_chat_id.borrow().get(chat_id).map_or_else(
            || {
                Rc::new(empty_stored_chat_execution_control(
                    &self.server_instance_id,
                ))
            },
            Rc::clone,
        )
    }

    fn save(
        &self,
        chat_id: &str,
        control: Rc<StoredChatExecutionControlState>,
    ) -> Result<Rc<StoredChatExecutionControlState>, ForeignExecutionControl> {
        if control.server_instance_id != self.server_instance_id {
            return Err(ForeignExecutionControl);
        }
        self.controls_by_chat_id
            .borrow_mut()
            .insert(chat_id.to_owned(), Rc::clone(&control));
        Ok(control)
    }

    fn delete(&self, chat_id: &str) {
        self.controls_by_chat_id.borrow_mut().remove(chat_id);
    }
}
