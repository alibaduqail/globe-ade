use super::{Parser, Result};
use serde_json::Value;
use std::collections::BTreeMap;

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
}

impl Schema {
    pub(super) fn tick() -> Self {
        Self::Struct(BTreeMap::from([("scheduledAt".into(), Self::String)]))
    }

    pub(super) fn check(&self, value: &Value, at: &str) -> Result<()> {
        let expected = match self {
            Self::String if value.is_string() => return Ok(()),
            Self::Number if value.is_number() => return Ok(()),
            Self::Boolean if value.is_boolean() => return Ok(()),
            Self::Null | Self::NullOr(_) if value.is_null() => return Ok(()),
            Self::Optional(inner) | Self::NullOr(inner) => return inner.check(value, at),
            Self::Literals(options) if options.contains(value) => return Ok(()),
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
            Self::Boolean => "a boolean",
            Self::Null => "null",
            Self::Literals(_) => "one of the declared literals",
            Self::Array(_) => "an array",
            Self::Record(_) | Self::Struct(_) => "an object",
        };
        Err(format!("{at} must be {expected}."))
    }

    pub(super) fn field(&self, key: &str) -> Option<&Self> {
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
        match path.split_first() {
            Some((key, rest)) => self
                .field(key)
                .is_some_and(|s| s.loop_array(rest, fallback)),
            None => matches!(self, Self::Array(_)),
        }
    }

    pub(super) fn allows(&self, path: &[String]) -> bool {
        let Some((key, rest)) = path.split_first() else {
            return true;
        };
        match self {
            Self::Optional(inner) | Self::NullOr(inner) => inner.allows(path),
            Self::Record(inner) => inner.allows(rest),
            Self::String | Self::Array(_) if key == "length" => rest.is_empty(),
            _ => self.field(key).is_some_and(|field| field.allows(rest)),
        }
    }
}

impl Parser<'_> {
    pub(super) fn schema(&mut self, depth: usize) -> Result<Schema> {
        if depth > 16 {
            return Err("Schemas may be nested at most 16 levels.".into());
        }
        if !self.eat("Schema") {
            let schema = self.t3()?;
            return match schema.as_str() {
                "Tick" => Ok(Schema::tick()),
                "WebhookRequest" => Ok(Schema::Struct(BTreeMap::from([
                    ("method".into(), Schema::String),
                    ("body".into(), Schema::String),
                    ("query".into(), Schema::String),
                    ("headers".into(), Schema::Record(Box::new(Schema::String))),
                ]))),
                _ => Err(format!("Unsupported schema {schema}.")),
            };
        }
        self.expect(".")?;
        let kind = self.ident()?;
        match kind.as_str() {
            "String" => return Ok(Schema::String),
            "Boolean" => return Ok(Schema::Boolean),
            "Number" => return Ok(Schema::Number),
            "Null" | "Void" => return Ok(Schema::Null),
            _ => {}
        }
        self.expect("(")?;
        let schema = match kind.as_str() {
            "Struct" => {
                let mut fields = BTreeMap::new();
                self.fields(|p, key| {
                    let start = p.at;
                    let optional = p.eat("Schema") && p.eat(".") && p.eat("optional");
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
            "NullOr" => Schema::NullOr(Box::new(self.schema(depth + 1)?)),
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
