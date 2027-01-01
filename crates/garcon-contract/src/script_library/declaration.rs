use super::{
    BTreeMap, BTreeSet, Expr, GroupBudget, Library, LibraryGroup, MAX_GROUPS, Stmt, Symbols,
    valid_group,
};
use ruff_python_ast::ExprCall;

fn string(expr: &Expr) -> Result<&str, String> {
    match expr {
        Expr::StringLiteral(s) if !s.value.to_str().trim().is_empty() => Ok(s.value.to_str()),
        _ => Err("Expected a nonblank literal string".into()),
    }
}

fn fields(expr: &Expr) -> Result<BTreeMap<&str, &Expr>, String> {
    let Expr::Dict(dict) = expr else {
        return Err("Expected a literal dictionary".into());
    };
    let mut result = BTreeMap::new();
    for item in &dict.items {
        let key = string(
            item.key
                .as_ref()
                .ok_or("Dictionary expansion is unavailable")?,
        )?;
        if result.insert(key, &item.value).is_some() {
            return Err(format!("Duplicate key {key}"));
        }
    }
    Ok(result)
}

fn group(expr: &Expr, symbols: &Symbols<'_>) -> Result<LibraryGroup, String> {
    let mut role = LibraryGroup::default();
    for (key, value) in fields(expr)? {
        match key {
            "guidance" => {
                let text = if let Expr::Name(n) = value {
                    let Some(Stmt::Assign(a)) = symbols.get(n.id.as_str()) else {
                        return Err(format!("Unknown guidance constant {}", n.id));
                    };
                    a.value.as_ref()
                } else {
                    value
                };
                role.guidance = string(text)?.into();
            }
            "exports" => {
                let Expr::List(list) = value else {
                    return Err("Expected a list of exported functions".into());
                };
                let mut seen = BTreeSet::new();
                for entry in &list.elts {
                    let Expr::Name(n) = entry else {
                        return Err("Expected a function name".into());
                    };
                    let name = n.id.as_str();
                    if !matches!(symbols.get(name), Some(Stmt::FunctionDef(_)))
                        || !seen.insert(name)
                    {
                        return Err(format!("Unknown or duplicate export {name}"));
                    }
                    role.exports.push(name.into());
                }
            }
            _ => return Err(format!("Unknown group field {key}")),
        }
    }
    if role.guidance.is_empty() && role.exports.is_empty() {
        return Err("Expected guidance or exports".into());
    }
    Ok(role)
}

pub(super) fn parse(
    call: &ExprCall,
    symbols: &Symbols<'_>,
    budget: &mut GroupBudget,
) -> Result<Library, String> {
    if !call.arguments.args.is_empty() {
        return Err("Expected named preamble() fields".into());
    }
    let mut metadata = BTreeMap::new();
    for kw in &call.arguments.keywords {
        let name = kw
            .arg
            .as_ref()
            .ok_or("Keyword expansion is unavailable")?
            .as_str();
        if !matches!(name, "name" | "description" | "version" | "groups")
            || metadata.insert(name, &kw.value).is_some()
        {
            return Err(format!("Unknown or duplicate field {name}"));
        }
    }
    let mut groups = BTreeMap::new();
    let declared = fields(metadata.remove("groups").ok_or("Missing groups")?)?;
    if declared.len() > MAX_GROUPS {
        return Err(format!("Expected at most {MAX_GROUPS} snippet groups"));
    }
    for (key, value) in declared {
        if !valid_group(key) {
            return Err(format!("Invalid group ID {key}"));
        }
        let role = group(value, symbols)?;
        budget.charge(role.guidance.len())?;
        for name in &role.exports {
            budget.charge(name.len())?;
        }
        groups.insert(key.to_owned(), role);
    }
    if !groups.contains_key("default") {
        return Err("Missing default group".into());
    }
    Ok(Library {
        name: string(metadata.remove("name").ok_or("Missing name")?)?.into(),
        description: metadata
            .remove("description")
            .map(string)
            .transpose()?
            .map(String::from),
        version: metadata
            .remove("version")
            .map(string)
            .transpose()?
            .map(String::from),
        groups,
    })
}
