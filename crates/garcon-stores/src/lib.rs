//! Controller-owned persistence for auth, settings, and workspace catalogs.

pub mod api_providers;
pub mod auth;
mod catalog_timestamp;
pub mod chat_boards;
pub mod chat_canvas;
pub mod executors;
pub mod preambles;
pub mod private_sqlite;
pub mod pull_request_reviews;
mod revisioned_catalog;
pub mod scheduled_prompts;
pub mod settings;
pub mod shares;
pub mod snippets;
pub mod telegram_settings_store;
pub mod tickets;
