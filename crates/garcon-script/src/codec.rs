use std::ffi::c_void;

use mlua::{AnyUserData, Lua, Table, Value as LuaValue};
use serde_json::{Map, Number, Value};

use crate::keys::{EntriesError, sorted_entries};

pub(crate) fn init_object_shapes(lua: &Lua, shapes: Table) -> mlua::Result<()> {
    lua.set_named_registry_value(OBJECT_SHAPES, shapes)
}

const OBJECT_SHAPES: &str = "garcon.script.object_shapes";
const ENTRY_BYTES: usize = 8;

type UserDataCodec<'a> = dyn Fn(&AnyUserData) -> Result<Value, String> + 'a;

pub struct Converter<'a> {
    lua: &'a Lua,
    userdata: Option<&'a UserDataCodec<'a>>,
    max_depth: usize,
    remaining: usize,
    open: Vec<*const c_void>,
}

impl<'a> Converter<'a> {
    pub fn new(lua: &'a Lua, max_depth: usize, max_bytes: usize) -> Self {
        Converter {
            lua,
            userdata: None,
            max_depth,
            remaining: max_bytes,
            open: Vec::new(),
        }
    }

    pub fn with_userdata(mut self, userdata: &'a UserDataCodec<'a>) -> Self {
        self.userdata = Some(userdata);
        self
    }

    pub fn value(&mut self, value: &LuaValue, depth: usize) -> Result<Value, String> {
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
            LuaValue::UserData(data) => match self.userdata {
                Some(convert) => convert(data),
                None => Err("userdata is not data".to_owned()),
            },
            LuaValue::Nil => Err("nil cannot appear inside data".to_owned()),
            other => Err(format!("a {} is not data", other.type_name())),
        }
    }

    fn table(&mut self, table: &Table, depth: usize) -> Result<Value, String> {
        if depth >= self.max_depth {
            return Err(format!(
                "data is nested deeper than {} levels",
                self.max_depth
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

pub fn object_table(lua: &Lua, capacity: usize) -> mlua::Result<Table> {
    let table = lua.create_table_with_capacity(0, capacity)?;
    let shapes: Table = lua.named_registry_value(OBJECT_SHAPES)?;
    shapes.raw_set(table.clone(), true)?;
    Ok(table)
}

pub fn to_lua(lua: &Lua, value: &Value, null_error: &str) -> mlua::Result<LuaValue> {
    Ok(match value {
        Value::Null => {
            return Err(mlua::Error::runtime(null_error));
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
                table.raw_set(position + 1, to_lua(lua, item, null_error)?)?;
            }
            LuaValue::Table(table)
        }
        Value::Object(map) => {
            let table = object_table(lua, map.len())?;
            for (name, item) in map {
                table.raw_set(name.as_str(), to_lua(lua, item, null_error)?)?;
            }
            LuaValue::Table(table)
        }
    })
}
