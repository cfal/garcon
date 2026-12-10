type Result<T, E = crate::error::StoreError> = std::result::Result<T, E>;

pub mod errors;
pub mod service;
pub mod setup;
pub mod short_name_coordinator;
pub mod store;
