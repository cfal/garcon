#[cfg(any(test, feature = "test-support"))]
#[path = "test_fault/armed.rs"]
mod points;
#[cfg(not(any(test, feature = "test-support")))]
#[path = "test_fault/disarmed.rs"]
mod points;

pub use points::*;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reached {
    Proceed,
    Fail,
}
