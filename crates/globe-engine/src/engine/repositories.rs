//! The paired desktop and the archive owner both check the reviewed checkout.
//! Only the owner may reserve the thread and attach the resulting identities.
use super::{By, Reply, ThreadHandle, link, lock};
use globe_core::{
    git::{CompanionReview, NestedWorktree, Stop, Target, Worktree},
    policy::{self, Capability},
    runtime::repositories::Approval,
};
use serde::{Deserialize, Serialize};

const CHANGED: &str =
    "The thread, tracked repository or checkout changed. Review the selection again.";
const UNSAVED: &str = "Couldn't save this checkout. Check the profile before continuing.";

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Request {
    parent: Worktree,
    review: CompanionReview,
    tree: Worktree,
}

impl Request {
    fn new(parent: &Target, plan: &NestedWorktree) -> Result<Self, String> {
        Ok(Self {
            parent: parent.tree.clone(),
            review: plan.independent_review().ok_or(CHANGED)?.clone(),
            tree: plan.target().tree.clone(),
        })
    }
}

impl ThreadHandle {
    fn check_repository(&self, parent: &Target, request: &Request) -> Result<(), String> {
        policy::current().require(Capability::Desktop)?;
        let archive = self.engine.archive().ok_or(UNSAVED)?;
        if parent.tree.sparse.is_some()
            || parent.tree != request.parent
            || Approval::for_checkout(archive.root(), &parent.project, request.review.project())
                .is_none()
        {
            return Err(CHANGED.into());
        }
        Ok(())
    }

    pub fn add_independent_repository(
        &self,
        parent: &Target,
        plan: &NestedWorktree,
        stop: &Stop,
    ) -> Result<(), String> {
        if !self.engine.caught_up()
            || stop.stopped()
            || self.read_open(|t| t.target()).flatten().as_ref() != Some(parent)
        {
            return Err(CHANGED.into());
        }
        let request = Request::new(parent, plan)?;
        if self.engine.0.linked.is_some() {
            self.check_repository(parent, &request)?;
            return self.save_with_stop(link::Save::AddRepository(Box::new(request)), Some(stop));
        }
        self.create_repository(&request, stop)
    }

    pub(super) fn create_repository(&self, request: &Request, stop: &Stop) -> Result<(), String> {
        let _children = lock(&self.slot.starting_child);
        let _keeping = lock(&self.slot.keeping);
        let parent = self.read_open(|t| t.target()).flatten().ok_or(CHANGED)?;
        self.private_worktree(&parent)?;
        self.act(By::Desk, |inner| {
            if inner.closed || stop.stopped() || !inner.thread.reserve_repository(&parent, stop) {
                return Err(CHANGED.to_owned());
            }
            Ok(())
        })?;
        let create = || {
            self.check_repository(&parent, request)?;
            let plan = NestedWorktree::plan_independent(&parent, request.review.project())?;
            if &Request::new(&parent, &plan)? != request {
                return Err(CHANGED.to_owned());
            }
            self.private_worktree(&parent)?;
            self.check_repository(&parent, request)?;
            let child = plan.create_independent(stop)?;
            let updated = parent.with_companion(child)?;
            // A completed checkout stays registered even if Stop arrives during the save.
            let saved = self.act(By::Desk, |inner| {
                if inner.closed || inner.thread.target().as_ref() != Some(&parent) {
                    return Err(CHANGED.to_owned());
                }
                let saving = inner
                    .thread
                    .attach_repository(updated.tree)
                    .ok_or(UNSAVED)?;
                let (send, saved) = async_channel::bounded(1);
                self.wait_for(Reply::Save(saving, Some(send)));
                Ok(saved)
            })?;
            saved.recv_blocking().map_err(|_| UNSAVED)?
        };
        let result = create();
        self.act(By::Desk, |inner| {
            inner.thread.finish_checkout_change(&result)
        });
        result
    }
}
