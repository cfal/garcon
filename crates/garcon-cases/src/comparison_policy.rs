use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Deserializer, de};
use serde_json::{Map, Value};

use crate::compare::has_orderable_subtree;
use crate::manifest::RecordedCase;
use crate::markers;

#[derive(Default)]
pub(crate) struct Relaxation {
    pub unordered: HashSet<String>,
    pub error_name: bool,
    pub error_message: bool,
}

#[derive(Default)]
pub(crate) struct ComparisonPolicy {
    relaxations: HashMap<String, Relaxation>,
    pub legacy_returned_errors: HashSet<String>,
    pub legacy_encoded_rejections: HashSet<String>,
}

impl ComparisonPolicy {
    #[expect(
        clippy::disallowed_methods,
        reason = "comparison metadata contains function names, not JavaScript values"
    )]
    pub(crate) fn read(directory: &Path, cases: &[RecordedCase]) -> Result<Self, String> {
        let path = directory.join("comparison.json");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        let parse = || {
            let UniquePolicyValue(value) =
                serde_json::from_str(&text).map_err(|error| error.to_string())?;
            Self::parse(&value, cases)
        };
        parse().map_err(|error| format!("{}: {error}", path.display()))
    }

    fn parse(value: &Value, cases: &[RecordedCase]) -> Result<Self, String> {
        let fields = value.as_object().ok_or("expected a comparison object")?;
        let mut policy = Self::default();
        for (field, selectors) in fields {
            match field.as_str() {
                "relax" => {
                    let reasons = selectors
                        .as_object()
                        .filter(|map| !map.is_empty())
                        .ok_or("relax needs a nonempty function map")?;
                    for (function, fields) in reasons {
                        policy
                            .relaxations
                            .insert(function.clone(), relaxation(function, fields, cases)?);
                    }
                }
                "legacyReturnedErrors" | "legacyEncodedRejections" => {
                    let returned = field == "legacyReturnedErrors";
                    let names = strings(selectors, field)?;
                    for function in &names {
                        if !cases.iter().any(|case| {
                            case.function == *function
                                && markers::kind(&case.result) == Some("error")
                        }) {
                            return Err(format!("{field}: no applicable result for {function}"));
                        }
                    }
                    if returned {
                        policy.legacy_returned_errors = names;
                    } else {
                        policy.legacy_encoded_rejections = names;
                    }
                }
                _ => return Err(format!("unknown comparison field: {field}")),
            }
        }
        if !policy
            .legacy_returned_errors
            .is_disjoint(&policy.legacy_encoded_rejections)
        {
            return Err(
                "legacy Error returns and encoded rejections must select different functions"
                    .into(),
            );
        }
        for (function, rule) in &policy.relaxations {
            if (rule.error_name || rule.error_message)
                && !cases.iter().any(|case| {
                    case.function == *function
                        && (markers::kind(&case.result) == Some("rejection")
                            || (markers::kind(&case.result) == Some("error")
                                && !policy.legacy_returned_errors.contains(function)))
                })
            {
                return Err(format!("relax: no rejection for {function}"));
            }
        }
        Ok(policy)
    }

    pub(crate) fn relaxation(&self, function: &str) -> Option<&Relaxation> {
        self.relaxations.get(function)
    }
}

// A Value normally discards duplicates before policy validation sees them.
struct UniquePolicyValue(Value);

impl<'de> Deserialize<'de> for UniquePolicyValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PolicyValueVisitor;

        impl<'de> de::Visitor<'de> for PolicyValueVisitor {
            type Value = UniquePolicyValue;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a policy object, array, string or boolean")
            }

            fn visit_map<M: de::MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let mut fields = Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if fields.contains_key(&key) {
                        return Err(de::Error::custom(format_args!(
                            "duplicate policy key {key}"
                        )));
                    }
                    fields.insert(key, map.next_value::<UniquePolicyValue>()?.0);
                }
                Ok(UniquePolicyValue(Value::Object(fields)))
            }

            fn visit_seq<S: de::SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
                let mut items = Vec::new();
                while let Some(UniquePolicyValue(value)) = seq.next_element()? {
                    items.push(value);
                }
                Ok(UniquePolicyValue(Value::Array(items)))
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(UniquePolicyValue(Value::String(value.to_owned())))
            }

            fn visit_bool<E: de::Error>(self, value: bool) -> Result<Self::Value, E> {
                Ok(UniquePolicyValue(Value::Bool(value)))
            }
        }

        deserializer.deserialize_any(PolicyValueVisitor)
    }
}

fn strings(value: &Value, field: &str) -> Result<HashSet<String>, String> {
    let list = value
        .as_array()
        .filter(|list| !list.is_empty())
        .ok_or_else(|| format!("{field} needs a nonempty list"))?;
    let mut names = HashSet::new();
    for value in list {
        let name = value
            .as_str()
            .filter(|name| !name.trim().is_empty() && *name != "*")
            .ok_or_else(|| format!("{field} needs an explicit, nonempty name"))?;
        if !names.insert(name.to_owned()) {
            return Err(format!("{field}: duplicate {name}"));
        }
    }
    Ok(names)
}

fn relaxation(function: &str, value: &Value, cases: &[RecordedCase]) -> Result<Relaxation, String> {
    if function.trim().is_empty() || function == "*" {
        return Err("relax needs an explicit function name".into());
    }
    let fields = value
        .as_object()
        .ok_or_else(|| format!("relax: expected an object for {function}"))?;
    let mut rule = Relaxation::default();
    if !fields
        .get("reason")
        .and_then(Value::as_str)
        .is_some_and(|reason| !reason.trim().is_empty())
    {
        return Err(format!("relax: missing reason for {function}"));
    }
    for (field, value) in fields {
        match (field.as_str(), value) {
            ("reason", _) => {}
            ("unordered", value) => {
                rule.unordered = strings(value, field)?;
                for path in &rule.unordered {
                    if !cases.iter().any(|case| {
                        case.function == function && has_orderable_subtree(&case.result, path)
                    }) {
                        return Err(format!(
                            "relax: no orderable result for {function} at {path}"
                        ));
                    }
                }
            }
            ("errorName", Value::Bool(true)) => rule.error_name = true,
            ("errorMessage", Value::Bool(true)) => rule.error_message = true,
            _ => return Err(format!("relax: invalid {field} for {function}")),
        }
    }
    if rule.unordered.is_empty() && !rule.error_name && !rule.error_message {
        return Err(format!("relax: no relaxation for {function}"));
    }
    Ok(rule)
}
