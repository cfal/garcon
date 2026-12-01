//! Provider HTTP transport shared with the controller.

pub use garcon_outbound::provider_http::{
    Method, ProviderHttpEndpoint, Response, StatusCode, content_type, header,
    interrupted_body_error, json_headers, read_sse, response_has_body, send, sensitive_header,
    text_body, until_done,
};
pub(crate) use garcon_outbound::provider_http::{
    get_public_metadata, post_json, read_json_response,
};

#[cfg(test)]
mod tests;
