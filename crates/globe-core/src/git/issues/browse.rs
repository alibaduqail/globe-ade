//! Read-only project issues for a paired Globe session. No account-relative filters,
//! checkout paths, tracker URLs or mutation inputs cross this boundary.
use super::{Filter, State};
use serde::{Deserialize, Serialize};

pub const PAGE_SIZE: usize = 25;
pub const BODY_LIMIT: usize = 64 << 10;
pub const COMMENT_LIMIT: usize = 8 << 10;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Query {
    pub project_id: String,
    pub page: u32,
    pub request: Request,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "camelCase")]
pub enum Request {
    List { state: Option<State>, query: String },
    Read { number: u64 },
}

impl Query {
    pub fn valid(&self) -> bool {
        (1..=10_000).contains(&self.page)
            && match &self.request {
                Request::List { query, .. } => Filter {
                    query: query.clone(),
                    ..Default::default()
                }
                .validate()
                .is_ok(),
                Request::Read { number } => (1..=i32::MAX as u64).contains(number),
            }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Page {
    pub project_id: String,
    pub page: u32,
    pub more: bool,
    pub items: Items,
}

#[derive(Serialize, Deserialize)]
#[serde(
    deny_unknown_fields,
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum Items {
    List(Vec<Summary>),
    Read {
        issue: Summary,
        body: String,
        comments: Vec<Comment>,
        comments_unavailable: bool,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Summary {
    pub number: u64,
    pub title: String,
    pub state: State,
    pub author: Option<String>,
    pub comment_count: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Comment {
    pub body: String,
    pub author: Option<String>,
    pub created_at: String,
}
