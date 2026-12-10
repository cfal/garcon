use crate::args::parse_options::{OptionSpec, OptionType};

pub const SHARED_PARSE_OPTIONS: &[OptionSpec] = &[
    OptionSpec::new("label", OptionType::Multiple),
    OptionSpec::new("ready", OptionType::Boolean),
    OptionSpec::new("title", OptionType::String),
    OptionSpec::new("cwd", OptionType::String),
];
