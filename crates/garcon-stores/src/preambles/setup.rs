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
    let installation = store
        .install_bundled(&bundled::definitions()?, clock.now_ms(), retain)
        .await?;
    if installation.deferred > 0 {
        create_logger("preambles").warn(&format!(
            "{} bundled preamble(s) could not be installed because the catalog reached a limit",
            installation.deferred
        ));
    }
    Ok(store)
}

pub async fn install_opt_in_script_preamble(
    store: &Rc<PreambleStore>,
    clock: &dyn Clock,
    confirmed_script_opt_in: bool,
    retain: Option<RetainReferences>,
) -> Result<()> {
    if !confirmed_script_opt_in {
        return Ok(());
    }
    let installation = store
        .install_bundled(&[bundled::script_definition()], clock.now_ms(), retain)
        .await?;
    if installation.deferred != 0 {
        create_logger("preambles").warn(
            "Script opt-in preamble could not be installed because the catalog reached a limit",
        );
    }
    Ok(())
}
