use garcon_base::reference_retention::RetainReferences;
use std::path::Path;
use std::rc::Rc;

use garcon_base::log::{Logger, create_logger};
use garcon_js::Clock;

use super::{Result, bundled, store::PreambleStore};

pub async fn initialize_preamble_store(
    workspace_dir: impl AsRef<Path>,
    clock: &dyn Clock,
    retain: Option<RetainReferences>,
) -> Result<Rc<PreambleStore>> {
    let store = PreambleStore::open(workspace_dir).await?;
    for preamble in store.snapshot().preambles {
        if let Some(error) = preamble.definition.script_error() {
            create_logger("preambles").warn(&format!(
                "The script of preamble \"{}\" is unavailable. {error}",
                preamble.definition.title
            ));
        }
    }
    if store.read_only_reason().is_some() {
        return Ok(store);
    }
    let bundles = match bundled::definitions() {
        Ok(bundles) => bundles,
        Err(error) => {
            create_logger("preambles").warn(&error.to_string());
            return Ok(store);
        }
    };
    let now = clock.now_ms();
    let installation = match store.install_bundled(&bundles, now, retain).await {
        Ok(result) => result,
        Err(error) => {
            create_logger("preambles")
                .warn(&format!("Could not install bundled preambles: {error}"));
            return Ok(store);
        }
    };
    if installation.deferred > 0 {
        create_logger("preambles").warn(&format!(
            "{} bundled preamble(s) could not be installed in the current catalog",
            installation.deferred
        ));
    }
    Ok(store)
}
