use std::error::Error;

#[derive(Debug, thiserror::Error)]
#[error("The chat board catalog was committed, but its durability could not be confirmed.")]
pub struct ChatBoardCatalogCommittedUnknownError(#[source] pub(super) Box<dyn Error>);
