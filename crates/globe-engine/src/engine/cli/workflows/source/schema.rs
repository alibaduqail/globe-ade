use super::{Binding, Parser, Result};
use serde_json::Value;
use std::collections::BTreeMap;

const MAX_NODES: usize = 4096;

// What a method or an operator needs to know about a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Text,
    Number,
    Boolean,
    List,
    Object,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Schema {
    String,
    Number,
    Boolean,
    Null,
    Struct(BTreeMap<String, Schema>),
    Array(Box<Schema>),
    Record(Box<Schema>),
    Optional(Box<Schema>),
    NullOr(Box<Schema>),
    Literals(Vec<Value>),
    Any,
    Integer,
    // Text or an array with at least one element.
    Filled(Box<Schema>),
    Union(Vec<Schema>),
}

impl Schema {
    pub(super) fn tick() -> Self {
        Self::Struct(BTreeMap::from([("scheduledAt".into(), Self::String)]))
    }

    pub(super) fn webhook_request() -> Self {
        Self::Struct(BTreeMap::from([
            ("method".into(), Self::String),
            ("body".into(), Self::String),
            ("query".into(), Self::String),
            ("headers".into(), Self::Record(Box::new(Self::String))),
        ]))
    }

    // The outcome of step.try and agent.try.
    pub(super) fn attempt(value: Self) -> Self {
        let outcome = |name: &str| Self::Literals(vec![Value::from(name)]);
        Self::Union(vec![
            Self::Struct(BTreeMap::from([
                ("outcome".into(), outcome("done")),
                ("value".into(), value),
            ])),
            Self::Struct(BTreeMap::from([
                ("outcome".into(), outcome("failed")),
                ("reason".into(), Self::String),
            ])),
        ])
    }

    // The shape of a literal. It only guides the compiler.
    pub(super) fn of(value: &Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(_) => Self::Boolean,
            Value::Number(_) => Self::Number,
            Value::String(_) => Self::String,
            Value::Array(items) => Self::Array(Box::new(
                items
                    .iter()
                    .map(Self::of)
                    .reduce(Self::or)
                    .unwrap_or(Self::Any),
            )),
            Value::Object(fields) => Self::Struct(
                fields
                    .iter()
                    .map(|(key, value)| (key.clone(), Self::of(value)))
                    .collect(),
            ),
        }
    }

    pub(super) fn or(self, other: Self) -> Self {
        if self == other { self } else { Self::Any }
    }

    pub(super) fn present(self) -> Self {
        match self {
            Self::Optional(inner) | Self::NullOr(inner) => inner.present(),
            other => other,
        }
    }

    fn bare(&self) -> &Self {
        match self {
            Self::Optional(inner) | Self::NullOr(inner) | Self::Filled(inner) => inner.bare(),
            other => other,
        }
    }

    // Whether any value can have both shapes, as `as` requires.
    pub(super) fn overlaps(&self, other: &Self) -> bool {
        match (self.kind(), other.kind()) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        }
    }

    // Whether a value of the given shape can stand where this type is
    // written. An unknown shape can, because the value is checked again
    // wherever it is used.
    pub(super) fn admits(&self, value: &Self) -> bool {
        if !self.overlaps(value) {
            return false;
        }
        match (self.bare(), value.bare()) {
            (Self::Struct(wanted), Self::Struct(given)) => {
                wanted.iter().all(|(key, shape)| match given.get(key) {
                    Some(field) => shape.admits(field),
                    None => matches!(shape, Self::Optional(_)),
                })
            }
            (Self::Record(wanted), Self::Struct(given)) => {
                given.values().all(|field| wanted.admits(field))
            }
            (Self::Array(wanted), Self::Array(given))
            | (Self::Record(wanted), Self::Record(given)) => wanted.admits(given),
            _ => true,
        }
    }

    // The shape of every value in an object. An absent key has no value.
    pub(super) fn field_values(&self) -> Self {
        match self.bare() {
            Self::Record(value) => (**value).clone(),
            Self::Struct(fields) => fields
                .values()
                .cloned()
                .map(Self::present)
                .reduce(Self::or)
                .unwrap_or(Self::Any),
            _ => Self::Any,
        }
    }

    fn size(&self) -> usize {
        1 + match self {
            Self::Struct(fields) => fields.values().map(Self::size).sum(),
            Self::Union(members) => members.iter().map(Self::size).sum(),
            Self::Array(inner)
            | Self::Record(inner)
            | Self::Optional(inner)
            | Self::NullOr(inner)
            | Self::Filled(inner) => inner.size(),
            _ => 0,
        }
    }

    // Shapes of nested literals can double at every level.
    pub(super) fn bounded(self) -> Self {
        if self.size() > 256 { Self::Any } else { self }
    }

    pub(super) fn kind(&self) -> Option<Kind> {
        Some(match self {
            Self::String => Kind::Text,
            Self::Number | Self::Integer => Kind::Number,
            Self::Boolean => Kind::Boolean,
            Self::Array(_) => Kind::List,
            Self::Struct(_) | Self::Record(_) => Kind::Object,
            Self::Optional(inner) | Self::NullOr(inner) | Self::Filled(inner) => {
                return inner.kind();
            }
            Self::Literals(options) => return common(options.iter().map(|v| Self::of(v).kind())),
            Self::Union(members) => return common(members.iter().map(Self::kind)),
            Self::Null | Self::Any => return None,
        })
    }

    pub(super) fn item(&self) -> Self {
        match self {
            Self::Array(inner) => (**inner).clone(),
            Self::Optional(inner) | Self::NullOr(inner) | Self::Filled(inner) => inner.item(),
            _ => Self::Any,
        }
    }

    pub(super) fn check(&self, value: &Value, at: &str) -> Result<()> {
        let expected = match self {
            Self::Any => return Ok(()),
            Self::String if value.is_string() => return Ok(()),
            Self::Number if value.is_number() => return Ok(()),
            Self::Integer if value.as_f64().is_some_and(|n| n.fract() == 0.0) => return Ok(()),
            Self::Boolean if value.is_boolean() => return Ok(()),
            Self::Null | Self::NullOr(_) if value.is_null() => return Ok(()),
            Self::Optional(inner) | Self::NullOr(inner) => return inner.check(value, at),
            Self::Literals(options) if options.contains(value) => return Ok(()),
            Self::Filled(inner) => {
                inner.check(value, at)?;
                if value.as_str() != Some("") && value.as_array().is_none_or(|v| !v.is_empty()) {
                    return Ok(());
                }
                return Err(format!("{at} must not be empty."));
            }
            Self::Union(members) if members.iter().any(|m| m.check(value, at).is_ok()) => {
                return Ok(());
            }
            Self::Struct(fields) if value.is_object() => {
                for (key, shape) in fields {
                    let Some(field) = value.get(key) else {
                        if matches!(shape, Self::Optional(_)) {
                            continue;
                        }
                        return Err(format!("{at}.{key} is required."));
                    };
                    shape.check(field, &format!("{at}.{key}"))?;
                }
                if let Some(extra) = value
                    .as_object()
                    .and_then(|obj| obj.keys().find(|k| !fields.contains_key(*k)))
                {
                    return Err(format!("{at}.{extra} is not in the declared schema."));
                }
                return Ok(());
            }
            Self::Array(inner) if let Some(items) = value.as_array() => {
                for (index, item) in items.iter().enumerate() {
                    inner.check(item, &format!("{at}[{index}]"))?;
                }
                return Ok(());
            }
            Self::Record(inner) if let Some(fields) = value.as_object() => {
                for (key, item) in fields {
                    inner.check(item, &format!("{at}.{key}"))?;
                }
                return Ok(());
            }
            Self::String => "a string",
            Self::Number => "a number",
            Self::Integer => "a whole number",
            Self::Union(_) => "one of the declared shapes",
            Self::Boolean => "a boolean",
            Self::Null => "null",
            Self::Literals(_) => "one of the declared literals",
            Self::Array(_) => "an array",
            Self::Record(_) | Self::Struct(_) => "an object",
        };
        Err(format!("{at} must be {expected}."))
    }

    fn field(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Struct(fields) => fields.get(key),
            Self::Array(inner) if key.parse::<usize>().is_ok_and(|n| n.to_string() == key) => {
                Some(inner)
            }
            _ => None,
        }
    }

    pub(super) fn loop_array(&self, path: &[String], fallback: bool) -> bool {
        if let Self::Optional(inner) | Self::NullOr(inner) = self {
            // Numeric keys come from enclosing loops. Their arrays have already
            // produced an item, so only the current source needs a fallback.
            let present = path
                .first()
                .map_or(fallback, |key| key.parse::<usize>().is_ok());
            return present && inner.loop_array(path, fallback);
        }
        if let Self::Filled(inner) = self {
            return inner.loop_array(path, fallback);
        }
        match path.split_first() {
            Some((key, rest)) => self
                .field(key)
                .is_some_and(|s| s.loop_array(rest, fallback)),
            None => matches!(self, Self::Array(_)),
        }
    }

    // None when no value of this shape can have the field.
    pub(super) fn at(&self, path: &[String]) -> Option<Self> {
        let Some((key, rest)) = path.split_first() else {
            return Some(self.clone());
        };
        match self {
            Self::Any => Some(Self::Any),
            Self::Optional(inner) | Self::NullOr(inner) | Self::Filled(inner) => inner.at(path),
            Self::Record(inner) => inner.at(rest),
            Self::Union(members) => members.iter().filter_map(|m| m.at(path)).reduce(Self::or),
            _ if key == "length" && matches!(self.kind(), Some(Kind::Text | Kind::List)) => {
                Self::Number.at(rest)
            }
            _ => self.field(key)?.at(rest),
        }
    }
}

fn common(mut kinds: impl Iterator<Item = Option<Kind>>) -> Option<Kind> {
    let first = kinds.next()??;
    kinds.all(|kind| kind == Some(first)).then_some(first)
}

impl Parser<'_> {
    pub(super) fn schema(&mut self, depth: usize) -> Result<Schema> {
        if depth > 16 {
            return Err("Schemas may be nested at most 16 levels.".into());
        }
        if !self.eat("Schema") {
            let start = self.at;
            if let Ok(name) = self.ident()
                && let Some(Binding::Schema(schema)) = self.binding(&name).cloned()
            {
                // Each use copies the schema, so aliases of aliases add up.
                self.schema_nodes += schema.size();
                if self.schema_nodes > MAX_NODES {
                    return Err("The expanded schemas are too large.".into());
                }
                return Ok((*schema).clone());
            }
            self.at = start;
            let schema = self.t3()?;
            return match schema.as_str() {
                "Tick" => Ok(Schema::tick()),
                "WebhookRequest" => Ok(Schema::webhook_request()),
                "Issue" => Ok(Schema::issue()),
                "PullRequest" => Ok(Schema::pull_request()),
                _ => Err(format!("Unsupported schema {schema}.")),
            };
        }
        self.expect(".")?;
        let kind = self.ident()?;
        match kind.as_str() {
            "String" => return Ok(Schema::String),
            "NonEmptyString" => return Ok(Schema::Filled(Box::new(Schema::String))),
            "Boolean" => return Ok(Schema::Boolean),
            "Number" | "Finite" => return Ok(Schema::Number),
            "Int" => return Ok(Schema::Integer),
            "Any" | "Unknown" | "Json" => return Ok(Schema::Any),
            "Null" | "Void" => return Ok(Schema::Null),
            _ => {}
        }
        self.expect("(")?;
        let schema = match kind.as_str() {
            "Struct" => {
                let mut fields = BTreeMap::new();
                self.fields(|p, key| {
                    let start = p.at;
                    let optional = p.eat("Schema")
                        && p.eat(".")
                        && (p.eat("optional") || p.eat("optionalKey"));
                    if optional {
                        p.expect("(")?;
                        let inner = p.schema(depth + 1)?;
                        p.close()?;
                        fields.insert(key.to_owned(), Schema::Optional(Box::new(inner)));
                    } else {
                        p.at = start;
                        fields.insert(key.to_owned(), p.schema(depth + 1)?);
                    }
                    Ok(())
                })?;
                Schema::Struct(fields)
            }
            "Array" => Schema::Array(Box::new(self.schema(depth + 1)?)),
            "NonEmptyArray" => {
                Schema::Filled(Box::new(Schema::Array(Box::new(self.schema(depth + 1)?))))
            }
            "NullOr" => Schema::NullOr(Box::new(self.schema(depth + 1)?)),
            "Union" => {
                let members = self.list(|p| p.schema(depth + 1))?;
                if members.is_empty() {
                    return Err("Schema.Union needs at least one schema.".into());
                }
                Schema::Union(members)
            }
            "Record" => {
                self.expect("Schema")?;
                self.expect(".")?;
                self.expect("String")?;
                self.expect(",")?;
                Schema::Record(Box::new(self.schema(depth + 1)?))
            }
            "Literal" => Schema::Literals(vec![self.literal()?]),
            "Literals" => {
                let choices = self.list(|p| p.literal())?;
                if choices.is_empty() {
                    return Err("Schema.Literals needs at least one value.".into());
                }
                Schema::Literals(choices)
            }
            _ => return Err(format!("Unsupported Schema.{kind}.")),
        };
        self.close()?;
        Ok(schema)
    }

    // A TypeScript type. T3 Code strips types before it runs a workflow, and
    // Globe does too: a type only tells the compiler the shape of a value.
    pub(super) fn annotation(&mut self, depth: usize) -> Result<Schema> {
        if depth > 16 {
            return Err("Types may be nested at most 16 levels.".into());
        }
        self.bar();
        let (mut members, mut null, mut undefined) = (Vec::new(), false, false);
        loop {
            self.count_term()?;
            if self.eat("undefined") || self.eat("void") {
                undefined = true;
            } else if self.eat("null") {
                null = true;
            } else {
                members.push(self.array_type(depth)?);
            }
            if !self.bar() {
                break;
            }
        }
        self.trivia();
        if self.rest().starts_with('&') && !self.rest().starts_with("&&") {
            return Err("Write one object type instead of an intersection.".into());
        }
        let bare = members.is_empty();
        let mut shape =
            if members.len() > 1 && members.iter().all(|m| matches!(m, Schema::Literals(_))) {
                let choices = members.into_iter().flat_map(|member| match member {
                    Schema::Literals(choices) => choices,
                    _ => Vec::new(),
                });
                Schema::Literals(choices.collect())
            } else if members.len() > 1 {
                Schema::Union(members)
            } else {
                members
                    .pop()
                    .unwrap_or(if null { Schema::Null } else { Schema::Any })
            };
        if null && !bare {
            shape = Schema::NullOr(Box::new(shape));
        }
        if undefined {
            shape = Schema::Optional(Box::new(shape));
        }
        Ok(shape.bounded())
    }

    // The | of a union, never the start of ||.
    fn bar(&mut self) -> bool {
        self.trivia();
        if self.rest().starts_with('|') && !self.rest().starts_with("||") {
            self.at += 1;
            return true;
        }
        false
    }

    fn array_type(&mut self, depth: usize) -> Result<Schema> {
        let mut shape = self.named_type(depth)?;
        let mut levels = depth;
        loop {
            self.trivia();
            let empty = self
                .rest()
                .strip_prefix('[')
                .is_some_and(|after| after.trim_start().starts_with(']'));
            if !empty {
                return Ok(shape);
            }
            levels += 1;
            if levels > 16 {
                return Err("Types may be nested at most 16 levels.".into());
            }
            self.count_term()?;
            self.expect("[")?;
            self.expect("]")?;
            shape = Schema::Array(Box::new(shape));
        }
    }

    fn named_type(&mut self, depth: usize) -> Result<Schema> {
        self.trivia();
        if self.eat("(") {
            let shape = self.annotation(depth + 1)?;
            self.expect(")")?;
            return Ok(shape);
        }
        if self.rest().starts_with('{') {
            return self.object_type(depth);
        }
        if self.rest().starts_with('[') {
            // A schema has no tuples, so a tuple is an array of its members.
            let members = self.list(|p| p.annotation(depth + 1))?;
            let item = members.into_iter().reduce(Schema::or);
            return Ok(Schema::Array(Box::new(item.unwrap_or(Schema::Any))));
        }
        if self.rest().starts_with(['"', '\'', '-'])
            || self.rest().starts_with(|c: char| c.is_ascii_digit())
        {
            return Ok(Schema::Literals(vec![self.literal()?]));
        }
        let name = self.ident()?;
        Ok(match name.as_str() {
            "string" => Schema::String,
            "number" => Schema::Number,
            "boolean" => Schema::Boolean,
            "true" | "false" => Schema::Literals(vec![Value::Bool(name == "true")]),
            "unknown" | "any" | "object" => Schema::Any,
            "readonly" => {
                let shape = self.array_type(depth + 1)?;
                if shape.kind() != Some(Kind::List) {
                    return Err("Write readonly only before an array type.".into());
                }
                shape
            }
            "Array" | "ReadonlyArray" => {
                self.expect("<")?;
                let item = self.annotation(depth + 1)?;
                self.expect(">")?;
                Schema::Array(Box::new(item))
            }
            "Record" => {
                self.expect("<")?;
                self.expect("string")?;
                self.expect(",")?;
                let value = self.annotation(depth + 1)?;
                self.expect(">")?;
                Schema::Record(Box::new(value))
            }
            "typeof" => {
                let schema = self.ident()?;
                self.expect(".")?;
                self.expect("Type")?;
                self.schema_type(&schema)?
            }
            "Schema" => {
                for token in [".", "Schema", ".", "Type", "<", "typeof"] {
                    self.expect(token)?;
                }
                let schema = self.ident()?;
                self.expect(">")?;
                self.schema_type(&schema)?
            }
            other => {
                return Err(format!(
                    "Unsupported type {other}. Write a JSON type such as string, number[] or {{ name: string }}, or typeof Name.Type for a schema."
                ));
            }
        })
    }

    fn object_type(&mut self, depth: usize) -> Result<Schema> {
        self.expect("{")?;
        let mut fields = BTreeMap::new();
        while !self.eat("}") {
            if fields.len() == 64 {
                return Err("Use at most 64 fields in an object type.".into());
            }
            self.trivia();
            let key = if self.rest().starts_with(['"', '\'']) {
                self.string()?
            } else {
                self.ident()?
            };
            let optional = self.eat("?");
            self.expect(":")?;
            let mut shape = self.annotation(depth + 1)?;
            if optional {
                shape = Schema::Optional(Box::new(shape));
            }
            if fields.insert(key.clone(), shape).is_some() {
                return Err(format!("Duplicate field {key}."));
            }
            if !self.eat(";") && !self.eat(",") {
                self.expect("}")?;
                break;
            }
        }
        Ok(Schema::Struct(fields))
    }

    // The type of a schema declared above, or of a T3 payload schema.
    fn schema_type(&mut self, name: &str) -> Result<Schema> {
        let schema = match self.binding(name) {
            Some(Binding::Schema(schema)) => Schema::clone(schema),
            _ => match self.aliases.get(name).map(String::as_str) {
                Some("Tick") => Schema::tick(),
                Some("WebhookRequest") => Schema::webhook_request(),
                Some("Issue") => Schema::issue(),
                Some("PullRequest") => Schema::pull_request(),
                _ => return Err(format!("{name} is not a schema declared above.")),
            },
        };
        self.schema_nodes += schema.size();
        if self.schema_nodes > MAX_NODES {
            return Err("The expanded schemas are too large.".into());
        }
        Ok(schema)
    }
}
