use garcon_contract::workflows::{WORKFLOW_DATA_MAX_DEPTH, WorkflowData};
use garcon_script::codec::{self, object_table};
use mlua::{AnyUserData, Lua, Table, Value as LuaValue};
use serde_json::{Map, Value};

use crate::identity::Domain;
use crate::sandbox::{ActionHandle, CheckpointHandle, RunHandle, WorkflowHandle};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Purpose {
    Data,
    Result,
}

pub(crate) struct Converter<'a> {
    lua: &'a Lua,
    purpose: Purpose,
    domain: &'a Domain,
    max_bytes: usize,
}

impl<'a> Converter<'a> {
    pub(crate) fn new(
        lua: &'a Lua,
        purpose: Purpose,
        domain: &'a Domain,
        max_bytes: usize,
    ) -> Self {
        Self {
            lua,
            purpose,
            domain,
            max_bytes,
        }
    }

    pub(crate) fn record(&self, value: &LuaValue) -> Result<WorkflowData, String> {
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

    pub(crate) fn value(&self, value: &LuaValue, depth: usize) -> Result<Value, String> {
        let userdata = |data: &AnyUserData| {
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
            if data.is::<ActionHandle>() || data.is::<RunHandle>() || data.is::<WorkflowHandle>() {
                return Err("an action or workflow handle is not data".to_owned());
            }
            Err("userdata is not data".to_owned())
        };
        codec::Converter::new(self.lua, WORKFLOW_DATA_MAX_DEPTH, self.max_bytes)
            .with_userdata(&userdata)
            .value(value, depth)
    }
}

pub(crate) fn to_lua(lua: &Lua, value: &Value) -> mlua::Result<LuaValue> {
    codec::to_lua(lua, value, "null is not supported in workflow data")
}

pub(crate) fn record_to_lua(lua: &Lua, record: &WorkflowData) -> mlua::Result<Table> {
    let table = object_table(lua, record.len())?;
    for (name, item) in record {
        table.raw_set(name.as_str(), to_lua(lua, item)?)?;
    }
    Ok(table)
}

pub(crate) fn record_value(record: &WorkflowData) -> Value {
    Value::Object(
        record
            .iter()
            .map(|(name, item)| (name.clone(), item.clone()))
            .collect(),
    )
}
