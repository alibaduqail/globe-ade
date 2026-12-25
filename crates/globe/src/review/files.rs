//! The local Git facts and the read-only list from another computer.
use super::{Change, Changes, Lines, Part};
use globe_engine::engine::changes::{self, ChangeKind, ChangeList};
use std::{path::Path, sync::Arc};

#[derive(Clone)]
pub(super) enum Files {
    Here(Arc<Changes>),
    There(Arc<ChangeList>),
}

pub(super) struct File<'a> {
    pub kind: char,
    pub part: Part,
    pub path: &'a Path,
    pub from: Option<&'a Path>,
    pub lines: Option<Lines>,
}

impl Files {
    pub fn local(&self) -> Option<&Arc<Changes>> {
        match self {
            Self::Here(changes) => Some(changes),
            Self::There(_) => None,
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Here(changes) => changes.files.len(),
            Self::There(list) => list.files.len(),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = File<'_>> {
        (0..self.len()).filter_map(|index| self.at(index))
    }

    pub fn at(&self, index: usize) -> Option<File<'_>> {
        Some(match self {
            Self::Here(changes) => {
                let file: &Change = changes.files.get(index)?;
                File {
                    kind: file.kind,
                    part: Part::of(file),
                    path: &file.path,
                    from: file.from.as_deref(),
                    lines: file.lines,
                }
            }
            Self::There(list) => {
                let file = list.files.get(index)?;
                let kind = match file.kind {
                    ChangeKind::Added => 'A',
                    ChangeKind::Modified => 'M',
                    ChangeKind::Deleted => 'D',
                    ChangeKind::Renamed => 'R',
                    ChangeKind::TypeChanged => 'T',
                    ChangeKind::Conflicted => 'U',
                    ChangeKind::Unknown => '•',
                };
                let part = match file.area {
                    changes::Area::Working if kind == 'U' => Part::Conflict,
                    changes::Area::Working | changes::Area::Unknown => Part::Unstaged,
                    changes::Area::Staged => Part::Staged,
                    changes::Area::Committed => Part::Committed,
                };
                let lines = file.added.zip(file.removed).and_then(|(added, removed)| {
                    Some(Lines {
                        added: added.try_into().ok()?,
                        removed: removed.try_into().ok()?,
                    })
                });
                File {
                    kind,
                    part,
                    path: Path::new(&file.path),
                    from: file.from.as_deref().map(Path::new),
                    lines,
                }
            }
        })
    }
}
