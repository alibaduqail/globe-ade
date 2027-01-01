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
}
