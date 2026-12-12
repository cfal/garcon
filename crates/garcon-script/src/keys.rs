use std::cmp::Ordering;

use mlua::{LuaString, Table, Value as LuaValue};

pub enum EntriesError {
    TooMany,
    Lua(mlua::Error),
}

enum KeyOrder {
    Number(f64, i64),
    Text(LuaString),
    Boolean(bool),
    Unordered(u8),
}

impl KeyOrder {
    fn of(key: &LuaValue) -> KeyOrder {
        match key {
            LuaValue::Integer(number) => KeyOrder::Number(*number as f64, *number),
            LuaValue::Number(number) => KeyOrder::Number(*number, 0),
            LuaValue::String(text) => KeyOrder::Text(text.clone()),
            LuaValue::Boolean(flag) => KeyOrder::Boolean(*flag),
            LuaValue::Function(_) => KeyOrder::Unordered(0),
            LuaValue::LightUserData(_) => KeyOrder::Unordered(1),
            LuaValue::Table(_) => KeyOrder::Unordered(2),
            LuaValue::Thread(_) => KeyOrder::Unordered(3),
            LuaValue::UserData(_) => KeyOrder::Unordered(4),
            _ => KeyOrder::Unordered(5),
        }
    }

    fn rank(&self) -> u8 {
        match self {
            KeyOrder::Number(..) => 0,
            KeyOrder::Text(_) => 1,
            KeyOrder::Boolean(_) => 2,
            KeyOrder::Unordered(kind) => 3 + kind,
        }
    }

    fn compare(&self, other: &KeyOrder) -> Ordering {
        match (self, other) {
            (KeyOrder::Number(left, left_integer), KeyOrder::Number(right, right_integer)) => {
                left.total_cmp(right).then(left_integer.cmp(right_integer))
            }
            (KeyOrder::Text(left), KeyOrder::Text(right)) => left.as_bytes().cmp(&right.as_bytes()),
            (KeyOrder::Boolean(left), KeyOrder::Boolean(right)) => left.cmp(right),
            _ => self.rank().cmp(&other.rank()),
        }
    }
}

pub fn is_orderable(key: &LuaValue) -> bool {
    !matches!(KeyOrder::of(key), KeyOrder::Unordered(_))
}

pub fn sorted_entries(
    table: &Table,
    max_entries: usize,
) -> Result<Vec<(LuaValue, LuaValue)>, EntriesError> {
    let mut entries: Vec<(KeyOrder, LuaValue, LuaValue)> = Vec::new();
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (key, value) = pair.map_err(EntriesError::Lua)?;
        if entries.len() >= max_entries {
            return Err(EntriesError::TooMany);
        }
        entries.push((KeyOrder::of(&key), key, value));
    }
    entries.sort_by(|left, right| left.0.compare(&right.0));
    Ok(entries
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .collect())
}
