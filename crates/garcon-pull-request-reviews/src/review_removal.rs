use garcon_base::log::{Logger, create_logger};
use garcon_chats::store::PreparedRemoval;
use garcon_stores::pull_request_reviews::database::ReviewDb;
use tokio_util::task::TaskTracker;

pub(crate) async fn prepare_review_removal(
    db: &ReviewDb,
    settlements: &TaskTracker,
    chat: String,
) -> Option<PreparedRemoval> {
    let slot = match db.reserve_removal().await {
        Ok(slot) => slot?,
        Err(error) => {
            warn(error);
            return None;
        }
    };
    let settlements = settlements.clone();
    Some(PreparedRemoval::new(move || {
        match slot.write(move |store| store.mark_chat_removed(&chat)) {
            Ok(reply) => {
                settlements.spawn_local(async move {
                    if let Err(error) = reply.await {
                        warn(error);
                    }
                });
            }
            Err(error) => warn(error),
        }
    }))
}

fn warn(error: impl std::fmt::Display) {
    create_logger("pull-request-reviews").warn(&format!("Review chat removal failed: {error}"));
}
