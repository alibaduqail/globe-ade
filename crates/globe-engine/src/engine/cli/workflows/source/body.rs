use super::*;
use expression::Node;
use std::collections::HashSet;

const SECTION_RETURN: &str = "Return from Effect.gen only as its last statement. Use if and else for the steps before it, or yield* stop(...) to end the run.";

impl Parser<'_> {
    pub(super) fn body(&mut self) -> Result<()> {
        if self.eat("(") {
            self.expect(")")?;
            let end = self.at;
            self.trivia();
            if self.text[end..self.at].contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
                return Err("Keep () and => on the same line.".into());
            }
            self.expect("=>")?;
            let value = self.effect(false)?;
            self.control(None, Action::Return(value));
            return Ok(());
        }
        self.expect("Effect")?;
        self.expect(".")?;
        self.expect("fn")?;
        self.expect("(")?;
        self.expect("function")?;
        self.expect("*")?;
        self.expect("(")?;
        if !self.eat(")") {
            let variable = self.ident()?;
            self.bind(variable, Binding::Payload)?;
            if self.eat(",") {
                if !self.eat(")") {
                    let variable = self.ident()?;
                    self.bind(variable, Binding::Run)?;
                    self.close()?;
                }
            } else {
                self.expect(")")?;
            }
        }
        self.expect("{")?;
        if !self.statements(true)? {
            self.check_step_limit()?;
            self.control(None, Action::Return(Expr::null()));
        }
        self.close()
    }

    // The supported effects only compute a value, so none needs an executor.
    pub(super) fn effect(&mut self, recorded: bool) -> Result<Expr> {
        self.expect("Effect")?;
        self.expect(".")?;
        let value = match self.ident()?.as_str() {
            "void" => return Ok(Expr::null()),
            "succeed" => {
                self.expect("(")?;
                self.expr(0)?
            }
            "sync" | "try" => {
                self.expect("(")?;
                self.recording_step = recorded;
                let thunk = self.thunk(0);
                self.recording_step = false;
                thunk?.0
            }
            other => {
                return Err(format!(
                    "Unsupported Effect.{other}. Use Effect.succeed, Effect.sync or Effect.try."
                ));
            }
        };
        self.close()?;
        Ok(value)
    }

    fn check_step_limit(&self) -> Result<()> {
        if self.steps.len() >= MAX_STEPS {
            return Err(format!("Use at most {MAX_STEPS} workflow statements."));
        }
        Ok(())
    }

    fn statements(&mut self, braced: bool) -> Result<bool> {
        let mut ended = false;
        while !braced || !self.eat("}") {
            if ended {
                return Err("Unexpected code after an unconditional return or stop.".into());
            }
            self.check_step_limit()?;
            if self.eat("for") {
                ended = self.for_of()?;
            } else if self.eat("if") {
                ended = self.branch()?;
            } else if self.eat("return") {
                if let Some(depth) = self.section {
                    self.return_from_section(depth)?;
                } else {
                    let action = self.terminal()?;
                    self.control(None, action);
                }
                ended = true;
                self.end_statement()?;
            } else {
                let pattern = if self.eat("const") {
                    if !braced {
                        return Err("Use braces around a declaration.".into());
                    }
                    let pattern = self.pattern()?;
                    self.expect("=")?;
                    Some(pattern)
                } else {
                    None
                };
                if self.eat("yield") {
                    self.yield_star()?;
                    ended = self.perform(pattern)?;
                } else if let Some(pattern) = pattern {
                    self.local(pattern)?;
                } else {
                    return Err("Expected yield.".into());
                }
                self.end_statement()?;
            }
            if !braced {
                break;
            }
        }
        Ok(ended)
    }

    // A body with its own names. It is one statement without braces.
    fn block(&mut self) -> Result<bool> {
        if self.outer_scopes.len() >= 16 {
            return Err("Loops and blocks may be nested at most 16 levels.".into());
        }
        self.outer_scopes.push(std::mem::take(&mut self.bindings));
        let braced = self.eat("{");
        let ended = self.statements(braced)?;
        self.bindings = self.outer_scopes.pop().expect("saved block scope");
        Ok(ended)
    }

    fn branch(&mut self) -> Result<bool> {
        self.expect("(")?;
        let test = self.expr(0)?;
        self.expect(")")?;
        let start = self.at;
        let block = self.eat("{");
        if self.eat("return") && !self.returns_step()? {
            // One conditional statement. Saved runs count steps by position, so
            // this form must keep compiling to a single step.
            let action = self.terminal()?;
            if self.section.is_some() && matches!(action, Action::Return(_)) {
                return Err(SECTION_RETURN.into());
            }
            self.end_statement()?;
            if block {
                self.expect("}")?;
            }
            self.control(Some(test), action);
            return if self.eat("else") {
                self.block()
            } else {
                Ok(false)
            };
        }
        self.at = start;
        let enter = self.steps.len();
        let skip = Expr(Node::Not(Box::new(test)));
        self.control(None, Action::Pass(0));
        let ended = self.block()?;
        if !self.eat("else") {
            self.pass(enter, Some(skip));
            return Ok(false);
        }
        self.check_step_limit()?;
        let leave = self.steps.len();
        if !ended {
            self.control(None, Action::Pass(0));
        }
        self.pass(enter, Some(skip));
        let other = self.block()?;
        if !ended {
            self.pass(leave, None);
        }
        Ok(ended && other)
    }

    // Let the step at this position pass over the steps that now follow it.
    fn pass(&mut self, at: usize, condition: Option<Expr>) {
        let count = self.steps.len() - at - 1;
        if let Step::Control { action, .. } = &mut self.steps[at] {
            *action = Arc::new(Control {
                condition,
                action: Action::Pass(count),
            });
        }
    }

    // Run what follows yield*. True means that the run always ends here.
    fn perform(&mut self, pattern: Option<Pattern>) -> Result<bool> {
        let (result, ended) = self.operation()?;
        if let Some(pattern) = pattern {
            self.bind_pattern(pattern, result.ok_or("This step does not return a value.")?)?;
        }
        Ok(ended)
    }

    fn operation(&mut self) -> Result<(Option<Binding>, bool)> {
        if self.eat("Effect") {
            self.expect(".")?;
            if !self.eat("all") {
                return Err("Use a T3 step or Effect.all after yield*.".into());
            }
            return Ok((Some(self.all()?), false));
        }
        let kind = self.t3()?;
        let directive: Option<fn(Expr) -> Action> = match kind.as_str() {
            "within" => return self.within(),
            "title" => Some(Action::Title),
            "tags" => Some(Action::Tags),
            "subject" => Some(Action::Subject),
            "stop" => Some(Action::Stop),
            "skip" => Some(Action::Skip),
            _ => None,
        };
        let Some(directive) = directive else {
            return Ok((self.step(&kind)?, false));
        };
        self.expect("(")?;
        let value = self.expr(0)?;
        self.close()?;
        self.control(None, directive(value));
        Ok((None, matches!(kind.as_str(), "stop" | "skip")))
    }

    pub(super) fn enter_pool(&mut self, pool: String, limit: u32) -> Result<()> {
        self.check_step_limit()?;
        if !pools::valid_pool(&pool) {
            return Err("Use a nonempty, single-line pool name of up to 128 bytes.".into());
        }
        if self.pools.contains(&pool) {
            return Err(format!(
                "This run already holds a place in {pool} here and could wait for itself. Take the inner within out or name another pool. A workflow with concurrency holds the pool that has its own name."
            ));
        }
        let mut name = format!("{}{pool}", pools::PREFIX);
        let mut count = 1;
        while self.steps.iter().any(|step| step.name() == name) {
            count += 1;
            name = format!("{}{pool}#{count}", pools::PREFIX);
        }
        self.pools.push(pool.clone());
        self.steps.push(Step::Enter { name, pool, limit });
        Ok(())
    }

    // Hold a place in a pool around one step, a group or an Effect.gen.
    fn within(&mut self) -> Result<(Option<Binding>, bool)> {
        self.expect("(")?;
        let pool = self.fixed_string()?;
        self.expect(",")?;
        let mut limit = None;
        self.fields(|p, key| {
            if key != "limit" {
                return Err(format!("Unsupported within option {key}."));
            }
            limit = Some(p.places()?);
            Ok(())
        })?;
        self.expect(",")?;
        self.enter_pool(
            pool,
            limit.ok_or("Give the pool a limit, as in { limit: 4 }.")?,
        )?;
        let start = self.at;
        let result = if self.eat("Effect") && self.eat(".") && self.eat("gen") {
            self.section()?
        } else {
            self.at = start;
            self.check_step_limit()?;
            self.operation()?
        };
        self.close()?;
        self.check_step_limit()?;
        // Also after an unconditional stop, so every later step has the right
        // pools around it.
        self.control(None, Action::Leave);
        self.pools.pop();
        Ok(result)
    }

    // The statements of Effect.gen(function* () { … }) inside within. Its
    // return gives within a value and doesn't end the run.
    fn section(&mut self) -> Result<(Option<Binding>, bool)> {
        for token in ["(", "function", "*", "(", ")", "{"] {
            self.expect(token)?;
        }
        if self.outer_scopes.len() >= 16 {
            return Err("Loops and blocks may be nested at most 16 levels.".into());
        }
        self.outer_scopes.push(std::mem::take(&mut self.bindings));
        let around = self.section.replace(self.outer_scopes.len());
        let ended = self.statements(true)?;
        self.section = around;
        self.bindings = self.outer_scopes.pop().expect("saved section scope");
        self.close()?;
        Ok(match self.returned.take() {
            Some(result) => (result, false),
            None => (None, ended),
        })
    }

    fn return_from_section(&mut self, depth: usize) -> Result<()> {
        let result = if self.returns_nothing()? {
            None
        } else if self.eat("yield") {
            self.yield_star()?;
            let (result, ended) = self.operation()?;
            if ended {
                return Ok(());
            }
            result
        } else {
            Some(self.named_value()?)
        };
        if self.outer_scopes.len() != depth {
            return Err(SECTION_RETURN.into());
        }
        self.returned = Some(result);
        Ok(())
    }

    // The steps run one after another in their written order. That is Effect's
    // default, and a concurrency option lets some groups run side by side.
    fn all(&mut self) -> Result<Binding> {
        self.expect("(")?;
        self.trivia();
        let first = self.steps.len();
        let mut members = BTreeMap::new();
        let mut single = true;
        let mut member = |p: &mut Self, key: String| {
            p.check_step_limit()?;
            let start = p.steps.len();
            let kind = p.t3()?;
            let (result, ended) = if kind == "within" {
                p.within()?
            } else {
                (p.step(&kind)?, false)
            };
            if ended {
                return Err("Don't end the run unconditionally inside Effect.all.".into());
            }
            single &= p.steps.len() == start + 1;
            // A sleep has no result, and reading it must not compile.
            if let Some(result) = result {
                members.insert(key, result);
            }
            Ok::<_, String>(())
        };
        if self.rest().starts_with('{') {
            self.fields(|p, key| member(p, key.to_owned()))?;
        } else {
            let mut index = 0;
            self.list(|p| {
                index += 1;
                member(p, (index - 1).to_string())
            })?;
        }
        if self.steps.len() == first {
            return Err("Include a step in Effect.all.".into());
        }
        let mut limit = 1;
        if self.eat(",") && !self.rest_closes() {
            self.fields(|p, key| {
                if key != "concurrency" {
                    return Err(format!("Unsupported Effect.all option {key}."));
                }
                p.trivia();
                limit = if p.rest().starts_with(['"', '\'']) {
                    if p.string()? != "unbounded" {
                        return Err("Use a number or \"unbounded\" for concurrency.".into());
                    }
                    usize::MAX
                } else {
                    p.version()
                        .map_err(|_| "Use a positive whole number for concurrency.")?
                        as usize
                };
                Ok(())
            })?;
        }
        self.expect(")")?;
        // Their clocks would start together in T3 and one by one here.
        if limit > 1
            && self.steps[first..].iter().any(|step| {
                matches!(
                    step,
                    Step::Ask { .. } | Step::Wait { .. } | Step::Sleep { .. }
                )
            })
        {
            return Err("Globe can't run questions, waits or sleeps side by side. Remove concurrency from this Effect.all.".into());
        }
        if limit > 1 && single {
            self.side_by_side(first, limit);
        }
        Ok(Binding::Group(Arc::new(members)))
    }

    // Saved definitions compile again when the file opens, so a group that
    // can't run side by side still compiles and runs in order. Only agents and
    // calculations qualify, and no two lanes may send into one thread.
    fn side_by_side(&mut self, first: usize, limit: usize) {
        let members = &self.steps[first..];
        let agents = members
            .iter()
            .filter(|step| matches!(step, Step::Agent { .. }))
            .count();
        let mut threads = HashSet::new();
        let eligible = agents > 1
            && members.iter().all(|step| match step {
                Step::Value { .. } => true,
                Step::Agent { thread, .. } => thread
                    .as_deref()
                    .is_none_or(|earlier| threads.insert(self.thread_root(earlier))),
                _ => false,
            });
        if eligible {
            let lanes = members.len();
            self.groups.push(Group {
                first,
                lanes,
                limit: limit.min(lanes),
            });
        }
    }

    // The agent step that opened the thread an agent continues.
    fn thread_root<'a>(&'a self, mut name: &'a str) -> &'a str {
        while let Some(Step::Agent {
            thread: Some(earlier),
            ..
        }) = self.steps.iter().find(|step| step.name() == name)
        {
            name = earlier.as_str();
        }
        name
    }

    fn for_of(&mut self) -> Result<bool> {
        if self.outer_scopes.len() >= 16 {
            return Err("Loops and blocks may be nested at most 16 levels.".into());
        }
        self.expect("(")?;
        self.expect("const")?;
        let name = self.pattern()?;
        self.expect("of")?;
        self.trivia();
        let items = if self.rest().starts_with('[') {
            self.list(|p| p.expr(0)?.into_literal())?
        } else {
            self.count_term()?;
            let variable = self.ident()?;
            if name.names(&variable) {
                return Err("Use a different name for the loop item and its array.".into());
            }
            let (source, mut path) = match self.binding(&variable) {
                Some(Binding::Field(source, path)) => ((**source).clone(), path.clone()),
                Some(Binding::Item(path)) => (Binding::Payload, path.clone()),
                Some(other) => (other.clone(), Vec::new()),
                None => return Err(format!("Unknown variable {variable}.")),
            };
            match source {
                Binding::Payload => return self.input_loop(name, path),
                Binding::Constant(value) => {
                    while self.eat(".") {
                        path.push(self.ident()?);
                    }
                    match read_field(&value, &path)? {
                        Value::Array(items) => items,
                        _ => return Err("Loop over an array.".into()),
                    }
                }
                _ => {
                    return Err("Loop over a literal, constant or payload array. Use map or filter for earlier results.".into());
                }
            }
        };
        if items.is_empty() {
            return Err("Use a nonempty literal array in a for-of loop.".into());
        }
        self.expect(")")?;
        let braced = self.eat("{");
        self.unroll(
            name,
            braced,
            items.into_iter().map(|v| Binding::Constant(Arc::new(v))),
        )
    }

    fn input_loop(&mut self, name: Pattern, mut path: Vec<String>) -> Result<bool> {
        while self.eat(".") {
            path.push(self.ident()?);
            if path.len() >= 16 {
                return Err("Read at most 16 nested fields including the loop item.".into());
            }
        }
        let fallback = self.eat("??");
        if fallback {
            self.expect("[")?;
            self.expect("]")?;
        }
        self.expect(")")?;
        let braced = self.eat("{");
        let start = self.at;
        let item = |index: usize| {
            let mut fields = path.clone();
            fields.push(index.to_string());
            Binding::Item(fields)
        };
        if let Some((input, program)) = self.input {
            let value = path
                .iter()
                .try_fold(input, |value, key| machine::field(value, key));
            let count = match value {
                Some(Value::Array(items)) => items.len(),
                None | Some(Value::Null) if fallback => 0,
                _ => return Err("Expected an array in the payload.".into()),
            };
            if count > MAX_STEPS {
                return Err(format!("Loop over at most {MAX_STEPS} payload items."));
            }
            if count == 0 {
                // Only skip a body already checked against this exact source.
                self.at = *program
                    .input_loops
                    .ends
                    .get(&start)
                    .ok_or("Missing loop body.")?;
            } else {
                self.unroll(name, braced, (0..count).map(item))?;
            }
        } else {
            if !self
                .payload
                .as_ref()
                .is_some_and(|schema| schema.loop_array(&path, fallback))
            {
                return Err(
                    "Loop over a Schema.Array. For an optional or nullable array use ?? [].".into(),
                );
            }
            let first = self.steps.len();
            self.unroll(name, braced, [item(0)])?;
            if self.steps.len() == first {
                return Err("Include a statement in the payload loop.".into());
            }
            self.input_loops.needs_review |= self.steps[first..]
                .iter()
                .any(|s| matches!(s, Step::Agent { .. } | Step::Invoke { .. }));
            self.input_loops.ends.insert(start, self.at);
        }
        // Even an unconditional return in the body may be skipped by an empty array.
        Ok(false)
    }

    fn unroll(
        &mut self,
        name: Pattern,
        braced: bool,
        items: impl IntoIterator<Item = Binding>,
    ) -> Result<bool> {
        let start = self.at;
        self.outer_scopes.push(std::mem::take(&mut self.bindings));
        let mut ended = false;
        for item in items {
            // Nested loops can visit many items without emitting a single step.
            if matches!(item, Binding::Item(_)) {
                self.expanded_input_items += 1;
                if self.expanded_input_items > MAX_STEPS {
                    return Err(format!(
                        "Loop over at most {MAX_STEPS} payload items in total."
                    ));
                }
            }
            // Replay the original source so errors keep their line and column. Charge
            // each extra copy before parsing it, including nested loops with no steps.
            self.expanded_bytes += self.at - start;
            if self.expanded_bytes > SOURCE_LIMIT {
                return Err("The expanded workflow exceeds 64 KiB.".into());
            }
            self.at = start;
            self.bind_pattern(name.clone(), item)?;
            ended = self.statements(braced)?;
            self.bindings.clear();
            if ended {
                break;
            }
        }
        self.bindings = self.outer_scopes.pop().expect("saved loop scope");
        Ok(ended)
    }

    fn end_statement(&mut self) -> Result<()> {
        if self.eat(";") || self.rest().starts_with('}') {
            Ok(())
        } else {
            Err("Expected a semicolon after the statement.".into())
        }
    }

    pub(super) fn control(&mut self, condition: Option<Expr>, action: Action) -> String {
        let name = format!("__body_{}", self.steps.len());
        self.steps.push(Step::Control {
            name: name.clone(),
            action: Arc::new(Control { condition, action }),
        });
        name
    }

    fn returns_nothing(&mut self) -> Result<bool> {
        let start = self.at;
        self.trivia();
        if self.rest().starts_with([';', '}']) {
            return Ok(true);
        }
        if self.text[start..self.at].contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
            return Err("Put the return expression on the same line as return.".into());
        }
        Ok(false)
    }

    // A returned step writes a record. A conditional must guard that record
    // as well as the return, so it uses the normal block path in branch().
    fn returns_step(&mut self) -> Result<bool> {
        let at = self.at;
        let step = if self.eat("yield") {
            self.yield_star()?;
            self.t3()? == "step"
        } else {
            false
        };
        self.at = at;
        Ok(step)
    }

    fn terminal(&mut self) -> Result<Action> {
        if self.returns_nothing()? {
            return Ok(Action::Return(Expr::null()));
        }
        if !self.eat("yield") {
            return self.expr(0).map(Action::Return);
        }
        self.yield_star()?;
        let kind = self.t3()?;
        if kind == "step" {
            let value = self
                .step(&kind)?
                .ok_or("This step does not return a value.")?;
            self.check_step_limit()?;
            return Ok(Action::Return(Expr(Node::Read(value, Vec::new()))));
        }
        self.expect("(")?;
        let reason = self.expr(0)?;
        self.close()?;
        match kind.as_str() {
            "stop" => Ok(Action::Stop(reason)),
            "skip" => Ok(Action::Skip(reason)),
            _ => Err("Return a JSON value or yield* step(...), stop(...) or skip(...).".into()),
        }
    }

    fn step(&mut self, kind: &str) -> Result<Option<Binding>> {
        let catch = self.eat(".");
        if catch {
            self.expect("try")?;
            if !matches!(kind, "step" | "agent") {
                return Err(format!("{kind}.try is not available."));
            }
        }
        self.expect("(")?;
        let name = match self.step_name()? {
            Some(name)
                if !identifier(&name)
                    || name == "onEnd"
                    || name.starts_with("__body_")
                    || self.steps.iter().any(|step| step.name() == name) =>
            {
                return Err(format!("Invalid, reserved or duplicate step name {name}."));
            }
            Some(name) => name,
            None => format!("__body_{}", self.steps.len()),
        };
        self.expect(",")?;
        if kind == "sleep" {
            let seconds = self.duration()?;
            self.close()?;
            self.steps.push(Step::Sleep { name, seconds });
            return Ok(None);
        }
        let (step, binding) = match kind {
            "agent" => {
                let step = self.agent(&name, catch)?;
                let binding = if catch {
                    Binding::Output(name)
                } else {
                    Binding::Agent(name)
                };
                (step, binding)
            }
            "invoke" => {
                let mut workflow = None;
                let mut version = None;
                self.fields(|p, key| {
                    match key {
                        "name" => workflow = Some(p.string()?),
                        "version" => version = Some(p.version()?),
                        _ => return Err(format!("Unsupported child workflow field {key}.")),
                    }
                    Ok(())
                })?;
                self.expect(",")?;
                (
                    Step::Invoke {
                        name: name.clone(),
                        workflow: workflow.ok_or("Name the registered child workflow.")?,
                        version: version.ok_or("Pin the child workflow version.")?,
                        from: None,
                        item: self.child_item()?,
                    },
                    Binding::Output(name),
                )
            }
            "wait" => {
                let mut shape = None;
                let mut channel = None;
                let mut timeout_seconds = None;
                self.fields(|p, key| {
                    match key {
                        "returns" => shape = Some(p.schema(0)?),
                        "channel" => channel = Some(Text::source(p.expr(0)?)),
                        "timeout" => timeout_seconds = Some(p.duration()?),
                        _ => return Err(format!("Unsupported wait option {key}.")),
                    }
                    Ok(())
                })?;
                self.outputs
                    .insert(name.clone(), shape.ok_or("Declare wait returns.")?);
                (
                    Step::Wait {
                        name: name.clone(),
                        channel,
                        timeout_seconds,
                    },
                    Binding::Option(name),
                )
            }
            "step" => {
                let mut shape = None;
                self.fields(|p, key| match key {
                    "returns" => {
                        shape = Some(p.schema(0)?);
                        Ok(())
                    }
                    "retry" => p.step_retries(&name),
                    _ => Err(format!("Unsupported step option {key}.")),
                })?;
                self.expect(",")?;
                let shape = shape.ok_or("Declare step returns.")?;
                let step = if let Some((key, access)) = self.store_access()? {
                    if catch {
                        return Err("Use step instead of step.try for the store.".into());
                    }
                    if !access.returns_value() && shape.check(&Value::Null, &name).is_err() {
                        return Err("Use returns: Schema.Void for a store change.".into());
                    }
                    Step::Store {
                        name: name.clone(),
                        key,
                        from: None,
                        access: Some(access),
                    }
                } else {
                    Step::Value {
                        name: name.clone(),
                        value: Text::source(self.effect(true)?),
                        catch,
                    }
                };
                let shape = if catch { Schema::attempt(shape) } else { shape };
                self.outputs.insert(name.clone(), shape);
                (step, Binding::Output(name))
            }
            "ask" => {
                let step = self.ask(&name)?;
                self.outputs.insert(
                    name.clone(),
                    Schema::Struct(BTreeMap::from([
                        ("choice".into(), Schema::String),
                        ("reason".into(), Schema::Optional(Box::new(Schema::String))),
                        ("answeredBy".into(), Schema::String),
                        ("answeredAt".into(), Schema::String),
                    ])),
                );
                (step, Binding::Option(name))
            }
            _ => return Err(format!("Unsupported T3.{kind} step.")),
        };
        self.close()?;
        self.steps.push(step);
        Ok(Some(binding))
    }

    fn ask(&mut self, name: &str) -> Result<Step> {
        let mut title = None;
        let mut choices = None;
        let mut question_kind = None;
        let mut data = None;
        let mut links = None;
        let mut timeout_seconds = None;
        self.fields(|p, key| {
            match key {
                "title" => title = Some(Text::source(p.expr(0)?)),
                "choices" => choices = Some(p.list(Self::choice)?),
                "kind" => question_kind = Some(p.fixed_string()?),
                "data" => data = Some(Arc::new(p.expr(0)?)),
                "links" => links = Some(Arc::new(p.expr(0)?)),
                "timeout" => timeout_seconds = Some(p.duration()?),
                _ => return Err(format!("Unsupported ask option {key}.")),
            }
            Ok(())
        })?;
        Ok(Step::Ask {
            name: name.into(),
            title: title.ok_or("Give the question a title.")?,
            choices: choices.ok_or("Provide choices for the question.")?,
            kind_label: question_kind
                .as_ref()
                .and_then(|kind| self.asks.get(kind).cloned()),
            question_kind,
            data,
            links,
            timeout_seconds,
        })
    }

    fn choice(&mut self) -> Result<Choice> {
        self.trivia();
        if !self.rest().starts_with('{') {
            return self.fixed_string().map(Choice::Text);
        }
        let mut value = None;
        let mut description = None;
        let mut require_reason = false;
        self.fields(|p, key| {
            match key {
                "value" => value = Some(p.fixed_string()?),
                "description" => description = Some(p.fixed_string()?),
                "requireReason" => {
                    require_reason = p
                        .literal()?
                        .as_bool()
                        .ok_or("Use true or false for requireReason.")?
                }
                _ => return Err(format!("Unsupported choice option {key}.")),
            }
            Ok(())
        })?;
        Ok(Choice::Rich {
            value: value.ok_or("A choice needs a value.")?,
            description,
            require_reason,
        })
    }
}
