//! Compile the supported T3 grammar into the same durable steps as native JSON.
//! Only named steps and earlier, immutable results are addressable from source.
mod agent;
mod bindings;
mod body;
mod ending;
mod evaluate;
mod expression;
mod methods;
mod modules;
mod retry;
mod schema;
mod syntax;
mod triggers;

use super::{
    Choice, Definition, Entry, Phase, SOURCE_LIMIT, Step, StepRecord, StepStatus,
    definition::{MAX_STEPS, identifier, label, web_address},
    machine, pools,
};
use crate::engine::cli::schedules::Schedule;
pub use bindings::Access;
use bindings::{Pattern, StoreKey};
use evaluate::read_field;
use expression::Binding;
pub(super) use expression::{Expr, Text};
use schema::Schema;
use serde_json::Value;
use std::{collections::BTreeMap, ops::Range, sync::Arc};
use triggers::Webhook;
pub(super) use triggers::{Opened, Opening};

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct InputLoops {
    ends: BTreeMap<usize, usize>,
    needs_review: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Program {
    pub(super) text: String,
    pub(super) modules: BTreeMap<String, String>,
    pub(super) version: Range<usize>,
    schedules: Vec<Schedule>,
    pub(super) resume_after: Vec<u32>,
    pub(super) retries: BTreeMap<String, Vec<u32>>,
    payload: Schema,
    returns: Option<Schema>,
    outputs: BTreeMap<String, Schema>,
    project: Option<String>,
    input_loops: InputLoops,
    webhooks: Vec<Webhook>,
    // A value or store step named onEnd. It runs after the body ends.
    pub(super) on_end: Option<Step>,
    opened: Vec<Opened>,
    groups: Vec<Group>,
}

/// The members of an `Effect.all` that run side by side. Each member is one
/// step, so lane `i` is the step at `first + i`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Group {
    pub(super) first: usize,
    pub(super) lanes: usize,
    pub(super) limit: usize,
}

impl Group {
    pub(super) fn range(&self, lane: usize) -> Range<usize> {
        self.first + lane..self.first + lane + 1
    }
}

impl Definition {
    pub(super) fn groups(&self) -> &[Group] {
        self.program.as_ref().map_or(&[], |p| p.groups.as_slice())
    }

    pub(super) fn group_at(&self, first: usize) -> Option<&Group> {
        self.groups().iter().find(|group| group.first == first)
    }

    pub fn declared_schedules(&self) -> &[Schedule] {
        self.program
            .as_ref()
            .map_or(&[], |p| p.schedules.as_slice())
    }

    /// The header that names a run of the hook `name`, when the definition gives one.
    /// A definition that declares webhooks answers only those names.
    pub(super) fn webhook_key(&self, name: &str) -> Result<Option<&str>> {
        let hooks = self
            .program
            .as_ref()
            .map_or(&[][..], |p| p.webhooks.as_slice());
        if hooks.is_empty() {
            return Ok(None);
        }
        hooks
            .iter()
            .find(|hook| hook.name == name)
            .map(|hook| hook.key.as_deref())
            .ok_or_else(|| {
                let names: Vec<_> = hooks.iter().map(|hook| hook.name.as_str()).collect();
                format!(
                    "Name the webhook as the workflow declares it: {}.",
                    names.join(", ")
                )
            })
    }

    pub(super) fn has_input_loops(&self) -> bool {
        self.program
            .as_ref()
            .is_some_and(|p| !p.input_loops.ends.is_empty())
    }

    pub(super) fn requires_loop_review(&self) -> bool {
        self.program
            .as_ref()
            .is_some_and(|p| p.input_loops.needs_review)
    }

    // A registered loop body is type-checked once. Only a plan expanded from
    // the pinned source and this run's input can supply its journal keys.
    pub(super) fn expand_loops(
        &self,
        book: &super::Book,
        input: &Value,
        actor: Option<&super::Actor>,
    ) -> Result<Option<Arc<Self>>> {
        let Some(program) = self
            .program
            .as_ref()
            .filter(|p| !p.input_loops.ends.is_empty())
        else {
            return Ok(None);
        };
        if program.input_loops.needs_review {
            let actor = actor.ok_or(
                "Start this workflow from a project conversation to approve the expanded calls.",
            )?;
            // An empty list skips parsing its agents, including any project restriction.
            program.check_input(input, Some(&actor.project))?;
        } else {
            program.payload.check(input, "payload")?;
        }
        let plan = compile_with(&program.text, Some((input, program)), |path, _| {
            program
                .modules
                .get(path)
                .cloned()
                .ok_or_else(|| format!("Missing module {path}."))
        })?;
        plan.validate()?;
        book.children(&plan)?;
        Ok(Some(Arc::new(plan)))
    }
}

impl Program {
    pub(super) fn check_input(&self, input: &Value, project: Option<&str>) -> Result<()> {
        if self
            .project
            .as_deref()
            .is_some_and(|id| Some(id) != project)
        {
            return Err("Start this workflow in its declared local project.".into());
        }
        self.payload.check(input, "payload")
    }

    pub(super) fn check_output(&self, name: &str, value: &Value) -> Result<()> {
        if let Some(shape) = self.outputs.get(name) {
            shape.check(value, name)?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control {
    condition: Option<Expr>,
    action: Action,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Action {
    Title(Expr),
    Tags(Expr),
    Subject(Expr),
    Stop(Expr),
    Skip(Expr),
    Return(Expr),
    Let(Expr),
    // Pass over this many of the following steps.
    Pass(usize),
    // Give back the place that was entered last.
    Leave,
}

/// What a body statement leaves for the run to record.
#[derive(Default)]
pub(super) struct Applied {
    pub(super) value: Option<Value>,
    pub(super) undefined: bool,
    pub(super) pass: usize,
}

impl Control {
    pub(super) fn leaves_pool(&self) -> bool {
        matches!(self.action, Action::Leave)
    }

    pub(super) fn can_be_undefined(&self) -> bool {
        matches!(self.action, Action::Let(_))
    }

    // Earlier results never change, so a restart finds the same path.
    pub(super) fn passes(&self, run: &Entry) -> Result<usize> {
        let Action::Pass(count) = self.action else {
            return Ok(0);
        };
        let applies = match &self.condition {
            Some(test) => test.condition(run)?,
            None => true,
        };
        Ok(if applies { count } else { 0 })
    }

    pub(super) fn apply(&self, run: &mut Entry, program: &Program) -> Result<Applied> {
        let mut applied = Applied::default();
        if let Some(test) = &self.condition
            && !test.condition(run)?
        {
            return Ok(applied);
        }
        match &self.action {
            Action::Pass(count) => applied.pass = *count,
            // What a run holds is read from its steps.
            Action::Leave => {}
            Action::Let(value) => {
                applied.value = value.optional(run)?;
                applied.undefined = applied.value.is_none();
            }
            Action::Title(value) => {
                let title: String = value.string(run)?.chars().take(200).collect();
                if !label(&title, 512) {
                    return Err("Use a nonempty single-line title up to 512 bytes.".into());
                }
                run.title = title;
            }
            Action::Tags(value) => {
                let Value::Array(values) = value.value(run)? else {
                    return Err("Pass an array of tags.".into());
                };
                let mut tags = Vec::new();
                for value in values {
                    let tag = value
                        .as_str()
                        .filter(|tag| label(tag, 64))
                        .ok_or("Use short, single-line tags.")?;
                    if !tags.iter().any(|item| item == tag) {
                        if tags.len() == 16 {
                            return Err("Use at most 16 distinct tags.".into());
                        }
                        tags.push(tag.to_owned());
                    }
                }
                run.tags = tags;
            }
            Action::Subject(value) => {
                let subject = value.value(run)?;
                let target = match &subject {
                    Value::String(url) if web_address(url) => Some(url.as_str()),
                    Value::Object(fields) if fields.len() == 1 => {
                        fields.get("threadId").and_then(Value::as_str)
                    }
                    _ => None,
                };
                run.subject = Some(
                    target
                        .filter(|s| label(s, 1024))
                        .ok_or("Use a web address or {threadId} as the subject.")?
                        .to_owned(),
                );
            }
            Action::Stop(value) => {
                run.phase = Phase::Stopped(value.string(run)?.chars().take(1024).collect());
            }
            Action::Skip(value) => {
                run.phase = Phase::Skipped(value.string(run)?.chars().take(1024).collect());
            }
            Action::Return(value) => {
                let value = value.optional(run)?.unwrap_or(Value::Null);
                if let Some(schema) = &program.returns {
                    schema.check(&value, "return")?;
                }
                run.phase = Phase::Returned(value);
            }
        }
        Ok(applied)
    }
}

#[derive(Default)]
struct Parser<'a> {
    text: &'a str,
    input: Option<(&'a Value, &'a Program)>,
    input_loops: InputLoops,
    at: usize,
    atoms: usize,
    expanded_bytes: usize,
    expanded_input_items: usize,
    aliases: BTreeMap<String, String>,
    bindings: BTreeMap<String, Binding>,
    outer_scopes: Vec<BTreeMap<String, Binding>>,
    asks: BTreeMap<String, String>,
    payload: Option<Schema>,
    project: Option<String>,
    outputs: BTreeMap<String, Schema>,
    // Inferred shapes of saved constants. They guide the compiler only.
    shapes: BTreeMap<String, Schema>,
    // The values of the enclosing array callbacks.
    params: Vec<Schema>,
    // Only a thunk inside a named step may observe the time of its attempt.
    recording_step: bool,
    retries: BTreeMap<String, Vec<u32>>,
    schema_nodes: usize,
    steps: Vec<Step>,
    // The pools around the current statement.
    pools: Vec<String>,
    // How deep the scopes are in the Effect.gen of the closest within.
    section: Option<usize>,
    returned: Option<Option<Binding>>,
    groups: Vec<Group>,
}

pub(super) fn compile(source: &str, mut modules: BTreeMap<String, String>) -> Result<Definition> {
    let definition = compile_with(source, None, |path, _| {
        modules.remove(path).ok_or_else(|| {
            format!("Missing module {path}. Use globe workflow define FILE or include the module in the saved definition.")
        })
    })?;
    if !modules.is_empty() {
        return Err("The definition includes modules it does not import.".into());
    }
    Ok(definition)
}

fn compile_with(
    source: &str,
    input: Option<(&Value, &Program)>,
    load: impl FnMut(&str, usize) -> Result<String>,
) -> Result<Definition> {
    if source.len() > SOURCE_LIMIT {
        return Err("The workflow definition exceeds 64 KiB.".into());
    }
    let mut parser = Parser {
        text: source,
        input,
        expanded_bytes: source.len(),
        ..Parser::default()
    };
    parser
        .definition(load)
        .map_err(|reason| parser.error(reason))
}

impl Parser<'_> {
    fn error(&self, reason: String) -> String {
        let prefix = &self.text[..self.at];
        let line = prefix.bytes().filter(|c| *c == b'\n').count() + 1;
        let column = prefix
            .rsplit('\n')
            .next()
            .unwrap_or_default()
            .chars()
            .count()
            + 1;
        format!("Invalid or unsupported T3 workflow at line {line}, column {column}. {reason}")
    }

    fn definition(
        &mut self,
        load: impl FnMut(&str, usize) -> Result<String>,
    ) -> Result<Definition> {
        let modules = self.imports(load)?;
        while self.eat("const") {
            if !self.eat("{") {
                self.declaration()?;
                continue;
            }
            while !self.eat("}") {
                let member = self.ident()?;
                if !matches!(
                    member.as_str(),
                    "workflow"
                        | "step"
                        | "invoke"
                        | "within"
                        | "ask"
                        | "stop"
                        | "title"
                        | "agent"
                        | "wait"
                        | "sleep"
                        | "tags"
                        | "subject"
                        | "skip"
                        | "store"
                        | "every"
                        | "daily"
                        | "webhook"
                        | "Tick"
                        | "WebhookRequest"
                        | "issues"
                        | "pullRequests"
                        | "Issue"
                        | "PullRequest"
                ) {
                    return Err(format!("Unsupported T3.{member}."));
                }
                let alias = if self.eat(":") {
                    self.ident()?
                } else {
                    member.clone()
                };
                self.available(&alias)?;
                if self.aliases.len() == 64 {
                    return Err("Use at most 64 T3 bindings.".into());
                }
                self.aliases.insert(alias, member);
                if !self.eat(",") {
                    self.expect("}")?;
                    break;
                }
            }
            self.expect("=")?;
            self.expect("T3")?;
            self.expect(";")?;
        }
        let exported_list = if self.eat("export") {
            self.expect("default")?;
            self.eat("[")
        } else {
            false
        };
        if self.t3()? != "workflow" {
            return Err("Define one T3.workflow per file.".into());
        }
        self.expect("(")?;
        let name = self.string()?;
        self.expect(",")?;
        let mut webhooks = Vec::new();
        let mut opened = Vec::new();
        let mut version = None;
        let mut returns = None;
        let mut schedules = Vec::new();
        let mut resume_after = Vec::new();
        let mut concurrency = None;
        let mut on_end = None;
        self.fields(|p, key| {
            match key {
                "version" => {
                    p.trivia();
                    let start = p.at;
                    let number = p.version()?;
                    version = Some((number, start..p.at));
                }
                "payload" => p.payload = Some(p.schema(0)?),
                "triggers" => (schedules, webhooks, opened) = p.triggers()?,
                "returns" => returns = Some(p.schema(0)?),
                "resumeAfter" => resume_after = p.resume_delays()?,
                "concurrency" => concurrency = Some(p.places()?),
                "onEnd" => on_end = Some(p.on_end()?),
                "asks" => p.fields(|p, kind| {
                    let title = p.string()?;
                    if !identifier(kind) || !label(&title, 200) {
                        return Err("Use a short question kind with a nonempty label.".into());
                    }
                    p.asks.insert(kind.to_owned(), title);
                    Ok(())
                })?,
                other => return Err(format!("Unsupported workflow option {other}.")),
            }
            Ok(())
        })?;
        let (version, range) = version.ok_or("Declare the workflow version.")?;
        if !schedules.is_empty() && self.payload.as_ref() != Some(&Schema::tick()) {
            return Err("Use T3.Tick as the payload for a scheduled workflow.".into());
        }
        if !webhooks.is_empty() && self.payload.as_ref() != Some(&Schema::webhook_request()) {
            return Err(
                "Use T3.WebhookRequest as the payload for a workflow with a webhook.".into(),
            );
        }
        triggers::check_opened_payload(&opened, self.payload.as_ref())?;
        self.expect(",")?;
        if let Some(limit) = concurrency {
            // Held until the run ends, so nothing gives it back.
            self.enter_pool(name.clone(), limit)?;
        }
        self.body()?;
        if self.input_loops.needs_review {
            // Only the final statement may end the run. A signal or an early exit
            // would change which calls can run after the count was approved.
            let statements = self.steps.iter().rev().skip_while(
                |step| matches!(step, Step::Control { action, .. } if action.leaves_pool()),
            );
            for step in statements.skip(1) {
                match step {
                    Step::Wait { .. } | Step::Ask { .. } => {
                        return Err("Keep waits and questions out of workflows with agent or child calls in payload loops.".into());
                    }
                    Step::Control { action, .. }
                        if matches!(
                            action.action,
                            Action::Stop(_) | Action::Skip(_) | Action::Return(_) | Action::Pass(_)
                        ) =>
                    {
                        return Err(
                            "Keep early exits and if blocks out of workflows with agent or child calls in payload loops."
                                .into(),
                        );
                    }
                    _ => {}
                }
            }
        }
        self.close()?;
        if exported_list {
            self.eat(",");
            if !self.eat("]") {
                return Err("Export one T3 workflow per file.".into());
            }
        }
        self.eat(";");
        self.trivia();
        if !self.rest().is_empty() {
            return Err("Unexpected code after the workflow definition.".into());
        }
        Ok(Definition {
            name,
            version,
            title: None,
            tags: vec![],
            steps: std::mem::take(&mut self.steps),
            program: Some(Arc::new(Program {
                text: self.text.to_owned(),
                modules,
                version: range,
                schedules,
                resume_after,
                retries: std::mem::take(&mut self.retries),
                payload: self.payload.take().ok_or("Declare the payload schema.")?,
                returns,
                outputs: std::mem::take(&mut self.outputs),
                project: self.project.take(),
                input_loops: std::mem::take(&mut self.input_loops),
                webhooks,
                opened,
                groups: std::mem::take(&mut self.groups),
                on_end,
            })),
        })
    }

    fn version(&mut self) -> Result<u32> {
        self.number()?
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0)
            .ok_or_else(|| "Use a positive integer version.".into())
    }

    fn t3(&mut self) -> Result<String> {
        if self.eat("T3") {
            self.expect(".")?;
            return self.ident();
        }
        let name = self.ident()?;
        self.aliases.get(&name).cloned().ok_or_else(||
            format!("Unknown T3 binding {name}. Use T3.{name} or take it from T3 at the top of the file."))
    }

    fn available(&self, name: &str) -> Result<()> {
        if matches!(
            name,
            "T3" | "Effect"
                | "Option"
                | "Schema"
                | "arguments"
                | "eval"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "debugger"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "export"
                | "extends"
                | "false"
                | "finally"
                | "for"
                | "function"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "instanceof"
                | "interface"
                | "let"
                | "new"
                | "null"
                | "package"
                | "private"
                | "protected"
                | "public"
                | "return"
                | "static"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "true"
                | "try"
                | "typeof"
                | "var"
                | "void"
                | "while"
                | "with"
                | "yield"
        ) || self.aliases.contains_key(name)
            || self.bindings.contains_key(name)
        {
            return Err(format!("Duplicate or reserved binding {name}."));
        }
        Ok(())
    }

    fn binding(&self, name: &str) -> Option<&Binding> {
        self.bindings.get(name).or_else(|| {
            self.outer_scopes
                .iter()
                .rev()
                .find_map(|scope| scope.get(name))
        })
    }

    fn bind(&mut self, name: String, binding: Binding) -> Result<()> {
        self.available(&name)?;
        self.bindings.insert(name, binding);
        Ok(())
    }
}
