use std::{ops::RangeInclusive, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Tool {
    Launcher,
    Terminal,
    Run,
    Files,
    Diff,
    Links,
    GitHub,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Tab {
    Tool(Tool),
    File(PathBuf),
}

impl Tab {
    pub(super) fn tool(&self) -> Tool {
        match self {
            Self::Tool(tool) => *tool,
            Self::File(_) => Tool::Files,
        }
    }
}

#[derive(Default)]
pub(super) struct Tabs {
    open: Vec<Tab>,
    current: usize,
    range_end: Option<usize>,
    closed: Vec<(usize, Tab)>,
}

impl Tabs {
    pub(super) fn open(&self) -> &[Tab] {
        &self.open
    }

    pub(super) fn current(&self) -> Option<&Tab> {
        self.open.get(self.current)
    }

    pub(super) fn last_closed(&self) -> Option<&Tab> {
        self.closed.last().map(|(_, tab)| tab)
    }

    pub(super) fn show(&mut self, tab: Tab) -> usize {
        self.range_end = None;
        self.current = if let Some(index) = self.open.iter().position(|item| item == &tab) {
            index
        } else {
            let index = self
                .closed
                .iter()
                .position(|(_, item)| item == &tab)
                .map(|i| self.closed.remove(i).0)
                .unwrap_or(self.open.len())
                .min(self.open.len());
            self.open.insert(index, tab);
            index
        };
        self.current
    }

    pub(super) fn extend_to(&mut self, tab: &Tab) {
        self.range_end = self.open.iter().position(|item| item == tab);
    }

    pub(super) fn clear_range(&mut self) {
        self.range_end = None;
    }

    pub(super) fn selection(&self) -> RangeInclusive<usize> {
        let end = self.range_end.unwrap_or(self.current);
        self.current.min(end)..=self.current.max(end)
    }

    pub(super) fn close(&mut self, tab: &Tab) -> Vec<Tab> {
        let Some(index) = self.open.iter().position(|item| item == tab) else {
            return Vec::new();
        };
        let selected = self.selection();
        let range = if selected.contains(&index) {
            selected
        } else {
            index..=index
        };
        let closed = self.remove(range.clone());
        self.closed
            .extend(range.rev().zip(closed.iter().rev().cloned()));
        self.closed.drain(..self.closed.len().saturating_sub(20));
        closed
    }

    pub(super) fn forget(&mut self, tab: &Tab) {
        self.closed.retain(|(_, old)| old != tab);
        if let Some(index) = self.open.iter().position(|item| item == tab) {
            self.remove(index..=index);
        }
    }

    fn remove(&mut self, range: RangeInclusive<usize>) -> Vec<Tab> {
        self.range_end = None;
        let first = *range.start();
        let removed: Vec<_> = self.open.drain(range).collect();
        if self.current >= first {
            self.current = self
                .current
                .saturating_sub(removed.len())
                .max(first)
                .min(self.open.len().saturating_sub(1));
        }
        removed
    }
}
