use super::*;
use gpui_component::input::{Escape, IndentInline, OutdentInline, Textarea, TextareaState};

pub(super) enum Edit {
    New,
    Existing(String),
    Review(usize),
}

pub(super) struct Editor {
    pub(super) name: Entity<InputState>,
    command: Entity<InputState>,
    arguments: Entity<TextareaState>,
    environment: Entity<TextareaState>,
    pub(super) url: Entity<InputState>,
    pub(super) headers: Entity<TextareaState>,
    http: bool,
    original: Option<String>,
    enabled: bool,
    review: bool,
}

fn lines(pairs: &BTreeMap<String, String>) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn references(value: &str, headers: bool) -> Result<BTreeMap<String, String>, String> {
    let mut result = BTreeMap::new();
    let mut names = BTreeSet::new();
    for line in value.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let (key, value) = line
            .split_once('=')
            .ok_or("Use one NAME=${VARIABLE} reference per line.")?;
        let key = key.trim();
        let distinct = if headers {
            key.to_ascii_lowercase()
        } else {
            key.to_owned()
        };
        if !names.insert(distinct) {
            return Err("Enter each name only once.".into());
        }
        result.insert(key.to_owned(), value.trim().to_owned());
    }
    Ok(result)
}

impl Shell {
    pub(super) fn edit_tool(&mut self, edit: Edit, window: &mut Window, cx: &mut Context<Self>) {
        if self.tools.pending.is_some() || !self.tools.loaded {
            return;
        }
        let effective = self.tools.config.effective(self.tools.scope.as_deref());
        let review = matches!(edit, Edit::Review(_));
        let (name, saved) = match edit {
            Edit::New => (None, None),
            Edit::Existing(name) => {
                let Some(server) = effective.servers.get(&name) else {
                    return;
                };
                (Some(name), Some(server))
            }
            Edit::Review(index) => {
                let Some(item) = self
                    .tools
                    .discovered
                    .as_ref()
                    .and_then(|s| s.servers.get(index))
                else {
                    return;
                };
                (Some(item.name.clone()), Some(&item.server))
            }
        };
        let mut command = String::new();
        let mut arguments = String::new();
        let mut environment = String::new();
        let mut url = String::new();
        let mut headers = String::new();
        match saved.map(|s| &s.transport) {
            Some(Transport::Stdio {
                command: binary,
                args,
                env,
            }) => {
                command.clone_from(binary);
                arguments = args.join("\n");
                environment = lines(env);
            }
            Some(Transport::Http {
                url: address,
                headers: fields,
            }) => {
                url.clone_from(address);
                headers = lines(fields);
            }
            Some(Transport::OAuth { .. }) => {
                self.tools.error = Some("Sign out before changing this server’s address.".into());
                cx.notify();
                return;
            }
            _ => {}
        }
        let http = !url.is_empty();
        let mut field = |placeholder: &'static str, text: String| {
            cx.new(|cx| {
                let mut input = InputState::new(window, cx).placeholder(placeholder);
                input.set_value(text, window, cx);
                input
            })
        };
        let label = field("Server name", name.clone().unwrap_or_default());
        let command = field("Executable name or absolute path", command);
        let url = field("https://example.org/mcp", url);
        let mut area = |placeholder: &'static str, text: String| {
            cx.new(|cx| {
                let mut input = TextareaState::new(window, cx)
                    .auto_grow(1, 5)
                    .placeholder(placeholder);
                input.set_value(text, window, cx);
                input
            })
        };
        let arguments = area("One literal argument per line", arguments);
        let environment = area("API_KEY=${MY_API_KEY}", environment);
        let headers = area("Authorization=Bearer ${MY_TOKEN}", headers);
        let focus = match (&name, http) {
            _ if review => &label,
            (None, _) => &label,
            (_, true) => &url,
            _ => &command,
        };
        self.tools.error = None;
        self.tools.remove = None;
        self.page_scroll.set_offset(Point::default());
        focus.focus_handle(cx).focus(window, cx);
        self.tools.editor = Some(Editor {
            name: label,
            original: if review { None } else { name },
            command,
            arguments,
            environment,
            url,
            headers,
            http,
            enabled: !review && saved.is_none_or(|s| s.enabled),
            review,
        });
        cx.notify();
    }

    fn cancel_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tools.pending.is_none() {
            self.tools.editor = None;
            self.tools.error = None;
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }
}

impl Editor {
    pub(super) fn adding(&self) -> bool {
        self.original.is_none()
    }

    pub(super) fn collect(&self, cx: &App) -> Result<(String, Server), String> {
        let name = self
            .original
            .clone()
            .unwrap_or_else(|| self.name.read(cx).value().trim().to_owned());
        let transport = if self.http {
            Transport::Http {
                url: self.url.read(cx).value().trim().to_owned(),
                headers: references(&self.headers.read(cx).value(), true)?,
            }
        } else {
            Transport::Stdio {
                command: self.command.read(cx).value().trim().to_owned(),
                args: self
                    .arguments
                    .read(cx)
                    .value()
                    .lines()
                    .map(str::to_owned)
                    .collect(),
                env: references(&self.environment.read(cx).value(), false)?,
            }
        };
        Ok((
            name,
            Server {
                enabled: self.enabled,
                transport,
            },
        ))
    }

    pub(super) fn view(&self, busy: bool, cx: &Context<Shell>) -> Div {
        let field = |title: &'static str, input: AnyElement| {
            column().gap(px(4.)).child(hint(title)).child(input)
        };
        let input = |state: &Entity<InputState>, title: &'static str| {
            field(
                title,
                Input::new(state)
                    .aria_label(title)
                    .w_full()
                    .disabled(busy)
                    .into_any_element(),
            )
        };
        let area = |state: &Entity<TextareaState>, title: &'static str| {
            field(
                title,
                Textarea::new(state)
                    .aria_label(title)
                    .w_full()
                    .disabled(busy)
                    .into_any_element(),
            )
        };
        let mode = |id: &'static str, title: &'static str, http: bool| {
            button(id, title)
                .small()
                .selected(self.http == http)
                .when(busy, |b| b.off("Saving…"))
                .acts_on((self.name.entity_id(), id))
                .on_click(cx.listener(move |s, _, w, cx| {
                    if let Some(editor) = &mut s.tools.editor {
                        editor.http = http;
                        let target = if http { &editor.url } else { &editor.command };
                        target.focus_handle(cx).focus(w, cx);
                        s.tools.error = None;
                        cx.notify();
                    }
                }))
        };
        column()
            .when(self.review, |d| d.child(hint(
                "This copy will be saved disabled. Check the address or command, add any missing arguments and references, then enable it in Tools."
            )))
            .capture_action(|_: &IndentInline,w,cx| { cx.stop_propagation(); w.focus_next(cx); })
            .capture_action(|_: &OutdentInline,w,cx| { cx.stop_propagation(); w.focus_prev(cx); })
            .capture_action(cx.listener(|s, _: &Escape,w,cx| { cx.stop_propagation(); s.cancel_server(w,cx); }))
            .child(row().child(mode("tools-stdio","Command",false)).child(mode("tools-http","HTTP",true)))
            .child(field("Server name",Input::new(&self.name).aria_label("Server name")
                .w_full().disabled(busy).readonly(!self.adding()).into_any_element()))
            .when(self.http, |d| d
                .child(input(&self.url, "Server URL"))
                .child(area(&self.headers, "Header references")))
            .when(!self.http, |d| d
                .child(input(&self.command, "Executable"))
                .child(area(&self.arguments, "Arguments"))
                .child(area(&self.environment, "Environment references")))
            .child(hint("Use one NAME=${VARIABLE} per line. Never paste credentials into a URL or arguments. Agents start enabled servers on their next session."))
            .child(row().justify_end()
                .child(button("tools-cancel","Cancel").quiet().when(busy,|b|b.off("Saving…"))
                    .acts_on(self.name.entity_id()).on_click(cx.listener(|s,_,w,cx| s.cancel_server(w,cx))))
                .child(button("tools-save",if busy {"Saving…"} else {"Save server"}).main()
                    .when(busy,|b|b.off("Saving…"))
                    .acts_on(self.name.entity_id()).on_click(cx.listener(|s,_,w,cx| s.save_server(w,cx)))))
    }
}
