use super::{definition::identifier, machine::valid_input};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{Error, MapAccess, Visitor},
};
use serde_json::Value;
use std::{collections::BTreeMap, fmt, marker::PhantomData};

const INVALID: &str = "The final agent reply must be JSON matching returns. Check the agent thread, then retry the step.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Returns(Fields<Kind>);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    String,
    Integer,
    Number,
    Boolean,
}

// Reject duplicate keys in both the schema and the actual reply before a
// generic JSON value could silently discard one of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
struct Fields<T>(BTreeMap<String, T>);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Fields<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Object<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Object<T> {
            type Value = Fields<T>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object with 1 to 32 distinct named fields")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Fields<T>, A::Error> {
                let mut values = BTreeMap::new();
                while let Some((key, value)) = map.next_entry::<String, T>()? {
                    if !identifier(&key)
                        || values.len() >= 32
                        || values.insert(key, value).is_some()
                    {
                        return Err(A::Error::custom(
                            "Use up to 32 distinct field names in returns.",
                        ));
                    }
                }
                if values.is_empty() {
                    return Err(A::Error::custom("Declare at least one field in returns."));
                }
                Ok(Fields(values))
            }
        }
        deserializer.deserialize_map(Object(PhantomData))
    }
}

pub(super) fn parse_json(text: &str) -> Result<Value, &'static str> {
    serde_json::from_str(text)
        .ok()
        .filter(valid_input)
        .ok_or(INVALID)
}

impl Returns {
    pub(super) fn contains(&self, key: &str) -> bool {
        self.0.0.contains_key(key)
    }

    pub(super) fn accepts(&self, value: &Value) -> bool {
        let Fields(schema) = &self.0;
        let Some(object) = value.as_object() else {
            return false;
        };
        schema.len() == object.len()
            && valid_input(value)
            && schema.iter().all(|(key, kind)| {
                object.get(key).is_some_and(|field| match kind {
                    Kind::String => field.is_string(),
                    Kind::Integer => field.is_i64() || field.is_u64(),
                    Kind::Number => field.is_number(),
                    Kind::Boolean => field.is_boolean(),
                })
            })
    }

    pub(super) fn parse(&self, text: &str) -> Result<Value, &'static str> {
        let Fields(fields): Fields<Value> = serde_json::from_str(text).map_err(|_| INVALID)?;
        let value = Value::Object(fields.into_iter().collect());
        self.accepts(&value).then_some(value).ok_or(INVALID)
    }
}
