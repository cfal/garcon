use std::{collections::HashMap, sync::OnceLock};

use garcon_js::path::native;

static TYPES: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();

pub(super) fn content_type(path: &str) -> &'static str {
    // mime-types asks Node's extname about `x.${path}`, including for dotfiles.
    let basename = native::basename(&format!("x.{path}"));
    let extension = basename
        .rfind('.')
        .filter(|index| *index > 0)
        .map(|index| basename[index + 1..].to_lowercase());
    extension
        .and_then(|extension| {
            TYPES
                .get_or_init(|| {
                    include_str!("media-types.tsv")
                        .lines()
                        .skip(1)
                        .filter_map(|line| line.split_once('\t'))
                        .collect()
                })
                .get(extension.as_str())
                .copied()
        })
        .unwrap_or("application/octet-stream")
}
