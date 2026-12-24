use std::path::Path;
use std::rc::Rc;

use super::{
    Result,
    service::{ChatBoardService, InvalidationListener},
    store::ChatBoardStore,
};

pub async fn initialize_chat_board_service(
    workspace_dir: impl AsRef<Path>,
    invalidated: Option<InvalidationListener>,
) -> Result<Rc<ChatBoardService>> {
    let store = ChatBoardStore::open(workspace_dir).await?;
    Ok(ChatBoardService::new(store, None, invalidated))
}
