#[test]
fn direct_turn_reservations_require_a_parsed_chat_id() {
    use garcon_contract::chat_id::ChatId;
    use garcon_execution::{
        chat_execution_coordinator::ChatExecutionCoordinator,
        turn_identity::TurnIdentity,
        types::{DirectTurnReservation, ExecutionOperationResult},
    };

    let _: fn(
        &ChatExecutionCoordinator,
        &ChatId,
        &TurnIdentity,
    ) -> ExecutionOperationResult<DirectTurnReservation> =
        ChatExecutionCoordinator::reserve_direct_turn;
}

#[test]
fn execution_facets_keep_their_chat_predicate_signatures() {
    use garcon_execution::{
        chat_execution_coordinator::ChatExecutionCoordinator,
        types::{ChatExecutionCommands, ChatExecutionQueries},
    };

    type Predicate = fn(&ChatExecutionCoordinator, &str) -> bool;
    let _: Predicate = ChatExecutionCommands::owns_execution;
    let _: Predicate = ChatExecutionQueries::owns_execution;
    let _: Predicate = ChatExecutionQueries::is_chat_turn_reserved;
    let _: Predicate = ChatExecutionQueries::is_chat_stop_in_flight;
}
