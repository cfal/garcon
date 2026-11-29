use std::{error::Error, rc::Rc};

use garcon_chats::store::ChatRegistry;
use garcon_execution::{
    generation_config_source::AgentGenerationSource, generation_services::GenerationServices,
    recent_title_icons::RecentTitleIconStore, runtime_router::SingleQueryService,
    title_generator::TitleGenerator,
};
use garcon_http::{
    compose_routes::{RouteMap, compose_routes},
    http_route_types::Route,
    routes::{
        generation_model_test::create_generation_model_test_routes,
        prompt_refinement::create_prompt_refinement_routes,
        title_generation::create_title_generation_routes,
    },
};
use garcon_js::SystemClock;
use garcon_stores::settings::{SettingsChange, SettingsStore};

use crate::execution::ExecutionReadHandles;

pub(super) fn create_generation_routes(
    execution: &ExecutionReadHandles,
    settings: Rc<SettingsStore>,
    chats: Rc<ChatRegistry>,
    trust_proxy: bool,
) -> Result<RouteMap<Route>, Box<dyn Error>> {
    let discovery = Rc::new(AgentGenerationSource {
        directory: execution.directory.clone(),
        catalog: execution.catalog.clone(),
    });
    let query = Rc::new(SingleQueryService {
        directory: execution.directory.clone(),
        endpoints: execution.endpoints.clone(),
    });
    let generation = Rc::new(GenerationServices {
        settings: settings.clone(),
        discovery: discovery.clone(),
        query: query.clone(),
    });
    let recent_icons = Rc::new(RecentTitleIconStore::default());
    let _stop_titles = settings.on_change(Rc::new({
        let recent_icons = Rc::downgrade(&recent_icons);
        move |change| {
            if let SettingsChange::SessionName { title, .. } = change
                && let Some(recent_icons) = recent_icons.upgrade()
            {
                recent_icons.record_title(title);
            }
            Ok(())
        }
    }));
    let titles = Rc::new(TitleGenerator {
        discovery,
        query,
        settings,
        recent_icons,
    });
    Ok(compose_routes([
        &create_generation_model_test_routes(generation.clone()),
        &create_prompt_refinement_routes(generation, trust_proxy, SystemClock)?,
        &create_title_generation_routes(chats, titles),
    ])?)
}
