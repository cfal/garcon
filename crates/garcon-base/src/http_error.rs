use http::StatusCode;

pub fn status_code(status: u16) -> StatusCode {
    StatusCode::from_u16(status)
        .ok()
        .filter(|status| status.is_client_error() || status.is_server_error())
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_500_for_a_status_outside_the_error_range() {
        for status in [400, 409, 499, 503, 599] {
            assert_eq!(status_code(status).as_u16(), status);
        }
        for status in [0, 99, 100, 101, 200, 204, 304, 399, 600, 999, 1000] {
            assert_eq!(status_code(status), StatusCode::INTERNAL_SERVER_ERROR);
        }
    }
}
