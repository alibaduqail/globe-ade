//! The tools that agents call. One table says who has which tool, what a CLI is
//! told of it, and what a call may hold.

use super::{
    Board, By, TaskId, Team,
    conductor::page,
    fact::{Agent, Fact, TaskState},
    state::State,
    words,
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

/// Who calls a tool. The host knows it from the agent's key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    Agent(Agent),
    /// A chat of the space that the board didn't start.
    Thread,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Number,
    Texts,
    Choice(&'static [&'static str]),
}

struct Field {
    name: &'static str,
    kind: Kind,
    required: bool,
}

const fn field(name: &'static str, kind: Kind) -> Field {
    let required = true;
    Field {
        name,
        kind,
        required,
    }
}

const fn optional(name: &'static str, kind: Kind) -> Field {
    Field {
        name,
        kind,
        required: false,
    }
}

struct Tool {
    name: &'static str,
    /// The main agent, a sub-agent, another thread.
    has: [bool; 3],
    fields: &'static [Field],
}

const TOOLS: [Tool; 8] = [
    Tool {
        name: "board_read",
        has: [true, true, false],
        fields: &[
            optional("task", Kind::Number),
            optional("after", Kind::Number),
        ],
    },
    Tool {
        name: "board_post",
        has: [true, true, false],
        fields: &[
            field("text", Kind::Text),
            optional("task", Kind::Number),
            optional("reply", Kind::Number),
        ],
    },
    Tool {
        name: "task_assign",
        has: [true, false, false],
        fields: &[
            field("seat", Kind::Text),
            field("title", Kind::Text),
            field("text", Kind::Text),
        ],
    },
    Tool {
        name: "task_review",
        has: [true, false, false],
        fields: &[
            field("task", Kind::Number),
            field("verdict", Kind::Choice(&["done", "send_back", "drop"])),
            field("text", Kind::Text),
        ],
    },
    Tool {
        name: "ask_user",
        has: [true, false, false],
        fields: &[field("text", Kind::Text), field("options", Kind::Texts)],
    },
    Tool {
        name: "task_report",
        has: [false, true, false],
        fields: &[
            field("state", Kind::Choice(&["ready", "blocked"])),
            field("text", Kind::Text),
        ],
    },
    Tool {
        name: "remember",
        has: [true, false, true],
        fields: &[field("note", Kind::Text)],
    },
    Tool {
        name: "memory_save",
        has: [true, false, false],
        fields: &[field("text", Kind::Text)],
    },
];

impl Tool {
    fn is_for(&self, who: Who) -> bool {
        let [main, sub, other] = self.has;
        match who {
            Who::Agent(Agent::Main) => main,
            Who::Agent(Agent::Task(_)) => sub,
            Who::Thread => other,
        }
    }

    fn takes(&self) -> String {
        let names: Vec<&str> = self.fields.iter().map(|field| field.name).collect();
        names.join(", ")
    }
}

/// The tools that `who` may use, as MCP lists them.
pub fn tools(who: Who) -> Value {
    let mine = TOOLS.iter().filter(|tool| tool.is_for(who));
    mine.map(|tool| {
        let fields = tool.fields.iter().map(|field| {
            let about = words::field(tool.name, field.name);
            let schema = match field.kind {
                Kind::Text => json!({"type": "string", "description": about}),
                Kind::Number => json!({"type": "integer", "minimum": 0, "description": about}),
                Kind::Texts => json!({
                    "type": "array", "items": {"type": "string"},
                    "minItems": 2, "maxItems": 4, "description": about,
                }),
                Kind::Choice(of) => json!({"type": "string", "enum": of, "description": about}),
            };
            (field.name.to_owned(), schema)
        });
        let required = tool.fields.iter().filter(|field| field.required);
        json!({
            "name": tool.name,
            "description": words::tool(tool.name),
            "inputSchema": {
                "type": "object",
                "properties": fields.collect::<Map<_, _>>(),
                "required": required.map(|field| field.name).collect::<Vec<_>>(),
                "additionalProperties": false,
            },
        })
    })
    .collect()
}

/// Arguments that were checked against the tool's fields.
struct Arguments<'a>(&'a Map<String, Value>);

impl<'a> Arguments<'a> {
    fn check(tool: &Tool, given: &'a Map<String, Value>) -> Result<Self, String> {
        let name = tool.name;
        let known = |key: &String| tool.fields.iter().any(|field| field.name == key);
        if given.keys().any(|key| !known(key)) {
            return Err(format!(
                "{name} got a field that it doesn't have. It takes: {}.",
                tool.takes()
            ));
        }
        for Field {
            name: field,
            kind,
            required,
        } in tool.fields
        {
            let value = match given.get(*field) {
                None | Some(Value::Null) if !required => continue,
                value => value.unwrap_or(&Value::Null),
            };
            let (fits, wants) = match kind {
                Kind::Text => (value.is_string(), "a text".into()),
                Kind::Number => (value.is_u64(), "a whole number, such as 12".into()),
                Kind::Texts => {
                    let all = value.as_array();
                    let all = all.is_some_and(|all| all.iter().all(Value::is_string));
                    (all, "a list of texts".into())
                }
                Kind::Choice(of) => {
                    let fits = value.as_str().is_some_and(|value| of.contains(&value));
                    (fits, format!("one of: {}", of.join(", ")))
                }
            };
            if !fits {
                return Err(format!("{name} needs `{field}` to be {wants}."));
            }
        }
        Ok(Self(given))
    }

    fn text(&self, field: &str) -> &'a str {
        self.0.get(field).and_then(Value::as_str).unwrap_or("")
    }

    fn number(&self, field: &str) -> Option<u64> {
        self.0.get(field).and_then(Value::as_u64)
    }

    fn texts(&self, field: &str) -> Vec<String> {
        let all = self.0.get(field).and_then(Value::as_array);
        let texts = all.into_iter().flatten().filter_map(Value::as_str);
        texts.map(String::from).collect()
    }
}

impl Board {
    /// Runs a tool for an agent. Either result is text for that agent.
    pub fn call(&mut self, who: Who, tool: &str, arguments: &Value) -> Result<String, String> {
        self.call_as(who, tool, arguments, None)
    }

    pub(super) fn call_as(
        &mut self,
        who: Who,
        tool: &str,
        arguments: &Value,
        id: Option<&str>,
    ) -> Result<String, String> {
        if let Who::Agent(Agent::Task(id)) = who
            && self.state.open_task(id).is_err()
        {
            return Err(words::CLOSED.into());
        }
        let Some(tool) = TOOLS.iter().find(|known| known.name == tool) else {
            return Err("The board has no such tool.".into());
        };
        if !tool.is_for(who) {
            return Err(match who {
                Who::Agent(Agent::Main) => words::NOT_FOR_MAIN,
                Who::Agent(Agent::Task(_)) => words::NOT_FOR_SUB,
                Who::Thread => words::STRANGER,
            }
            .into());
        }
        let none = Map::new();
        let given = match arguments {
            Value::Null => &none,
            Value::Object(given) => given,
            _ => {
                return Err(format!(
                    "{} needs an object with: {}.",
                    tool.name,
                    tool.takes()
                ));
            }
        };
        let given = Arguments::check(tool, given)?;
        let text = given.text("text").to_owned();
        let agent = match who {
            Who::Agent(agent) => agent,
            Who::Thread => {
                self.remember(given.text("note"))?;
                return Ok(words::NOTED.into());
            }
        };
        let by = By::from(agent);
        let task = given.number("task").map(TaskId);
        match tool.name {
            "board_read" => self.read(agent, task, given.number("after")),
            "board_post" => {
                // A sub-agent writes in its own task without having to name it.
                let task = match agent {
                    Agent::Task(own) => Some(task.unwrap_or(own)),
                    Agent::Main => task,
                };
                let fact = self.post(task, text, given.number("reply"));
                let seq = self.add_call(id, by, fact)?;
                Ok(format!("Posted as #{seq}."))
            }
            "task_assign" => self.assign(by, given.text("seat"), given.text("title"), text),
            "task_review" => {
                let task = task.unwrap_or(TaskId(0));
                let to = match given.text("verdict") {
                    "done" => TaskState::Done,
                    "send_back" => TaskState::Assigned,
                    _ => TaskState::Dropped,
                };
                self.move_task(id, by, task, to, text)?;
                Ok(format!("Task {task} is now {}.", words::state(to)))
            }
            "ask_user" => {
                let options = given.texts("options");
                self.add(by, Fact::Asked { text, options })?;
                Ok(words::ASKED.into())
            }
            "task_report" => {
                let Agent::Task(own) = agent else {
                    return Err(words::NOT_FOR_MAIN.into());
                };
                let to = match given.text("state") {
                    "ready" => TaskState::Ready,
                    _ => TaskState::Blocked,
                };
                self.move_task(id, by, own, to, text)?;
                Ok(words::REPORTED.into())
            }
            "remember" => {
                self.remember(given.text("note"))?;
                Ok(words::NOTED.into())
            }
            _ => {
                self.save_memory(&text, None)?;
                Ok("The project memory is replaced.".into())
            }
        }
    }

    fn add_call(&mut self, id: Option<&str>, by: By, fact: Fact) -> Result<u64, String> {
        match id {
            Some(id) => self.add_as(id, by, fact),
            None => self.add(by, fact),
        }
    }

    fn move_task(
        &mut self,
        id: Option<&str>,
        by: By,
        task: TaskId,
        to: TaskState,
        text: String,
    ) -> Result<u64, String> {
        let needs_user = super::mention::mentions(&text, &self.user);
        let fact = Fact::Moved {
            task,
            to,
            text,
            needs_user,
        };
        self.add_call(id, by, fact)
    }

    fn assign(&mut self, by: By, seat: &str, title: &str, text: String) -> Result<String, String> {
        let cloud = self
            .team
            .cloud
            .iter()
            .find(|known| known.name == seat)
            .cloned();
        if cloud.is_none() && !self.team.seats.iter().any(|known| known.name == seat) {
            return Err(words::no_seat(seat, &self.team));
        }
        let name = self.free_name(seat);
        let fact = Fact::Assigned {
            cloud,
            seat: seat.into(),
            name: name.clone(),
            title: title.trim().into(),
            text,
        };
        let id = self.add(by, fact)?;
        Ok(words::assigned(id, &name))
    }

    /// The seat's name, or with a number if an open task already has it.
    fn free_name(&self, seat: &str) -> String {
        let open: Vec<&str> = self
            .state
            .open_tasks()
            .map(|(_, task)| task.name.as_str())
            .collect();
        let others = self
            .team
            .seats
            .iter()
            .map(|other| other.name.as_str())
            .chain(self.team.cloud.iter().map(|other| other.name.as_str()));
        let others: Vec<&str> = others.filter(|other| *other != seat).collect();
        let mut name = seat.to_owned();
        let mut n = 1;
        while open.contains(&&*name) || others.contains(&&*name) || name == self.user.to_lowercase()
        {
            n += 1;
            name = format!("{seat}-{n}");
        }
        name
    }

    fn read(
        &mut self,
        who: Agent,
        task: Option<TaskId>,
        after: Option<u64>,
    ) -> Result<String, String> {
        let state = &self.state;
        let unread = state.unread(who);
        let mut parts = Vec::new();
        let (seqs, left) = if task.is_none() && after.is_none() {
            let open = state
                .open_tasks()
                .map(|(id, task)| words::task_line(id, task));
            let open: Vec<String> = open.collect();
            parts.push(match open.is_empty() {
                true => "No task is open.".into(),
                false => open.join("\n"),
            });
            let seqs = page(state, unread.keys().copied());
            let left = unread.len() - seqs.len();
            if seqs.is_empty() {
                parts.push("Nothing new.".into());
            }
            (seqs, words::left_unread(left))
        } else {
            if let Some(id) = task {
                let Some(task) = state.tasks.get(&id) else {
                    return state.open_task(id).map(|_| String::new());
                };
                parts.push(words::task_line(id, task));
            }
            self.history(task, after)
        };
        if !seqs.is_empty() {
            parts.push(words::posts(state, &seqs));
        }
        parts.extend(left);
        let entries: Vec<u64> = seqs
            .into_iter()
            .filter(|seq| unread.contains_key(seq))
            .collect();
        if !entries.is_empty() {
            self.add(who.into(), Fact::Read { entries })?;
        }
        Ok(parts.join("\n\n"))
    }

    /// The posts of a task or of `#main-chat`: the first ones after a number,
    /// or else the last ones.
    fn history(&self, task: Option<TaskId>, after: Option<u64>) -> (Vec<u64>, Option<String>) {
        let state: &State = &self.state;
        let here = |seq: &u64| state.posts.get(seq).is_some_and(|post| post.task == task);
        let all: Vec<u64> = state.posts.keys().copied().filter(here).collect();
        match after {
            Some(after) => {
                let later = || all.iter().copied().filter(|seq| *seq > after);
                let seqs = page(state, later());
                let left = later().count() - seqs.len();
                let last = seqs.last().copied().unwrap_or(after);
                (seqs, words::left_after(left, last))
            }
            None => {
                let mut seqs = page(state, all.iter().rev().copied());
                seqs.reverse();
                let left = all.len() - seqs.len();
                (seqs, words::left_before(left))
            }
        }
    }

    /// What new chats of the space are told, as it is now.
    pub fn brief(&self) -> Brief {
        Brief {
            team: self.team.clone(),
            user: self.user.clone(),
            git: self.git,
            memory: self.memory().ok(),
        }
    }
}

/// What the chats of a space are told of their role and the project memory. It
/// stands apart from the board, so that nobody waits for the disk to start one.
#[derive(Clone, Debug, PartialEq)]
pub struct Brief {
    team: Team,
    user: String,
    git: bool,
    /// Absent when it couldn't be read.
    memory: Option<String>,
}

impl Brief {
    /// What a chat of `who` is told when it begins. `name` is what the board
    /// calls a sub-agent. Permissions are those of the chat that is starting.
    pub fn instructions(&self, who: Who, name: &str, permissions: super::Permissions) -> String {
        let role = match who {
            Who::Agent(Agent::Main) => words::Role::Main,
            Who::Agent(Agent::Task(id)) => words::Role::Sub(id, name, permissions),
            Who::Thread => words::Role::Other,
        };
        words::instructions(role, &self.team, &self.user, self.git, self.memory_text())
    }

    /// The current seats for a resumed turn of the main agent.
    pub fn seats(&self) -> String {
        words::seats(&self.team)
    }

    /// The message that brings a running chat the project memory.
    pub fn memory_message(&self) -> String {
        words::memory_message(self.memory_text())
    }

    /// Tells one text of the memory from another. An empty one has an empty
    /// version, like a chat that was never given any. One that couldn't be read
    /// has none, and no chat hears of it.
    pub fn version(&self) -> Option<String> {
        let memory = self.memory.as_ref()?;
        Some(match memory.trim().is_empty() {
            true => String::new(),
            false => Uuid::new_v5(&Uuid::NAMESPACE_OID, memory.as_bytes()).to_string(),
        })
    }

    /// Nothing when it couldn't be read.
    pub fn memory(&self) -> Option<&str> {
        self.memory.as_deref()
    }

    fn memory_text(&self) -> &str {
        self.memory.as_deref().unwrap_or(words::MEMORY_UNREAD)
    }
}
