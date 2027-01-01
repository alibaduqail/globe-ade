//! The `onEnd` option: `(payload, end) => effect`, one store access or one
//! computed value that runs after the run ends. It reads the payload, how the
//! run ended and the constants above the workflow, never a name from the body.
use super::*;

const FORM: &str = "Write onEnd as (payload, end) => one store access, Effect.succeed, Effect.sync, Effect.try or Effect.void.";

impl Schema {
    /// What `end` holds: the run's id, how it ended and why.
    pub(super) fn run_end() -> Self {
        Self::Struct(BTreeMap::from([
            ("id".into(), Self::String),
            (
                "outcome".into(),
                Self::Literals(
                    ["completed", "stopped", "skipped", "cancelled"]
                        .into_iter()
                        .map(Value::from)
                        .collect(),
                ),
            ),
            ("reason".into(), Self::Optional(Box::new(Self::String))),
        ]))
    }
}

impl Parser<'_> {
    // The body's names are bound later, so only the constants above the
    // workflow are in the outer scope here.
    pub(super) fn on_end(&mut self) -> Result<Step> {
        if self.payload.is_none() {
            return Err("Declare payload before onEnd.".into());
        }
        self.outer_scopes.push(std::mem::take(&mut self.bindings));
        let step = self.end_effect();
        self.bindings = self.outer_scopes.pop().expect("saved onEnd scope");
        step
    }

    fn end_effect(&mut self) -> Result<Step> {
        self.trivia();
        if !self.rest().starts_with('(') {
            return Err(FORM.into());
        }
        self.expect("(")?;
        if !self.eat(")") {
            let payload = self.ident()?;
            self.bind(payload, Binding::Payload)?;
            if self.eat(",") && !self.rest_closes() {
                let end = self.ident()?;
                self.bind(end, Binding::End)?;
            }
            self.close()?;
        }
        self.fat_arrow()?;
        let name = super::super::ending::NAME.to_owned();
        if let Some((key, access)) = self.store_access()? {
            return Ok(Step::Store {
                name,
                key,
                from: None,
                access: Some(access),
            });
        }
        self.trivia();
        if !self.rest().starts_with("Effect") {
            return Err(FORM.into());
        }
        Ok(Step::Value {
            name,
            value: Text::source(self.effect(true)?),
            catch: false,
        })
    }
}
