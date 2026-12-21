type Result<T> = crate::error::StoreResult<T>;

pub mod errors;
pub mod service;
pub mod setup;
pub mod store;

#[cfg(test)]
mod tests;
