use super::Member;
use std::ops::Range;

pub(super) fn find<'a>(
    text: &'a str,
    members: &'a [Member],
) -> impl Iterator<Item = (Range<usize>, u64)> + 'a {
    let mut last = 0;
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    text.match_indices('@').filter_map(move |(start, _)| {
        if start < last || text[..start].ends_with(word) {
            return None;
        }
        let after = &text[start + 1..];
        let member = members
            .iter()
            .filter(|m| {
                let n = m.name.len();
                !m.name.is_empty()
                    && after
                        .get(..n)
                        .is_some_and(|part| part.eq_ignore_ascii_case(&m.name))
                    && !after[n..].starts_with(word)
            })
            .max_by_key(|m| m.name.len())?;
        last = start + 1 + member.name.len();
        Some((start..last, member.id))
    })
}

pub(super) fn pulls(text: &str) -> impl Iterator<Item = u64> + '_ {
    text.split_whitespace().filter_map(|word| {
        let tag = word
            .trim_matches(['.', ',', ':', ';', '!', '?', '(', ')', '[', ']'])
            .strip_prefix('#')?;
        let number = tag.strip_prefix("pr-").unwrap_or(tag);
        number.parse().ok()
    })
}

#[cfg(test)]
mod tests {
    use super::super::Role;
    use super::*;

    #[test]
    fn mentions_pick_the_longest_name_and_skip_email_addresses() {
        let members = ["Amy", "Amy Lane", "Ann"]
            .into_iter()
            .enumerate()
            .map(|(n, name)| Member {
                id: n as u64 + 1,
                name: name.into(),
                role: Role::Contributor,
                active: true,
                pending: false,
            })
            .collect::<Vec<_>>();
        let text = "Hi @Amy Lane and @amy! ann@ann.com @Anna";
        let matches = find(text, &members)
            .map(|(r, id)| (&text[r], id))
            .collect::<Vec<_>>();
        assert_eq!(matches, vec![("@Amy Lane", 2), ("@amy", 1)]);
    }

    #[test]
    fn only_whole_local_references_expand_pull_requests() {
        let text = "PR #17. (#pr-281) #184x org/other#23 and #92";
        assert_eq!(pulls(text).collect::<Vec<_>>(), vec![17, 281, 92]);
    }
}
