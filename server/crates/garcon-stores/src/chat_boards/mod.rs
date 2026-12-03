type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub mod errors;
pub mod service;
pub mod setup;
pub mod store;

#[cfg(test)]
mod tests;
