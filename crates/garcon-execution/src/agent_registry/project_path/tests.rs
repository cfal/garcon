use super::*;

#[test]
fn native_owner_mismatch_names_the_requesting_chat() {
    let chat = ChatId::parse_str("1111111111111111").unwrap();
    check_native_owner(&chat, "codex", "codex").unwrap();
    let error = check_native_owner(&chat, "codex", "claude").unwrap_err();
    assert_eq!(
        error.to_string(),
        "Native session owner mismatch for 1111111111111111"
    );
}
