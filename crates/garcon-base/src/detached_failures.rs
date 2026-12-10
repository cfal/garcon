//! Reports failures from explicitly detached work without stopping the server.
//!
//! Work that nothing awaits supplies its terminal error here, since no caller
//! is left to receive it.

use std::cell::Cell;
use std::rc::Rc;

use crate::{
    errors::{ErrorInput, error_message},
    log::Logger,
};

pub struct DetachedFailures {
    active: Cell<bool>,
    logger: Rc<dyn Logger>,
}

impl DetachedFailures {
    pub fn new(logger: Rc<dyn Logger>) -> Self {
        Self {
            active: Cell::new(true),
            logger,
        }
    }

    pub fn report(&self, error: ErrorInput<'_>) {
        if self.active.get() {
            let message = error_message(error, None);
            self.logger
                .error(&format!("unhandled rejection (non-fatal): {message}"));
        }
    }

    pub fn disable(&self) {
        self.active.set(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Messages(RefCell<Vec<String>>);

    impl Logger for Messages {
        fn debug(&self, _: &str) {}
        fn info(&self, _: &str) {}
        fn warn(&self, _: &str) {}
        fn error(&self, message: &str) {
            self.0.borrow_mut().push(message.to_owned());
        }
    }

    #[test]
    fn logs_without_throwing_until_disabled() {
        let logger = Rc::new(Messages::default());
        let policy = DetachedFailures::new(logger.clone());
        let error = std::io::Error::other("synthetic failure");
        policy.report(ErrorInput::Error(&error));
        policy.disable();
        policy.report(ErrorInput::Error(&error));
        assert_eq!(
            *logger.0.borrow(),
            ["unhandled rejection (non-fatal): synthetic failure"]
        );
    }
}
