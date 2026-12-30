use super::*;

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
            let value = self.succeed()?;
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

    fn succeed(&mut self) -> Result<Expr> {
        self.expect("Effect")?;
        self.expect(".")?;
        self.expect("succeed")?;
        self.expect("(")?;
        let value = self.expr(0)?;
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
                self.expect("(")?;
                let test = self.expr(0)?;
                self.expect(")")?;
                let block = self.eat("{");
                self.expect("return")?;
                let action = self.terminal()?;
                self.end_statement()?;
                if block {
                    self.expect("}")?;
                }
                self.control(Some(test), action);
            } else if self.eat("return") {
                let action = self.terminal()?;
                self.control(None, action);
                ended = true;
                self.end_statement()?;
            } else {
                let variable = if self.eat("const") {
                    if !braced {
                        return Err("Use braces around a loop body with declarations.".into());
                    }
                    let name = self.ident()?;
                    self.expect("=")?;
                    Some(name)
                } else {
                    None
                };
                self.expect("yield")?;
                self.yield_star()?;
                let kind = self.t3()?;
                self.expect("(")?;
                let directive: Option<fn(Expr) -> Action> = match kind.as_str() {
                    "title" => Some(Action::Title),
                    "tags" => Some(Action::Tags),
                    "subject" => Some(Action::Subject),
                    "stop" => Some(Action::Stop),
                    "skip" => Some(Action::Skip),
                    _ => None,
                };
                if let Some(directive) = directive {
                    if variable.is_some() {
                        return Err(format!("{kind} does not return a value."));
                    }
                    let value = self.expr(0)?;
                    self.close()?;
                    ended = matches!(kind.as_str(), "stop" | "skip");
                    self.control(None, directive(value));
                } else {
                    self.step(&kind, variable)?;
                }
                self.end_statement()?;
            }
            if !braced {
                break;
            }
        }
        Ok(ended)
    }

    fn for_of(&mut self) -> Result<bool> {
        if self.outer_scopes.len() >= 16 {
            return Err("Loops may be nested at most 16 levels.".into());
        }
        self.expect("(")?;
        self.expect("const")?;
        let name = self.ident()?;
        self.expect("of")?;
        self.trivia();
        let items = if self.rest().starts_with('[') {
            self.list(|p| p.expr(0)?.into_literal())?
        } else {
            self.count_term()?;
            let variable = self.ident()?;
            if variable == name {
                return Err("Use a different name for the loop item and its array.".into());
            }
            match self.binding(&variable) {
                Some(Binding::Payload) => return self.input_loop(name, Vec::new()),
                Some(Binding::Item(path)) => return self.input_loop(name, path.clone()),
                Some(Binding::Constant(value)) => {
                    value.as_array().ok_or("Loop over an array.")?.clone()
                }
                _ => return Err("Loop over a literal, imported or payload array.".into()),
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

    fn input_loop(&mut self, name: String, mut path: Vec<String>) -> Result<bool> {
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
        name: String,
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
            self.bind(name.clone(), item)?;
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

    fn control(&mut self, condition: Option<Expr>, action: Action) {
        self.steps.push(Step::Control {
            name: format!("__body_{}", self.steps.len()),
            action: Arc::new(Control { condition, action }),
        });
    }

    fn terminal(&mut self) -> Result<Action> {
        let start = self.at;
        self.trivia();
        if self.rest().starts_with([';', '}']) {
            return Ok(Action::Return(Expr::null()));
        }
        if self.text[start..self.at].contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
            return Err("Put the return expression on the same line as return.".into());
        }
        if !self.eat("yield") {
            return self.expr(0).map(Action::Return);
        }
        self.yield_star()?;
        let kind = self.t3()?;
        self.expect("(")?;
        let reason = self.expr(0)?;
        self.close()?;
        match kind.as_str() {
            "stop" => Ok(Action::Stop(reason)),
            "skip" => Ok(Action::Skip(reason)),
            _ => Err("Return a JSON value or yield* stop(...) or skip(...).".into()),
        }
    }

    fn step(&mut self, kind: &str, variable: Option<String>) -> Result<()> {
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
            if variable.is_some() {
                return Err("A sleep does not return a value.".into());
            }
            let seconds = self.duration()?;
            self.close()?;
            self.steps.push(Step::Sleep { name, seconds });
            return Ok(());
        }
        let (step, binding) = match kind {
            "agent" => (self.agent(&name)?, Binding::Agent(name)),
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
                    _ => Err(format!("Unsupported step option {key}.")),
                })?;
                self.expect(",")?;
                let value = Text::source(self.succeed()?);
                self.outputs
                    .insert(name.clone(), shape.ok_or("Declare step returns.")?);
                (
                    Step::Value {
                        name: name.clone(),
                        value,
                    },
                    Binding::Output(name),
                )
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
        if let Some(name) = variable {
            self.bind(name, binding)?;
        }
        self.steps.push(step);
        Ok(())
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
                "kind" => question_kind = Some(p.string()?),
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
            return self.string().map(Choice::Text);
        }
        let mut value = None;
        let mut description = None;
        let mut require_reason = false;
        self.fields(|p, key| {
            match key {
                "value" => value = Some(p.string()?),
                "description" => description = Some(p.string()?),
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
