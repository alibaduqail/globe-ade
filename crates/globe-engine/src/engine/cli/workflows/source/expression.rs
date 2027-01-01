//! Parse the expression part of a T3 workflow into a fixed tree. The tree can
//! read the run's input and earlier results. A named code step may also read
//! its own timestamp.
use super::{
    Parser, Result, SOURCE_LIMIT,
    evaluate::{read_field, template},
    machine::valid_input,
    methods::{self, Function, Method, Takes},
    schema::{Kind, Schema},
    syntax::Key,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

const LINE_BREAKS: [char; 4] = ['\n', '\r', '\u{2028}', '\u{2029}'];
const MISMATCH: &str = "The function returns a value that does not match its type.";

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
    // How the run ended, as onEnd reads it.
    End,
    Constant(Arc<Value>),
    Output(String),
    Option(String),
    Agent(String),
    // The item or index of the callback at this nesting position.
    Param(usize),
    // A local name for a field of another binding.
    Field(Box<Binding>, Vec<String>),
    // The results of Effect.all. Only its members have a value.
    Group(Arc<BTreeMap<String, Binding>>),
    Schema(Arc<Schema>),
    Stored(Arc<super::StoreKey>),
    // What an update callback reads from the store, an Option kept in
    // callback place 0 as an array of none or one value.
    Current,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expr(pub(super) Node);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Node {
    Literal(Value),
    Undefined,
    StepTime,
    Read(Binding, Vec<String>),
    Template(Vec<Expr>),
    Object(Vec<(Member, Expr)>),
    // A true flag spreads another array.
    Array(Vec<(bool, Expr)>),
    Present(String, bool),
    Answer(String, Option<Box<Expr>>),
    Not(Box<Expr>),
    Negate(Box<Expr>),
    // Operators of equal precedence, applied from left to right.
    Infix(Box<Expr>, Vec<(Op, Expr)>),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    Chain(Box<Expr>, Vec<Link>),
    Call(Function, Vec<Expr>),
}

// How an object entry names its key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Member {
    Name(String),
    // The text of a value, as in { [name]: 1 }.
    Computed(Expr),
    // The entries of another object.
    Spread,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Link {
    pub(super) optional: bool,
    pub(super) part: Part,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Part {
    Field(String),
    Index(Expr),
    Method(&'static Method, Vec<Expr>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Op {
    Or,
    Nullish,
    And,
    Equal,
    NotEqual,
    LooseEqual,
    LooseNotEqual,
    AtMost,
    AtLeast,
    Less,
    Greater,
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
}

// From the loosest to the tightest. A longer token precedes its own prefix.
const LEVELS: [&[(&str, Op)]; 6] = [
    &[("||", Op::Or), ("??", Op::Nullish)],
    &[("&&", Op::And)],
    &[
        ("===", Op::Equal),
        ("!==", Op::NotEqual),
        ("==", Op::LooseEqual),
        ("!=", Op::LooseNotEqual),
    ],
    &[
        ("<=", Op::AtMost),
        (">=", Op::AtLeast),
        ("<", Op::Less),
        (">", Op::Greater),
    ],
    &[("+", Op::Add), ("-", Op::Subtract)],
    &[("*", Op::Multiply), ("/", Op::Divide), ("%", Op::Remainder)],
];

// An expression with what is known about its value. Schema::Any is unknown.
pub(super) type Typed = (Expr, Schema);

impl Parser<'_> {
    pub(super) fn child_item(&mut self) -> Result<Option<Arc<Value>>> {
        let Node::Read(Binding::Item(_), path) = self.expr(0)?.0 else {
            return Err("Pass a payload loop item or one of its fields to the child.".into());
        };
        self.input
            .map(|(input, _)| read_field(input, &path).map(Arc::new))
            .transpose()
    }

    pub(super) fn step_name(&mut self) -> Result<Option<String>> {
        let name = self.expr(0)?;
        let mut deferred = false;
        let mut part = |expr: &Expr| {
            if let Node::Read(Binding::Item(_), fields) = &expr.0 {
                if let Some((input, _)) = self.input {
                    return read_field(input, fields);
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

    // Options that select a project, model or permission are fixed when the
    // definition is reviewed. They can name a constant, never a run's data.
    pub(super) fn fixed_string(&mut self) -> Result<String> {
        self.trivia();
        if self.rest().starts_with(['"', '\'']) {
            return self.string();
        }
        match self.expr(0)?.name_part() {
            Ok(Value::String(text)) => Ok(text),
            _ => Err("Use a quoted string or a string constant.".into()),
        }
    }

    // A pool's limit is fixed too, as in { limit: 4 }.
    pub(super) fn places(&mut self) -> Result<u32> {
        self.expr(0)?
            .name_part()
            .ok()
            .and_then(|value| value.as_u64())
            .and_then(|count| u32::try_from(count).ok())
            .filter(|count| *count > 0)
            .ok_or_else(|| {
                "Use a whole number of places of 1 or more, written out or from a constant.".into()
            })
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
        self.typed(depth).map(|(expr, _)| expr)
    }

    pub(super) fn typed(&mut self, depth: usize) -> Result<Typed> {
        if depth > 16 {
            return Err("Expressions may be nested at most 16 levels.".into());
        }
        let (test, shape) = self.infix(0, depth)?;
        if !self.operator("?") {
            return Ok((test, shape));
        }
        let (yes, left) = self.typed(depth + 1)?;
        self.expect(":")?;
        let (no, right) = self.typed(depth + 1)?;
        let node = Node::If(Box::new(test), Box::new(yes), Box::new(no));
        Ok((Expr(node), left.or(right)))
    }

    fn infix(&mut self, level: usize, depth: usize) -> Result<Typed> {
        let Some(operators) = LEVELS.get(level) else {
            return self.unary(depth);
        };
        let (first, mut shape) = self.infix(level + 1, depth)?;
        let mut rest: Vec<(Op, Expr)> = Vec::new();
        while let Some((_, op)) = operators.iter().find(|(token, _)| self.operator(token)) {
            let (right, other) = self.infix(level + 1, depth)?;
            if matches!(op, Op::LooseEqual | Op::LooseNotEqual)
                && right.0 != Node::Literal(Value::Null)
            {
                return Err("Use === or !== except when comparing with null.".into());
            }
            if level == 0 && rest.iter().any(|(earlier, _)| earlier != op) {
                return Err("Add parentheses when mixing ?? and ||.".into());
            }
            shape = match op {
                Op::Or | Op::And => shape.or(other),
                Op::Nullish => shape.present().or(other),
                Op::Add => match (shape.kind(), other.kind()) {
                    (Some(Kind::Number), Some(Kind::Number)) => Schema::Number,
                    (Some(Kind::Text), _) | (_, Some(Kind::Text)) => Schema::String,
                    _ => Schema::Any,
                },
                Op::Subtract | Op::Multiply | Op::Divide | Op::Remainder => Schema::Number,
                _ => Schema::Boolean,
            };
            rest.push((*op, right));
        }
        if rest.is_empty() {
            return Ok((first, shape));
        }
        Ok((Expr(Node::Infix(Box::new(first), rest)), shape))
    }

    // ++, **, <<, += and similar operators must not read as a shorter one.
    fn operator(&mut self, token: &str) -> bool {
        self.trivia();
        let Some(after) = self.rest().strip_prefix(token) else {
            return false;
        };
        if after.starts_with('=') || token.len() == 1 && after.starts_with(token) {
            return false;
        }
        self.at += token.len();
        true
    }

    pub(super) fn count_term(&mut self) -> Result<()> {
        self.atoms += 1;
        if self.atoms > 1024 {
            return Err("Use at most 1024 expression terms in a workflow.".into());
        }
        Ok(())
    }

    fn unary(&mut self, depth: usize) -> Result<Typed> {
        self.count_term()?;
        if depth > 16 {
            return Err("Expressions may be nested at most 16 levels.".into());
        }
        if self.eat("!") {
            let (value, _) = self.unary(depth + 1)?;
            return Ok((Expr(Node::Not(Box::new(value))), Schema::Boolean));
        }
        self.trivia();
        if self
            .rest()
            .strip_prefix('-')
            .is_some_and(|after| !after.starts_with(|c: char| c == '-' || c.is_ascii_digit()))
        {
            self.at += 1;
            let (value, _) = self.unary(depth + 1)?;
            return Ok((Expr(Node::Negate(Box::new(value))), Schema::Number));
        }
        let (base, shape) = self.primary(depth)?;
        self.postfix(base, shape, depth)
    }

    fn primary(&mut self, depth: usize) -> Result<Typed> {
        if self.eat("(") {
            let typed = self.typed(depth + 1)?;
            self.expect(")")?;
            return Ok(typed);
        }
        if self.eat("`") {
            return Ok((self.template_literal(depth)?, Schema::String));
        }
        if self.rest().starts_with('{') {
            return self.object(depth);
        }
        if self.rest().starts_with('[') {
            let mut shape: Option<Schema> = None;
            let items = self.list(|p| {
                let spread = p.eat("...");
                let (value, item) = p.typed(depth + 1)?;
                let item = if spread { item.item() } else { item };
                shape = Some(match shape.take() {
                    Some(earlier) => earlier.or(item),
                    None => item,
                });
                Ok((spread, value))
            })?;
            let shape = Schema::Array(Box::new(shape.unwrap_or(Schema::Any))).bounded();
            return Ok((Expr(Node::Array(items)), shape));
        }
        if self.rest().starts_with('/') {
            return Err("Use a text method instead of a regular expression.".into());
        }
        if self.rest().starts_with(['"', '\'', '-'])
            || self.rest().starts_with(|c: char| c.is_ascii_digit())
        {
            let value = self.literal()?;
            let shape = Schema::of(&value);
            return Ok((Expr(Node::Literal(value)), shape));
        }
        let at = self.at;
        let variable = self.ident()?;
        if matches!(variable.as_str(), "true" | "false" | "null") {
            self.at = at;
            let value = self.literal()?;
            let shape = Schema::of(&value);
            return Ok((Expr(Node::Literal(value)), shape));
        }
        if let Some(binding) = self.binding(&variable).cloned() {
            return self.variable(&variable, binding);
        }
        match variable.as_str() {
            "undefined" => Ok((Expr(Node::Undefined), Schema::Any)),
            "Option" => self.option(depth),
            "Date" if !self.aliases.contains_key("Date") => {
                if !self.recording_step {
                    return Err(
                        "Read Date.now() inside a step with Effect.sync so the time is saved."
                            .into(),
                    );
                }
                self.expect(".")?;
                self.expect("now")?;
                self.expect("(")?;
                self.expect(")")?;
                Ok((Expr(Node::StepTime), Schema::Number))
            }
            "JSON" | "Math" | "Object" | "String" => {
                let name = if variable == "String" {
                    variable
                } else {
                    self.expect(".")?;
                    format!("{variable}.{}", self.ident()?)
                };
                let function = methods::function(&name)
                    .ok_or_else(|| format!("Unsupported function {name}."))?;
                self.expect("(")?;
                let mut shapes = Vec::new();
                let args = self.comma_list(")", |p| {
                    let (value, shape) = p.typed(depth + 1)?;
                    shapes.push(shape);
                    Ok(value)
                })?;
                let shape = function.check(&name, &shapes)?;
                Ok((Expr(Node::Call(function, args)), shape))
            }
            _ => Err(format!(
                "Unknown variable or unsupported expression {variable}."
            )),
        }
    }

    fn template_literal(&mut self, depth: usize) -> Result<Expr> {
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
        Ok(Expr(Node::Template(parts)))
    }

    fn object(&mut self, depth: usize) -> Result<Typed> {
        let mut entries = Vec::new();
        let mut fields = BTreeMap::new();
        let mut open = false;
        self.entries(|p, key| {
            let member = match key {
                Key::Name(name) => Member::Name(name.to_owned()),
                Key::Spread => Member::Spread,
                Key::Computed => {
                    let (name, _) = p.typed(depth + 1)?;
                    p.expect("]")?;
                    p.expect(":")?;
                    Member::Computed(name)
                }
            };
            let (value, shape) = p.typed(depth + 1)?;
            match &member {
                Member::Name(name) => {
                    fields.insert(name.clone(), shape);
                }
                Member::Computed(_) | Member::Spread => open = true,
            }
            entries.push((member, value));
            Ok(())
        })?;
        let shape = if open {
            Schema::Any
        } else {
            Schema::Struct(fields).bounded()
        };
        Ok((Expr(Node::Object(entries)), shape))
    }

    fn option(&mut self, depth: usize) -> Result<Typed> {
        self.expect(".")?;
        let function = self.ident()?;
        self.expect("(")?;
        let variable = self.ident()?;
        let step = match self.binding(&variable).cloned() {
            Some(Binding::Option(step)) => step,
            Some(Binding::Current) => return self.current(&function, depth),
            _ => return Err(format!("{variable} is not an ask or wait result.")),
        };
        let shape = self.output_shape(&step);
        let (node, shape) = match function.as_str() {
            "isSome" => (Node::Present(step, true), Schema::Boolean),
            "isNone" => (Node::Present(step, false), Schema::Boolean),
            "getOrNull" => (
                Node::Answer(step, Some(Box::new(Expr::null()))),
                Schema::NullOr(Box::new(shape)),
            ),
            "getOrUndefined" => (Node::Answer(step, None), Schema::Optional(Box::new(shape))),
            "getOrElse" => {
                self.expect(",")?;
                let (fallback, other) = self.thunk(depth + 1)?;
                (
                    Node::Answer(step, Some(Box::new(fallback))),
                    shape.or(other),
                )
            }
            _ => {
                return Err(
                    "Use Option.isSome, isNone, getOrNull, getOrUndefined or getOrElse.".into(),
                );
            }
        };
        self.close()?;
        Ok((Expr(node), shape))
    }

    // The Option functions on an update's current value, written with the
    // nodes that read callback places.
    fn current(&mut self, function: &str, depth: usize) -> Result<Typed> {
        let stored = self.params[0].item();
        let value = || Expr(Node::Read(Binding::Param(0), vec!["0".into()]));
        let some = Expr(Node::Infix(
            Box::new(Expr(Node::Read(Binding::Param(0), vec!["length".into()]))),
            vec![(Op::Equal, Expr(Node::Literal(Value::from(1))))],
        ));
        let or = |fallback: Expr| {
            Node::If(
                Box::new(some.clone()),
                Box::new(value()),
                Box::new(fallback),
            )
        };
        let (node, shape) = match function {
            "isSome" => (some.0.clone(), Schema::Boolean),
            "isNone" => (Node::Not(Box::new(some.clone())), Schema::Boolean),
            "getOrNull" => (or(Expr::null()), Schema::NullOr(Box::new(stored))),
            "getOrUndefined" => (value().0, Schema::Optional(Box::new(stored))),
            "getOrElse" => {
                self.expect(",")?;
                let (fallback, other) = self.thunk(depth + 1)?;
                (or(fallback), stored.or(other))
            }
            _ => {
                return Err(
                    "Use Option.isSome, isNone, getOrNull, getOrUndefined or getOrElse.".into(),
                );
            }
        };
        self.close()?;
        Ok((Expr(node), shape))
    }

    // Read the leading plain fields as one path. Loops and step names need
    // the path itself, and it costs one term however long it is.
    fn variable(&mut self, variable: &str, mut binding: Binding) -> Result<Typed> {
        let mut path = Vec::new();
        loop {
            binding = match binding {
                Binding::Field(source, prefix) => {
                    path.splice(0..0, prefix);
                    *source
                }
                Binding::Group(members) => {
                    let key = self.plain_key()?.ok_or_else(|| {
                        format!("Read one result of {variable}, not the whole group.")
                    })?;
                    members
                        .get(&key)
                        .cloned()
                        .ok_or_else(|| format!("{variable} has no result {key}."))?
                }
                other => {
                    binding = other;
                    break;
                }
            };
        }
        if let Binding::Item(prefix) = &binding {
            path.splice(0..0, prefix.iter().cloned());
        }
        while let Some(key) = self.plain_key()? {
            if path.len() >= 16 {
                return Err("Read at most 16 nested fields.".into());
            }
            path.push(key);
        }
        if let Binding::Agent(name) | Binding::Option(name) = &binding {
            if path.first().is_none_or(|key| key != "value") {
                return Err(format!("Read {variable}.value to access the result."));
            }
            path.remove(0);
            if matches!(binding, Binding::Agent(_)) {
                binding = Binding::Output(name.clone());
            }
        }
        if binding == Binding::Current {
            if path.first().is_none_or(|key| key != "value") {
                return Err(format!(
                    "Read {variable}.value, or use Option.getOrElse({variable}, () => …)."
                ));
            }
            path[0] = "0".into();
            binding = Binding::Param(0);
        }
        let shape = self.shape(variable, &binding, &path)?;
        Ok((Expr(Node::Read(binding, path)), shape))
    }

    pub(super) fn output_shape(&self, name: &str) -> Schema {
        self.outputs
            .get(name)
            .or_else(|| self.shapes.get(name))
            .cloned()
            .unwrap_or(Schema::Any)
    }

    pub(super) fn shape(
        &self,
        variable: &str,
        binding: &Binding,
        path: &[String],
    ) -> Result<Schema> {
        let root = match binding {
            Binding::Run if path == ["id"] => return Ok(Schema::String),
            Binding::Run => return Err("Only run.id is available.".into()),
            Binding::End => {
                return Schema::run_end().at(path).ok_or_else(|| {
                    format!("Read {variable}.id, {variable}.outcome or {variable}.reason.")
                });
            }
            Binding::Constant(value) if path.is_empty() => return Ok(Schema::of(value).bounded()),
            Binding::Constant(value) => {
                return read_field(value, path).map(|value| Schema::of(&value).bounded());
            }
            Binding::Payload | Binding::Item(_) => {
                self.payload.as_ref().ok_or("Declare the payload schema.")?
            }
            Binding::Output(name) | Binding::Option(name) => &self.output_shape(name),
            Binding::Param(index) => self.params.get(*index).ok_or("Unknown callback value.")?,
            Binding::Schema(_) | Binding::Stored(_) => {
                return Err(format!("{variable} is not a value."));
            }
            Binding::Agent(_) | Binding::Field(..) | Binding::Group(_) | Binding::Current => {
                return Err(format!("Read one field of {variable}."));
            }
        };
        root.at(path)
            .ok_or_else(|| format!("Unknown field {} on {variable}.", path.join(".")))
    }

    // Leaves method calls, optional access and computed indexes to postfix.
    fn plain_key(&mut self) -> Result<Option<String>> {
        let start = self.at;
        if self.eat(".") {
            let key = self.ident()?;
            self.trivia();
            let generic = matches!(key.as_str(), "map" | "reduce") && self.rest().starts_with('<');
            if !generic && !self.rest().starts_with('(') {
                return Ok(Some(key));
            }
        } else if self.eat("[") {
            self.trivia();
            let quoted = self.rest().starts_with(['"', '\'']);
            if quoted || self.rest().starts_with(|c: char| c.is_ascii_digit()) {
                let key = if quoted {
                    self.string()?
                } else {
                    self.number()?
                        .as_u64()
                        .ok_or("Use a nonnegative integer index.")?
                        .to_string()
                };
                if self.eat("]") {
                    return Ok(Some(key));
                }
            }
        }
        self.at = start;
        Ok(None)
    }

    fn postfix(&mut self, base: Expr, mut shape: Schema, depth: usize) -> Result<Typed> {
        let mut links = Vec::new();
        let mut skips = false;
        loop {
            let start = self.at;
            self.trivia();
            // TypeScript's value! says that the value is present. It changes
            // nothing at run time, where reading an absent value still fails.
            if self.rest().starts_with('!')
                && !self.rest().starts_with("!=")
                && !self.text[start..self.at].contains(LINE_BREAKS)
            {
                self.at += 1;
                shape = shape.present();
                continue;
            }
            let optional = self
                .rest()
                .strip_prefix("?.")
                .is_some_and(|after| !after.starts_with(|c: char| c.is_ascii_digit()));
            if optional {
                self.at += 2;
                skips = true;
                self.trivia();
            }
            let part = if self.rest().starts_with('[') {
                self.count_term()?;
                self.expect("[")?;
                let (index, _) = self.typed(depth + 1)?;
                self.expect("]")?;
                shape = match shape.kind() {
                    Some(Kind::List) => shape.item(),
                    Some(Kind::Object) | None => Schema::Any,
                    Some(_) => return Err("Index only an array or an object.".into()),
                };
                Part::Index(index)
            } else if optional || self.eat(".") {
                self.count_term()?;
                let name = self.ident()?;
                self.trivia();
                // An array has no field of these names, so < starts types.
                let typed = self.rest().starts_with('<')
                    && matches!(name.as_str(), "map" | "reduce")
                    && shape.kind() == Some(Kind::List);
                if typed || self.rest().starts_with('(') {
                    let (part, result) = self.method(&name, &shape, depth)?;
                    shape = result;
                    part
                } else {
                    shape = shape
                        .at(std::slice::from_ref(&name))
                        .ok_or_else(|| format!("Unknown field {name}."))?;
                    Part::Field(name)
                }
            } else {
                break;
            };
            if links.len() >= 32 {
                return Err("Chain at most 32 fields and methods.".into());
            }
            links.push(Link { optional, part });
        }
        let (expr, mut shape) = if links.is_empty() {
            (base, shape)
        } else {
            if skips {
                shape = Schema::Optional(Box::new(shape));
            }
            (Expr(Node::Chain(Box::new(base), links)), shape)
        };
        // Both only tell the compiler a shape, as they do in TypeScript.
        loop {
            if self.eat("as") {
                if self.eat("const") {
                    continue;
                }
                let asserted = self.annotation(0)?;
                if !asserted.overlaps(&shape) {
                    return Err("Assert only a type that the value can have. Convert it with String() or JSON.parse.".into());
                }
                shape = asserted;
            } else if self.eat("satisfies") {
                if !self.annotation(0)?.admits(&shape) {
                    return Err("The value does not satisfy its type.".into());
                }
            } else {
                return Ok((expr, shape));
            }
        }
    }

    fn method(&mut self, name: &str, on: &Schema, depth: usize) -> Result<(Part, Schema)> {
        let method = methods::method(name)?;
        if on.kind().is_some_and(|kind| !method.accepts(kind)) {
            return Err(format!("{name} is not available on this value."));
        }
        // map<T> names what the callback returns, and reduce<T> the total.
        let typed = if self.eat("<") {
            let typed = self.annotation(0)?;
            self.expect(">")?;
            Some(typed)
        } else {
            None
        };
        self.expect("(")?;
        let item = on.item();
        let (args, shapes) = match method.takes() {
            Takes::Values(..) => {
                let mut shapes = Vec::new();
                let args = self.comma_list(")", |p| {
                    let (value, shape) = p.typed(depth + 1)?;
                    shapes.push(shape);
                    Ok(value)
                })?;
                method.check(args.len())?;
                (args, shapes)
            }
            Takes::Each => {
                let (body, result) = if self.eat("Boolean") {
                    let place = self.params.len();
                    (Expr(Node::Read(Binding::Param(place), vec![])), item)
                } else {
                    self.arrow(vec![item, Schema::Number], depth + 1)?.0
                };
                self.close()?;
                let result = match typed {
                    Some(typed) if !typed.admits(&result) => return Err(MISMATCH.into()),
                    Some(typed) => typed,
                    None => result,
                };
                (vec![body], vec![result])
            }
            Takes::Fold => {
                let total = typed.clone().unwrap_or(Schema::Any);
                let places = vec![total, item.clone(), Schema::Number];
                let ((body, result), places) = self.arrow(places, depth + 1)?;
                let mut args = vec![body];
                let start = if self.eat(",") && !self.rest_closes() {
                    let (first, shape) = self.typed(depth + 1)?;
                    args.push(first);
                    shape
                } else {
                    item
                };
                self.close()?;
                let declared =
                    typed.or_else(|| places.into_iter().next().filter(|s| *s != Schema::Any));
                let total = match declared {
                    Some(total) if total.admits(&result) && total.admits(&start) => total,
                    Some(_) => return Err(MISMATCH.into()),
                    None => start.or(result),
                };
                (args, vec![total])
            }
            Takes::Order => {
                let mut args = Vec::new();
                if self.rest_closes() {
                    if matches!(item.kind(), Some(Kind::List | Kind::Object)) {
                        return Err("Pass a compare function to sort objects or arrays.".into());
                    }
                } else {
                    let places = vec![item.clone(), item];
                    let (body, result) = self.arrow(places, depth + 1)?.0;
                    if result.kind().is_some_and(|kind| kind != Kind::Number) {
                        return Err(
                            "A compare function returns a number, such as a.line - b.line.".into(),
                        );
                    }
                    args.push(body);
                }
                self.close()?;
                (args, Vec::new())
            }
        };
        let result = method.result(on, &shapes);
        Ok((Part::Method(method, args), result))
    }

    pub(super) fn fat_arrow(&mut self) -> Result<()> {
        let end = self.at;
        self.trivia();
        if self.text[end..self.at].contains(LINE_BREAKS) {
            return Err("Keep the parameters and => on the same line.".into());
        }
        self.expect("=>")
    }

    // The type after a function's parameters, as in (item): string => ….
    fn returns(&mut self) -> Result<Option<Schema>> {
        let start = self.at;
        if !self.eat(":") {
            // The line break check before => needs the space back.
            self.at = start;
            return Ok(None);
        }
        self.annotation(0).map(Some)
    }

    // A function's body is one expression, or a block that only returns one.
    fn function_body(&mut self, returns: Option<Schema>, depth: usize) -> Result<Typed> {
        const BLOCK: &str =
            "Write a function block as { return value; }. It can hold nothing else.";
        self.fat_arrow()?;
        let block = self.eat("{");
        if block {
            self.expect("return").map_err(|_| BLOCK)?;
            let end = self.at;
            self.trivia();
            // JavaScript would return undefined here.
            if self.text[end..self.at].contains(LINE_BREAKS) {
                return Err("Keep the returned value on the same line as return.".into());
            }
        }
        let (value, shape) = self.typed(depth)?;
        if block {
            self.eat(";");
            self.expect("}").map_err(|_| BLOCK)?;
        }
        match returns {
            Some(declared) if !declared.admits(&shape) => Err(MISMATCH.into()),
            Some(declared) => Ok((value, declared)),
            None => Ok((value, shape)),
        }
    }

    pub(super) fn thunk(&mut self, depth: usize) -> Result<Typed> {
        self.expect("(")?;
        self.expect(")")?;
        let returns = self.returns()?;
        self.function_body(returns, depth)
    }

    // The function given to entry.update. Its one parameter is the stored
    // value as an Option. Only the step's own callback places exist at run
    // time, so the value takes place 0 and no outer callback is in scope.
    pub(super) fn updater(&mut self, stored: &Schema) -> Result<Expr> {
        let outer = std::mem::replace(
            &mut self.params,
            vec![Schema::Array(Box::new(stored.clone()))],
        );
        self.outer_scopes.push(std::mem::take(&mut self.bindings));
        let body = self.update_body();
        self.bindings = self.outer_scopes.pop().expect("saved update scope");
        self.params = outer;
        body
    }

    fn update_body(&mut self) -> Result<Expr> {
        let mut returns = None;
        if !self.eat("(") {
            let name = self.ident()?;
            self.bind(name, Binding::Current)?;
        } else {
            if !self.rest_closes() {
                let name = self.ident()?;
                self.bind(name, Binding::Current)?;
                self.eat(",");
            }
            self.expect(")")?;
            returns = self.returns()?;
        }
        Ok(self.function_body(returns, 0)?.0)
    }

    // A callback owns one place for each value it receives, whether or not
    // it names them. This also gives back the shapes its body saw.
    fn arrow(&mut self, places: Vec<Schema>, depth: usize) -> Result<(Typed, Vec<Schema>)> {
        let place = self.params.len();
        let count = places.len();
        self.params.extend(places);
        self.outer_scopes.push(std::mem::take(&mut self.bindings));
        let typed = self.callback(place, count, depth);
        self.bindings = self.outer_scopes.pop().expect("saved callback scope");
        let shapes = self.params.split_off(place);
        Ok((typed?, shapes))
    }

    fn callback(&mut self, place: usize, count: usize, depth: usize) -> Result<Typed> {
        if !self.eat("(") {
            let name = self.ident()?;
            self.bind(name, Binding::Param(place))?;
            return self.function_body(None, depth);
        }
        for at in place..place + count {
            let pattern = self.pattern()?;
            if self.eat(":") {
                // The body sees the type, once the values can have it.
                let declared = self.annotation(0)?;
                if !declared.admits(&self.params[at]) {
                    return Err(
                        "The parameter's type does not match the values it receives.".into(),
                    );
                }
                self.params[at] = declared;
            }
            self.bind_pattern(pattern, Binding::Param(at))?;
            if !self.eat(",") || self.rest_closes() {
                self.expect(")")?;
                let returns = self.returns()?;
                return self.function_body(returns, depth);
            }
        }
        Err(format!("Name at most {count} parameters here."))
    }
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
            let part = read_field(value, fields)?;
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
        const DYNAMIC: &str =
            "Use literals in loop arrays and literals or constants in workflow constants.";
        match self.0 {
            Node::Literal(value) => Ok(value),
            Node::Read(Binding::Constant(value), fields) => constant(&value, &fields),
            Node::Array(items) => items
                .into_iter()
                .map(|(spread, item)| {
                    if spread {
                        return Err(DYNAMIC.into());
                    }
                    item.static_value(constant)
                })
                .collect(),
            Node::Object(fields) => fields
                .into_iter()
                .map(|(member, value)| match member {
                    Member::Name(key) => Ok((key, value.static_value(constant)?)),
                    Member::Computed(_) | Member::Spread => Err(DYNAMIC.into()),
                })
                .collect(),
            _ => Err(DYNAMIC.into()),
        }
    }

    fn name_part(&self) -> Result<Value> {
        match &self.0 {
            Node::Literal(value) => Ok(value.clone()),
            Node::Read(Binding::Constant(value), fields) => read_field(value, fields),
            _ => Err("Use only literals, constants and loop items in step names.".into()),
        }
    }

    pub(super) fn null() -> Self {
        Self(Node::Literal(Value::Null))
    }
}
