use garcon_cases::{CaseError, replay, text};
use garcon_cli::commands::chat_catalog::{catalog_result, format_chat_catalog_result};
use garcon_contract::{
    chat_list::ChatListEntry,
    workspace_reads::{ChatCatalogItem, ChatCatalogPage, ChatPage},
};
use serde_json::json;

#[test]
fn chat_catalog_formats_controller_pages_like_the_original() {
    let raw: serde_json::Value =
        garcon_js::json::from_str(include_str!("../fixtures/chat-catalog.json")).unwrap();
    let sessions: Vec<ChatListEntry> = raw["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| ChatListEntry::decode(entry).unwrap())
        .collect();
    replay(
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases/chat-catalog"),
        |function, args| {
            if function != "catalogPage" {
                return Err(CaseError::unhandled(function));
            }
            let filter = text(function, args.first())?.unwrap();
            let offset = args[2].as_u64().unwrap();
            let (ids, total) = match (filter, offset) {
                ("project:/garcon tag:cli", 0) => (&["1785337200123457"][..], 2),
                ("project:/garcon tag:cli", 1) => (&["1785337200123456"][..], 2),
                ("project:/garcon", 0) => (&["1785337200123457", "1785337200123456"][..], 2),
                ("", _) => (&[][..], 3),
                (
                    "parent:1785337200123456 created-before:2026-09-02 updated-after:2026-09-03",
                    _,
                ) => (&["1785337200123457"][..], 1),
                ("status:finished project:/garcon", _) => {
                    return Err(filter_error("status:finished"));
                }
                ("is:deleted", _) => return Err(filter_error("is:deleted")),
                _ => return Err(CaseError::unhandled(filter)),
            };
            let chats = ids
                .iter()
                .map(|id| {
                    ChatCatalogItem::from(
                        sessions
                            .iter()
                            .find(|entry| entry.id.as_str() == *id)
                            .unwrap()
                            .clone(),
                    )
                })
                .collect();
            let next = offset + ids.len() as u64;
            let result = catalog_result(
                filter,
                ChatCatalogPage {
                    page: ChatPage {
                        offset,
                        limit: args[1].as_u64().unwrap() as u32,
                        total,
                        has_more: next < total,
                        next_offset: (next < total).then_some(next),
                    },
                    chats,
                },
            );
            Ok(json!(
                format_chat_catalog_result(&result, args[3].as_bool().unwrap()).unwrap()
            ))
        },
    );
}

fn filter_error(token: &str) -> CaseError {
    CaseError::new("CliError", format!("invalid chat filter token: {token}"))
        .with_property("phase", "arguments")
        .with_property("exitCode", 2)
}
