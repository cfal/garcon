use std::rc::Rc;

use garcon_base::subscription::Subscription;
use garcon_execution::{
    generation_config_source::AgentGenerationSource, recent_title_icons::RecentTitleIconStore,
    runtime_router::SingleQueryService, title_generator::TitleGenerator,
};
use garcon_stores::settings::{LocalSettingsStore, SettingsChange};

use super::ExecutionFoundation;

pub(super) fn title_generator(
    execution: &ExecutionFoundation,
    settings: Rc<LocalSettingsStore>,
) -> (Rc<TitleGenerator>, Subscription) {
    let icons = Rc::new(RecentTitleIconStore::default());
    let unsubscribe = settings.on_change(Rc::new({
        let icons = icons.clone();
        move |change| {
            if let SettingsChange::SessionName { title, .. } = change {
                icons.record_title(title);
            }
            Ok(())
        }
    }));
    (
        Rc::new(TitleGenerator {
            discovery: Rc::new(AgentGenerationSource {
                directory: execution.directory.clone(),
                catalog: execution.catalog.clone(),
            }),
            query: Rc::new(SingleQueryService {
                directory: execution.directory.clone(),
                endpoints: execution.endpoints.clone(),
            }),
            settings,
            recent_icons: icons,
        }),
        unsubscribe,
    )
}
