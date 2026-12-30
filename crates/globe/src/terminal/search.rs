// The part above the live screen is immutable until Rio scrolls, evicts,
// clears or reflows it. Keep one copy only while the Find bar is open.
#[derive(Default)]
pub(in crate::terminal) struct Search {
    shape: (u64, usize, usize),
    rows: Vec<usize>,
    text: String,
}

impl Search {
    fn cells(grid: &Crosswords<Listener>, row: Line) -> impl Iterator<Item = (Column, char)> + '_ {
        let line = &grid.grid[row];
        (0..line.line_length().0)
            .map(Column)
            .filter(move |&col| !matches!(line[col].wide(), Wide::Spacer | Wide::LeadingSpacer))
            .flat_map(move |col| {
                grid.grid
                    .cell_text(Pos::new(row, col))
                    .map(move |ch| (col, if ch == '\0' { ' ' } else { ch }))
            })
    }

    fn refresh(&mut self, grid: &Crosswords<Listener>) {
        let keep = grid.history_size();
        let shape = (grid.lines_evicted(), keep, grid.columns());
        let start = if self.shape == shape && self.rows.len() > keep {
            self.text.truncate(self.rows[keep]);
            self.rows.truncate(keep);
            0
        } else {
            self.shape = shape;
            self.text.clear();
            self.rows.clear();
            grid.topmost_line().0
        };
        for row in (start..=grid.bottommost_line().0).map(Line) {
            self.rows.push(self.text.len());
            self.text.extend(Self::cells(grid, row).map(|(_, ch)| ch));
            if !grid.grid[row][grid.last_column()].wrapline() {
                self.text.push('\n');
            }
        }
    }

    fn offset(&self, grid: &Crosswords<Listener>, pos: Pos) -> Option<usize> {
        let row = (pos.row.0 - grid.topmost_line().0) as usize;
        let start = self.rows.get(row)?;
        let before = Self::cells(grid, pos.row)
            .take_while(|(col, _)| *col < pos.col)
            .map(|(_, ch)| ch.len_utf8())
            .sum::<usize>();
        Some(start + before)
    }

    fn position(&self, grid: &Crosswords<Listener>, byte: usize) -> Pos {
        let index = self.rows.partition_point(|&start| start <= byte) - 1;
        let row = grid.topmost_line() + index;
        let mut offset = self.rows[index];
        for (col, ch) in Self::cells(grid, row) {
            offset += ch.len_utf8();
            if offset > byte {
                return Pos::new(row, col);
            }
        }
        Pos::new(row, grid.last_column())
    }
}

impl Terminal {
    pub(in crate::terminal) fn find_output(
        &mut self,
        search: &mut Search,
        query: &str,
        step: Step,
        cx: &mut Context<Self>,
    ) -> Matches {
        let Ok(regex) = regex::Regex::new(&format!("(?i:{})", regex::escape(query))) else {
            self.clear_selection(cx);
            return Matches::default();
        };
        let mut grid = self.grid.lock();
        search.refresh(&grid);
        // Rio moves a selection with scrolling output. Re-read its position on
        // each step, so new lines and history eviction can't stale the offsets.
        let current = grid
            .selection
            .take()
            .and_then(|s| s.to_range(&*grid))
            .and_then(|s| search.offset(&grid, s.start));
        let mut matches = Matches::default();
        let mut oldest = None;
        let mut newest = None;
        let mut chosen = None;
        for hit in regex.find_iter(&search.text) {
            matches.total += 1;
            let pos = (hit.start(), hit.end(), matches.total);
            oldest.get_or_insert(pos);
            newest = Some(pos);
            if let Some(current) = current {
                match step {
                    Step::Previous if pos.0 < current => chosen = Some(pos),
                    Step::Next if pos.0 > current && chosen.is_none() => chosen = Some(pos),
                    _ => {}
                }
            }
        }
        let wrapped = if step == Step::Next { oldest } else { newest };
        if let Some((start, end, index)) = chosen.or(wrapped) {
            matches.index = index;
            let start = search.position(&grid, start);
            let end = search.position(&grid, end - 1);
            let mut selection = Selection::new(SelectionType::Simple, start, Side::Left);
            selection.update(end, Side::Right);
            grid.selection = Some(selection);
            grid.scroll_to_pos(end);
            grid.scroll_to_pos(start);
        }
        if search.text.len() > 1 << 20 {
            *search = Search::default();
        }
        cx.notify();
        matches
    }
}
