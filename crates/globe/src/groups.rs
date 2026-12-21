use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Each group lists its thread IDs in pane order, left to right.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct ThreadGroups(Vec<Vec<String>>);

impl ThreadGroups {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn position(&self, id: &str) -> Option<(usize, usize)> {
        self.0.iter().enumerate().find_map(|(group, members)| {
            let pane = members.iter().position(|member| member == id)?;
            Some((group, pane))
        })
    }

    pub(crate) fn members(&self, id: &str) -> Option<&[String]> {
        let (group, _) = self.position(id)?;
        Some(&self.0[group])
    }

    pub(crate) fn join(&mut self, source: &str, target: &str) -> bool {
        if source == target || source.is_empty() || target.is_empty() {
            return false;
        }
        if let Some((group, from)) = self.position(source)
            && let Some(to) = self.0[group].iter().position(|id| id == target)
        {
            self.0[group].swap(from, to);
            return true;
        }

        self.detach(source);
        if let Some((group, _)) = self.position(target) {
            self.0[group].push(source.to_owned());
        } else {
            self.0.push(vec![target.to_owned(), source.to_owned()]);
        }
        true
    }

    pub(crate) fn detach(&mut self, id: &str) -> bool {
        let Some((group, pane)) = self.position(id) else {
            return false;
        };
        self.0[group].remove(pane);
        if self.0[group].len() < 2 {
            self.0.remove(group);
        }
        true
    }

    pub(crate) fn ungroup(&mut self, id: &str) -> bool {
        let Some((group, _)) = self.position(id) else {
            return false;
        };
        self.0.remove(group);
        true
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        let mut seen = HashSet::new();
        self.0.retain_mut(|members| {
            members.retain(|id| !id.is_empty() && keep(id) && seen.insert(id.clone()));
            if let [single] = members.as_slice() {
                seen.remove(single);
            }
            members.len() >= 2
        });
    }
}

#[cfg(test)]
mod tests {
    use super::ThreadGroups;

    #[test]
    fn drops_append_to_the_right_and_swap_within_a_group() {
        let mut groups = ThreadGroups::default();
        assert!(groups.join("b", "a"));
        assert!(groups.join("c", "a"));
        assert_eq!(groups.members("b").expect("group"), ["a", "b", "c"]);

        assert!(groups.join("c", "a"));
        assert!(!groups.join("b", "b"));
        assert!(!groups.join("b", ""));
        assert!(!groups.join("", "a"));
        assert_eq!(groups.members("a").expect("group"), ["c", "b", "a"]);
    }

    #[test]
    fn moving_one_pane_preserves_both_groups_until_one_is_a_singleton() {
        let mut groups = ThreadGroups::default();
        groups.join("b", "a");
        groups.join("c", "b");
        groups.join("e", "d");

        assert!(groups.join("b", "d"));
        assert_eq!(groups.members("a").expect("source"), ["a", "c"]);
        assert_eq!(groups.members("b").expect("target"), ["d", "e", "b"]);

        assert!(groups.join("a", "e"));
        assert!(groups.members("c").is_none());
        assert_eq!(groups.members("a").expect("target"), ["d", "e", "b", "a"]);
    }

    #[test]
    fn detach_removes_one_pane_and_ungroup_removes_the_whole_split() {
        let mut groups = ThreadGroups::default();
        groups.join("b", "a");
        groups.join("c", "a");
        groups.join("e", "d");

        assert!(groups.detach("b"));
        assert!(!groups.detach("b"));
        assert_eq!(groups.members("c").expect("pair"), ["a", "c"]);
        assert!(groups.ungroup("a"));
        assert!(!groups.ungroup("c"));
        assert!(groups.detach("d"));
        assert!(groups.is_empty());
    }

    #[test]
    fn restoring_keeps_each_live_thread_in_its_first_surviving_group() {
        let mut groups: ThreadGroups = serde_json::from_str(
            r#"[[],["a","missing"],["a","b","a",""],["b","c","d"],["e","archived"]]"#,
        )
        .expect("saved groups");
        groups.retain(|id| !matches!(id, "missing" | "archived"));
        assert_eq!(
            serde_json::to_string(&groups).expect("save groups"),
            r#"[["a","b"],["c","d"]]"#
        );
    }
}
