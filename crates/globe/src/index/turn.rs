//! A saved turn fixes the changed paths. Only the files around them follow the current copy.
use super::{
    Index, Language, Listing, MAX_FILES, MAX_SOURCE_BYTES, Stamp, eligible, links, parse_file,
};
use crate::files::preview::open_relative;
use std::{
    collections::{BTreeSet, HashSet},
    mem,
    path::PathBuf,
    time::SystemTime,
};

impl Index {
    pub(crate) fn scan_changes(
        &mut self,
        listing: &Listing,
        changed: &HashSet<PathBuf>,
    ) -> super::Snapshot {
        // Resolve imports against the whole list. Sampling first loses deep files and can
        // turn a reference to an omitted module into a false link to its parent.
        let files: Vec<_> = eligible(listing).cloned().collect();
        let marked: Vec<_> = files.iter().map(|path| changed.contains(path)).collect();
        let mut limited = listing.limit().is_some();
        if !marked.contains(&true) {
            self.sources.clear();
            return super::Snapshot {
                total: changed.len(),
                limited,
                changed: Some(BTreeSet::new()),
                ..super::Snapshot::default()
            };
        }

        // Spend at most the ordinary map's byte budget. Read changed sources and Cargo
        // manifests first, then look for incoming references even outside the visible map.
        let mut sources: Vec<_> = files
            .iter()
            .enumerate()
            .filter_map(|(i, path)| {
                let language = Language::of(path)?;
                Some((i, language))
            })
            .collect();
        sources.sort_by_key(|&(i, language)| (!marked[i], language != Language::Manifest));
        let mut remaining = MAX_FILES as u64 * MAX_SOURCE_BYTES;
        let mut known = mem::take(&mut self.sources);
        for (i, language) in sources {
            let path = &files[i];
            let Ok(file) = open_relative(&self.root, path) else {
                limited = true;
                continue;
            };
            let now = SystemTime::now();
            let Ok(meta) = file.metadata() else {
                limited = true;
                continue;
            };
            limited |= meta.len() > MAX_SOURCE_BYTES;
            let Some(left) = remaining.checked_sub(meta.len().min(MAX_SOURCE_BYTES)) else {
                limited = true;
                break;
            };
            remaining = left;
            let stamp = Stamp::settled(&meta, now);
            let source = match known.remove(path) {
                Some((old, source)) if stamp.is_some() && old == stamp => source,
                _ => match parse_file(file, language) {
                    Some(source) => source,
                    None => {
                        limited = true;
                        continue;
                    }
                },
            };
            self.sources.insert(path.clone(), (stamp, source));
        }

        let direct = links(&files, &self.sources, |a, b| marked[a] || marked[b]);
        let mut neighbors = BTreeSet::new();
        for &(a, b) in &direct {
            if !marked[a] {
                neighbors.insert(a);
            }
            if !marked[b] {
                neighbors.insert(b);
            }
        }
        let total = changed.len() + neighbors.len();
        let changes = (0..files.len()).filter(|&i| marked[i]);
        let mut picked: Vec<_> = changes.chain(neighbors).take(MAX_FILES).collect();
        // Restore path order, then remap both endpoints and the highlights to that order.
        picked.sort_unstable();
        let mut places = vec![None; files.len()];
        let mut highlights = BTreeSet::new();
        let mut shown = Vec::with_capacity(picked.len());
        for i in picked {
            places[i] = Some(shown.len());
            if marked[i] {
                highlights.insert(shown.len());
            }
            shown.push(files[i].clone());
        }
        let links = direct
            .into_iter()
            .filter_map(|(a, b)| Some((places[a]?, places[b]?)))
            .collect();
        super::Snapshot {
            files: shown,
            links,
            total,
            limited,
            changed: Some(highlights),
        }
    }
}
