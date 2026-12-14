use std::path::Path;

use super::syntax::Source;
use super::{crates_root, rust_sources};

const ROUTE_ERROR_MODULE: &str = "garcon-http/src/route_error.rs";
const ERROR_REPLY_PRIMITIVES: [&str; 3] = [
    "json_error",
    "json_error_from_unknown",
    "unknown_error_response",
];
const ERROR_ENVELOPE: &str = "HttpErrorResponse";
const ERROR_REPLY_INFRASTRUCTURE: [(&str, ErrorReplies); 3] = [
    ("garcon-http/src/http_request.rs", ONE_IMPORTED_CALL),
    ("garcon-http/src/json_route.rs", ONE_IMPORTED_CALL),
    ("garcon-http/src/ws/upgrade.rs", ONE_IMPORTED_CALL),
];
const ROUTE_FIXTURE: &str = "garcon-http/src/routes/fixture.rs";
const INFRASTRUCTURE_FIXTURE: &str = "garcon-http/src/json_route.rs";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ErrorReplies {
    calls: usize,
    mentions: usize,
    envelopes: usize,
}

const ONE_IMPORTED_CALL: ErrorReplies = ErrorReplies {
    calls: 1,
    mentions: 2,
    envelopes: 0,
};

fn error_replies(source: &Source) -> ErrorReplies {
    let production = source.production();
    ErrorReplies {
        calls: ERROR_REPLY_PRIMITIVES
            .into_iter()
            .map(|name| production.function_calls(name, false).len())
            .sum(),
        mentions: ERROR_REPLY_PRIMITIVES
            .into_iter()
            .map(|name| production.mention_count(name))
            .sum(),
        envelopes: production.mention_count(ERROR_ENVELOPE),
    }
}

fn error_reply_sites(
    sources: impl IntoIterator<Item = (String, Source)>,
) -> Vec<(String, ErrorReplies)> {
    let mut sites: Vec<(String, ErrorReplies)> = sources
        .into_iter()
        .filter(|(name, _)| name != ROUTE_ERROR_MODULE)
        .map(|(name, source)| (name, error_replies(&source)))
        .filter(|(_, replies)| *replies != ErrorReplies::default())
        .collect();
    sites.sort();
    sites
}

fn allowed_sites(names: &[&str]) -> Vec<(String, ErrorReplies)> {
    ERROR_REPLY_INFRASTRUCTURE
        .iter()
        .filter(|(name, _)| names.contains(name))
        .map(|(name, replies)| ((*name).to_owned(), *replies))
        .collect()
}

fn crate_relative(path: &Path) -> String {
    path.strip_prefix(crates_root())
        .expect("sources live in the crates directory")
        .to_string_lossy()
        .replace('\\', "/")
}

fn accepts(name: &str, text: &str) -> bool {
    error_reply_sites([(name.to_owned(), Source::parse(name, text))]) == allowed_sites(&[name])
}

#[test]
fn http_production_code_renders_error_replies_only_through_the_route_error_module() {
    let sources = rust_sources(&crates_root().join("garcon-http/src"))
        .into_iter()
        .map(|path| (crate_relative(&path), Source::read(&path)));
    let infrastructure: Vec<&str> = ERROR_REPLY_INFRASTRUCTURE
        .iter()
        .map(|(name, _)| *name)
        .collect();
    assert_eq!(
        error_reply_sites(sources),
        allowed_sites(&infrastructure),
        "garcon-http answers errors through RouteError; only the listed infrastructure names an error reply primitive, once imported and once called, and only the route error module names {ERROR_ENVELOPE}"
    );
}

#[test]
fn the_guard_accepts_an_infrastructure_file_with_its_one_imported_call() {
    assert!(accepts(
        INFRASTRUCTURE_FIXTURE,
        "use garcon_base::http_error::json_error;
         fn refuse() -> Reply {
             json_error(\"Invalid body\", StatusCode::BAD_REQUEST, None, None, None)
         }",
    ));
    assert!(accepts(
        ROUTE_FIXTURE,
        "fn refuse() -> RouteResult {
             RouteError::envelope(StatusCode::NOT_FOUND, \"NOT_FOUND\", \"Not found\", false)
                 .into_response()
         }",
    ));
}

#[test]
fn the_guard_refuses_a_renamed_primitive_import() {
    assert!(!accepts(
        ROUTE_FIXTURE,
        "use garcon_base::http_error::json_error as reply;
         fn refuse() -> Reply {
             reply(\"Not found\", StatusCode::NOT_FOUND, None, None, None)
         }",
    ));
}

#[test]
fn the_guard_refuses_a_reexported_primitive() {
    assert!(!accepts(
        ROUTE_FIXTURE,
        "pub(crate) use garcon_base::http_error::json_error as error_reply;",
    ));
}

#[test]
fn the_guard_refuses_a_primitive_passed_to_a_macro() {
    assert!(!accepts(
        ROUTE_FIXTURE,
        "macro_rules! refuse {
             ($render:path) => {
                 $render(\"Not found\", StatusCode::NOT_FOUND, None, None, None)
             };
         }
         fn not_found() -> Reply {
             refuse!(garcon_base::http_error::json_error)
         }",
    ));
}

#[test]
fn the_guard_refuses_a_hand_built_error_envelope() {
    assert!(!accepts(
        ROUTE_FIXTURE,
        "use garcon_contract::http_error::HttpErrorResponse;
         fn not_found() -> RouteResult {
             Ok(json_response(
                 StatusCode::NOT_FOUND,
                 &HttpErrorResponse::new(\"Not found\", \"NOT_FOUND\", false, None),
             )?)
         }",
    ));
}

#[test]
fn the_guard_refuses_a_second_mention_beside_an_infrastructure_call() {
    assert!(!accepts(
        INFRASTRUCTURE_FIXTURE,
        "use garcon_base::http_error::json_error;
         pub(crate) use garcon_base::http_error::json_error as error_reply;
         fn refuse() -> Reply {
             json_error(\"Invalid body\", StatusCode::BAD_REQUEST, None, None, None)
         }",
    ));
}

fn assert_private_to_the_route_error_module(name: &str) {
    let text = std::fs::read_to_string(crates_root().join(ROUTE_ERROR_MODULE))
        .expect("the route error module is readable");
    let file = syn::parse_file(&text).expect("the route error module parses");
    let definitions: Vec<&syn::ItemFn> = file
        .items
        .iter()
        .filter_map(|item| match item {
            syn::Item::Fn(function) if function.sig.ident == name => Some(function),
            _ => None,
        })
        .collect();
    let [definition] = definitions[..] else {
        panic!("{ROUTE_ERROR_MODULE} defines {name} once");
    };
    assert!(
        matches!(definition.vis, syn::Visibility::Inherited),
        "{name} stays private to {ROUTE_ERROR_MODULE}"
    );
}

#[test]
fn the_unknown_error_policy_stays_private_to_the_route_error_module() {
    assert_private_to_the_route_error_module("unknown_error_response");
}

#[test]
fn the_fixed_reply_renderer_stays_private_to_the_route_error_module() {
    assert_private_to_the_route_error_module("fixed_reply");
}
