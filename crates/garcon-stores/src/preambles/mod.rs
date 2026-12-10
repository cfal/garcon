type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;

mod bundled;
mod catalog_budget;
pub mod errors;
pub mod matching;
pub mod project_path_service;
pub mod selection;
pub mod service;
pub mod setup;
pub mod store;
