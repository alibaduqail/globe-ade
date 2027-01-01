//! Places in named pools, shared by every run of the profile. What a run holds
//! follows from its saved steps, so nothing has to be given back and a crash
//! can't lose or double a place. Only the order of the queue is saved.
use super::{
    Book, Definition, Entry, Phase, Registry, Step, StepRecord, StepStatus,
    definition::{identifier, label},
    store::FULL,
};
use jiff::Timestamp;
use std::collections::{BTreeMap, BTreeSet, HashSet};

// T3 reserves this prefix too. No other step can have it, because identifiers
// have no @ or colon.
pub(super) const PREFIX: &str = "@pool:";
pub(super) const KIND: &str = "queue";
const NAME_LIMIT: usize = 128;
const MAX_ORDER: u64 = 1 << 53;

pub(super) fn valid_pool(name: &str) -> bool {
    label(name, NAME_LIMIT)
}

pub(super) fn valid_step(name: &str) -> bool {
    // Room for the #number of a later call.
    name.starts_with(PREFIX) && label(name, NAME_LIMIT + 16)
}

#[derive(Clone, Copy)]
struct Place<'a> {
    pool: &'a str,
    limit: u32,
    order: u64,
}

#[derive(Default)]
struct Standing<'a> {
    held: Vec<Place<'a>>,
    wanted: Vec<Place<'a>>,
    returning: bool,
}

/// How many places of a pool are taken, and the smallest limit among them.
#[derive(Default)]
struct Inside<'a>(BTreeMap<&'a str, (u32, u32)>);

impl<'a> Inside<'a> {
    fn enter(&mut self, place: Place<'a>) {
        let (count, limit) = self.0.entry(place.pool).or_insert((0, place.limit));
        *count += 1;
        *limit = place.limit.min(*limit);
    }

    fn has_room(&self, place: Place<'_>) -> bool {
        self.0
            .get(place.pool)
            .is_none_or(|(count, limit)| *count < place.limit.min(*limit))
    }
}

impl StepRecord {
    /// Only a step that waits for a place has a position and a reserved name.
    pub(super) fn valid_name(&self) -> bool {
        if self.kind != KIND {
            return self.place.is_none() && identifier(&self.name);
        }
        valid_step(&self.name)
            && if self.skipped {
                self.place.is_none()
            } else {
                self.place.is_some_and(|order| order < MAX_ORDER)
            }
    }
}

impl Entry {
    /// The places this run entered and didn't leave, outermost first. A paused
    /// or returning run keeps them in its record but holds none.
    fn entered<'a>(&'a self, plan: &'a Definition) -> Vec<Place<'a>> {
        let mut places = Vec::new();
        for (record, step) in self.steps.iter().zip(&plan.steps) {
            if record.skipped || record.status != StepStatus::Completed {
                continue;
            }
            match step {
                Step::Enter { pool, limit, .. } => places.push(Place {
                    pool,
                    limit: *limit,
                    order: record.place.unwrap_or(MAX_ORDER),
                }),
                Step::Control { action, .. } if action.leaves_pool() => {
                    places.pop();
                }
                _ => {}
            }
        }
        places
    }

    // The lanes of a group never wait at a pool, so a run inside one has no
    // place of its own to ask for.
    fn current_place<'a>(&'a self, plan: &'a Definition) -> Option<Place<'a>> {
        if !self.lanes.is_empty() {
            return None;
        }
        let record = self.steps.last()?;
        match plan.steps.get(self.steps.len() - 1)? {
            Step::Enter { pool, limit, .. } => Some(Place {
                pool,
                limit: *limit,
                order: record.place.unwrap_or(MAX_ORDER),
            }),
            _ => None,
        }
    }

    fn standing<'a>(&'a self, plan: &'a Definition) -> Standing<'a> {
        match self.phase {
            // An agent that Globe lost sight of may still be working, so its
            // run keeps its places until someone resumes or cancels it.
            Phase::Paused { uncertain: false } => Standing::default(),
            Phase::Queue { returning } => {
                let entered = self.entered(plan);
                let (held, mut wanted) = if returning {
                    (Vec::new(), entered)
                } else {
                    (entered, Vec::new())
                };
                wanted.extend(self.current_place(plan));
                Standing {
                    held,
                    wanted,
                    returning,
                }
            }
            _ if self.phase.status().ended() => Standing::default(),
            _ => Standing {
                held: self.entered(plan),
                ..Standing::default()
            },
        }
    }

    /// What a resumed run has to take back before it can go on.
    pub(super) fn return_detail(&self, plan: &Definition) -> Option<String> {
        let mut places = self.entered(plan);
        places.extend(self.current_place(plan));
        let names: Vec<_> = places.iter().map(|place| place.pool).collect();
        (!names.is_empty()).then(|| queued(&names.join(", ")))
    }

    pub(super) fn valid_queue(&self, plan: &Definition) -> bool {
        let Phase::Queue { returning } = self.phase else {
            return false;
        };
        let enters = self.current_place(plan).is_some();
        enters
            || returning
                && !self.entered(plan).is_empty()
                && self
                    .steps
                    .last()
                    .is_some_and(|step| step.thread_id.is_none() && step.child_run_id.is_none())
    }
}

pub(super) fn queued(pools: &str) -> String {
    format!("Queued for {pools}.")
}

impl Book {
    pub(super) fn plan<'a>(&'a self, run: &'a Entry) -> Option<&'a Definition> {
        run.expanded
            .as_deref()
            .or_else(|| self.definition(&run.workflow, Some(run.version)).ok())
    }

    fn active_runs(&self) -> impl Iterator<Item = &Entry> {
        self.runs.iter().filter(|run| !run.phase.status().ended())
    }

    // Older runs come last in the book.
    pub(super) fn number_places(&mut self) {
        let mut next = self
            .active_runs()
            .flat_map(|run| &run.steps)
            .filter_map(|step| step.place)
            .max()
            .map_or(0, |order| order + 1);
        for run in self.runs.iter_mut().rev() {
            if matches!(run.phase, Phase::Queue { .. })
                && let Some(step) = run.steps.last_mut()
                && step.kind == KIND
                && step.place.is_none()
            {
                step.place = Some(next);
                next += 1;
            }
        }
    }

    /// The next run that can go in. A resumed run comes before the queue and
    /// takes back every place it had, or none. A run that doesn't fit holds
    /// back everyone behind it in that pool. Only the runs that this host may
    /// advance can go in, but every run counts as inside.
    pub(super) fn next_admission(&self, project: Option<&str>) -> Option<usize> {
        if !self.enabled {
            return None;
        }
        let mut inside = Inside::default();
        let mut waiting = Vec::new();
        for (index, run) in self.runs.iter().enumerate() {
            if run.phase.status().ended() {
                continue;
            }
            let Some(plan) = self.plan(run) else {
                continue;
            };
            let standing = run.standing(plan);
            for place in standing.held {
                inside.enter(place);
            }
            let first = standing.wanted.iter().map(|place| place.order).min();
            if let Some(first) = first
                && self.in_scope(run, project)
            {
                waiting.push((!standing.returning, first, index, standing.wanted));
            }
        }
        waiting.sort_by_key(|(fresh, first, ..)| (*fresh, *first));
        let mut closed = BTreeSet::new();
        for (_, _, index, wanted) in waiting {
            let full: Vec<_> = wanted
                .iter()
                .filter(|place| !inside.has_room(**place))
                .map(|place| place.pool)
                .collect();
            if full.is_empty() && !wanted.iter().any(|place| closed.contains(place.pool)) {
                return Some(index);
            }
            closed.extend(full);
        }
        None
    }

    /// Whether every pool can be entered in one order. Two runs that take two
    /// pools the other way round would wait for each other forever, and so
    /// would a parent and a child that needs the parent's place.
    pub(super) fn pools_ordered(&self, added: Option<&Definition>) -> bool {
        let mut inner: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for def in self.definitions.iter().chain(added) {
            let mut around: Vec<&str> = Vec::new();
            for step in &def.steps {
                match step {
                    Step::Enter { pool, .. } => {
                        for outer in &around {
                            inner.entry(*outer).or_default().insert(pool);
                        }
                        around.push(pool);
                    }
                    Step::Control { action, .. } if action.leaves_pool() => {
                        around.pop();
                    }
                    Step::Invoke {
                        workflow, version, ..
                    } if !around.is_empty() => {
                        let Ok(child) = self.definition(workflow, Some(*version)) else {
                            return false;
                        };
                        for step in &child.steps {
                            if let Step::Enter { pool, .. } = step {
                                for outer in &around {
                                    inner.entry(*outer).or_default().insert(pool);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        // Take away the pools with nothing inside until none is left.
        loop {
            let before = inner.len();
            let outer: BTreeSet<&str> = inner.keys().copied().collect();
            inner.retain(|_, pools| pools.iter().any(|pool| outer.contains(pool)));
            if inner.is_empty() {
                return true;
            }
            if inner.len() == before {
                return false;
            }
        }
    }

    /// A saved file can't put more runs into a pool than it admits, or two
    /// runs in the same position.
    pub(super) fn places_valid(&self) -> bool {
        let mut inside = Inside::default();
        for run in self.active_runs() {
            if let Some(plan) = self.plan(run) {
                for place in run.standing(plan).held {
                    inside.enter(place);
                }
            }
        }
        let mut orders = HashSet::new();
        inside.0.values().all(|(count, limit)| count <= limit)
            && self
                .active_runs()
                .flat_map(|run| &run.steps)
                .filter_map(|step| step.place)
                .all(|order| orders.insert(order))
            && self.pools_ordered(None)
    }
}

impl Registry {
    /// Let waiting runs in. Each admission is its own checkpoint, so a run
    /// whose next result doesn't fit can't refuse the change that made room.
    pub(super) fn admit(&mut self, now: Timestamp) -> Result<(), String> {
        while let Some(index) = self.book.next_admission(self.hook_project.as_deref()) {
            let mut next = self.book.clone();
            let plan = next.run_plan(&next.runs[index])?;
            let run = &mut next.runs[index];
            run.admitted(&plan, now)?;
            run.touch(now)?;
            match self.save(next, now, false) {
                Err(error) if error == FULL => {
                    let mut recovery = self.book.clone();
                    let run = &mut recovery.runs[index];
                    run.halt(Some(&plan), None, FULL, now)?;
                    run.touch(now)?;
                    self.save(recovery, now, true)?;
                }
                result => result?,
            }
        }
        Ok(())
    }
}
