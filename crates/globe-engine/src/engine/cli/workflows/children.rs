//! The parent and child share a profile checkpoint. Only direct, versioned
//! children are allowed, so a workflow cannot recurse or fan out.
use super::*;
use machine::STALE;
use serde_json::json;

pub(super) const MAX_CALLS: usize = 4;

impl Definition {
    pub(super) fn calls(&self) -> impl Iterator<Item = (&str, u32)> {
        self.steps.iter().filter_map(|step| match step {
            Step::Invoke {
                workflow, version, ..
            } => Some((workflow.as_str(), *version)),
            _ => None,
        })
    }

    fn direct_agents(&self) -> usize {
        self.steps
            .iter()
            .filter(|s| matches!(s, Step::Agent { .. }))
            .count()
    }
}

impl Book {
    pub(super) fn children(&self, def: &Definition) -> Result<Vec<&Definition>, String> {
        let mut steps = 0;
        let mut children = Vec::new();
        for step in &def.steps {
            let Step::Invoke {
                workflow: name,
                version,
                item,
                ..
            } = step
            else {
                continue;
            };
            let child = self
                .definition(name, Some(*version))
                .map_err(|_| format!("Register {name} v{version} before using it as a child."))?;
            if child.calls().next().is_some() {
                return Err("A child workflow cannot invoke another workflow.".into());
            }
            if child.has_input_loops() {
                return Err("A child workflow must have a fixed step count. Start workflows with payload loops directly.".into());
            }
            if def.program.is_some()
                && (!child.declared_schedules().is_empty()
                    || matches!(child.on_end(), Some(Step::Store { .. }))
                    || child
                        .steps
                        .iter()
                        .any(|s| matches!(s, Step::Agent { .. } | Step::Store { .. })))
            {
                return Err(
                    "Use a child without agents, schedules or store access in a payload loop."
                        .into(),
                );
            }
            if let Some(input) = item {
                child
                    .check_input_fields(input, None)
                    .map_err(|error| format!("{name} v{version} · {error}"))?;
            }
            steps += child.steps.len();
            if steps > definition::MAX_STEPS {
                return Err("Use no more than 32 child steps in total.".into());
            }
            children.push(child);
        }
        Ok(children)
    }

    pub(super) fn agent_count(&self, def: &Definition) -> usize {
        def.direct_agents()
            + def
                .calls()
                .filter_map(|(name, version)| self.definition(name, Some(version)).ok())
                .map(Definition::direct_agents)
                .sum::<usize>()
    }

    fn build_child(&self, index: usize, now: Timestamp) -> Result<Entry, String> {
        self.can_start()?;
        let parent = &self.runs[index];
        let def = self.run_plan(parent)?;
        let Some(Step::Invoke {
            name,
            workflow,
            version,
            from,
            item,
        }) = def.steps.get(parent.steps.len() - 1)
        else {
            return Err(STALE.into());
        };
        let child = self.definition(workflow, Some(*version))?;
        let input = match from {
            Some(step) => parent.previous(step)?,
            None => item.as_deref().unwrap_or(&parent.input),
        };
        let project = if child.direct_agents() > 0 {
            Some(parent.project.clone().ok_or(PROJECT)?)
        } else {
            None
        };
        let key = format!("invoke:{}:{name}", parent.run_id);
        if self
            .runs
            .iter()
            .any(|existing| existing.key.as_ref() == Some(&key))
        {
            return Err(
                "A child already exists for this step. Inspect its run before continuing.".into(),
            );
        }
        // A child runs its groups side by side only if its parent's start approved that.
        let scope = if parent.parallel {
            StartScope::Approved(project)
        } else {
            StartScope::Project(project)
        };
        let mut run = Entry::new(
            self,
            child,
            scope,
            Some(key),
            parent.subject.clone(),
            input.clone(),
            now,
        )?;
        run.actor.clone_from(&parent.actor);
        run.parent_run_id = Some(parent.run_id.clone());
        Ok(run)
    }

    pub(super) fn child_index(&self, parent: &Entry) -> Option<usize> {
        let child = parent.steps.last()?.child_run_id.as_ref()?;
        self.runs.iter().position(|run| {
            run.run_id == *child && run.parent_run_id.as_ref() == Some(&parent.run_id)
        })
    }

    pub(super) fn apply_change(
        &mut self,
        index: usize,
        change: Change,
        now: Timestamp,
    ) -> Result<(), String> {
        let run = &self.runs[index];
        let definition = self.run_plan(run)?;
        let child = if matches!(change, Change::Cancel { .. })
            && matches!(run.phase, Phase::Child { .. })
        {
            Some(self.child_index(run).ok_or(STALE)?)
        } else {
            None
        };
        self.runs[index].apply(&definition, change, now, None)?;
        if let Some(child) = child
            && !self.runs[child].phase.status().ended()
        {
            let child_run = &self.runs[child];
            let child_def = self
                .definition(&child_run.workflow, Some(child_run.version))?
                .clone();
            self.runs[child].apply(
                &child_def,
                Change::Cancel {
                    reason: Some("Cancelled with the parent workflow.".into()),
                },
                now,
                None,
            )?;
        }
        Ok(())
    }

    // Each pass either starts a named child, collects one outcome, or exits.
    // A child can pause for intervention without blocking other runs.
    pub(super) fn settle(
        &mut self,
        now: Timestamp,
        project: Option<&str>,
        try_cleanup: bool,
    ) -> Result<(), String> {
        for _ in 0..=MAX_ACTIVE * MAX_CALLS * 2 {
            self.settle_local(now, project)?;
            // A child that just ended starts its cleanup before its parent
            // looks, so the parent collects it only once that is done.
            if try_cleanup {
                self.settle_ends(now, project)?;
            } else {
                self.begin_ends();
            }
            let Some(index) = self.runs.iter().rposition(|run| {
                self.in_scope(run, project)
                    && match &run.phase {
                        Phase::Ready => {
                            self.enabled && run.steps.last().is_some_and(|s| s.kind == "invoke")
                        }
                        Phase::Child { cancel } if self.enabled || cancel.is_some() => self
                            .child_index(run)
                            .is_some_and(|i| self.runs[i].phase.status().ended()),
                        _ => false,
                    }
            }) else {
                return Ok(());
            };
            if matches!(self.runs[index].phase, Phase::Ready) {
                let child = self.build_child(index, now);
                let parent = &mut self.runs[index];
                parent.touch(now)?;
                match child {
                    Ok(run) => {
                        parent.steps.last_mut().ok_or(STALE)?.child_run_id =
                            Some(run.run_id.clone());
                        parent.phase = Phase::Child { cancel: None };
                        self.runs.insert(0, run);
                    }
                    Err(reason) => parent.fail(&reason, false, now),
                }
            } else {
                let parent = &self.runs[index];
                let Phase::Child { cancel } = &parent.phase else {
                    return Err(STALE.into());
                };
                if let Some(reason) = cancel.clone() {
                    self.runs[index].cancelled(reason, now);
                } else {
                    let def = self.run_plan(parent)?;
                    let child = &self.runs[self.child_index(parent).ok_or(STALE)?];
                    let result = match &child.phase {
                        Phase::Completed => {
                            json!({"outcome":"completed","value":child.steps.iter().rev().find_map(StepRecord::output)})
                        }
                        Phase::Returned(value) => json!({"outcome":"completed","value":value}),
                        Phase::Stopped(why) => json!({"outcome":"stopped","reason":why}),
                        Phase::Skipped(why) => json!({"outcome":"skipped","reason":why}),
                        Phase::Cancelled(why) => json!({"outcome":"cancelled","reason":why}),
                        _ => return Err(STALE.into()),
                    };
                    self.runs[index].complete(Some(result), now);
                    self.runs[index].advance(&def, now);
                }
                self.runs[index].touch(now)?;
            }
        }
        Err("The workflow exceeded its child step limit.".into())
    }

    pub(super) fn valid_links(&self, run: &Entry, plan: Option<&Definition>) -> bool {
        if run.phase.status().ended() {
            return true;
        }
        if let Some(id) = &run.parent_run_id {
            let Some(parent) = self.runs.iter().find(|parent| &parent.run_id == id) else {
                return false;
            };
            if parent.actor != run.actor
                || !matches!(parent.phase, Phase::Child { .. })
                || parent
                    .steps
                    .last()
                    .and_then(|step| step.child_run_id.as_ref())
                    != Some(&run.run_id)
            {
                return false;
            }
        }
        let Phase::Child { cancel } = &run.phase else {
            return true;
        };
        let Some(index) = self.child_index(run) else {
            return false;
        };
        let child = &self.runs[index];
        let Some(def) = plan else {
            return false;
        };
        let Some(Step::Invoke {
            name,
            workflow,
            version,
            item,
            ..
        }) = def.steps.get(run.steps.len().saturating_sub(1))
        else {
            return false;
        };
        child.actor == run.actor
            && child.workflow == *workflow
            && child.version == *version
            && item.as_deref().is_none_or(|input| &child.input == input)
            && child.key.as_deref() == Some(format!("invoke:{}:{name}", run.run_id).as_str())
            && (child.project.is_none() || child.project == run.project)
            && (cancel.is_none()
                || std::iter::once(&child.phase)
                    .chain(child.lanes.iter().map(|lane| &lane.phase))
                    .any(|phase| {
                        matches!(
                            phase,
                            Phase::Agent {
                                stop: Some(Interrupt::Cancel(_)),
                                ..
                            }
                        )
                    }))
            && (!self.enabled || !child.phase.status().ended())
    }
}
