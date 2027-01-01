//! Evaluate a compiled expression with JavaScript's rules. There is no host
//! access here, and one budget bounds the work of nested callbacks.
use super::{
    Entry, Result, SOURCE_LIMIT, StepStatus,
    expression::{Binding, Expr, Link, Member, Node, Op, Part},
    machine::{field, valid_input},
};
use serde_json::{Number, Value};
use std::cell::{Cell, RefCell};

const WORK_LIMIT: usize = 8 << 20;

pub(super) struct Scope<'a> {
    entry: &'a Entry,
    work: Cell<usize>,
    params: RefCell<Vec<Value>>,
}

impl Scope<'_> {
    // Charge each value that an expression produces, including the values in
    // between. A small source can otherwise copy a large input many times.
    pub(super) fn charge(&self, value: &Value) -> Result<()> {
        if !valid_input(value) {
            return Err("Use up to 64 KiB and 16 levels of nesting for a workflow value.".into());
        }
        self.spend(16 + value.to_string().len())
    }

    pub(super) fn spend(&self, cost: usize) -> Result<()> {
        let left = self
            .work
            .get()
            .checked_sub(cost)
            .ok_or("The expression does too much work. Use a smaller array.")?;
        self.work.set(left);
        Ok(())
    }

    // Call a callback body with the values of its places, and give them back.
    pub(super) fn with_places<T, const N: usize>(
        &self,
        values: [Value; N],
        call: impl FnOnce() -> Result<T>,
    ) -> Result<([Value; N], T)> {
        self.params.borrow_mut().extend(values);
        let result = call()?;
        let mut params = self.params.borrow_mut();
        let start = params
            .len()
            .checked_sub(N)
            .ok_or("Missing callback value.")?;
        let values = <[Value; N]>::try_from(params.split_off(start))
            .map_err(|_| "Missing callback value.")?;
        Ok((values, result))
    }
}

fn completed<'a>(entry: &'a Entry, name: &str) -> Result<&'a super::StepRecord> {
    entry
        .steps
        .iter()
        .find(|s| s.name == name && s.status == StepStatus::Completed && !s.skipped)
        .ok_or_else(|| {
            if name.starts_with("__body_") {
                "A loop that starts agents or children cannot use a const from the workflow body. Write its value inside the call.".into()
            } else {
                format!("Missing result for {name}.")
            }
        })
}

pub(super) fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

impl Expr {
    pub(in crate::engine::cli::workflows) fn string(&self, entry: &Entry) -> Result<String> {
        match self.value(entry)? {
            Value::String(s) if !s.contains('\0') => Ok(s),
            _ => Err("Expected text without NUL characters.".into()),
        }
    }

    pub(super) fn condition(&self, entry: &Entry) -> Result<bool> {
        Ok(truthy(self.optional(entry)?.as_ref()))
    }

    pub(in crate::engine::cli::workflows) fn value(&self, entry: &Entry) -> Result<Value> {
        self.optional(entry)?.ok_or_else(|| self.undefined())
    }

    // None is JavaScript's undefined, such as an absent optional field.
    pub(in crate::engine::cli::workflows) fn optional(
        &self,
        entry: &Entry,
    ) -> Result<Option<Value>> {
        self.eval(&Scope {
            entry,
            work: Cell::new(WORK_LIMIT),
            params: RefCell::default(),
        })
    }

    // The body of an update callback. It reads the stored value, if there is
    // one, from callback place 0.
    pub(in crate::engine::cli::workflows) fn updated(
        &self,
        entry: &Entry,
        current: Option<&Value>,
    ) -> Result<Option<Value>> {
        self.eval(&Scope {
            entry,
            work: Cell::new(WORK_LIMIT),
            params: RefCell::new(vec![Value::Array(current.cloned().into_iter().collect())]),
        })
    }

    fn undefined(&self) -> String {
        match &self.0 {
            Node::Read(_, path) if !path.is_empty() => {
                format!("Missing field {}.", path.join("."))
            }
            _ => "The expression is undefined. Use ?? to give it a fallback.".into(),
        }
    }

    pub(super) fn required(&self, scope: &Scope<'_>) -> Result<Value> {
        self.eval(scope)?.ok_or_else(|| self.undefined())
    }

    pub(super) fn eval(&self, scope: &Scope<'_>) -> Result<Option<Value>> {
        let entry = scope.entry;
        let value = match &self.0 {
            Node::Literal(value) => Some(value.clone()),
            Node::Undefined => None,
            Node::StepTime => {
                // Use the timestamp supplied by the step machine. A restart
                // reads the stored result, never a fresh wall clock value.
                let start = entry
                    .steps
                    .last()
                    .filter(|s| s.kind == "step" && s.status == StepStatus::Running)
                    .and_then(|s| s.started_at.parse::<jiff::Timestamp>().ok())
                    .ok_or("The step has no start time.")?;
                Some(Value::from(start.as_millisecond()))
            }
            Node::Read(Binding::Run, _) => Some(Value::String(entry.run_id.clone())),
            Node::Read(Binding::End, fields) => {
                read(&entry.end_value().ok_or("The run has not ended.")?, fields)?
            }
            Node::Read(Binding::Param(index), fields) => {
                let params = scope.params.borrow();
                read(params.get(*index).ok_or("Missing callback value.")?, fields)?
            }
            Node::Read(binding, fields) => {
                let value = match binding {
                    Binding::Payload | Binding::Item(_) => &entry.input,
                    Binding::Constant(value) => value.as_ref(),
                    Binding::Output(name) | Binding::Option(name) => {
                        let step = completed(entry, name)?;
                        if step.no_answer && step.kind == "body" {
                            // A const whose expression was undefined.
                            return if fields.is_empty() {
                                Ok(None)
                            } else {
                                Err(self.undefined())
                            };
                        }
                        if step.no_answer {
                            return Err(format!(
                                "{name} has no answer. Check Option.isNone first."
                            ));
                        }
                        step.result.as_ref().unwrap_or(&Value::Null)
                    }
                    _ => return Err("This name is not a value.".into()),
                };
                read(value, fields)?
            }
            Node::Present(name, some) => {
                Some(Value::Bool(completed(entry, name)?.no_answer != *some))
            }
            Node::Answer(name, fallback) => {
                let step = completed(entry, name)?;
                if !step.no_answer {
                    Some(step.result.clone().unwrap_or(Value::Null))
                } else if let Some(fallback) = fallback {
                    fallback.eval(scope)?
                } else {
                    None
                }
            }
            Node::Not(expr) => Some(Value::Bool(!truthy(expr.eval(scope)?.as_ref()))),
            Node::Negate(expr) => Some(number(-float(&expr.required(scope)?)?)?),
            Node::Infix(first, rest) => {
                let mut value = first.eval(scope)?;
                for (op, right) in rest {
                    value = op.apply(value, right, scope)?;
                    if let Some(value) = &value {
                        scope.charge(value)?;
                    }
                }
                value
            }
            Node::If(test, yes, no) => {
                if truthy(test.eval(scope)?.as_ref()) {
                    yes.eval(scope)?
                } else {
                    no.eval(scope)?
                }
            }
            Node::Chain(base, links) => {
                let mut value = base.eval(scope)?;
                for link in links {
                    if link.optional && value.as_ref().is_none_or(Value::is_null) {
                        return Ok(None);
                    }
                    let receiver = value.ok_or("Use ?. to read a value that can be undefined.")?;
                    value = link.follow(receiver, scope)?;
                    if let Some(value) = &value {
                        scope.charge(value)?;
                    }
                }
                value
            }
            Node::Call(function, args) => Some(function.call(args, scope)?),
            Node::Template(parts) => {
                Some(Value::String(template(parts, |part| part.required(scope))?))
            }
            Node::Array(items) => {
                let mut array = Vec::new();
                for (spread, item) in items {
                    match (item.required(scope)?, spread) {
                        (Value::Array(items), true) => array.extend(items),
                        (_, true) => return Err("Spread an array inside an array.".into()),
                        (value, false) => array.push(value),
                    }
                }
                Some(Value::Array(array))
            }
            Node::Object(entries) => {
                let mut object = serde_json::Map::new();
                for (member, value) in entries {
                    // JavaScript reads a computed key before its value.
                    let key = match member {
                        Member::Name(key) => Some(key.clone()),
                        Member::Computed(key) => Some(scalar(&key.required(scope)?)?),
                        Member::Spread => None,
                    };
                    let value = value.eval(scope)?;
                    match (key, value) {
                        (Some(key), Some(value)) => {
                            object.insert(key, value);
                        }
                        // JSON leaves out an undefined field.
                        (Some(key), None) => {
                            object.remove(&key);
                        }
                        (None, Some(Value::Object(fields))) => object.extend(fields),
                        (None, None | Some(Value::Null)) => {}
                        (None, Some(_)) => {
                            return Err("Spread an object inside an object.".into());
                        }
                    }
                }
                Some(Value::Object(object))
            }
        };
        match &value {
            Some(value) => scope.charge(value)?,
            None => scope.spend(16)?,
        }
        Ok(value)
    }
}

impl Link {
    fn follow(&self, receiver: Value, scope: &Scope<'_>) -> Result<Option<Value>> {
        match &self.part {
            Part::Field(key) => read(&receiver, std::slice::from_ref(key)),
            Part::Index(index) => {
                let key = match index.required(scope)? {
                    Value::String(key) if receiver.is_object() => key,
                    Value::Number(n) if receiver.is_array() || receiver.is_object() => {
                        number_text(&n)
                    }
                    _ => return Err("Index an array with a number or an object with text.".into()),
                };
                read(&receiver, &[key])
            }
            Part::Method(method, args) => method.call(receiver, args, scope),
        }
    }
}

impl Op {
    fn apply(self, left: Option<Value>, right: &Expr, scope: &Scope<'_>) -> Result<Option<Value>> {
        let decided = match self {
            Self::Or => truthy(left.as_ref()),
            Self::And => !truthy(left.as_ref()),
            Self::Nullish => left.as_ref().is_some_and(|value| !value.is_null()),
            _ => false,
        };
        if decided {
            return Ok(left);
        }
        let right = right.eval(scope)?;
        Ok(Some(match self {
            Self::Or | Self::And | Self::Nullish => return Ok(right),
            Self::Equal => Value::Bool(same(left.as_ref(), right.as_ref())?),
            Self::NotEqual => Value::Bool(!same(left.as_ref(), right.as_ref())?),
            // The parser only accepts null on the right.
            Self::LooseEqual => Value::Bool(left.is_none_or(|v| v.is_null())),
            Self::LooseNotEqual => Value::Bool(left.is_some_and(|v| !v.is_null())),
            _ => {
                let (left, right) = left
                    .zip(right)
                    .ok_or("An operand is undefined. Use ?? to give it a fallback.")?;
                self.combine(&left, &right)?
            }
        }))
    }

    fn combine(self, left: &Value, right: &Value) -> Result<Value> {
        if self == Self::Add && (left.is_string() || right.is_string()) {
            return Ok(Value::String(scalar(left)? + &scalar(right)?));
        }
        if let (Self::Less | Self::Greater | Self::AtMost | Self::AtLeast, Some(a), Some(b)) =
            (self, left.as_str(), right.as_str())
        {
            let order = a.encode_utf16().cmp(b.encode_utf16());
            return Ok(Value::Bool(match self {
                Self::Less => order.is_lt(),
                Self::Greater => order.is_gt(),
                Self::AtMost => order.is_le(),
                _ => order.is_ge(),
            }));
        }
        let (a, b) = (float(left)?, float(right)?);
        match self {
            Self::Less => Ok(Value::Bool(a < b)),
            Self::Greater => Ok(Value::Bool(a > b)),
            Self::AtMost => Ok(Value::Bool(a <= b)),
            Self::AtLeast => Ok(Value::Bool(a >= b)),
            Self::Add => number(a + b),
            Self::Subtract => number(a - b),
            Self::Multiply => number(a * b),
            Self::Divide => number(a / b),
            _ => number(a % b),
        }
    }
}

pub(super) fn same(left: Option<&Value>, right: Option<&Value>) -> Result<bool> {
    let (Some(a), Some(b)) = (left, right) else {
        return Ok(left.is_none() && right.is_none());
    };
    // Equality of objects is identity in JavaScript. Copies have none.
    let nested = |value: &Value| value.is_object() || value.is_array();
    if nested(a) && nested(b) {
        return Err("Compare scalar values only.".into());
    }
    Ok(match (a.as_f64(), b.as_f64()) {
        (Some(a), Some(b)) => a == b,
        _ => a == b,
    })
}

pub(super) fn float(value: &Value) -> Result<f64> {
    value
        .as_f64()
        .ok_or_else(|| "Use numbers in arithmetic and comparisons.".into())
}

// JSON writes 3.0 and 3 differently. JavaScript has only the latter.
pub(super) fn number(value: f64) -> Result<Value> {
    const EXACT: f64 = 9_007_199_254_740_991.0;
    if value.fract() == 0.0 && value.abs() <= EXACT {
        return Ok(Value::from(value as i64));
    }
    Number::from_f64(value)
        .map(Value::Number)
        .ok_or_else(|| "The result is not a finite number.".into())
}

fn number_text(number: &Number) -> String {
    let Some(value) = number.as_f64().filter(|_| number.is_f64()) else {
        return number.to_string();
    };
    if value == 0.0 {
        "0".into()
    } else if (1e-6..1e21).contains(&value.abs()) {
        value.to_string()
    } else {
        let text = format!("{value:e}");
        match text.split_once('e') {
            Some((digits, power)) if !power.starts_with('-') => format!("{digits}e+{power}"),
            _ => text,
        }
    }
}

pub(super) fn scalar(value: &Value) -> Result<String> {
    match value {
        Value::String(text) => Ok(text.clone()),
        Value::Number(number) => Ok(number_text(number)),
        Value::Object(_) | Value::Array(_) => {
            Err("Use scalar values in text. Join an array or use JSON.stringify.".into())
        }
        Value::Null | Value::Bool(_) => Ok(value.to_string()),
    }
}

pub(super) fn read_field(value: &Value, fields: &[String]) -> Result<Value> {
    read(value, fields)?.ok_or_else(|| format!("Missing field {}.", fields.join(".")))
}

// Only the last field may be absent, as in JavaScript.
pub(super) fn read(mut value: &Value, fields: &[String]) -> Result<Option<Value>> {
    for (index, key) in fields.iter().enumerate() {
        let last = index + 1 == fields.len();
        if key == "length" && last {
            if let Some(array) = value.as_array() {
                return Ok(Some(Value::from(array.len())));
            }
            if let Some(s) = value.as_str() {
                return Ok(Some(Value::from(s.encode_utf16().count())));
            }
        }
        value = match field(value, key) {
            Some(value) => value,
            None if last && (value.is_object() || value.is_array()) => return Ok(None),
            None => return Err(format!("Missing field {key}.")),
        };
    }
    Ok(Some(value.clone()))
}

pub(super) fn template(
    parts: &[Expr],
    mut evaluate: impl FnMut(&Expr) -> Result<Value>,
) -> Result<String> {
    let mut result = String::new();
    for part in parts {
        result.push_str(&scalar(&evaluate(part)?)?);
        if result.len() > SOURCE_LIMIT {
            return Err("The expanded text exceeds 64 KiB.".into());
        }
    }
    Ok(result)
}
