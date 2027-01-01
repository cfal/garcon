use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use ruff_python_ast::{Expr, Stmt, token::TokenKind};
use ruff_text_size::Ranged;
use serde::{Deserialize, Serialize};

use crate::script::ScriptFunction;

mod body;
pub use body::{is_script_builtin, is_script_method};
mod declaration;
#[cfg(test)]
mod tests;

pub const MAX_LIBRARY_BYTES: usize = 256 << 10;
pub const MAX_SELECTED_BYTES: usize = 2 * MAX_LIBRARY_BYTES;
const MAX_GROUPS: usize = 16;
const MAX_MATERIALIZED_BYTES: usize = 4 * MAX_LIBRARY_BYTES;

struct GroupBudget(usize);

impl GroupBudget {
    fn charge(&mut self, bytes: usize) -> Result<(), String> {
        self.0 = self
            .0
            .checked_sub(bytes)
            .ok_or("Combined preamble groups exceed 1 MiB")?;
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScriptLibrary {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub data_unavailable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<crate::script::ScriptObject>,
    pub id: String,
    pub group: String,
    pub source: String,
    pub exports: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Library {
    pub name: String,
    pub description: Option<String>,
    pub version: Option<String>,
    pub groups: BTreeMap<String, LibraryGroup>,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct LibraryGroup {
    pub requires_chat_data: bool,
    pub data_functions: Vec<ScriptFunction>,
    pub guidance: String,
    pub signatures: Vec<String>,
    pub exports: Vec<String>,
    pub source: String,
    references: Vec<(Range<usize>, String)>,
}

pub fn valid_library_id(id: &str) -> bool {
    !id.is_empty()
        && id != "main"
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub fn valid_group(group: &str) -> bool {
    group.len() <= 64
        && group.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && group
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl Library {
    pub fn select(&self, id: &str, group: &str) -> Result<ScriptLibrary, String> {
        let mut source = String::new();
        self.expand(id, group, |part| source.push_str(part))?;
        Ok(ScriptLibrary {
            data_unavailable: false,
            data: None,
            id: id.into(),
            group: group.into(),
            source,
            exports: self.groups[group].exports.clone(),
        })
    }

    pub fn selected_size(&self, id: &str, group: &str) -> Result<usize, String> {
        self.expand(id, group, |_| {})
    }

    fn expand(&self, id: &str, group: &str, mut emit: impl FnMut(&str)) -> Result<usize, String> {
        let role = self
            .groups
            .get(group)
            .ok_or_else(|| format!("This script has no group called {group:?}"))?;
        if !valid_library_id(id) {
            return Err("Invalid preamble ID".into());
        }
        let mut bytes = 0;
        let mut append = |part: &str| {
            bytes += part.len();
            if bytes > MAX_LIBRARY_BYTES {
                return Err("Selected preamble exceeds 256 KiB");
            }
            emit(part);
            Ok(())
        };
        let mut start = 0;
        for (span, target) in &role.references {
            append(
                role.source
                    .get(start..span.start)
                    .ok_or("Invalid preamble source range")?,
            )?;
            append("\"")?;
            append(id)?;
            if target != "default" {
                append(":")?;
                append(target)?;
            }
            append("\"")?;
            start = span.end;
        }
        append(
            role.source
                .get(start..)
                .ok_or("Invalid preamble source range")?,
        )?;
        Ok(bytes)
    }
}

#[derive(Clone, Copy, Default)]
struct ExpressionCost {
    tokens: usize,
    recursive_operators: usize,
}

impl ExpressionCost {
    fn include(&mut self, other: Self) {
        self.tokens = self.tokens.max(other.tokens);
        self.recursive_operators = self.recursive_operators.max(other.recursive_operators);
    }
}

fn check_complexity(
    source: &str,
    lexer: &mut ruff_python_parser::lexer::Lexer,
) -> Result<(), String> {
    use TokenKind as T;
    let mut indentation = 0usize;
    let mut cost = ExpressionCost::default();
    let mut delimiters = Vec::new();
    loop {
        let token = lexer.next_token();
        match token {
            T::EndOfFile => return Ok(()),
            T::Comment | T::NonLogicalNewline => continue,
            T::Newline => {
                cost = ExpressionCost::default();
                continue;
            }
            T::Indent => indentation += 1,
            T::Dedent => indentation = indentation.saturating_sub(1),
            T::Lpar | T::Lsqb | T::Lbrace => delimiters.push((cost, cost)),
            T::Comma => {
                if let Some((base, peak)) = delimiters.last_mut() {
                    peak.include(cost);
                    cost = *base;
                }
            }
            T::Rpar | T::Rsqb | T::Rbrace => {
                let (_, peak) = delimiters.pop().ok_or("Unexpected closing delimiter")?;
                cost.include(peak);
            }
            T::Minus | T::Plus | T::Tilde | T::Not | T::DoubleStar | T::Star | T::If => {
                cost.recursive_operators += 1
            }
            T::Lambda | T::Await | T::Yield => return Err("Unsupported preamble expression".into()),
            T::Identifier if !source[lexer.current_range()].is_ascii() => {
                return Err("Expected ASCII identifiers".into());
            }
            T::FStringStart | T::TStringStart | T::Semi | T::Unknown | T::Complex => {
                return Err("Unsupported preamble syntax".into());
            }
            _ => {}
        }
        cost.tokens += 1;
        if indentation + delimiters.len() > 24 || cost.recursive_operators > 32 || cost.tokens > 256
        {
            return Err("Preamble statement too complex".into());
        }
    }
}

fn span(node: &impl Ranged) -> Range<usize> {
    node.start().to_usize()..node.end().to_usize()
}
fn located(source: &str, offset: usize, error: impl std::fmt::Display) -> String {
    format!(
        "Line {}: {error}",
        source[..offset].bytes().filter(|b| *b == b'\n').count() + 1
    )
}

#[derive(Default)]
struct Definition {
    requires_chat_data: bool,
    data_functions: Vec<ScriptFunction>,
    dependencies: BTreeSet<String>,
    references: BTreeMap<usize, (usize, String)>,
    signature: Option<String>,
}

type Symbols<'a> = BTreeMap<&'a str, &'a Stmt>;

pub fn parse_library(source: &str) -> Result<Library, String> {
    if source.len() > MAX_LIBRARY_BYTES {
        return Err("Preamble exceeds 256 KiB".into());
    }
    if source
        .bytes()
        .enumerate()
        .any(|(i, byte)| byte == 0 || byte == b'\r' && source.as_bytes().get(i + 1) != Some(&b'\n'))
    {
        return Err("Invalid preamble source".into());
    }
    let mut lexer = ruff_python_parser::lexer::lex(source, ruff_python_parser::Mode::Module);
    check_complexity(source, &mut lexer)
        .map_err(|e| located(source, lexer.current_range().start().to_usize(), e))?;
    let parsed = ruff_python_parser::parse_module(source)
        .map_err(|e| located(source, e.location.start().to_usize(), e))?;
    if !parsed.unsupported_syntax_errors().is_empty() {
        return Err("Unsupported Python syntax".into());
    }
    let mut symbols = Symbols::new();
    let mut declaration = None;
    for stmt in &parsed.syntax().body {
        let name = match stmt {
            Stmt::FunctionDef(f) => f.name.as_str(),
            Stmt::Assign(a) => match a.targets.as_slice() {
                [Expr::Name(n)] => n.id.as_str(),
                _ => return Err("Expected a single constant name".into()),
            },
            Stmt::Expr(e)
                if declaration.is_none()
                    && matches!(&*e.value,Expr::Call(c) if matches!(&*c.func,Expr::Name(n) if n.id=="preamble")) =>
            {
                declaration = Some(e.value.as_ref());
                continue;
            }
            _ => {
                return Err(located(
                    source,
                    span(stmt).start,
                    "Expected a constant, function or single preamble() declaration",
                ));
            }
        };
        if body::reserved(name) || symbols.insert(name, stmt).is_some() {
            return Err(located(
                source,
                span(stmt).start,
                format!("Reserved or duplicate name {name}"),
            ));
        }
    }
    let Some(Expr::Call(call)) = declaration else {
        return Err("Missing preamble() declaration".into());
    };
    let mut budget = GroupBudget(MAX_MATERIALIZED_BYTES);
    let mut library = declaration::parse(call, &symbols, &mut budget)
        .map_err(|e| located(source, span(call).start, e))?;
    let mut definitions = BTreeMap::new();
    for (&name, &stmt) in &symbols {
        let definition = body::analyze(source, stmt, &symbols, &library)
            .map_err(|e| located(source, span(stmt).start, e))?;
        definitions.insert(name, definition);
    }
    let public: BTreeSet<_> = library
        .groups
        .values()
        .flat_map(|g| g.exports.iter().cloned())
        .collect();
    for role in library.groups.values_mut() {
        role.extract(source, &symbols, &definitions, &public)?;
        budget.charge(role.source.len())?;
        for signature in &role.signatures {
            budget.charge(signature.len())?;
        }
    }
    Ok(library)
}

impl LibraryGroup {
    fn extract(
        &mut self,
        source: &str,
        symbols: &Symbols<'_>,
        definitions: &BTreeMap<&str, Definition>,
        public: &BTreeSet<String>,
    ) -> Result<(), String> {
        let exports: BTreeSet<_> = self.exports.iter().map(String::as_str).collect();
        let mut pending = Vec::new();
        for name in &self.exports {
            self.signatures.push(
                definitions[name.as_str()]
                    .signature
                    .clone()
                    .ok_or("Expected a function export")?,
            );
            pending.push(name.as_str());
        }
        let mut selected = BTreeMap::new();
        while let Some(name) = pending.pop() {
            if public.contains(name) && !exports.contains(name) {
                return Err(format!("Missing explicit export for {name}"));
            }
            let range = span(symbols[name]);
            let definition = &definitions[name];
            if selected
                .insert(range.start, (range.end, definition))
                .is_none()
            {
                pending.extend(definition.dependencies.iter().map(String::as_str));
            }
        }
        if selected.is_empty() {
            return Ok(());
        }
        let mut cursor = 0;
        for (start, (end, definition)) in selected {
            self.requires_chat_data |= definition.requires_chat_data;
            for &function in &definition.data_functions {
                if !self.data_functions.contains(&function) {
                    self.data_functions.push(function);
                }
            }
            self.source
                .extend(source[cursor..start].chars().filter(|c| *c == '\n'));
            let offset = self.source.len();
            for (&at, (stop, target)) in &definition.references {
                self.references.push((
                    offset + (at - start)..offset + (*stop - start),
                    target.clone(),
                ));
            }
            self.source.push_str(&source[start..end]);
            cursor = end;
        }
        self.source
            .extend(source[cursor..].chars().filter(|c| *c == '\n'));
        Ok(())
    }
}
