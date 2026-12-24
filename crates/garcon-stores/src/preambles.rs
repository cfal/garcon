type Result<T, E = crate::error::StoreError> = std::result::Result<T, E>;

mod bundled;
mod catalog_budget;
pub mod errors;
pub mod matching;
pub mod project_path_service;
mod scripts;
pub use scripts::preview_library;
pub mod selection;
pub mod service;
pub mod setup;
pub mod store;
