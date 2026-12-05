// Both handles use the same mutations; only the bound effects and owner differ.
macro_rules! impl_settings {
    ([$Owner:ident] $($methods:tt)*) => {
        const _: () = {
            type $Owner<T> = std::sync::Arc<T>;
            impl $crate::settings::SettingsStore { $($methods)* }
        };
        const _: () = {
            type $Owner<T> = std::rc::Rc<T>;
            impl $crate::settings::LocalSettingsStore { $($methods)* }
        };
    };
    ($($methods:tt)*) => {
        impl $crate::settings::SettingsStore { $($methods)* }
        impl $crate::settings::LocalSettingsStore { $($methods)* }
    };
}

mod chat_name_store;
mod chat_order_store;
mod feature_settings_store;
mod folder_store;
mod order_helpers;
mod saved_search_store;
mod settings_shared;
mod startup_defaults_store;
mod startup_recents;
mod store;
mod types;
mod ui_settings_store;

pub use chat_name_store::SessionNameUpdate;
pub use chat_order_store::{ChatOrderStateMutationResult, FailedChatReorder};
pub use feature_settings_store::SettingsFeaturePatch;
pub use folder_store::FolderPatch;
pub use saved_search_store::SavedSearchPatch;
pub use settings_shared::sanitize_folder_filter;
pub use startup_recents::sorted_pinned_project_paths;
pub use store::{
    LocalSettingsStore, LocalSettingsStoreOptions, SettingsChange, SettingsStore,
    SettingsStoreOptions,
};
pub use types::{ChatFolder, FolderFilter, FolderFilterStatus, ProjectSettings, SavedChatSearch};

#[cfg(test)]
mod recorded_cases;
