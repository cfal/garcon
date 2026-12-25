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
                "The script of preamble \"{}\" does not work with this version of Garcon and stays off until it is edited: {error}",
                preamble.definition.title
            ));
        }
    }
    let installation = store
        .install_bundled(&bundled::definitions()?, clock.now_ms(), retain)
        .await?;
    if installation.deferred > 0 {
        create_logger("preambles").warn(&format!(
            "{} bundled preamble(s) could not be installed because the catalog is full",
            installation.deferred
        ));
    }
    Ok(store)
}
