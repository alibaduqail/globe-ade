//! Connecting another tracker to this project. Nothing is contacted or saved until Connect.
//! A tracker on the user's own server is chosen only here, at the address typed into the form.
use super::*;
use globe_core::git::issues::Connection;
use std::path::PathBuf;

pub(super) type Place = (Service, String, String);

pub(super) struct Opened {
    client: Result<Client, String>,
    views: Result<Views, String>,
    suggestion: Option<Place>,
}

pub(super) struct Form {
    service: Service,
    site: Entity<InputState>,
    scope: Entity<InputState>,
    email: Entity<InputState>,
    token: Entity<InputState>,
    removing: bool,
}

impl Form {
    fn new(
        service: Service,
        suggestion: Option<&Place>,
        w: &mut Window,
        cx: &mut Context<Shell>,
    ) -> Self {
        let (site, scope) = suggestion
            .filter(|(suggested, ..)| *suggested == service)
            .map_or_else(Default::default, |(_, site, scope)| {
                (site.clone(), scope.clone())
            });
        let mut field = |hint: &'static str, value: String| {
            cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder(hint)
                    .default_value(value)
            })
        };
        Self {
            service,
            site: field(service.site_label().unwrap_or_default(), site),
            scope: field(service.scope_label(), scope),
            email: field("Email of your Atlassian account", String::new()),
            token: cx.new(|cx| {
                InputState::new(w, cx)
                    .masked(true)
                    .placeholder("API token, or op://vault/item/field")
            }),
            removing: false,
        }
    }
}

/// Where to make a token, and what it must be allowed to do.
fn advice(service: Service) -> &'static str {
    match service {
        Service::Linear => {
            "In Linear, open Settings → Security & access and create a personal API key that can read and write."
        }
        Service::Jira => {
            "In your Atlassian account, open Security → API tokens and create a token without scopes. Globe sends it only to this site."
        }
        Service::Azure => {
            "In Azure DevOps, open User settings → Personal access tokens. Allow Work Items (Read & write) and Project and Team (Read) for this organization."
        }
        Service::Bitbucket => {
            "Atlassian removed issues from Bitbucket Cloud in August 2026, so Globe works with its pull requests. Create an Atlassian API token with scopes for Bitbucket that can read your user and the repository, and read and write pull requests."
        }
        Service::JiraDataCenter => {
            "In Jira, open your profile → Personal Access Tokens and create a token. Globe sends it only to the address you enter, over HTTPS with your system's certificate checks, never through a proxy or a redirect."
        }
        Service::AzureServer => {
            "Enter the address of the collection, as in your browser. In Azure DevOps Server, open User settings → Personal access tokens and allow Work Items (Read & write) and Project and Team (Read). Globe sends the token only to this address, over HTTPS, never through a proxy or a redirect."
        }
        Service::BitbucketDataCenter => {
            "In Bitbucket, open Manage account → HTTP access tokens. Allow Repository read, or Repository write to edit pull requests that others opened. Globe sends the token only to the address you enter, over HTTPS, never through a proxy or a redirect."
        }
    }
}

/// The repository's own tracker, unless this project was connected to another one.
pub(super) fn open(
    subject: &Subject,
    root: Option<&Path>,
    #[cfg(test)] program: Option<PathBuf>,
) -> Opened {
    #[cfg(test)]
    let transport = || -> Result<PathBuf, String> {
        program
            .clone()
            .ok_or_else(|| "A tracker fixture is required.".into())
    };
    #[cfg(not(test))]
    let transport = globe_core::git::issues::curl;
    let workspace = &subject.workspace;
    let client = root
        .map_or(Ok(None), |root| {
            Client::connected(workspace, root, transport)
        })
        .and_then(|connected| match connected {
            Some(client) => Ok(client),
            #[cfg(test)]
            None => Client::with_program(workspace, transport()?),
            #[cfg(not(test))]
            None => Client::open(workspace),
        });
    let views = match (&client, root) {
        (Ok(client), Some(root)) => Views::load(root, client.target()),
        _ => Err("Save views after setting up a local profile.".into()),
    };
    Opened {
        client,
        views,
        suggestion: Connection::suggest(workspace),
    }
}

impl Shell {
    pub(super) fn tracker_root(&self) -> Option<PathBuf> {
        self.preferences
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned)
    }

    pub(super) fn tracker_opened(&mut self, opened: Opened, cx: &mut Context<Self>) {
        let state = &mut self.issues;
        state.connect = None;
        state.listing = None;
        state.detail = None;
        state.editor = None;
        state.review = None;
        state.views = None;
        state.views_error = None;
        state.suggestion = opened.suggestion;
        match opened.views {
            Ok(views) => state.views = Some(views),
            Err(why) => state.views_error = Some(why),
        }
        match opened.client {
            Ok(client) => {
                state.client = Some(client);
                self.list_issues(Filter::default(), 1, cx);
            }
            Err(why) => {
                state.client = None;
                state.error = Some(why);
            }
        }
    }

    fn show_tracker(&mut self, service: Option<Service>, w: &mut Window, cx: &mut Context<Self>) {
        if self.issues.busy() || !self.issue_current(cx) {
            return;
        }
        let suggestion = self.issues.suggestion.as_ref();
        let service = service
            .or_else(|| self.issues.client.as_ref().and_then(Client::service))
            .or_else(|| suggestion.map(|(service, ..)| *service))
            .unwrap_or(Service::Linear);
        let form = Form::new(service, suggestion, w, cx);
        let first = if service.site_label().is_some() {
            &form.site
        } else {
            &form.scope
        };
        first.focus_handle(cx).focus(w, cx);
        self.issues.connect = Some(form);
        self.issues.error = None;
        self.issues.notice = None;
        self.issues.bump();
        cx.notify();
    }

    fn connect_tracker(&mut self, revision: Serial, cx: &mut Context<Self>) {
        if self.issues.revision != revision.0 {
            return;
        }
        let (Some(form), Some(subject), Some(root)) = (
            &self.issues.connect,
            self.issues.subject.clone(),
            self.tracker_root(),
        ) else {
            return;
        };
        let text = |field: &Entity<InputState>| field.read(cx).value().to_string();
        let connection = Connection::new(
            form.service,
            &text(&form.site),
            &text(&form.scope),
            &text(&form.email),
            &text(&form.token),
        );
        let connection = match connection {
            Ok(connection) => connection,
            Err(why) => {
                self.issues.error = Some(why);
                cx.notify();
                return;
            }
        };
        let name = form.service.name();
        #[cfg(test)]
        let program = self.issues.program.clone();
        self.issue_job(
            Job::Connect,
            move |stop| {
                #[cfg(test)]
                let transport = program.clone().ok_or("A tracker fixture is required.")?;
                #[cfg(not(test))]
                let transport = globe_core::git::issues::curl()?;
                Client::connect(&subject.workspace, &root, connection, transport, stop)?;
                Ok(open(
                    &subject,
                    Some(&root),
                    #[cfg(test)]
                    program,
                ))
            },
            move |s, opened, cx| {
                s.tracker_opened(opened, cx);
                s.issues.notice = Some(format!("Connected to {name} on this computer."));
            },
            cx,
        );
    }

    fn disconnect_tracker(&mut self, revision: Serial, cx: &mut Context<Self>) {
        if self.issues.revision != revision.0 || self.issues.busy() {
            return;
        }
        let Some(form) = &mut self.issues.connect else {
            return;
        };
        if !form.removing {
            form.removing = true;
            cx.notify();
            return;
        }
        let (Some(client), Some(subject)) =
            (self.issues.client.clone(), self.issues.subject.clone())
        else {
            return;
        };
        let root = self.tracker_root();
        #[cfg(test)]
        let program = self.issues.program.clone();
        self.issue_job(
            Job::Disconnect,
            move |_| {
                client.disconnect()?;
                Ok(open(
                    &subject,
                    root.as_deref(),
                    #[cfg(test)]
                    program,
                ))
            },
            |s, opened, cx| {
                s.tracker_opened(opened, cx);
                s.issues.notice = Some("The saved token was removed from this computer.".into());
            },
            cx,
        );
    }

    pub(super) fn tracker_button(&self, cx: &Context<Self>) -> ui::Button {
        button("issue-tracker", "Tracker…")
            .small()
            .quiet()
            .when(self.issues.busy(), |b| b.off("Please wait…"))
            .when(self.tracker_root().is_none(), |b| {
                b.off("Set up a local profile first.")
            })
            .acts_on(Serial(self.issues.revision))
            .on_click(cx.listener(|s, _, w, cx| s.show_tracker(None, w, cx)))
    }

    pub(super) fn tracker_form(&self, form: &Form, cx: &Context<Self>) -> Div {
        let busy = self.issues.busy();
        let revision = Serial(self.issues.revision);
        let field = |id: &'static str, name: &'static str, input: &Entity<InputState>| {
            column().gap(px(4.)).child(hint(name)).child(
                div()
                    .w_full()
                    .debug_selector(move || id.into())
                    .child(Input::new(input).aria_label(name).w_full().disabled(busy)),
            )
        };
        let service = form.service;
        let connected = self.issues.client.as_ref().and_then(Client::service);
        let choice = |service: Service, id: &'static str, label: &'static str, selected: bool| {
            button(id, label)
                .small()
                .quiet()
                .selected(selected)
                .when(busy, |b| b.off("Please wait…"))
                .acts_on((revision, id))
                .on_click(cx.listener(move |s, _, w, cx| s.show_tracker(Some(service), w, cx)))
        };
        let named = |service: Service| {
            choice(
                service,
                service.tracker(),
                service.name(),
                form.service == service,
            )
        };
        column()
            .gap(px(14.))
            .debug_selector(|| "tracker-form".into())
            .child(
                div()
                    .text_size(crate::ui::pt(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Tracker for this project"),
            )
            .child(
                row()
                    .children(Service::CLOUD.map(named))
                    // Opting in to a server shows its choices. None is ever picked for you.
                    .child(choice(
                        Service::SERVERS[0],
                        "tracker-servers",
                        "Your own server…",
                        service.self_managed(),
                    )),
            )
            .when(service.self_managed(), |d| {
                d.child(row().children(Service::SERVERS.map(named)))
            })
            .child(hint(advice(service)))
            .children(
                service
                    .site_label()
                    .map(|label| field("tracker-site", label, &form.site)),
            )
            .child(field("tracker-scope", service.scope_label(), &form.scope))
            .when(service.needs_email(), |d| {
                d.child(field("tracker-email", "Atlassian account email", &form.email))
            })
            .child(field("tracker-token", "API token or 1Password reference", &form.token))
            .child(hint(if cfg!(target_os = "macos") {
                "Globe saves a pasted token in the Mac Keychain, never in a file of its own. You can enter a 1Password reference instead. Shared sessions cannot use this connection."
            } else {
                "Globe saves a pasted token in your Secret Service keyring, never in a file of its own. Without secret-tool and an unlocked keyring, enter a 1Password reference. Shared sessions cannot use this connection."
            }))
            .child(
                row()
                    .child(
                        button("tracker-cancel", "Cancel")
                            .small()
                            .when(busy, |b| b.off("Please wait…"))
                            .acts_on(revision)
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.issues.connect = None;
                                s.issues.error = None;
                                s.issues.bump();
                                w.focus(&s.focus, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        button("tracker-connect", "Connect")
                            .small()
                            .main()
                            .when(busy, |b| b.off("Please wait…"))
                            .acts_on(revision)
                            .on_click(
                                cx.listener(|s, rev: &Serial, _, cx| s.connect_tracker(*rev, cx)),
                            ),
                    )
                    .when_some(connected, |d, service| {
                        let label = if form.removing {
                            "Confirm: remove the saved token".to_owned()
                        } else {
                            format!("Disconnect {}", service.name())
                        };
                        d.child(div().flex_1()).child(
                            button("tracker-disconnect", label)
                                .small()
                                .quiet()
                                .when(form.removing, |b| b.danger())
                                .when(busy, |b| b.off("Please wait…"))
                                .acts_on((
                                    revision,
                                    if form.removing { "confirm" } else { "remove" },
                                ))
                                .on_click(cx.listener(
                                    |s, (rev, _): &(Serial, &'static str), _, cx| {
                                        s.disconnect_tracker(*rev, cx)
                                    },
                                )),
                        )
                    }),
            )
    }
}
