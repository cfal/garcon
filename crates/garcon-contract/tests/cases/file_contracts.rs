use garcon_cases::{CaseError, text, unknown};
use garcon_contract::file_contracts::{
    CreateDirectoryRequest, directory_name_problem, is_file_revision, parse_directory_entry,
    parse_save_text_request, parse_save_text_response,
};
use serde_json::{Value, json};

use super::helpers::{self, optional, plain};

fn dispatch_file_contracts(function: &str, args: &[Value]) -> Result<Value, CaseError> {
    let argument = |function: &str| unknown(function, args.first());
    match function {
        "isFileRevision" => {
            let value = argument(function)?;
            Ok(json!(is_file_revision(&value)))
        }
        "directoryNameProblem" => {
            let name =
                text(function, args.first())?.ok_or_else(|| CaseError::unhandled(function))?;
            Ok(optional(directory_name_problem(name), |problem| {
                json!(problem)
            }))
        }
        "parseSaveTextRequest" => {
            let value = argument(function)?;
            Ok(plain(parse_save_text_request(&value)))
        }
        "parseCreateDirectoryRequest" => {
            let value = argument(function)?;
            Ok(plain(value.as_object().and_then(|object| {
                serde_json::from_value::<CreateDirectoryRequest>(Value::Object(object.clone())).ok()
            })))
        }
        "parseDirectoryEntry" => {
            let value = argument(function)?;
            Ok(plain(parse_directory_entry(&value)))
        }
        "parseSaveTextResponse" => {
            let value = argument(function)?;
            Ok(plain(parse_save_text_response(&value)))
        }
        _ => Err(CaseError::unhandled(function)),
    }
}

#[test]
fn file_contracts_cases_match() {
    helpers::recorded_cases(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/cases/common/file-contracts"
        ),
        "contract/file-contracts.ts",
        dispatch_file_contracts,
    );
}
