#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicRefusal<'a> {
    pub status: u16,
    pub code: &'a str,
    pub message: &'a str,
    pub retryable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorStatus(u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("HTTP status {0} is not a client or server error status")]
pub struct NotAnErrorStatus(pub u16);

impl ErrorStatus {
    pub const BAD_REQUEST: Self = Self(400);
    pub const UNAUTHORIZED: Self = Self(401);
    pub const FORBIDDEN: Self = Self(403);
    pub const NOT_FOUND: Self = Self(404);
    pub const CONFLICT: Self = Self(409);
    pub const PAYLOAD_TOO_LARGE: Self = Self(413);
    pub const INTERNAL_SERVER_ERROR: Self = Self(500);
    pub const SERVICE_UNAVAILABLE: Self = Self(503);

    pub fn or_internal_server_error(status: u16) -> Self {
        Self::try_from(status).unwrap_or(Self::INTERNAL_SERVER_ERROR)
    }

    pub const fn as_u16(self) -> u16 {
        self.0
    }
}

impl TryFrom<u16> for ErrorStatus {
    type Error = NotAnErrorStatus;

    fn try_from(status: u16) -> Result<Self, Self::Error> {
        match status {
            400..=599 => Ok(Self(status)),
            _ => Err(NotAnErrorStatus(status)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ErrorStatus, NotAnErrorStatus};

    #[test]
    fn an_error_status_holds_exactly_the_client_and_server_error_statuses() {
        for status in 0..=u16::MAX {
            let in_range = (400..=599).contains(&status);
            assert_eq!(
                ErrorStatus::try_from(status).map(ErrorStatus::as_u16),
                if in_range {
                    Ok(status)
                } else {
                    Err(NotAnErrorStatus(status))
                },
                "{status}"
            );
            assert_eq!(
                ErrorStatus::or_internal_server_error(status).as_u16(),
                if in_range { status } else { 500 },
                "{status}"
            );
        }
    }

    #[test]
    fn each_named_error_status_holds_its_status() {
        assert_eq!(
            [
                ErrorStatus::BAD_REQUEST,
                ErrorStatus::UNAUTHORIZED,
                ErrorStatus::FORBIDDEN,
                ErrorStatus::NOT_FOUND,
                ErrorStatus::CONFLICT,
                ErrorStatus::PAYLOAD_TOO_LARGE,
                ErrorStatus::INTERNAL_SERVER_ERROR,
                ErrorStatus::SERVICE_UNAVAILABLE,
            ]
            .map(ErrorStatus::as_u16),
            [400, 401, 403, 404, 409, 413, 500, 503]
        );
    }
}
