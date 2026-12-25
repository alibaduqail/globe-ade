//! The list of changed files, as the screen shows it from either source.
use super::*;
use globe_core::readable::visible;
use globe_engine::engine::changes::{self, ChangeKind, ChangeList};
use std::{borrow::Cow, path::Path};

#[derive(Clone)]
pub(super) enum Files {
    Here(Arc<Changes>),
    There(Arc<ChangeList>),
}

pub(super) struct Row<'a> {
    pub kind: char,
    pub area: &'static str,
    pub path: Cow<'a, Path>,
}

impl Files {
    pub fn len(&self) -> usize {
        match self {
            Self::Here(changes) => changes.files.len(),
            Self::There(list) => list.files.len(),
        }
    }

    pub fn row(&self, index: usize) -> Option<Row<'_>> {
        Some(match self {
            Self::Here(changes) => {
                let file = changes.files.get(index)?;
                Row {
                    kind: file.kind,
                    area: match file.area {
                        Area::Working if file.kind == '?' => "Untracked",
                        Area::Working => "Unstaged",
                        Area::Staged => "Staged",
                        Area::Committed => "Committed",
                    },
                    path: file.path.as_path().into(),
                }
            }
            Self::There(list) => {
                let file = list.files.get(index)?;
                Row {
                    kind: match file.kind {
                        ChangeKind::Added => 'A',
                        ChangeKind::Modified => 'M',
                        ChangeKind::Deleted => 'D',
                        ChangeKind::TypeChanged => 'T',
                        ChangeKind::Conflicted => 'U',
                        ChangeKind::Unknown => '•',
                    },
                    area: match file.area {
                        changes::Area::Working => "Unstaged",
                        changes::Area::Staged => "Staged",
                        changes::Area::Committed => "Committed",
                        changes::Area::Unknown => "Other",
                    },
                    path: match visible(&file.path) {
                        Cow::Borrowed(path) => Path::new(path).into(),
                        Cow::Owned(path) => Cow::Owned(path.into()),
                    },
                }
            }
        })
    }
}
