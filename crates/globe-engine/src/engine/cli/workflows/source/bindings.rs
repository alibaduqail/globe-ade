//! Names for constants, earlier results and their fields. A name never holds
//! a mutable value.
use super::*;
use expression::Node;

#[derive(Clone)]
pub(super) enum Pattern {
    Name(String),
    // A field, or an array position, and its local name.
    Fields(Vec<(String, String)>),
}

impl Pattern {
    pub(super) fn names(&self, name: &str) -> bool {
        match self {
            Self::Name(local) => local == name,
            Self::Fields(fields) => fields.iter().any(|(_, local)| local == name),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct StoreKey {
    key: String,
    schema: Schema,
}

/// How a T3 step uses its key in the shared store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Access {
    Get {
        schema: Arc<StoredSchema>,
        absent: Arc<Expr>,
    },
    Set {
        schema: Arc<StoredSchema>,
        value: Arc<Expr>,
    },
    Delete,
    // Read and write the key as one action. `next` reads the stored value as
    // an Option, and undefined deletes the key. With .pipe the step returns
    // the new value, or `absent` after a delete. Without it, nothing.
    Update {
        schema: Arc<StoredSchema>,
        next: Arc<Expr>,
        absent: Option<Arc<Expr>>,
    },
}

impl Access {
    pub(super) fn returns_value(&self) -> bool {
        matches!(
            self,
            Self::Get { .. }
                | Self::Update {
                    absent: Some(_),
                    ..
                }
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct StoredSchema(Schema);

impl StoredSchema {
    pub(in crate::engine::cli::workflows) fn check(&self, value: &Value, key: &str) -> Result<()> {
        self.0.check(value, key)
    }
}

impl Parser<'_> {
    pub(super) fn pattern(&mut self) -> Result<Pattern> {
        self.trivia();
        if self.rest().starts_with('[') {
            let names = self.list(Self::ident)?;
            return Ok(Pattern::Fields(
                names
                    .into_iter()
                    .enumerate()
                    .map(|(index, name)| (index.to_string(), name))
                    .collect(),
            ));
        }
        if self.rest().starts_with('{') {
            let mut fields = Vec::new();
            self.fields(|p, key| {
                fields.push((key.to_owned(), p.ident()?));
                Ok(())
            })?;
            return Ok(Pattern::Fields(fields));
        }
        self.ident().map(Pattern::Name)
    }

    pub(super) fn bind_pattern(&mut self, pattern: Pattern, binding: Binding) -> Result<()> {
        match pattern {
            Pattern::Name(name) => self.bind(name, binding),
            Pattern::Fields(fields) => {
                for (key, name) in fields {
                    let member = self.member(&binding, key)?;
                    self.bind(name, member)?;
                }
                Ok(())
            }
        }
    }

    fn member(&self, binding: &Binding, key: String) -> Result<Binding> {
        let (source, path) = match binding {
            Binding::Group(members) => {
                return members
                    .get(&key)
                    .cloned()
                    .ok_or_else(|| format!("There is no result {key}."));
            }
            Binding::Agent(name) if key == "value" => return Ok(Binding::Output(name.clone())),
            Binding::Agent(_) => return Err("Only value is available on an agent result.".into()),
            Binding::Option(_) => {
                return Err("Check Option.isNone before reading the fields of an answer.".into());
            }
            Binding::Item(prefix) => {
                let mut path = prefix.clone();
                path.push(key.clone());
                self.shape(&key, binding, &path)?;
                return Ok(Binding::Item(path));
            }
            Binding::Field(source, prefix) => {
                let mut path = prefix.clone();
                path.push(key.clone());
                ((**source).clone(), path)
            }
            other => (other.clone(), vec![key.clone()]),
        };
        if path.len() > 16 {
            return Err("Read at most 16 nested fields.".into());
        }
        if let Binding::Group(_) | Binding::Agent(_) = source {
            return Err("Name the result before reading its fields.".into());
        }
        self.shape(&key, &source, &path)?;
        Ok(Binding::Field(Box::new(source), path))
    }

    // A plain read keeps its source, so a loop can still walk a payload array.
    // Anything else is evaluated once and saved with the run.
    pub(super) fn local(&mut self, pattern: Pattern) -> Result<()> {
        let binding = self.named_value()?;
        self.bind_pattern(pattern, binding)
    }

    pub(super) fn named_value(&mut self) -> Result<Binding> {
        let (value, shape) = self.typed(0)?;
        Ok(match value {
            Expr(Node::Read(Binding::Item(_), path)) => Binding::Item(path),
            Expr(Node::Read(source @ Binding::Option(_), path)) => {
                // Reading the value already needs an answer.
                self.saved(Expr(Node::Read(source, path)), shape)
            }
            Expr(Node::Read(source, path)) if path.is_empty() => source,
            Expr(Node::Read(source, path)) => Binding::Field(Box::new(source), path),
            value => self.saved(value, shape),
        })
    }

    fn saved(&mut self, value: Expr, shape: Schema) -> Binding {
        let name = self.control(None, Action::Let(value));
        self.shapes.insert(name.clone(), shape.bounded());
        Binding::Output(name)
    }

    // A constant, schema or store key above the workflow.
    pub(super) fn declaration(&mut self) -> Result<()> {
        let name = self.ident()?;
        self.expect("=")?;
        let start = self.at;
        let member = self.t3().unwrap_or_default();
        self.at = start;
        let schema = self.eat("Schema")
            || matches!(
                member.as_str(),
                "Tick" | "WebhookRequest" | "Issue" | "PullRequest"
            );
        self.at = start;
        let binding = if schema {
            Binding::Schema(Arc::new(self.schema(0)?))
        } else if member == "store" {
            Binding::Stored(Arc::new(self.store_entry()?))
        } else {
            Binding::Constant(self.expr(0)?.into_constant(&mut self.expanded_bytes)?)
        };
        self.expect(";")?;
        self.bind(name, binding)
    }

    fn store_entry(&mut self) -> Result<StoreKey> {
        if self.t3()? != "store" {
            return Err("Use store.entry with a key and its schema.".into());
        }
        self.expect(".")?;
        self.expect("entry")?;
        self.expect("(")?;
        let key = self.fixed_string()?;
        self.expect(",")?;
        let schema = self.schema(0)?;
        self.close()?;
        Ok(StoreKey { key, schema })
    }

    // Parse entry.get, entry.set(value), entry.update(f) or entry.delete as
    // the whole effect of a step. None means that the effect does not use the
    // store.
    pub(super) fn store_access(&mut self) -> Result<Option<(String, Access)>> {
        let start = self.at;
        let declared = match self.ident() {
            Ok(name) => match self.binding(&name) {
                Some(Binding::Stored(entry)) => Some(Arc::clone(entry)),
                _ => None,
            },
            Err(_) => None,
        };
        let entry = match declared {
            Some(entry) => entry,
            None => {
                self.at = start;
                let member = self.t3().unwrap_or_default();
                self.at = start;
                if member != "store" {
                    return Ok(None);
                }
                Arc::new(self.store_entry()?)
            }
        };
        let schema = Arc::new(StoredSchema(entry.schema.clone()));
        self.expect(".")?;
        let access = match self.ident()?.as_str() {
            "set" => {
                self.expect("(")?;
                let value = Arc::new(self.expr(0)?);
                self.close()?;
                Access::Set { schema, value }
            }
            "delete" => Access::Delete,
            "get" => Access::Get {
                schema,
                absent: Arc::new(self.or_absent(
                    "Write .get.pipe(Effect.map(Option.getOrNull)) to read a store key.",
                )?),
            },
            "update" => {
                self.expect("(")?;
                let next = Arc::new(self.updater(&entry.schema)?);
                self.close()?;
                self.trivia();
                let absent = if self.rest().starts_with('.') {
                    Some(Arc::new(self.or_absent(
                        "Write .update(f).pipe(Effect.map(Option.getOrNull)) to return the new value.",
                    )?))
                } else {
                    None
                };
                Access::Update {
                    schema,
                    next,
                    absent,
                }
            }
            _ => return Err("Use get, set, update or delete on a store entry.".into()),
        };
        Ok(Some((entry.key.clone(), access)))
    }

    // A step result is JSON, so an Option must become a value. This parses
    // .pipe(Effect.map(Option.getOrNull)) and returns what stands for none.
    fn or_absent(&mut self, usage: &'static str) -> Result<Expr> {
        for token in [".", "pipe", "(", "Effect", ".", "map", "(", "Option", "."] {
            self.expect(token).map_err(|_| usage)?;
        }
        let absent = match self.ident()?.as_str() {
            "getOrNull" | "getOrUndefined" => Expr::null(),
            "getOrElse" => {
                self.expect("(")?;
                let (fallback, _) = self.thunk(0)?;
                self.close()?;
                fallback
            }
            _ => return Err("Use Option.getOrNull or Option.getOrElse.".into()),
        };
        self.close()?;
        self.close()?;
        Ok(absent)
    }
}
