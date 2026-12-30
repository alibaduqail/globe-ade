use super::{
    Entry, Parser, Result, SOURCE_LIMIT, StepStatus,
    machine::{field, valid_input},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Text {
    Native(String),
    #[serde(skip)]
    Source(Arc<Expr>),
}

impl Text {
    pub(super) fn source(value: Expr) -> Self {
        Self::Source(Arc::new(value))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Binding {
    Payload,
    Item(Vec<String>),
    Run,
    Constant(Arc<Value>),
    Output(String),
    Option(String),
    Agent(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expr(Node);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Node {
    Literal(Value),
    Read(Binding, Vec<String>),
    Template(Vec<Expr>),
    Object(BTreeMap<String, Expr>),
    Array(Vec<Expr>),
    Present(String, bool),
    Not(Box<Expr>),
    Equal(Box<Expr>, Box<Expr>, bool),
    All(Vec<Expr>),
    Any(Vec<Expr>),
}

impl Parser<'_> {
    pub(super) fn child_item(&mut self) -> Result<Option<Arc<Value>>> {
        let Node::Read(Binding::Item(_), path) = self.expr(0)?.0 else {
            return Err("Pass a payload loop item or one of its fields to the child.".into());
        };
        self.input
            .map(|(input, _)| read(input, &path).map(Arc::new))
            .transpose()
    }

    pub(super) fn step_name(&mut self) -> Result<Option<String>> {
        self.trivia();
        if self.outer_scopes.is_empty() || self.rest().starts_with(['"', '\'']) {
            return self.string().map(Some);
        }
        let name = self.expr(0)?;
        let mut deferred = false;
        let mut part = |expr: &Expr| {
            if let Node::Read(Binding::Item(_), fields) = &expr.0 {
                if let Some((input, _)) = self.input {
                    return read(input, fields);
                }
                deferred = true;
                Ok(Value::String(String::new()))
            } else {
                expr.name_part()
            }
        };
        let value = if let Node::Template(parts) = &name.0 {
            template(parts, part)?
        } else {
            let Value::String(text) = part(&name)? else {
                return Err("A step name must be text.".into());
            };
            text
        };
        Ok((!deferred).then_some(value))
    }

    pub(super) fn literal(&mut self) -> Result<Value> {
        if self.eat("true") {
            Ok(Value::Bool(true))
        } else if self.eat("false") {
            Ok(Value::Bool(false))
        } else if self.eat("null") {
            Ok(Value::Null)
        } else if self.rest().starts_with(['"', '\'']) {
            self.string().map(Value::String)
        } else {
            self.number().map(Value::Number)
        }
    }

    pub(super) fn expr(&mut self, depth: usize) -> Result<Expr> {
        if depth > 16 {
            return Err("Expressions may be nested at most 16 levels.".into());
        }
        let first = self.and(depth)?;
        if !self.eat("||") {
            return Ok(first);
        }
        let mut values = vec![first];
        loop {
            values.push(self.and(depth)?);
            if !self.eat("||") {
                return Ok(Expr(Node::Any(values)));
            }
        }
    }

    fn and(&mut self, depth: usize) -> Result<Expr> {
        let first = self.compare(depth)?;
        if !self.eat("&&") {
            return Ok(first);
        }
        let mut values = vec![first];
        loop {
            values.push(self.compare(depth)?);
            if !self.eat("&&") {
                return Ok(Expr(Node::All(values)));
            }
        }
    }

    fn compare(&mut self, depth: usize) -> Result<Expr> {
        let left = self.atom(depth)?;
        let equal = self.eat("===");
        if !equal && !self.eat("!==") {
            return Ok(left);
        }
        Ok(Expr(Node::Equal(
            Box::new(left),
            Box::new(self.atom(depth)?),
            equal,
        )))
    }

    pub(super) fn count_term(&mut self) -> Result<()> {
        self.atoms += 1;
        if self.atoms > 1024 {
            return Err("Use at most 1024 expression terms in a workflow.".into());
        }
        Ok(())
    }

    fn atom(&mut self, depth: usize) -> Result<Expr> {
        self.count_term()?;
        if depth > 16 {
            return Err("Expressions may be nested at most 16 levels.".into());
        }
        if self.eat("!") {
            return Ok(Expr(Node::Not(Box::new(self.atom(depth + 1)?))));
        }
        if self.eat("(") {
            let expr = self.expr(depth + 1)?;
            self.expect(")")?;
            return Ok(expr);
        }
        if self.eat("`") {
            let mut parts = Vec::new();
            let mut text = String::new();
            loop {
                match self.take_char()? {
                    '`' => break,
                    '\\' => text.push(self.escape()?),
                    '$' if self.rest().starts_with('{') => {
                        self.at += 1;
                        if !text.is_empty() {
                            parts.push(Expr(Node::Literal(Value::String(std::mem::take(
                                &mut text,
                            )))));
                        }
                        parts.push(self.expr(depth + 1)?);
                        self.expect("}")?;
                    }
                    c => text.push(c),
                }
            }
            if !text.is_empty() {
                parts.push(Expr(Node::Literal(Value::String(text))));
            }
            return Ok(Expr(Node::Template(parts)));
        }
        if self.rest().starts_with('{') {
            let mut fields = BTreeMap::new();
            self.fields(|p, key| {
                fields.insert(key.to_owned(), p.expr(depth + 1)?);
                Ok(())
            })?;
            return Ok(Expr(Node::Object(fields)));
        }
        if self.rest().starts_with('[') {
            return Ok(Expr(Node::Array(self.list(|p| p.expr(depth + 1))?)));
        }
        if self.eat("Option") {
            self.expect(".")?;
            let some = match self.ident()?.as_str() {
                "isSome" => true,
                "isNone" => false,
                _ => return Err("Use Option.isSome or Option.isNone.".into()),
            };
            self.expect("(")?;
            let variable = self.ident()?;
            self.close()?;
            let Some(Binding::Option(step)) = self.binding(&variable) else {
                return Err(format!("{variable} is not an ask or wait result."));
            };
            return Ok(Expr(Node::Present(step.clone(), some)));
        }
        if self.rest().starts_with(['"', '\'', '-'])
            || self.rest().starts_with(|c: char| c.is_ascii_digit())
        {
            return Ok(Expr(Node::Literal(self.literal()?)));
        }
        let at = self.at;
        let variable = self.ident()?;
        if matches!(variable.as_str(), "true" | "false" | "null") {
            self.at = at;
            return Ok(Expr(Node::Literal(self.literal()?)));
        }
        let binding = self
            .binding(&variable)
            .cloned()
            .ok_or_else(|| format!("Unknown variable or unsupported expression {variable}."))?;
        let mut path = match &binding {
            Binding::Item(prefix) => prefix.clone(),
            _ => vec![],
        };
        loop {
            let key = if self.eat(".") {
                self.ident()?
            } else if self.eat("[") {
                self.trivia();
                let key = if self.rest().starts_with(['"', '\'']) {
                    self.string()?
                } else {
                    self.number()?
                        .as_u64()
                        .ok_or("Use a nonnegative integer index.")?
                        .to_string()
                };
                self.expect("]")?;
                key
            } else {
                break;
            };
            if path.len() >= 16 {
                return Err("Read at most 16 nested fields.".into());
            }
            path.push(key);
        }
        let schema = match &binding {
            Binding::Run if path.as_slice() == ["id"] => None,
            Binding::Run => return Err("Only run.id is available.".into()),
            Binding::Payload | Binding::Item(_) => self.payload.as_ref(),
            Binding::Constant(value) => {
                if !path.is_empty() {
                    read(value, &path)?;
                }
                None
            }
            Binding::Output(name) => self.outputs.get(name),
            Binding::Agent(name) | Binding::Option(name) => {
                if path.first().is_none_or(|key| key != "value") {
                    return Err(format!("Read {variable}.value to access the result."));
                }
                path.remove(0);
                self.outputs.get(name)
            }
        };
        if schema.is_some_and(|s| !s.allows(&path)) {
            return Err(format!("Unknown field {} on {variable}.", path.join(".")));
        }
        Ok(Expr(Node::Read(binding, path)))
    }
}

fn completed<'a>(entry: &'a Entry, name: &str) -> Result<&'a super::StepRecord> {
    entry
        .steps
        .iter()
        .find(|s| s.name == name && s.status == StepStatus::Completed)
        .ok_or_else(|| format!("Missing result for {name}."))
}

impl Expr {
    pub(super) fn into_constant(self, expanded_bytes: &mut usize) -> Result<Arc<Value>> {
        if let Node::Read(Binding::Constant(value), fields) = &self.0
            && fields.is_empty()
        {
            return Ok(Arc::clone(value));
        }
        // Whole aliases share their value. Copies inside new literals count
        // against the same budget as module source and expanded loops.
        let value = self.static_value(&mut |value, fields| {
            let part = read(value, fields)?;
            *expanded_bytes += part.to_string().len();
            if *expanded_bytes > SOURCE_LIMIT {
                return Err("The expanded workflow exceeds 64 KiB.".into());
            }
            Ok(part)
        })?;
        if !valid_input(&value) {
            return Err(
                "Use up to 64 KiB and 16 levels of nesting for a workflow constant.".into(),
            );
        }
        Ok(Arc::new(value))
    }

    pub(super) fn into_literal(self) -> Result<Value> {
        self.static_value(&mut |_, _| Err("Use only literal values in loop arrays.".into()))
    }

    fn static_value(
        self,
        constant: &mut impl FnMut(&Value, &[String]) -> Result<Value>,
    ) -> Result<Value> {
        match self.0 {
            Node::Literal(value) => Ok(value),
            Node::Read(Binding::Constant(value), fields) => constant(&value, &fields),
            Node::Array(items) => items
                .into_iter()
                .map(|item| item.static_value(constant))
                .collect(),
            Node::Object(fields) => fields
                .into_iter()
                .map(|(key, value)| Ok((key, value.static_value(constant)?)))
                .collect(),
            _ => Err(
                "Use literals in loop arrays and literals or constants in module exports.".into(),
            ),
        }
    }

    fn name_part(&self) -> Result<Value> {
        match &self.0 {
            Node::Literal(value) => Ok(value.clone()),
            Node::Read(Binding::Constant(value), fields) => read(value, fields),
            _ => Err("Use only literals, constants and loop items in step names.".into()),
        }
    }

    pub(super) fn null() -> Self {
        Self(Node::Literal(Value::Null))
    }

    pub(in crate::engine::cli::workflows) fn string(&self, entry: &Entry) -> Result<String> {
        match self.value(entry)? {
            Value::String(s) if !s.contains('\0') => Ok(s),
            _ => Err("Expected text without NUL characters.".into()),
        }
    }

    pub(super) fn boolean(&self, entry: &Entry) -> Result<bool> {
        self.value(entry)?
            .as_bool()
            .ok_or_else(|| "Expected a boolean condition.".into())
    }

    pub(in crate::engine::cli::workflows) fn value(&self, entry: &Entry) -> Result<Value> {
        let mut remaining = SOURCE_LIMIT;
        let mut item = |expr: &Expr| {
            let value = expr.value(entry)?;
            remaining = remaining
                .checked_sub(value.to_string().len())
                .ok_or("The expression exceeds 64 KiB.")?;
            Ok::<_, String>(value)
        };
        let value = match &self.0 {
            Node::Literal(value) => value.clone(),
            Node::Read(Binding::Run, _) => Value::String(entry.run_id.clone()),
            Node::Read(binding, fields) => {
                let value = match binding {
                    Binding::Payload | Binding::Item(_) => &entry.input,
                    Binding::Run => unreachable!(),
                    Binding::Constant(value) => value.as_ref(),
                    Binding::Output(name) | Binding::Option(name) | Binding::Agent(name) => {
                        let step = completed(entry, name)?;
                        if step.no_answer {
                            return Err(format!(
                                "{name} has no answer. Check Option.isNone first."
                            ));
                        }
                        step.result.as_ref().unwrap_or(&Value::Null)
                    }
                };
                read(value, fields)?
            }
            Node::Present(name, some) => Value::Bool(completed(entry, name)?.no_answer != *some),
            Node::Not(expr) => Value::Bool(!expr.boolean(entry)?),
            Node::Equal(a, b, equal) => {
                let a = a.value(entry)?;
                let b = b.value(entry)?;
                if a.is_object() || a.is_array() || b.is_object() || b.is_array() {
                    return Err("Compare scalar values only.".into());
                }
                let same = match (a.as_f64(), b.as_f64()) {
                    (Some(a), Some(b)) => a == b,
                    _ => a == b,
                };
                Value::Bool(same == *equal)
            }
            Node::All(parts) | Node::Any(parts) => {
                let any = matches!(self.0, Node::Any(_));
                for part in parts {
                    if part.boolean(entry)? == any {
                        return Ok(Value::Bool(any));
                    }
                }
                Value::Bool(!any)
            }
            Node::Template(parts) => Value::String(template(parts, |part| part.value(entry))?),
            Node::Array(items) => Value::Array(items.iter().map(item).collect::<Result<_>>()?),
            Node::Object(fields) => Value::Object(
                fields
                    .iter()
                    .map(|(key, value)| Ok((key.clone(), item(value)?)))
                    .collect::<Result<_>>()?,
            ),
        };
        if !valid_input(&value) {
            return Err("Use up to 64 KiB and 16 levels of nesting for a workflow value.".into());
        }
        Ok(value)
    }
}

fn read(mut value: &Value, fields: &[String]) -> Result<Value> {
    for (index, key) in fields.iter().enumerate() {
        if key == "length" && index + 1 == fields.len() {
            if let Some(array) = value.as_array() {
                return Ok(Value::from(array.len()));
            }
            if let Some(s) = value.as_str() {
                return Ok(Value::from(s.encode_utf16().count()));
            }
        }
        value = field(value, key).ok_or_else(|| format!("Missing field {key}."))?;
    }
    Ok(value.clone())
}

fn template(parts: &[Expr], mut evaluate: impl FnMut(&Expr) -> Result<Value>) -> Result<String> {
    let mut result = String::new();
    for part in parts {
        match evaluate(part)? {
            Value::String(s) => result.push_str(&s),
            Value::Object(_) | Value::Array(_) => {
                return Err("Interpolate scalar values only.".into());
            }
            scalar => result.push_str(&scalar.to_string()),
        }
        if result.len() > SOURCE_LIMIT {
            return Err("The expanded text exceeds 64 KiB.".into());
        }
    }
    Ok(result)
}
