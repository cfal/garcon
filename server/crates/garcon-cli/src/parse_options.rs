use indexmap::IndexMap;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionType {
    String,
    Multiple,
    Boolean,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OptionSpec {
    pub name: &'static str,
    pub kind: OptionType,
    pub short: Option<char>,
}

impl OptionSpec {
    pub const fn new(name: &'static str, kind: OptionType) -> Self {
        Self {
            name,
            kind,
            short: None,
        }
    }

    pub const fn with_short(mut self, short: char) -> Self {
        self.short = Some(short);
        self
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum OptionValue<'a> {
    Text(&'a str),
    Multiple(Vec<&'a str>),
    Bool(bool),
}

#[derive(Clone, Debug, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum OptionToken<'a> {
    Option {
        name: &'static str,
        raw_name: String,
        index: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        value: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        inline_value: Option<bool>,
    },
    OptionTerminator {
        index: usize,
    },
    Positional {
        index: usize,
        value: &'a str,
    },
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ParsedOptions<'a> {
    pub values: IndexMap<&'static str, OptionValue<'a>>,
    pub positionals: Vec<&'a str>,
    pub tokens: Vec<OptionToken<'a>>,
}

impl<'a> ParsedOptions<'a> {
    pub fn text(&self, option: &str) -> Option<&'a str> {
        match self.values.get(option) {
            Some(OptionValue::Text(value)) => Some(value),
            _ => None,
        }
    }

    pub fn flag(&self, option: &str) -> bool {
        matches!(self.values.get(option), Some(OptionValue::Bool(true)))
    }

    pub fn repeated(&self, option: &str) -> &[&'a str] {
        match self.values.get(option) {
            Some(OptionValue::Multiple(items)) => items,
            _ => &[],
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ParseOptionError(String);

fn unknown_option(raw: &str) -> ParseOptionError {
    ParseOptionError(format!(
        "Unknown option '{raw}'. To specify a positional argument starting with a '-', place it at the end of the command after '--', as in '-- \"{raw}\""
    ))
}

fn add_option<'a>(
    spec: OptionSpec,
    raw_name: String,
    index: usize,
    inline: Option<&'a str>,
    args: &[&'a str],
    next: &mut usize,
    result: &mut ParsedOptions<'a>,
) -> Result<(), ParseOptionError> {
    let value = match (spec.kind, inline) {
        (OptionType::Boolean, Some(_)) => {
            return Err(ParseOptionError(format!(
                "Option '{raw_name}' does not take an argument"
            )));
        }
        (OptionType::Boolean, None) => None,
        (_, Some(value)) => Some(value),
        (_, None) => {
            let value = args.get(*next).copied().ok_or_else(|| {
                let display = spec.short.map_or_else(
                    || format!("--{}", spec.name),
                    |short| format!("-{short}, --{}", spec.name),
                );
                ParseOptionError(format!("Option '{display} <value>' argument missing"))
            })?;
            if value != "-" && value.starts_with('-') {
                let mut example = format!("'--{}=-XYZ'", spec.name);
                if !raw_name.starts_with("--") {
                    example.push_str(&format!(" or '{raw_name}-XYZ'"));
                }
                return Err(ParseOptionError(format!(
                    "Option '{raw_name}' argument is ambiguous.\nDid you forget to specify the option argument for '{raw_name}'?\nTo specify an option argument starting with a dash use {example}."
                )));
            }
            *next += 1;
            Some(value)
        }
    };
    match value {
        Some(value) if spec.kind == OptionType::Multiple => {
            let entry = result
                .values
                .entry(spec.name)
                .or_insert_with(|| OptionValue::Multiple(Vec::new()));
            if let OptionValue::Multiple(list) = entry {
                list.push(value);
            }
        }
        Some(value) => {
            result.values.insert(spec.name, OptionValue::Text(value));
        }
        None => {
            result.values.insert(spec.name, OptionValue::Bool(true));
        }
    }
    result.tokens.push(OptionToken::Option {
        name: spec.name,
        raw_name,
        index,
        value,
        inline_value: value.map(|_| inline.is_some()),
    });
    Ok(())
}

pub fn parse_options<'a>(
    args: &[&'a str],
    specs: &[OptionSpec],
) -> Result<ParsedOptions<'a>, ParseOptionError> {
    let mut result = ParsedOptions::default();
    let mut next = 0;
    let mut terminated = false;
    while let Some(&argument) = args.get(next) {
        let index = next;
        next += 1;
        if terminated || !argument.starts_with('-') || argument == "-" {
            result.positionals.push(argument);
            result.tokens.push(OptionToken::Positional {
                index,
                value: argument,
            });
        } else if argument == "--" {
            terminated = true;
            result.tokens.push(OptionToken::OptionTerminator { index });
        } else if let Some(long) = argument.strip_prefix("--") {
            let (name, inline) = long
                .split_once('=')
                .filter(|(name, _)| !name.is_empty())
                .map_or((long, None), |(name, value)| (name, Some(value)));
            let raw = format!("--{name}");
            let spec = specs
                .iter()
                .find(|spec| spec.name == name)
                .ok_or_else(|| unknown_option(&raw))?;
            add_option(*spec, raw, index, inline, args, &mut next, &mut result)?;
        } else {
            let short = &argument[1..];
            let grouped = short.encode_utf16().count() > 1;
            for (offset, short_name) in short.char_indices() {
                let raw = format!("-{short_name}");
                let spec = specs
                    .iter()
                    .find(|spec| spec.short == Some(short_name))
                    .ok_or_else(|| {
                        let unit =
                            char::from_u32(u32::from(short_name.encode_utf16(&mut [0; 2])[0]))
                                .unwrap_or(char::REPLACEMENT_CHARACTER);
                        if grouped {
                            unknown_option(&unit.to_string())
                        } else {
                            unknown_option(&raw)
                        }
                    })?;
                let rest = &short[offset + short_name.len_utf8()..];
                let inline = (spec.kind != OptionType::Boolean && !rest.is_empty()).then_some(rest);
                add_option(*spec, raw, index, inline, args, &mut next, &mut result)?;
                if spec.kind != OptionType::Boolean {
                    break;
                }
            }
        }
    }
    Ok(result)
}
