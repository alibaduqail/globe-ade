//! Two presentations of the same patch. Keep the original row numbers for
//! search, review comments and copying. Only the virtual list uses paired rows.
use crate::press::Subject;
use std::{collections::VecDeque, ops::Range, sync::Arc};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum Mode {
    #[default]
    Unified,
    Split,
}

impl Subject for Mode {}

impl Mode {
    pub fn next(self) -> Self {
        match self {
            Self::Unified => Self::Split,
            Self::Split => Self::Unified,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Unified => "Split",
            Self::Split => "Unified",
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            Self::Unified => "Compare old and new lines side by side",
            Self::Split => "Show a unified diff",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Header,
    Context,
    Removed,
    Added,
    /// A long source line drawn as several short rows.
    Continuation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Row {
    Header(usize),
    Context(usize),
    Change {
        before: Option<usize>,
        after: Option<usize>,
    },
}

impl Row {
    fn original(self) -> Option<usize> {
        match self {
            Self::Header(i) | Self::Context(i) => Some(i),
            Self::Change { before, after } => before.or(after),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Split {
    rows: Arc<[Row]>,
    /// Where each original row appears. In a replacement, two different
    /// source indices can point at the same display row.
    positions: Arc<[usize]>,
}

impl Split {
    pub fn new(kinds: impl IntoIterator<Item = Kind>) -> Self {
        let mut source = kinds.into_iter().enumerate().peekable();
        let mut rows = Vec::with_capacity(source.size_hint().0);
        let mut removed = VecDeque::new();
        let mut adding = false;
        let mut count = 0;
        while let Some((start, kind)) = source.next() {
            // Pair whole lines first, then their continuations. A wrapped
            // deletion cannot take up the following addition's slot.
            count = start + 1;
            while source.next_if(|(_, k)| *k == Kind::Continuation).is_some() {
                count += 1;
            }
            let range = start..count;
            if matches!(kind, Kind::Header | Kind::Context | Kind::Continuation)
                || (adding && kind == Kind::Removed)
            {
                for left in removed.drain(..) {
                    pair(&mut rows, left, 0..0);
                }
                adding = false;
            }
            match kind {
                Kind::Header | Kind::Continuation => rows.extend(range.map(Row::Header)),
                Kind::Context => rows.extend(range.map(Row::Context)),
                Kind::Removed => removed.push_back(range),
                Kind::Added => {
                    adding = true;
                    pair(&mut rows, removed.pop_front().unwrap_or_default(), range);
                }
            }
        }
        for left in removed {
            pair(&mut rows, left, 0..0);
        }
        let mut positions = vec![0; count];
        for (display, row) in rows.iter().copied().enumerate() {
            match row {
                Row::Header(i) | Row::Context(i) => positions[i] = display,
                Row::Change { before, after } => {
                    for i in before.into_iter().chain(after) {
                        positions[i] = display;
                    }
                }
            }
        }
        Self {
            rows: rows.into(),
            positions: positions.into(),
        }
    }

    pub fn count(&self, mode: Mode) -> usize {
        match mode {
            Mode::Unified => self.positions.len(),
            Mode::Split => self.rows.len(),
        }
    }

    pub fn row(&self, index: usize) -> Option<Row> {
        self.rows.get(index).copied()
    }

    pub fn display(&self, mode: Mode, original: usize) -> Option<usize> {
        let &paired = self.positions.get(original)?;
        Some(match mode {
            Mode::Split => paired,
            Mode::Unified => original,
        })
    }

    pub fn original(&self, mode: Mode, display: usize) -> Option<usize> {
        match mode {
            Mode::Unified => (display < self.positions.len()).then_some(display),
            Mode::Split => self.row(display)?.original(),
        }
    }
}

fn pair(rows: &mut Vec<Row>, mut left: Range<usize>, mut right: Range<usize>) {
    while !left.is_empty() || !right.is_empty() {
        rows.push(Row::Change {
            before: left.next(),
            after: right.next(),
        });
    }
}

/// Starting line numbers and counts for a unified hunk, plus its label.
pub(crate) fn hunk(line: &str) -> Option<([(u32, u32); 2], &str)> {
    let (places, name) = line.strip_prefix("@@ -")?.split_once(" @@")?;
    let (old, new) = places.split_once(" +")?;
    let side = |place: &str| {
        let (start, count) = place.split_once(',').unwrap_or((place, "1"));
        let start = start.parse::<u32>().ok()?;
        let count = count.parse().ok()?;
        start.checked_add(count)?;
        Some((start, count))
    };
    Some(([side(old)?, side(new)?], name.trim()))
}

/// A raw patch from a server can contain several files. The count tells
/// a file header apart from a changed line beginning with two more signs.
#[derive(Default)]
pub(crate) struct Unified {
    remaining: [u32; 2],
}

impl Unified {
    pub fn classify(&mut self, raw: &str) -> Kind {
        if let Some(([(.., old), (.., new)], _)) = hunk(raw) {
            self.remaining = [old, new];
            return Kind::Header;
        }
        let [before, after] = &mut self.remaining;
        match raw.as_bytes().first() {
            Some(b'-') if *before > 0 => {
                *before -= 1;
                Kind::Removed
            }
            Some(b'+') if *after > 0 => {
                *after -= 1;
                Kind::Added
            }
            Some(b' ') if *before > 0 && *after > 0 => {
                *before -= 1;
                *after -= 1;
                Kind::Context
            }
            Some(b'\\') => Kind::Header,
            _ => {
                self.remaining = [0, 0];
                Kind::Header
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Kind::{self, *},
        Mode, Row, Split, Unified, hunk,
    };

    #[test]
    fn a_continuation_stays_with_its_line_and_gaps_stop_pairing() {
        let model = Split::new([
            Removed,
            Continuation,
            Removed,
            Added,
            Added,
            Continuation,
            Removed,
            Header,
            Added,
            Context,
            Removed,
            Removed,
        ]);
        let change = |before, after| Row::Change { before, after };
        assert_eq!(
            model.rows.as_ref(),
            [
                change(Some(0), Some(3)),
                change(Some(1), None),
                change(Some(2), Some(4)),
                change(None, Some(5)),
                change(Some(6), None),
                Row::Header(7),
                change(None, Some(8)),
                Row::Context(9),
                change(Some(10), None),
                change(Some(11), None),
            ]
        );
    }

    #[test]
    fn text_that_looks_like_a_header_stays_in_its_hunk() {
        let mut reader = Unified::default();
        assert_eq!(reader.classify("--- a/main"), Header);
        assert_eq!(reader.classify("+++ b/main"), Header);
        assert_eq!(reader.classify("@@ -100,2 +100,2 @@ fn x"), Header);
        assert_eq!(reader.classify(" unchanged"), Context);
        assert_eq!(reader.classify("--- code"), Removed);
        assert_eq!(reader.classify("\\ No newline at end of file"), Header);
        assert_eq!(reader.classify("+++ code"), Added);
        assert_eq!(reader.classify("--- a/next"), Header);
        assert_eq!(reader.classify("+++ b/next"), Header);
        assert_eq!(reader.classify("@@ -0,0 +1 @@"), Header);
        assert_eq!(reader.classify("+added"), Added);
        assert_eq!(
            hunk("@@ -1 +10,0 @@ name"),
            Some(([(1, 1), (10, 0)], "name"))
        );
        assert!(hunk("@@ -1 +4294967295,2 @@").is_none());
        assert!(hunk("@@ -1 plus something @@").is_none());
    }

    #[test]
    fn every_original_row_is_reachable_once_and_in_order_on_its_side() {
        // Include truncated patches and unusual edit ordering, plus empty
        // and single-side changes. The mapping never invents source rows.
        fn check(input: &mut Vec<Kind>) {
            let map = Split::new(input.iter().copied());
            let mut left = Vec::new();
            let mut right = Vec::new();
            let mut seen = vec![0; input.len()];
            assert_eq!(map.count(Mode::Unified), input.len());
            for i in 0..map.count(Mode::Split) {
                let first = map.original(Mode::Split, i).unwrap();
                assert_eq!(map.display(Mode::Split, first), Some(i));
                let mut observe = |source: usize| {
                    seen[source] += 1;
                    assert_eq!(map.display(Mode::Split, source), Some(i));
                    assert_eq!(map.display(Mode::Unified, source), Some(source));
                    assert_eq!(map.original(Mode::Unified, source), Some(source));
                };
                match map.row(i).unwrap() {
                    Row::Header(n) | Row::Context(n) => {
                        observe(n);
                        left.push(n);
                        right.push(n);
                    }
                    Row::Change { before, after } => {
                        if let Some(n) = before {
                            observe(n);
                            left.push(n);
                        }
                        if let Some(n) = after {
                            observe(n);
                            right.push(n);
                        }
                    }
                }
            }
            assert!(
                left.windows(2)
                    .chain(right.windows(2))
                    .all(|pair| pair[0] < pair[1])
            );
            assert!(seen.iter().all(|&count| count == 1));
            assert!(map.original(Mode::Split, map.count(Mode::Split)).is_none());
            assert!(map.display(Mode::Split, input.len()).is_none());
            if input.len() < 6 {
                for kind in [Header, Context, Added, Removed, Continuation] {
                    input.push(kind);
                    check(input);
                    input.pop();
                }
            }
        }
        check(&mut Vec::new());
    }
}
