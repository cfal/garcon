#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicRefusal<'a> {
    pub status: u16,
    pub code: &'a str,
    pub message: &'a str,
    pub retryable: bool,
}
