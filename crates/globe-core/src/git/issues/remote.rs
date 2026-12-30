//! Native reviews carry the proposed edit. The tracker snapshot stays on the host.
use super::{Host, State};
use crate::portable::shareable_text;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    deny_unknown_fields,
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Request {
    Review {
        project_id: String,
        change: Edit,
    },
    Publish {
        project_id: String,
        review_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    deny_unknown_fields,
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Edit {
    Create { title: String, body: String },
    Retitle { number: u64, title: String },
    Comment { number: u64, body: String },
    SetState { number: u64, state: State },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    deny_unknown_fields,
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Reply {
    Review {
        review_id: String,
        repository: String,
        viewer: String,
        current_title: Option<String>,
        change: Edit,
    },
    Published {
        number: u64,
    },
}

fn valid_number(number: u64) -> bool {
    (1..=i32::MAX as u64).contains(&number)
}

fn valid_title(title: &str) -> bool {
    shareable_text(title) && title.chars().count() <= 1024 && !title.chars().any(char::is_control)
}

fn valid_id(id: &str) -> bool {
    Uuid::parse_str(id).is_ok_and(|uuid| !uuid.is_nil() && uuid.to_string() == id)
}

fn valid_repository(repository: &str) -> bool {
    repository.split_once('/').is_some_and(|(domain, path)| {
        [Host::GitHub, Host::GitLab, Host::Codeberg, Host::Gitea]
            .into_iter()
            .any(|host| host.domain() == domain && host.valid_repository(path))
    }) && shareable_text(repository)
}

impl Edit {
    pub fn number(&self) -> Option<u64> {
        match self {
            Self::Create { .. } => None,
            Self::Retitle { number, .. }
            | Self::Comment { number, .. }
            | Self::SetState { number, .. } => Some(*number),
        }
    }

    pub fn valid(&self) -> bool {
        let body_ok = |s: &str| s.len() <= super::browse::COMMENT_LIMIT && shareable_text(s);
        self.number().is_none_or(valid_number)
            && match self {
                Self::Create { title, body } => {
                    valid_title(title) && (body.is_empty() || body_ok(body))
                }
                Self::Retitle { title, .. } => valid_title(title),
                Self::Comment { body, .. } => body_ok(body),
                Self::SetState { .. } => true,
            }
    }
}

impl Request {
    pub fn project_id(&self) -> &str {
        match self {
            Self::Review { project_id, .. } | Self::Publish { project_id, .. } => project_id,
        }
    }

    pub fn valid(&self) -> bool {
        let project = self.project_id();
        !project.is_empty()
            && project.len() <= 128
            && project
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            && match self {
                Self::Review { change, .. } => change.valid(),
                Self::Publish { review_id, .. } => valid_id(review_id),
            }
    }
}

impl Reply {
    pub fn matches(&self, request: &Request) -> bool {
        request.valid()
            && match (self, request) {
                (
                    Self::Review {
                        review_id,
                        repository,
                        viewer,
                        current_title,
                        change,
                    },
                    Request::Review {
                        change: expected, ..
                    },
                ) => {
                    change == expected
                        && valid_id(review_id)
                        && valid_repository(repository)
                        && viewer.len() <= 128
                        && shareable_text(viewer)
                        && viewer
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                        && current_title.is_some() == change.number().is_some()
                        && current_title.as_deref().is_none_or(valid_title)
                }
                (Self::Published { number }, Request::Publish { .. }) => valid_number(*number),
                _ => false,
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_review_must_show_the_requested_edit_and_a_recognizable_destination() {
        let change = Edit::Retitle {
            number: 3,
            title: "Use a shorter title".into(),
        };
        let request = Request::Review {
            project_id: Uuid::new_v4().to_string(),
            change: change.clone(),
        };
        let reply = Reply::Review {
            review_id: Uuid::new_v4().to_string(),
            repository: "gitlab.com/group/sub/repo".into(),
            viewer: "casey".into(),
            current_title: Some("Old title".into()),
            change,
        };
        assert!(request.valid());
        assert!(reply.matches(&request));
        let mut wire = serde_json::to_value(&reply).unwrap();
        wire["change"]["number"] = 4.into();
        assert!(
            !serde_json::from_value::<Reply>(wire.clone())
                .unwrap()
                .matches(&request)
        );
        wire["change"]["number"] = 3.into();
        wire["repository"] = "https://gitlab.com/other/repo".into();
        assert!(
            !serde_json::from_value::<Reply>(wire)
                .unwrap()
                .matches(&request)
        );
        assert!(!Reply::Published { number: 3 }.matches(&request));
    }

    #[test]
    fn publish_cannot_change_reviewed_fields_or_supply_tracker_arguments() {
        let mut wire = serde_json::json!({"action":"publish","projectId":Uuid::new_v4().to_string(),"reviewId":Uuid::new_v4().to_string()});
        let request: Request = serde_json::from_value(wire.clone()).unwrap();
        assert!(request.valid());
        assert!(Reply::Published { number: 19 }.matches(&request));
        assert!(!Reply::Published { number: 0 }.matches(&request));
        wire["change"] = serde_json::json!({"kind":"comment","number":19,"body":"replace"});
        assert!(serde_json::from_value::<Request>(wire).is_err());
        assert!(
            !Edit::Comment {
                number: 1,
                body: "x".repeat(8193)
            }
            .valid()
        );
        assert!(
            !Edit::Retitle {
                number: 1,
                title: "a\nb".into()
            }
            .valid()
        );
        assert!(
            Edit::Create {
                title: "New".into(),
                body: String::new()
            }
            .valid()
        );
    }
}
