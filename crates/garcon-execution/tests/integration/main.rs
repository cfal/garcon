mod adoption_adapters;
mod agent_model_catalog;
mod agent_registry_leaves;
mod agent_registry_session;
mod catalog_services;
mod command_ledger;
mod control_state;
mod delegated_start_authority;
mod execution_coordinator;
mod execution_delivery;
mod execution_helpers;
mod executor_manager;
mod executor_session_lifecycle;
mod generation_config;
mod generation_services;
mod integration_chat_reference;
mod ownership;
mod producer_bindings;
mod project_path_recovery;
mod provider_reference_publication;
mod registry_outcomes;
mod runtime_router_control;
mod session_settings_service;

const COMMAND_CHAT: &str = "1700000000000001";

fn fixture_chat_id(chat: &str) -> garcon_contract::chat_id::ChatId {
    garcon_contract::chat_id::ChatId::parse_str(chat).unwrap()
}
