use std::cell::Cell;
use std::rc::Rc;

use mlua::chunk::ChunkMode;
use mlua::{AnyUserData, Function, Lua, LuaOptions, MultiValue, StdLib, Table, Value as LuaValue};

use crate::budget::Budget;
use crate::codec::init_object_shapes;
use crate::keys::{EntriesError, is_orderable, sorted_entries};

const PRELUDE_NAME: &str = "=[garcon prelude]";
const MAX_PAIRS_KEYS: usize = 100_000;

type Locate = Rc<dyn Fn(&Lua, &str) -> mlua::Error>;

pub fn new_lua() -> mlua::Result<Lua> {
    Lua::new_with(
        StdLib::COROUTINE | StdLib::TABLE | StdLib::STRING | StdLib::UTF8 | StdLib::MATH,
        LuaOptions::new(),
    )
}

pub fn prelude_functions(
    lua: &Lua,
    budget: &Rc<Budget>,
    locate: Locate,
    describe_userdata: impl Fn(&AnyUserData) -> String + 'static,
) -> mlua::Result<Table> {
    let globals = lua.globals();
    let original_tostring: Function = globals.get("tostring")?;
    let string_library: Table = globals.get("string")?;
    let original_format: Function = string_library.get("format")?;
    let functions = lua.create_table()?;
    let budget_for_errors = Rc::clone(budget);
    functions.set(
        "terminated",
        lua.create_function(move |_, error: LuaValue| Ok(budget_for_errors.catches(&error)))?,
    )?;
    functions.set(
        "describe",
        lua.create_function(|_, error: LuaValue| Ok(describe(&error)))?,
    )?;
    functions.set(
        "host_error",
        lua.create_function(|lua, error: LuaValue| match error {
            LuaValue::Error(failure) => Ok(LuaValue::String(
                lua.create_string(error_message(&failure))?,
            )),
            other => Ok(other),
        })?,
    )?;
    functions.set("pairs", pairs_function(lua, budget, Rc::clone(&locate))?)?;
    functions.set(
        "tostring",
        tostring_function(lua, original_tostring, describe_userdata)?,
    )?;
    functions.set(
        "format",
        format_function(lua, budget, Rc::clone(&locate), original_format)?,
    )?;
    functions.set("find", find_function(lua, budget, locate)?)?;
    Ok(functions)
}

pub fn load_prelude(lua: &Lua, functions: Table, profile_source: &str) -> mlua::Result<Table> {
    let prelude: Table = lua
        .load(format!("{PRELUDE}{profile_source}"))
        .set_name(PRELUDE_NAME)
        .set_mode(ChunkMode::Text)
        .call(functions)?;
    init_object_shapes(lua, prelude.get("object_shapes")?)?;
    Ok(prelude)
}

pub fn root_error(error: &mlua::Error) -> &mlua::Error {
    match error {
        mlua::Error::CallbackError { cause, .. } => root_error(cause),
        mlua::Error::WithContext { cause, .. } => root_error(cause),
        other => other,
    }
}

pub fn error_message(error: &mlua::Error) -> String {
    let message = match root_error(error) {
        mlua::Error::RuntimeError(message) | mlua::Error::MemoryError(message) => message.clone(),
        mlua::Error::SyntaxError { message, .. } => message.clone(),
        other => other.to_string(),
    };
    match message.split_once("\nstack traceback:") {
        Some((head, _)) => head.to_owned(),
        None => message,
    }
}

fn describe(value: &LuaValue) -> String {
    match value {
        LuaValue::String(text) => text.to_string_lossy(),
        LuaValue::Error(error) => error_message(error),
        LuaValue::Nil => "nil".to_owned(),
        LuaValue::Boolean(flag) => flag.to_string(),
        LuaValue::Integer(number) => number.to_string(),
        LuaValue::Number(number) => number.to_string(),
        other => format!("(error object is a {} value)", other.type_name()),
    }
}

fn pairs_function(lua: &Lua, budget: &Rc<Budget>, locate: Locate) -> mlua::Result<Function> {
    let budget = Rc::clone(budget);
    lua.create_function(move |lua, value: LuaValue| {
        let LuaValue::Table(table) = value else {
            return Err(locate(
                lua,
                format!(
                    "bad argument #1 to 'pairs' (table expected, got {})",
                    value.type_name()
                )
                .as_str(),
            ));
        };
        let entries = sorted_entries(&table, MAX_PAIRS_KEYS).map_err(|failure| match failure {
            EntriesError::TooMany => locate(
                lua,
                &format!("pairs supports tables with at most {MAX_PAIRS_KEYS} keys"),
            ),
            EntriesError::Lua(failure) => failure,
        })?;
        if let Some((key, _)) = entries.iter().find(|(key, _)| !is_orderable(key)) {
            return Err(locate(
                lua,
                format!(
                    "pairs cannot order a key of type {}; use string or number keys",
                    key.type_name()
                )
                .as_str(),
            ));
        }
        let count = entries.len() as u64;
        budget.tick(lua, count.saturating_mul(u64::from(count.max(2).ilog2())))?;
        let keys: Vec<LuaValue> = entries.into_iter().map(|(key, _)| key).collect();
        let position = Cell::new(0usize);
        let iterator = lua.create_function(move |_, (table, _): (Table, LuaValue)| {
            while let Some(key) = keys.get(position.get()) {
                position.set(position.get() + 1);
                let item: LuaValue = table.raw_get(key.clone())?;
                if !item.is_nil() {
                    return Ok((key.clone(), item));
                }
            }
            Ok((LuaValue::Nil, LuaValue::Nil))
        })?;
        Ok((iterator, table, LuaValue::Nil))
    })
}

fn tostring_function(
    lua: &Lua,
    original: Function,
    describe_userdata: impl Fn(&AnyUserData) -> String + 'static,
) -> mlua::Result<Function> {
    lua.create_function(move |lua, value: LuaValue| {
        let text = match &value {
            LuaValue::Nil
            | LuaValue::Boolean(_)
            | LuaValue::Integer(_)
            | LuaValue::Number(_)
            | LuaValue::String(_) => return original.call::<LuaValue>(value),
            LuaValue::UserData(data) => describe_userdata(data),
            LuaValue::Error(error) => error_message(error),
            other => other.type_name().to_owned(),
        };
        Ok(LuaValue::String(lua.create_string(text)?))
    })
}

fn format_function(
    lua: &Lua,
    budget: &Rc<Budget>,
    locate: Locate,
    original: Function,
) -> mlua::Result<Function> {
    let budget = Rc::clone(budget);
    lua.create_function(move |lua, arguments: MultiValue| {
        if let Some(LuaValue::String(pattern)) = arguments.front() {
            let pattern = pattern.as_bytes().to_vec();
            budget.tick(lua, pattern.len() as u64)?;
            let mut index = 0;
            let mut argument = 1;
            while index < pattern.len() {
                if pattern[index] != b'%' {
                    index += 1;
                    continue;
                }
                index += 1;
                if pattern.get(index) == Some(&b'%') {
                    index += 1;
                    continue;
                }
                while pattern
                    .get(index)
                    .is_some_and(|byte| b"-+ #0123456789.".contains(byte))
                {
                    index += 1;
                }
                let Some(&conversion) = pattern.get(index) else {
                    break;
                };
                index += 1;
                if conversion == b'p' {
                    return Err(locate(lua, "string.format does not support %p"));
                }
                if matches!(conversion, b's' | b'q')
                    && let Some(value) = arguments.get(argument)
                    && !matches!(
                        value,
                        LuaValue::Nil
                            | LuaValue::Boolean(_)
                            | LuaValue::Integer(_)
                            | LuaValue::Number(_)
                            | LuaValue::String(_)
                    )
                {
                    return Err(locate(
                        lua,
                        &format!("string.format cannot print a {} value", value.type_name()),
                    ));
                }
                argument += 1;
            }
        }
        let formatted: LuaValue = original.call(arguments)?;
        if let LuaValue::String(text) = &formatted {
            budget.tick(lua, text.as_bytes().len() as u64)?;
        }
        Ok(formatted)
    })
}

fn find_function(lua: &Lua, budget: &Rc<Budget>, locate: Locate) -> mlua::Result<Function> {
    let budget = Rc::clone(budget);
    lua.create_function(
        move |lua,
              (text, needle, init, plain): (
            mlua::LuaString,
            mlua::LuaString,
            Option<i64>,
            LuaValue,
        )| {
            if !matches!(plain, LuaValue::Boolean(true)) {
                return Err(locate(
                    lua,
                    "string.find supports only plain search; pass true as the fourth argument",
                ));
            }
            let haystack = text.as_bytes();
            let needle = needle.as_bytes();
            budget.tick(lua, (haystack.len() + needle.len()) as u64)?;
            let length = i64::try_from(haystack.len()).unwrap_or(i64::MAX);
            let start = match init.unwrap_or(1) {
                position if position > 0 => position,
                0 => 1,
                position if position < -length => 1,
                position => length + position + 1,
            };
            if start > length + 1 {
                return Ok((LuaValue::Nil, LuaValue::Nil));
            }
            let offset = usize::try_from(start - 1).unwrap_or(usize::MAX);
            let Some(found) = haystack
                .get(offset..)
                .and_then(|rest| memchr::memmem::find(rest, &needle))
            else {
                return Ok((LuaValue::Nil, LuaValue::Nil));
            };
            let first = i64::try_from(offset + found + 1).unwrap_or(i64::MAX);
            let last = first + i64::try_from(needle.len()).unwrap_or(i64::MAX) - 1;
            Ok((LuaValue::Integer(first), LuaValue::Integer(last)))
        },
    )
}

const PRELUDE: &str = r##"
local host = ...
local yield = coroutine.yield
local raw_pcall, raw_xpcall, raw_error, raw_select = pcall, xpcall, error, select
local raw_type, math_type, math_min = type, math.type, math.min
local terminated, describe = host.terminated, host.describe
local host_error = host.host_error

local function settle(ok, ...)
  if ok then return ok, ... end
  local err = ...
  if terminated(err) then raw_error(err, 0) end
  return false, host_error(err)
end

local function safe_pcall(f, ...)
  return settle(raw_pcall(f, ...))
end

local function safe_xpcall(f, handler, ...)
  return settle(raw_xpcall(f, function(e)
    if terminated(e) then return e end
    return handler(host_error(e))
  end, ...))
end

local function finish(ok, ...)
  if ok then return ... end
  local err = ...
  if terminated(err) then raw_error(err, 0) end
  raw_error(describe(err), 0)
end

local function run_branch(f, ...)
  return finish(raw_pcall(f, ...))
end

local function safe_insert(t, ...)
  local count = raw_select("#", ...)
  local size = #t
  if count == 1 then
    t[size + 1] = ...
    return
  end
  if count ~= 2 then raw_error("wrong number of arguments to 'insert'", 2) end
  local position, value = ...
  if math_type(position) ~= "integer" then
    raw_error("bad argument #2 to 'insert' (number has no integer representation)", 2)
  end
  if position < 1 or position > size + 1 then
    raw_error("bad argument #2 to 'insert' (position out of bounds)", 2)
  end
  for index = size, position, -1 do t[index + 1] = t[index] end
  t[position] = value
end

local function safe_remove(t, position)
  local size = #t
  if position == nil then position = size end
  if math_type(position) ~= "integer" then
    raw_error("bad argument #2 to 'remove' (number has no integer representation)", 2)
  end
  if position ~= size and (position < 1 or position > size + 1) then
    raw_error("bad argument #2 to 'remove' (position out of bounds)", 2)
  end
  local value = t[position]
  while position < size do
    t[position] = t[position + 1]
    position = position + 1
  end
  t[position] = nil
  return value
end

local function less_than(a, b) return a < b end

local function safe_sort(t, lt)
  if lt == nil then lt = less_than end
  if raw_type(lt) ~= "function" then
    raw_error("bad argument #2 to 'sort' (function expected)", 2)
  end
  local size = #t
  local source, target = {}, {}
  for index = 1, size do source[index] = t[index] end
  local width = 1
  while width < size do
    local low = 1
    while low <= size do
      local middle = math_min(low + width, size + 1)
      local high = math_min(low + 2 * width, size + 1)
      local left, right, out = low, middle, low
      while left < middle and right < high do
        if lt(source[right], source[left]) then
          target[out] = source[right]
          right = right + 1
        else
          target[out] = source[left]
          left = left + 1
        end
        out = out + 1
      end
      while left < middle do
        target[out] = source[left]
        left = left + 1
        out = out + 1
      end
      while right < high do
        target[out] = source[right]
        right = right + 1
        out = out + 1
      end
      low = low + 2 * width
    end
    source, target = target, source
    width = width * 2
  end
  for index = 1, size do t[index] = source[index] end
end

local function copy(library, names)
  local out = {}
  for index = 1, #names do out[names[index]] = library[names[index]] end
  return out
end

local safe_string = copy(string, { "byte", "char", "len", "lower", "reverse", "sub", "upper" })
safe_string.format = host.format
safe_string.find = host.find
getmetatable("").__index = safe_string

local env = {
  assert = assert,
  error = error,
  ipairs = ipairs,
  pairs = host.pairs,
  pcall = safe_pcall,
  xpcall = safe_xpcall,
  select = select,
  tonumber = tonumber,
  tostring = host.tostring,
  type = type,
  string = safe_string,
  table = {
    concat = table.concat,
    insert = safe_insert,
    remove = safe_remove,
    pack = table.pack,
    unpack = table.unpack,
    sort = safe_sort,
  },
  math = copy(math, {
    "abs", "ceil", "floor", "fmod", "huge", "max", "maxinteger", "min",
    "mininteger", "modf", "pi", "sqrt", "tointeger", "type", "ult",
  }),
  utf8 = copy(utf8, { "char", "charpattern", "codepoint", "codes", "len", "offset" }),
"##;
