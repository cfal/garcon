#[test]
fn ownership_does_not_add_boolean_methods_or_read_provider_running_state() {
    let source = include_str!("../../src/execution_ownership.rs");
    let implementation = source.split_once("impl ExecutionOwnership {").unwrap().1;
    let mut methods: Vec<_> = implementation
        .split("pub fn ")
        .skip(1)
        .map(|method| method.split_once('{').unwrap().0)
        .filter(|signature| signature.trim_end().ends_with("-> bool"))
        .map(|signature| signature.split_once('(').unwrap().0)
        .collect();
    methods.sort_unstable();
    assert_eq!(
        methods,
        [
            "has_any_owner",
            "has_attempt",
            "has_direct",
            "has_drain_request",
            "has_owner",
            "has_suppression",
            "has_transcript_snapshot",
            "is_current_attempt",
            "is_direct_current",
            "is_draining",
            "is_turn_reserved",
            "remove_attempt",
            "retire_attempt",
        ]
    );
    assert!(!implementation.contains("is_chat_running("));
}
const FACETS: [&str; 2] = ["ChatExecutionCommands", "ChatExecutionQueries"];
const ALLOWED_EXECUTION_PREDICATES: [&str; 3] = [
    "owns_execution",
    "is_chat_turn_reserved",
    "is_chat_stop_in_flight",
];

fn predicates_in(facet: &str) -> Vec<&'static str> {
    let source = include_str!("../../src/types.rs");
    let body = source
        .split_once(&format!("pub trait {facet} {{"))
        .unwrap()
        .1;
    let body = body.split_once("\n}").unwrap().0;
    body.split("    fn ")
        .skip(1)
        .filter_map(|signature| {
            let (name, rest) = signature.split_once('(')?;
            let (parameters, _) = rest.split_once("-> bool;")?;
            let parameters = parameters.split_whitespace().collect::<String>();
            let (parameter, kind) = parameters.strip_prefix("&self,")?.split_once(':')?;
            (matches!(parameter, "chat" | "chat_id") && kind == "&str)").then_some(name)
        })
        .collect()
}

#[test]
fn exposes_only_sanctioned_busy_questions() {
    for facet in FACETS {
        for predicate in predicates_in(facet) {
            assert!(
                ALLOWED_EXECUTION_PREDICATES.contains(&predicate),
                "{facet}.{predicate} is a new chat busy-ness predicate"
            );
        }
    }
}

#[test]
fn keeps_owns_execution_reachable_from_both_facets() {
    for facet in FACETS {
        assert!(predicates_in(facet).contains(&"owns_execution"));
    }
}

#[test]
fn keeps_processing_predicates_on_the_query_facet() {
    let queries = predicates_in("ChatExecutionQueries");
    let commands = predicates_in("ChatExecutionCommands");
    for predicate in ["is_chat_turn_reserved", "is_chat_stop_in_flight"] {
        assert!(queries.contains(&predicate));
        assert!(!commands.contains(&predicate));
    }
}

#[test]
fn defines_the_ownership_union_in_exactly_one_place() {
    let coordinator = include_str!("../../src/chat_execution_coordinator.rs")
        .split_whitespace()
        .collect::<String>();
    let unions = coordinator
        .match_indices(".has_owner(")
        .filter(|(start, prefix)| {
            coordinator[start + prefix.len()..]
                .split_once(')')
                .is_some_and(|(_, suffix)| suffix.starts_with("||(self.is_chat_running)("))
        })
        .count();
    assert_eq!(unions, 1);
}

macro_rules! sources {
    ($($path:literal),* $(,)?) => {
        [$(($path, include_str!($path))),*]
    };
}

const CHAT_EXECUTION: [(&str, &str); 27] = sources![
    "../../src/accepted_input_handler.rs",
    "../../src/accepted_input_handler/direct.rs",
    "../../src/accepted_input_handler/steer.rs",
    "../../src/accepted_input_transcript.rs",
    "../../src/chat_execution_control_operations.rs",
    "../../src/chat_execution_control_repository.rs",
    "../../src/chat_execution_control_transitions.rs",
    "../../src/chat_execution_coordinator.rs",
    "../../src/chat_execution_coordinator/direct_turn.rs",
    "../../src/chat_execution_coordinator/drain.rs",
    "../../src/chat_execution_coordinator/facets.rs",
    "../../src/chat_execution_coordinator/ports.rs",
    "../../src/chat_execution_coordinator/stop.rs",
    "../../src/chat_execution_coordinator/tracked_task.rs",
    "../../src/control_input_delivery.rs",
    "../../src/control_state.rs",
    "../../src/execution_attempt.rs",
    "../../src/execution_errors.rs",
    "../../src/execution_ownership.rs",
    "../../src/queue_drainer.rs",
    "../../src/queue_steer_error.rs",
    "../../src/queued_steer_delivery.rs",
    "../../src/steer_input_delivery.rs",
    "../../src/steering_errors.rs",
    "../../src/turn_finalization_tracker.rs",
    "../../src/turn_terminal_settlement.rs",
    "../../src/types.rs",
];

fn production(source: &str) -> &str {
    const MARKER: &str = "#[cfg(test)]\nmod ";
    source
        .match_indices(MARKER)
        .find(|(start, _)| {
            source[start + MARKER.len()..]
                .lines()
                .next()
                .is_some_and(|line| line.ends_with('{'))
        })
        .map_or(source, |(start, _)| &source[..start])
}

fn imports_filesystem(source: &str) -> bool {
    let compact = source.split_whitespace().collect::<String>();
    ["std", "tokio"].into_iter().any(|root| {
        compact.contains(&format!("{root}::fs"))
            || compact
                .split(&format!("use{root}::{{"))
                .skip(1)
                .any(|group| {
                    group.split_once(';').is_some_and(|(imports, _)| {
                        imports
                            .split(|character: char| {
                                !character.is_ascii_alphanumeric() && character != '_'
                            })
                            .any(|name| name == "fs" || name.starts_with("fsas"))
                    })
                })
    })
}

#[test]
fn keeps_filesystem_io_out_of_chat_execution() {
    for (path, source) in CHAT_EXECUTION {
        assert!(
            !imports_filesystem(production(source)),
            "{path} imports filesystem IO"
        );
    }
}

#[test]
fn keeps_the_per_chat_execution_lock_inside_the_coordinator() {
    let mut owners = Vec::new();
    for (path, source) in CHAT_EXECUTION {
        let compact = production(source).split_whitespace().collect::<String>();
        if ["KeyedLock::new(", "KeyedLock::default("]
            .iter()
            .any(|ctor| compact.contains(ctor))
        {
            owners.push(path);
        }
    }
    assert_eq!(owners, ["../../src/chat_execution_coordinator.rs"]);
}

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
fn keeps_command_handlers_out_of_reservation_and_stored_receipt_internals() {
    let handlers = sources![
        "../../src/start_commands.rs",
        "../../src/registered_execution_commands.rs",
        "../../src/queue_commands.rs",
        "../../src/steer_commands.rs",
        "../../src/steer_commands/queued_entry.rs",
        "../../src/session_commands.rs",
        "../../src/session_commands/stop.rs",
        "../../../garcon-http/src/routes/chats.rs",
    ];
    for (path, source) in handlers {
        for symbol in [
            "reserve_direct",
            "reserve_direct_turn",
            "release_direct",
            "release_direct_turn",
            "trigger_drain",
            "applied_commands",
        ] {
            assert!(
                !production(source)
                    .split(|character: char| !character.is_ascii_alphanumeric() && character != '_')
                    .any(|word| word == symbol),
                "{path} reaches execution internals through {symbol}"
            );
        }
    }
}
