use garcon_contract::error_codes::ERROR_CODES;
use garcon_js::json::from_str;

use crate::bun::bun_fixtures;

#[test]
fn the_rust_and_typescript_registries_list_the_same_codes_in_order() {
    let typescript: Vec<String> = from_str(bun_fixtures("error-codes.ts").trim_end()).unwrap();
    let rust: Vec<&str> = ERROR_CODES.iter().map(|code| code.as_str()).collect();
    assert_eq!(typescript, rust);
}
