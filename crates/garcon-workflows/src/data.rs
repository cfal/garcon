use std::ffi::c_void;

use garcon_contract::workflows::{WorkflowData, WorkflowFieldType, WorkflowSchema};
use mlua::{Lua, Table, Value as LuaValue};
use serde_json::{Map, Number, Value};

use crate::identity::Domain;
use crate::keys::{EntriesError, sorted_entries};
use crate::sandbox::{ActionHandle, CheckpointHandle, RunHandle, WorkflowHandle};

pub(crate) const MAX_DATA_DEPTH: usize = 32;
pub(crate) const OBJECT_SHAPES: &str = "garcon.workflows.object_shapes";
const ENTRY_BYTES: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    Data,
    Result,
}

pub(crate) struct Converter<'a> {
    lua: &'a Lua,
    purpose: Purpose,
    domain: &'a Domain,
    remaining: usize,
    open: Vec<*const c_void>,
}

impl<'a> Converter<'a> {
    pub(crate) fn new(
        lua: &'a Lua,
        purpose: Purpose,
        domain: &'a Domain,
        max_bytes: usize,
    ) -> Self {
        Converter {
            lua,
            purpose,
            domain,
            remaining: max_bytes,
            open: Vec::new(),
        }
    }

    pub(crate) fn record(&mut self, value: &LuaValue) -> Result<WorkflowData, String> {
        match value {
            LuaValue::Nil => Ok(WorkflowData::new()),
            LuaValue::Table(table) => match self.value(value, 0)? {
                Value::Object(map) => Ok(map.into_iter().collect()),
                Value::Array(items) if items.is_empty() && table.raw_len() == 0 => {
                    Ok(WorkflowData::new())
                }
                _ => Err("expected a record with named fields".to_owned()),
            },
            _ => Err(format!(
                "expected a record with named fields, got {}",
                value.type_name()
            )),
        }
    }

    pub(crate) fn value(&mut self, value: &LuaValue, depth: usize) -> Result<Value, String> {
        self.charge(ENTRY_BYTES)?;
        match value {
            LuaValue::Boolean(flag) => Ok(Value::Bool(*flag)),
            LuaValue::Integer(number) => Ok(Value::from(*number)),
            LuaValue::Number(number) => Number::from_f64(*number)
                .map(Value::Number)
                .ok_or_else(|| "numbers must be finite".to_owned()),
            LuaValue::String(text) => {
                let bytes = text.as_bytes();
                self.charge(bytes.len())?;
                let text = std::str::from_utf8(&bytes)
                    .map_err(|_| "text must be valid UTF-8".to_owned())?;
                Ok(Value::String(text.to_owned()))
            }
            LuaValue::Table(table) => self.table(table, depth),
            LuaValue::UserData(data) => {
                if let Ok(checkpoint) = data.borrow::<CheckpointHandle>() {
                    if self.purpose == Purpose::Result {
                        let mut map = Map::new();
                        map.insert(
                            "$checkpoint".to_owned(),
                            Value::String(self.domain.operation_id(&checkpoint.0.operation)),
                        );
                        return Ok(Value::Object(map));
                    }
                    return Err("a checkpoint is not data; pass it to fork instead".to_owned());
                }
                if data.is::<ActionHandle>()
                    || data.is::<RunHandle>()
                    || data.is::<WorkflowHandle>()
                {
                    return Err("an action or workflow handle is not data".to_owned());
                }
                Err("userdata is not data".to_owned())
            }
            LuaValue::Nil => Err("nil cannot appear inside data".to_owned()),
            other => Err(format!("a {} is not data", other.type_name())),
        }
    }

    fn table(&mut self, table: &Table, depth: usize) -> Result<Value, String> {
        if depth >= MAX_DATA_DEPTH {
            return Err(format!(
                "data is nested deeper than {MAX_DATA_DEPTH} levels"
            ));
        }
        let identity = table.to_pointer();
        if self.open.contains(&identity) {
            return Err("data must not contain cycles".to_owned());
        }
        let entries = sorted_entries(table, self.remaining / ENTRY_BYTES + 1).map_err(
            |failure| match failure {
                EntriesError::TooMany => "data exceeds the size limit".to_owned(),
                EntriesError::Lua(failure) => failure.to_string(),
            },
        )?;
        self.charge(entries.len().saturating_mul(ENTRY_BYTES))?;
        let mut integers: Vec<(i64, LuaValue)> = Vec::new();
        let mut names: Vec<(String, LuaValue)> = Vec::new();
        for (key, item) in entries {
            match key {
                LuaValue::Integer(index) => integers.push((index, item)),
                LuaValue::String(name) => {
                    let bytes = name.as_bytes();
                    self.charge(bytes.len())?;
                    let name = std::str::from_utf8(&bytes)
                        .map_err(|_| "field names must be valid UTF-8".to_owned())?;
                    names.push((name.to_owned(), item));
                }
                other => {
                    return Err(format!(
                        "a {} key is not allowed in data",
                        other.type_name()
                    ));
                }
            }
        }
        if !integers.is_empty() && !names.is_empty() {
            return Err("a table cannot mix array items and named fields".to_owned());
        }
        let contiguous = integers
            .iter()
            .enumerate()
            .all(|(position, (index, _))| usize::try_from(*index).ok() == Some(position + 1));
        if !contiguous {
            return Err("arrays must use the keys 1..n without holes".to_owned());
        }
        self.open.push(identity);
        let converted = if !names.is_empty() || (integers.is_empty() && is_object(self.lua, table))
        {
            let mut map = Map::new();
            for (name, item) in &names {
                map.insert(name.clone(), self.value(item, depth + 1)?);
            }
            Value::Object(map)
        } else {
            let mut items = Vec::with_capacity(integers.len());
            for (_, item) in &integers {
                items.push(self.value(item, depth + 1)?);
            }
            Value::Array(items)
        };
        self.open.pop();
        Ok(converted)
    }

    fn charge(&mut self, bytes: usize) -> Result<(), String> {
        self.remaining = self
            .remaining
            .checked_sub(bytes)
            .ok_or_else(|| "data exceeds the size limit".to_owned())?;
        Ok(())
    }
}

fn is_object(lua: &Lua, table: &Table) -> bool {
    lua.named_registry_value::<Table>(OBJECT_SHAPES)
        .and_then(|shapes| shapes.raw_get::<bool>(table.clone()))
        .unwrap_or(false)
}

pub(crate) fn object_table(lua: &Lua, capacity: usize) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(0, capacity)?;
    let shapes: Table = lua.named_registry_value(OBJECT_SHAPES)?;
    shapes.raw_set(table.clone(), true)?;
    Ok(table)
}

pub(crate) fn to_lua(lua: &Lua, value: &Value) -> mlua::Result<LuaValue> {
    Ok(match value {
        Value::Null => {
            return Err(mlua::Error::runtime(
                "null is not supported in workflow data",
            ));
        }
        Value::Bool(flag) => LuaValue::Boolean(*flag),
        Value::Number(number) => match number.as_i64() {
            Some(integer) => LuaValue::Integer(integer),
            None => LuaValue::Number(number.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(text) => LuaValue::String(lua.create_string(text)?),
        Value::Array(items) => {
            let table = lua.create_table_with_capacity(items.len(), 0)?;
            for (position, item) in items.iter().enumerate() {
                table.raw_set(position + 1, to_lua(lua, item)?)?;
            }
            LuaValue::Table(table)
        }
        Value::Object(map) => {
            let table = object_table(lua, map.len())?;
            for (name, item) in map {
                table.raw_set(name.as_str(), to_lua(lua, item)?)?;
            }
            LuaValue::Table(table)
        }
    })
}

pub(crate) fn record_to_lua(lua: &Lua, record: &WorkflowData) -> mlua::Result<Table> {
    let table = object_table(lua, record.len())?;
    for (name, item) in record {
        table.raw_set(name.as_str(), to_lua(lua, item)?)?;
    }
    Ok(table)
}

pub(crate) fn check_record(
    schema: &WorkflowSchema,
    record: &WorkflowData,
    subject: &str,
) -> Result<(), String> {
    for (name, kind) in schema {
        let Some(value) = record.get(name) else {
            return Err(format!("{subject} is missing field {name:?}"));
        };
        let matches = match kind {
            WorkflowFieldType::Text => value.is_string(),
            WorkflowFieldType::Number => value.is_number(),
            WorkflowFieldType::Boolean => value.is_boolean(),
            WorkflowFieldType::Json => true,
        };
        if !matches {
            return Err(format!(
                "{subject} field {name:?} must be {}",
                field_type_name(*kind)
            ));
        }
        if contains_null(value, 0) {
            return Err(format!(
                "{subject} field {name:?} contains null, which workflow data does not support"
            ));
        }
    }
    if let Some(extra) = record.keys().find(|name| !schema.contains_key(*name)) {
        return Err(format!("{subject} has an undeclared field {extra:?}"));
    }
    Ok(())
}

fn contains_null(value: &Value, depth: usize) -> bool {
    match value {
        Value::Null => true,
        Value::Array(items) => {
            depth >= MAX_DATA_DEPTH || items.iter().any(|item| contains_null(item, depth + 1))
        }
        Value::Object(map) => {
            depth >= MAX_DATA_DEPTH || map.values().any(|item| contains_null(item, depth + 1))
        }
        _ => false,
    }
}

pub(crate) fn field_type_name(kind: WorkflowFieldType) -> &'static str {
    match kind {
        WorkflowFieldType::Text => "text",
        WorkflowFieldType::Number => "number",
        WorkflowFieldType::Boolean => "boolean",
        WorkflowFieldType::Json => "json",
    }
}

pub(crate) fn record_value(record: &WorkflowData) -> Value {
    Value::Object(
        record
            .iter()
            .map(|(name, item)| (name.clone(), item.clone()))
            .collect(),
    )
}
