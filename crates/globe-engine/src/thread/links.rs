use super::{Refusal, Thread, Visibility};
use crate::links::{Edit, Item, Kind, Signal};
use globe_core::git::github::WatchStatus;

const MAX_LINKS: usize = 100;
const MAX_WATCHES: usize = 10;

fn parse(kind: Kind, url: &str) -> Result<Item, Refusal> {
    Item::parse(kind, url).map_err(|message| Refusal::Failed(message.into()))
}

fn add(items: &mut Vec<Item>, item: Item) -> Result<&mut Item, Refusal> {
    if let Some(index) = items.iter().position(|i| i.same(&item)) {
        return Ok(&mut items[index]);
    }
    if items.len() >= MAX_LINKS {
        return Err(Refusal::Failed("A thread can link up to 100 items.".into()));
    }
    let index = items.len();
    items.push(item);
    Ok(&mut items[index])
}

impl Thread {
    pub fn links(&self) -> &[Item] {
        self.record.links()
    }

    pub fn watching(&self) -> bool {
        self.links().iter().any(Item::watching)
    }

    pub(crate) fn guide_target(&mut self, target: &Item) -> Option<&mut Item> {
        self.record.links.iter_mut().find(|link| link.same(target))
    }

    pub(crate) fn guide_changed(&mut self) {
        self.changed();
    }

    pub(crate) fn edit_links(&mut self, edit: Edit) -> Result<bool, Refusal> {
        if self.record.visibility == Visibility::Archived {
            return Err(Refusal::Settled);
        }
        let mut items = self.record.links.clone();
        match edit {
            Edit::Link { urls, .. } | Edit::Unlink { urls, .. }
                if urls.is_empty() || urls.len() > MAX_LINKS =>
            {
                return Err(Refusal::Failed("Choose between 1 and 100 items.".into()));
            }
            Edit::Link { kind, urls } => {
                for url in urls {
                    add(&mut items, parse(kind, &url)?)?;
                }
            }
            Edit::LinkTracker {
                service,
                repository,
                url,
            } => {
                let item = Item::tracker(service, &repository, &url)
                    .map_err(|message| Refusal::Failed(message.into()))?;
                add(&mut items, item)?;
            }
            Edit::Unlink { kind, urls } => {
                for url in urls {
                    // A private tracker may have been disconnected since the
                    // link was stored. Its exact saved URL is enough to remove it.
                    if let Some(index) = items
                        .iter()
                        .position(|item| item.kind == kind && item.url == url)
                    {
                        items.remove(index);
                        continue;
                    }
                    let target = parse(kind, &url)?;
                    items.retain(|item| !item.same(&target));
                }
            }
            Edit::Watch { url, until_merged } => {
                if !self.open() || self.stopping() {
                    return Err(Refusal::Settled);
                }
                if self.record.delegation().is_some() || self.record.board_agent().is_some() {
                    return Err(Refusal::Failed(
                        "Watch this pull request from its parent thread.".into(),
                    ));
                }
                let target = parse(Kind::Pull, &url)?;
                if !target.url.starts_with("https://github.com/") {
                    return Err(Refusal::Failed(
                        "Choose a pull request on this project's GitHub origin.".into(),
                    ));
                }
                let item = add(&mut items, target)?;
                if !item.watching() {
                    item.delivery = Some((self.active_choice().clone(), self.record.permissions));
                }
                item.start(until_merged.unwrap_or_else(|| item.until_merged()));
                if items.iter().filter(|i| i.watching()).count() > MAX_WATCHES {
                    return Err(Refusal::Failed(
                        "A thread can watch up to 10 pull requests.".into(),
                    ));
                }
            }
            Edit::Unwatch { url } => {
                let target = parse(Kind::Pull, &url)?;
                if let Some(item) = items.iter_mut().find(|i| i.same(&target)) {
                    item.stop();
                }
            }
        }
        if self.record.links == items {
            return Ok(false);
        }
        self.record.links = items;
        self.save();
        self.changed();
        Ok(true)
    }

    pub(super) fn stop_watches(&mut self) -> bool {
        let mut any = false;
        for item in &mut self.record.links {
            any |= item.stop();
        }
        if any {
            self.save();
            self.changed();
        }
        any
    }

    pub(crate) fn review_baseline(&mut self, target: &Item, status: WatchStatus) {
        if let Some(item) = self
            .record
            .links
            .iter_mut()
            .find(|i| i.same(target) && i.watching())
        {
            item.observed(Ok(status));
            if !item.watching() {
                item.stop();
            }
            self.save();
            self.changed();
        }
    }

    pub(crate) fn review_result(&mut self, id: &str, result: Option<Result<WatchStatus, ()>>) {
        let Some(item) = self
            .record
            .links
            .iter_mut()
            .find(|i| i.watch_id() == Some(id))
        else {
            return;
        };
        let previous = item.clone();
        if let Some(read) = result {
            if let Some(signal) = item.observed(read) {
                item.pending = Some(signal);
            }
        } else {
            item.wrong_project();
        }
        if previous != *item {
            self.save();
            self.changed();
        }
    }

    pub(crate) fn take_reviews(&mut self) -> Vec<(u64, Signal, bool)> {
        if !self.links().iter().any(|item| item.pending.is_some())
            || self.busy()
            || self.held()
            || self.saving_reply().is_some()
            || !self.queue().is_empty()
        {
            return vec![];
        }
        let deliver =
            self.open() && !self.queue().paused() && !self.stopping() && !self.record.unsent();
        let choice = self.choice().clone();
        let permissions = self.record.permissions;
        let mut news = Vec::new();
        let mut unread = false;
        for item in &mut self.record.links {
            let Some(signal) = item.pending.take() else {
                continue;
            };
            if deliver
                && item
                    .delivery
                    .as_ref()
                    .is_some_and(|(model, p)| model == &choice && *p == permissions)
            {
                news.push((item.number, signal, item.watching()));
            } else {
                unread = true;
            }
            if !item.watching() {
                item.delivery = None;
            }
        }
        self.record.unread |= unread;
        self.save();
        self.changed();
        news
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{history::Record, models::Model};
    const PR: &str = "https://github.com/team/repo/pull/3";
    fn thread() -> Thread {
        Thread::new(Record::new("/demo".into()), None, Model::default())
    }

    #[test]
    fn a_tracker_link_is_bound_to_the_selected_server_and_survives_disconnect() {
        use globe_core::git::issues::Service;
        let mut t = thread();
        for (service, repository, url, kind) in [
            (
                Service::JiraDataCenter,
                "jira.example.com:8443/jira/ENG",
                "https://jira.example.com:8443/jira/browse/ENG-7",
                Kind::Issue,
            ),
            (
                Service::AzureServer,
                "devops.example.com/tfs/Team/Web App",
                "https://devops.example.com/tfs/Team/Web%20App/_workitems/edit/7",
                Kind::Issue,
            ),
            (
                Service::BitbucketDataCenter,
                "code.example.com/bb/PROJ/repo",
                "https://code.example.com/bb/projects/PROJ/repos/repo/pull-requests/7",
                Kind::Pull,
            ),
        ] {
            let link = |url: &str| Edit::LinkTracker {
                service,
                repository: repository.into(),
                url: url.into(),
            };
            assert!(
                t.edit_links(link(&url.replace("example.com", "other.example")))
                    .is_err()
            );
            assert!(t.edit_links(link(&url.replace("https:", "http:"))).is_err());
            assert!(t.edit_links(link(&url.replace('7', "0"))).is_err());
            assert!(t.links().is_empty());
            assert!(t.edit_links(link(url)).unwrap());
            assert!(!t.edit_links(link(url)).unwrap());
            let item = &t.links()[0];
            assert_eq!(item.kind, kind);
            assert_eq!(item.number, 7);
            assert_eq!(item.url, url);
            assert_eq!(item.repository, repository);
            assert!(
                t.edit_links(Edit::Unlink {
                    kind,
                    urls: vec![url.into()]
                })
                .unwrap()
            );
            assert!(t.links().is_empty());
        }
    }
    fn watch() -> Edit {
        Edit::Watch {
            url: PR.into(),
            until_merged: None,
        }
    }

    #[test]
    fn a_link_batch_is_atomic_and_keeps_a_new_thread_while_stop_only_ends_its_watch() {
        let mut t = thread();
        assert!(
            t.edit_links(Edit::Link {
                kind: Kind::Pull,
                urls: vec![PR.into(), "bogus".into()]
            })
            .is_err()
        );
        assert!(t.links().is_empty());
        assert!(t.edit_links(watch()).unwrap());
        assert!(!t.edit_links(watch()).unwrap());
        assert!(!t.vacant());
        let id = t.links()[0].watch_id().unwrap().to_owned();
        assert!(t.summary().at_work);
        assert!(!t.would_settle(u64::MAX, false));
        t.stop().unwrap();
        t.review_result(&id, None);
        assert!(!t.watching());
        assert!(t.take_reviews().is_empty());
        assert_eq!(t.links().len(), 1);
        t.edit_links(Edit::Unlink {
            kind: Kind::Pull,
            urls: vec![PR.into()],
        })
        .unwrap();
        assert!(t.links().is_empty());
    }

    #[test]
    fn reopening_a_settled_thread_does_not_restart_a_watch_or_let_a_late_read_end_its_replacement()
    {
        let mut t = thread();
        t.edit_links(watch()).unwrap();
        let old = t.links()[0].watch_id().unwrap().to_owned();
        t.toggle_settled().unwrap();
        assert!(!t.watching());
        assert!(t.edit_links(watch()).is_err());
        t.toggle_settled().unwrap();
        assert!(!t.watching());
        t.edit_links(watch()).unwrap();
        t.review_result(&old, None);
        assert!(t.watching());
        let id = t.links()[0].watch_id().unwrap().to_owned();
        t.review_result(&id, None);
        assert!(!t.watching());
        assert!(t.take_reviews().is_empty());
        assert!(t.record().unread);
    }
}
