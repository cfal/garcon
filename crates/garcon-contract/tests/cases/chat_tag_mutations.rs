use garcon_cases::{CaseError, unknown};
use garcon_contract::chat_tag_mutations::{
    RecoverChatTagsResponse, normalize_command_tag_mutation_outcome,
};

use crate::helpers::{decode_response, plain, recorded_cases};

#[test]
fn chat_tag_mutation_cases_match() {
    recorded_cases(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/common/chat-tag-mutations"
        ),
        "contract/chat-tag-mutations.ts",
        |function, args| {
            let value = unknown(function, args.first())?;
            match function {
                "normalizeCommandTagMutationOutcome" => {
                    Ok(plain(normalize_command_tag_mutation_outcome(&value)))
                }
                "normalizeRecoverChatTagsResponse" => Ok(plain(
                    decode_response::<RecoverChatTagsResponse>(function, &value)
                        .ok()
                        .filter(|response| response.success),
                )),
                _ => Err(CaseError::unhandled(function)),
            }
        },
    );
}
