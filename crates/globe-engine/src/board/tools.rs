//! The tools that agents call. One table says who has which tool, what a CLI is
//! told of it, and what a call may hold.

use super::{
    Board, By, TaskId, Team,
    conductor::page,
    fact::{Agent, Fact, TaskState},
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
    RequestId,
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
    /// The main agent and a worker, respectively.
    has: [bool; 2],
    fields: &'static [Field],
}

const TOOLS: [Tool; 6] = [
    Tool {
        name: "board_read",
        has: [true, true],
        fields: &[
            optional("task", Kind::Number),
            optional("after", Kind::Number),
        ],
    },
    Tool {
        name: "board_post",
        has: [true, true],
        fields: &[
            field("text", Kind::Text),
            optional("task", Kind::Number),
            optional("reply", Kind::Number),
        ],
    },
    Tool {
        name: "task_assign",
        has: [true, false],
        fields: &[
            field("clientRequestId", Kind::RequestId),
            field("seat", Kind::Text),
            field("title", Kind::Text),
            field("text", Kind::Text),
        ],
    },
    Tool {
        name: "task_review",
        has: [true, false],
        fields: &[
            field("task", Kind::Number),
            field("verdict", Kind::Choice(&["done", "send_back", "drop"])),
            field("text", Kind::Text),
        ],
    },
    Tool {
        name: "ask_user",
        has: [true, false],
        fields: &[field("text", Kind::Text), field("options", Kind::Texts)],
    },
    Tool {
        name: "task_report",
        has: [false, true],
        fields: &[
            field("state", Kind::Choice(&["ready", "blocked"])),
            field("text", Kind::Text),
        ],
    },
];

impl Tool {
    fn is_for(&self, who: Who) -> bool {
        let [main, sub] = self.has;
        match who {
            Who::Agent(Agent::Main) => main,
            Who::Agent(Agent::Task(_)) => sub,
            Who::Thread => false,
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
                Kind::RequestId => json!({"type": "string","minLength": 1, "maxLength": 128, "pattern": "^[A-Za-z0-9_-]+$", "description": about}),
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
                Kind::RequestId => (
                    value.as_str().is_some_and(|id| {
                        (1..=128).contains(&id.len())
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    }),
                    "1 to 128 letters, digits, dashes or underscores".into(),
                ),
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
        self.call_id(who, tool, arguments, &Uuid::new_v4().to_string())
    }

    /// The host binds each dispatch ID to its originating thread. Assignments
    /// also need a stable ID when the agent retries via a new dispatch.
    pub fn call_id(
        &mut self,
        who: Who,
        tool: &str,
        arguments: &Value,
        id: &str,
    ) -> Result<String, String> {
        if id.trim().is_empty() || id.len() > 256 || id.chars().any(char::is_control) {
            return Err("Use a nonempty dispatch ID of at most 256 bytes.".into());
        }
        if let Who::Agent(Agent::Task(id)) = who
            && !self
                .state
                .open_task(id)
                .is_ok_and(|task| task.cloud.is_none())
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
        let Who::Agent(agent) = who else {
            return Err(words::STRANGER.into());
        };
        let by = By::from(agent);
        let mut task = given.number("task").map(TaskId);
        if let Agent::Task(own) = agent {
            if task.is_some_and(|task| task != own) {
                return Err(words::own_task(own));
            }
            task = Some(own);
        }
        let id = format!("tool:{id}");
        match tool.name {
            "board_read" => self.read(agent, task, given.number("after")),
            "board_post" => {
                let seq = self.write_tool(&id, by, self.post(task, text, given.number("reply")))?;
                Ok(format!("Posted as #{seq}."))
            }
            "task_assign" => self.assign(
                given.text("clientRequestId"),
                given.text("seat"),
                given.text("title"),
                text,
            ),
            "task_review" => {
                let task = task.unwrap_or(TaskId(0));
                let to = match given.text("verdict") {
                    "done" => TaskState::Done,
                    "send_back" => TaskState::Assigned,
                    _ => TaskState::Dropped,
                };
                self.move_task(&id, by, task, to, text)?;
                Ok(format!("Task {task} is now {}.", words::state(to)))
            }
            "ask_user" => {
                let options = given.texts("options");
                self.write_tool(&id, by, Fact::Asked { text, options })?;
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
                self.move_task(&id, by, own, to, text)?;
                Ok(words::REPORTED.into())
            }
            _ => Err("The board has no such tool.".into()),
        }
    }

    fn write_tool(&mut self, id: &str, by: By, mut fact: Fact) -> Result<u64, String> {
        let Some(seq) = self.request(by, id) else {
            return self.add_as(id, by, fact);
        };
        let previous = self.state.posts.get(&seq).ok_or(words::CONFLICT)?;
        // Mention flags are computed from the user name at the time of posting.
        match (&mut fact, &previous.fact) {
            (
                Fact::Posted { needs_user, .. },
                Fact::Posted {
                    needs_user: was, ..
                },
            )
            | (
                Fact::Moved { needs_user, .. },
                Fact::Moved {
                    needs_user: was, ..
                },
            ) => {
                *needs_user = *was;
            }
            _ => {}
        }
        if fact != previous.fact {
            return Err(words::CONFLICT.into());
        }
        Ok(seq)
    }

    fn move_task(
        &mut self,
        id: &str,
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
        self.write_tool(id, by, fact)
    }

    fn assign(
        &mut self,
        request: &str,
        seat: &str,
        title: &str,
        text: String,
    ) -> Result<String, String> {
        let id = format!("assign:{request}");
        if let Some(seq) = self.request(By::Main, &id) {
            let task = self.state.tasks.get(&TaskId(seq)).ok_or(words::CONFLICT)?;
            if task.seat != seat || task.title != title.trim() || task.text != text {
                return Err(words::CONFLICT.into());
            }
            return Ok(words::assigned(seq, &task.name));
        }
        let cloud = self.team.cloud.iter().find(|known| known.name == seat);
        if cloud.is_none() && !self.team.seats.iter().any(|known| known.name == seat) {
            return Err(words::no_seat(seat, &self.team));
        }
        let name = self.free_name(seat);
        let fact = Fact::Assigned {
            cloud: cloud.cloned(),
            seat: seat.into(),
            name: name.clone(),
            title: title.trim().into(),
            text,
        };
        let id = self.add_as(&id, By::Main, fact)?;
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
        let in_turn = state.running.contains(&who);
        let entries: Vec<u64> = seqs
            .into_iter()
            .filter(|seq| unread.get(seq).is_some_and(|wakes| in_turn || !wakes))
            .collect();
        if !entries.is_empty() {
            self.add(who.into(), Fact::Read { entries })?;
        }
        Ok(parts.join("\n\n"))
    }

    /// The posts of a task or of `#main-chat`: the first ones after a number,
    /// or else the last ones.
    fn history(&self, task: Option<TaskId>, after: Option<u64>) -> (Vec<u64>, Option<String>) {
        use std::ops::Bound::{Excluded, Unbounded};
        let state = &self.state;
        let start = after.map_or(Unbounded, Excluded);
        let here = state
            .posts
            .range((start, Unbounded))
            .filter_map(|(seq, post)| (post.task == task).then_some(*seq));
        let count = here.clone().count();
        match after {
            Some(after) => {
                let seqs = page(state, here);
                let last = seqs.last().copied().unwrap_or(after);
                let left = words::left_after(count - seqs.len(), last);
                (seqs, left)
            }
            None => {
                let mut seqs = page(state, here.rev());
                seqs.reverse();
                let left = words::left_before(count - seqs.len());
                (seqs, left)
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
    /// calls a sub-agent.
    pub fn instructions(&self, who: Who, name: &str) -> String {
        let role = match who {
            Who::Agent(Agent::Main) => words::Role::Main,
            Who::Agent(Agent::Task(id)) => words::Role::Sub(id, name),
            Who::Thread => return String::new(),
        };
        words::instructions(role, &self.team, &self.user, self.git, self.memory_text())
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
