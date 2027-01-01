use std::path::Path;
use std::rc::Rc;

use garcon_base::log::{Logger, create_logger};
use garcon_js::Clock;

use super::{Result, bundled, store::PreambleStore};

pub async fn initialize_preamble_store(
    workspace_dir: impl AsRef<Path>,
    clock: &dyn Clock,
) -> Result<Rc<PreambleStore>> {
    let store = PreambleStore::open(workspace_dir).await?;
    let snapshot = store.snapshot();
    for preamble in snapshot.preambles {
        if let Some(error) = preamble.definition.script_error() {
            create_logger("preambles").warn(&format!(
                "The script of preamble \"{}\" is unavailable. {error}",
                preamble.definition.title
            ));
        }
    }
    if snapshot.read_only_reason.is_some() {
        return Ok(store);
    }
    let bundles = bundled::definitions();
    let now = clock.now_ms();
    let deferred = match store.install_bundled(bundles, now).await {
        Ok(result) => result,
        Err(error) => {
            create_logger("preambles")
                .warn(&format!("Could not install bundled preambles: {error}"));
            return Ok(store);
        }
    };
    if deferred > 0 {
        create_logger("preambles").warn(&format!(
            "{deferred} bundled preamble(s) could not be installed in the current catalog"
        ));
    }
    Ok(store)
}
