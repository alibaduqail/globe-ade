//! The standard text, array and number functions a T3 workflow can call. All
//! are pure and have a bounded result. Anything else fails to compile.
use super::{
    Result, SOURCE_LIMIT,
    evaluate::{Scope, float, number, same, scalar, truthy},
    expression::Expr,
    schema::{Kind, Schema},
};
use serde::Serialize;
use serde_json::{Value, ser::PrettyFormatter};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum On {
    Text,
    List,
    Both,
    Scalar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gives {
    Text,
    Number,
    Boolean,
    TextList,
    Same,
    Item,
    Joined,
    // The result of a callback, once for each item.
    Mapped,
    Flattened,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Method {
    name: &'static str,
    on: On,
    // None takes one callback.
    args: Option<(usize, usize)>,
    gives: Gives,
}

const fn plain(name: &'static str, on: On, min: usize, max: usize, gives: Gives) -> Method {
    Method {
        name,
        on,
        args: Some((min, max)),
        gives,
    }
}

const fn each(name: &'static str, gives: Gives) -> Method {
    Method {
        name,
        on: On::List,
        args: None,
        gives,
    }
}

static METHODS: [Method; 30] = [
    plain("toUpperCase", On::Text, 0, 0, Gives::Text),
    plain("toLowerCase", On::Text, 0, 0, Gives::Text),
    plain("trim", On::Text, 0, 0, Gives::Text),
    plain("trimStart", On::Text, 0, 0, Gives::Text),
    plain("trimEnd", On::Text, 0, 0, Gives::Text),
    plain("startsWith", On::Text, 1, 1, Gives::Boolean),
    plain("endsWith", On::Text, 1, 1, Gives::Boolean),
    plain("padStart", On::Text, 1, 2, Gives::Text),
    plain("padEnd", On::Text, 1, 2, Gives::Text),
    plain("repeat", On::Text, 1, 1, Gives::Text),
    plain("replace", On::Text, 2, 2, Gives::Text),
    plain("replaceAll", On::Text, 2, 2, Gives::Text),
    plain("split", On::Text, 1, 2, Gives::TextList),
    plain("substring", On::Text, 1, 2, Gives::Text),
    plain("charAt", On::Text, 1, 1, Gives::Text),
    plain("includes", On::Both, 1, 1, Gives::Boolean),
    plain("indexOf", On::Both, 1, 1, Gives::Number),
    plain("lastIndexOf", On::Both, 1, 1, Gives::Number),
    plain("slice", On::Both, 0, 2, Gives::Same),
    plain("at", On::Both, 1, 1, Gives::Item),
    plain("concat", On::List, 1, 16, Gives::Joined),
    plain("join", On::List, 0, 1, Gives::Text),
    plain("toString", On::Scalar, 0, 0, Gives::Text),
    each("map", Gives::Mapped),
    each("flatMap", Gives::Flattened),
    each("filter", Gives::Same),
    each("find", Gives::Item),
    each("findIndex", Gives::Number),
    each("some", Gives::Boolean),
    each("every", Gives::Boolean),
];

pub(super) fn method(name: &str) -> Option<&'static Method> {
    METHODS.iter().find(|method| method.name == name)
}

impl Method {
    pub(super) fn callback(&self) -> bool {
        self.args.is_none()
    }

    pub(super) fn accepts(&self, kind: Kind) -> bool {
        match self.on {
            On::Text => kind == Kind::Text,
            On::List => kind == Kind::List,
            On::Both => matches!(kind, Kind::Text | Kind::List),
            On::Scalar => matches!(kind, Kind::Text | Kind::Number | Kind::Boolean),
        }
    }

    pub(super) fn check(&self, count: usize) -> Result<()> {
        arity(self.name, self.args.unwrap_or((1, 1)), count)
    }

    pub(super) fn result(&self, on: &Schema, args: &[Schema]) -> Schema {
        let list = |item: Schema| Schema::Array(Box::new(item)).bounded();
        match self.gives {
            Gives::Text => Schema::String,
            Gives::Number => Schema::Number,
            Gives::Boolean => Schema::Boolean,
            Gives::TextList => list(Schema::String),
            Gives::Same => match on.kind() {
                Some(Kind::Text) => Schema::String,
                Some(Kind::List) => list(on.item()),
                _ => Schema::Any,
            },
            Gives::Item => {
                let item = match on.kind() {
                    Some(Kind::Text) => Schema::String,
                    _ => on.item(),
                };
                Schema::Optional(Box::new(item))
            }
            Gives::Joined => list(args.iter().fold(on.item(), |item, arg| {
                let added = match arg.kind() {
                    Some(Kind::List) => arg.item(),
                    Some(_) => arg.clone(),
                    None => Schema::Any,
                };
                item.or(added)
            })),
            Gives::Mapped => list(args.first().cloned().unwrap_or(Schema::Any)),
            Gives::Flattened => list(match args.first() {
                Some(arg) if arg.kind() == Some(Kind::List) => arg.item(),
                _ => Schema::Any,
            }),
        }
    }

    pub(super) fn call(
        &self,
        receiver: Value,
        args: &[Expr],
        scope: &Scope<'_>,
    ) -> Result<Option<Value>> {
        if self.callback() {
            let (Value::Array(items), [body]) = (receiver, args) else {
                return Err(self.unavailable());
            };
            return self.visit(items, body, scope);
        }
        let args = args
            .iter()
            .map(|arg| arg.required(scope))
            .collect::<Result<Vec<_>>>()?;
        match receiver {
            Value::String(text) if self.on != On::List => self.text(&text, &args),
            Value::Array(items) if matches!(self.on, On::List | On::Both) => self.list(items, args),
            value @ (Value::Number(_) | Value::Bool(_)) if self.on == On::Scalar => {
                scalar(&value).map(|text| Some(Value::String(text)))
            }
            _ => Err(self.unavailable()),
        }
    }

    fn unavailable(&self) -> String {
        format!("{} is not available on this value.", self.name)
    }

    fn visit(&self, items: Vec<Value>, body: &Expr, scope: &Scope<'_>) -> Result<Option<Value>> {
        let mut kept = Vec::new();
        for (index, item) in items.into_iter().enumerate() {
            let (item, result) = scope.with_item(item, index, || body.eval(scope))?;
            let yes = truthy(result.as_ref());
            match self.name {
                "map" => {
                    kept.push(result.ok_or(
                        "A map callback returned undefined. Use ?? to give it a fallback.",
                    )?)
                }
                "flatMap" => match result {
                    Some(Value::Array(items)) => kept.extend(items),
                    Some(value) => kept.push(value),
                    None => return Err("A flatMap callback returned undefined.".into()),
                },
                "filter" if yes => kept.push(item),
                "find" if yes => return Ok(Some(item)),
                "findIndex" if yes => return Ok(Some(Value::from(index))),
                "some" if yes => return Ok(Some(Value::Bool(true))),
                "every" if !yes => return Ok(Some(Value::Bool(false))),
                _ => {}
            }
        }
        Ok(match self.name {
            "find" => None,
            "findIndex" => Some(Value::from(-1)),
            "some" => Some(Value::Bool(false)),
            "every" => Some(Value::Bool(true)),
            _ => Some(Value::Array(kept)),
        })
    }

    fn text(&self, text: &str, args: &[Value]) -> Result<Option<Value>> {
        let words = |index: usize| {
            args.get(index)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("{} needs text.", self.name))
        };
        let whole = |index: usize| args.get(index).map(integer).transpose();
        let found = |at: Option<usize>| match at {
            Some(at) => Value::from(text[..at].encode_utf16().count()),
            None => Value::from(-1),
        };
        let text = match self.name {
            "toUpperCase" => text.to_uppercase(),
            "toLowerCase" => text.to_lowercase(),
            "trim" => text.trim_matches(space).into(),
            "trimStart" => text.trim_start_matches(space).into(),
            "trimEnd" => text.trim_end_matches(space).into(),
            "toString" => text.into(),
            "startsWith" => return Ok(Some(Value::Bool(text.starts_with(words(0)?)))),
            "endsWith" => return Ok(Some(Value::Bool(text.ends_with(words(0)?)))),
            "includes" => return Ok(Some(Value::Bool(text.contains(words(0)?)))),
            "indexOf" => return Ok(Some(found(text.find(words(0)?)))),
            "lastIndexOf" => return Ok(Some(found(text.rfind(words(0)?)))),
            "padStart" | "padEnd" => {
                let filler = if args.len() == 2 { words(1)? } else { " " };
                let fill = padding(text, whole(0)?.unwrap_or(0), filler)?;
                if self.name == "padStart" {
                    fill + text
                } else {
                    text.to_owned() + &fill
                }
            }
            "repeat" => {
                let count = usize::try_from(whole(0)?.unwrap_or(0))
                    .map_err(|_| "Repeat text zero or more times.")?;
                if text.len().saturating_mul(count) > SOURCE_LIMIT {
                    return Err(TOO_LONG.into());
                }
                text.repeat(if text.is_empty() { 0 } else { count })
            }
            "replace" => replace(text, words(0)?, words(1)?, 1)?,
            "replaceAll" => replace(text, words(0)?, words(1)?, usize::MAX)?,
            "split" => {
                let limit = whole(1)?.map_or(usize::MAX, |n| usize::try_from(n).unwrap_or(0));
                let separator = words(0)?;
                let parts: Vec<Value> = if separator.is_empty() {
                    if text.chars().any(|c| c.len_utf16() == 2) {
                        return Err(SPLIT.into());
                    }
                    text.chars()
                        .take(limit)
                        .map(|c| Value::String(c.into()))
                        .collect()
                } else {
                    text.split(separator).take(limit).map(Value::from).collect()
                };
                return Ok(Some(Value::Array(parts)));
            }
            "at" | "charAt" | "slice" | "substring" => {
                let units: Vec<u16> = text.encode_utf16().collect();
                let start = whole(0)?.unwrap_or(0);
                let range = match self.name {
                    "at" => match position(units.len(), start) {
                        Some(at) => at..at + 1,
                        None => return Ok(None),
                    },
                    "charAt" => {
                        let at = usize::try_from(start)
                            .unwrap_or(units.len())
                            .min(units.len());
                        at..(at + 1).min(units.len())
                    }
                    "slice" => bounds(units.len(), start, whole(1)?),
                    _ => {
                        let clamp = |n: i64| usize::try_from(n).unwrap_or(0).min(units.len());
                        let (a, b) = (clamp(start), whole(1)?.map_or(units.len(), clamp));
                        a.min(b)..a.max(b)
                    }
                };
                String::from_utf16(&units[range]).map_err(|_| SPLIT)?
            }
            _ => return Err(self.unavailable()),
        };
        Ok(Some(Value::String(text)))
    }

    fn list(&self, mut items: Vec<Value>, args: Vec<Value>) -> Result<Option<Value>> {
        let whole = |index: usize| args.get(index).map(integer).transpose();
        Ok(Some(match self.name {
            "slice" => {
                let range = bounds(items.len(), whole(0)?.unwrap_or(0), whole(1)?);
                Value::Array(items.drain(range).collect())
            }
            "at" => {
                let at = position(items.len(), whole(0)?.unwrap_or(0));
                return Ok(at.map(|at| items.swap_remove(at)));
            }
            "concat" => {
                for arg in args {
                    match arg {
                        Value::Array(more) => items.extend(more),
                        value => items.push(value),
                    }
                }
                Value::Array(items)
            }
            "join" => {
                let separator = match args.first() {
                    Some(value) => value.as_str().ok_or("join needs text.")?,
                    None => ",",
                };
                let mut text = String::new();
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        text.push_str(separator);
                    }
                    if !item.is_null() {
                        text.push_str(&scalar(item)?);
                    }
                    if text.len() > SOURCE_LIMIT {
                        return Err(TOO_LONG.into());
                    }
                }
                Value::String(text)
            }
            "includes" | "indexOf" | "lastIndexOf" => {
                let mut at = None;
                for (index, item) in items.iter().enumerate() {
                    if same(Some(item), args.first())? {
                        at = Some(index);
                        if self.name != "lastIndexOf" {
                            break;
                        }
                    }
                }
                if self.name == "includes" {
                    Value::Bool(at.is_some())
                } else {
                    at.map_or(Value::from(-1), Value::from)
                }
            }
            _ => return Err(self.unavailable()),
        }))
    }
}

const TOO_LONG: &str = "The expanded text exceeds 64 KiB.";
const SPLIT: &str = "This position splits an emoji or another wide character.";

fn arity(name: &str, (min, max): (usize, usize), count: usize) -> Result<()> {
    if !(min..=max).contains(&count) {
        return Err(format!("{name} does not take {count} arguments here."));
    }
    Ok(())
}

// A float converts with saturation, so a huge index stays out of range.
fn integer(value: &Value) -> Result<i64> {
    float(value).map(|n| n.trunc() as i64)
}

fn position(len: usize, at: i64) -> Option<usize> {
    let len = len as i64;
    let at = if at < 0 { at.saturating_add(len) } else { at };
    (0..len).contains(&at).then_some(at as usize)
}

fn bounds(len: usize, start: i64, end: Option<i64>) -> std::ops::Range<usize> {
    let clamp = |at: i64| {
        let at = if at < 0 {
            at.saturating_add(len as i64)
        } else {
            at
        };
        at.clamp(0, len as i64) as usize
    };
    let start = clamp(start);
    start..end.map_or(len, clamp).max(start)
}

// JavaScript trims the byte order mark and keeps U+0085.
fn space(c: char) -> bool {
    c == '\u{feff}' || c.is_whitespace() && c != '\u{85}'
}

fn padding(text: &str, target: i64, filler: &str) -> Result<String> {
    let target = usize::try_from(target).unwrap_or(0);
    let missing = target.saturating_sub(text.encode_utf16().count());
    if missing > SOURCE_LIMIT {
        return Err(TOO_LONG.into());
    }
    let units: Vec<u16> = filler.encode_utf16().cycle().take(missing).collect();
    String::from_utf16(&units).map_err(|_| SPLIT.into())
}

// A replacement expands $$, $&, $` and $' as it does in JavaScript.
fn replace(text: &str, find: &str, with: &str, count: usize) -> Result<String> {
    if find.is_empty() && count > 1 {
        return Err("Replace nonempty text.".into());
    }
    let mut result = String::new();
    let mut end = 0;
    for (at, matched) in text.match_indices(find).take(count) {
        result.push_str(&text[end..at]);
        end = at + matched.len();
        let mut rest = with;
        while let Some((before, after)) = rest.split_once('$') {
            result.push_str(before);
            let (insert, used) = match after.chars().next() {
                Some('$') => ("$", 1),
                Some('&') => (matched, 1),
                Some('`') => (&text[..at], 1),
                Some('\'') => (&text[end..], 1),
                _ => ("$", 0),
            };
            result.push_str(insert);
            rest = &after[used..];
            if result.len() > SOURCE_LIMIT {
                return Err(TOO_LONG.into());
            }
        }
        result.push_str(rest);
        if result.len() > SOURCE_LIMIT {
            return Err(TOO_LONG.into());
        }
    }
    result.push_str(&text[end..]);
    Ok(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Function {
    Parse,
    Stringify,
    Text,
    Min,
    Max,
    Round,
    Floor,
    Ceil,
    Abs,
}

pub(super) fn function(name: &str) -> Option<(Function, Schema)> {
    Some(match name {
        "JSON.parse" => (Function::Parse, Schema::Any),
        "JSON.stringify" => (Function::Stringify, Schema::String),
        "String" => (Function::Text, Schema::String),
        "Math.min" => (Function::Min, Schema::Number),
        "Math.max" => (Function::Max, Schema::Number),
        "Math.round" => (Function::Round, Schema::Number),
        "Math.floor" => (Function::Floor, Schema::Number),
        "Math.ceil" => (Function::Ceil, Schema::Number),
        "Math.abs" => (Function::Abs, Schema::Number),
        _ => return None,
    })
}

impl Function {
    pub(super) fn check(self, name: &str, count: usize) -> Result<()> {
        let range = match self {
            Self::Min | Self::Max => (1, 64),
            Self::Stringify => (1, 3),
            _ => (1, 1),
        };
        arity(name, range, count)
    }

    pub(super) fn call(self, args: &[Expr], scope: &Scope<'_>) -> Result<Value> {
        let args = args
            .iter()
            .map(|arg| arg.required(scope))
            .collect::<Result<Vec<_>>>()?;
        let first = args.first().ok_or("Missing argument.")?;
        match self {
            Self::Parse => {
                let text = first.as_str().ok_or("JSON.parse needs text.")?;
                serde_json::from_str(text).map_err(|e| format!("JSON.parse failed. {e}"))
            }
            Self::Stringify => stringify(&args).map(Value::String),
            Self::Text => scalar(first).map(Value::String),
            _ => {
                let mut result = float(first)?;
                for value in &args[1..] {
                    let value = float(value)?;
                    result = if self == Self::Min {
                        result.min(value)
                    } else {
                        result.max(value)
                    };
                }
                number(match self {
                    Self::Floor => result.floor(),
                    Self::Ceil => result.ceil(),
                    Self::Abs => result.abs(),
                    // Halves round up, also below zero.
                    Self::Round if result - result.floor() >= 0.5 => result.ceil(),
                    Self::Round => result.floor(),
                    _ => result,
                })
            }
        }
    }
}

fn stringify(args: &[Value]) -> Result<String> {
    if args.get(1).is_some_and(|replacer| !replacer.is_null()) {
        return Err("Pass null as the second argument of JSON.stringify.".into());
    }
    let indent = match args.get(2) {
        Some(value) => integer(value)?.clamp(0, 10) as usize,
        None => 0,
    };
    if indent == 0 {
        return Ok(args[0].to_string());
    }
    let spaces = [b' '; 10];
    let mut text = Vec::new();
    let format = PrettyFormatter::with_indent(&spaces[..indent]);
    args[0]
        .serialize(&mut serde_json::Serializer::with_formatter(
            &mut text, format,
        ))
        .map_err(|e| e.to_string())?;
    String::from_utf8(text).map_err(|e| e.to_string())
}
