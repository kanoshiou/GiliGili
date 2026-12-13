use std::{
    collections::{BTreeMap, HashSet},
    num::NonZeroU64,
    ops::Range,
};

pub fn mention_ranges<'a>(
    message: &'a str,
    mentions: &'a BTreeMap<String, NonZeroU64>,
) -> impl Iterator<Item = (Range<usize>, NonZeroU64)> + 'a {
    let mut end = 0;
    message.match_indices('@').filter_map(move |(start, _)| {
        if start < end
            || (start != end
                && message[..start].ends_with(|c: char| {
                    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-')
                }))
        {
            return None;
        }
        let tail = &message[start + 1..];
        let (name, uid) = mentions
            .iter()
            .filter(|(name, _)| {
                !name.is_empty()
                    && tail.strip_prefix(name.as_str()).is_some_and(|rest| {
                        !rest.starts_with(|ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '-'))
                    })
            })
            .max_by_key(|(name, _)| name.len())?;
        end = start + 1 + name.len();
        Some((start..end, *uid))
    })
}

pub fn reaches_mention_limit(mentions: &BTreeMap<String, NonZeroU64>, limit: u16) -> bool {
    let limit = usize::from(limit);
    if limit == 0 || mentions.len() < limit {
        return false;
    }
    let mut users = HashSet::new();
    mentions.values().any(|uid| users.insert(uid) && users.len() >= limit)
}

pub fn only_mentions(message: &str, mentions: &BTreeMap<String, NonZeroU64>) -> bool {
    let mut cursor = 0;
    let mut found = false;
    for (range, _) in mention_ranges(message, mentions) {
        let gap = &message[cursor..range.start];
        if cursor == 0
            && gap.trim() == "回复"
            && let Some(body) = message[range.end..].trim_start().strip_prefix([':', '：'])
        {
            cursor = message.len() - body.len();
            continue;
        }
        if !gap.trim_start().chars().all(|ch| ch == '@') {
            return false;
        }
        found = true;
        cursor = range.end;
    }
    found && message[cursor..].trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_for_one_account_count_as_one_person() {
        let mut names =
            BTreeMap::from([("旧昵称".into(), NonZeroU64::MIN), ("新昵称".into(), NonZeroU64::MIN)]);
        assert!(!reaches_mention_limit(&names, 0));
        assert!(reaches_mention_limit(&names, 1));
        assert!(!reaches_mention_limit(&names, 2));
        names.insert("另一位用户".into(), NonZeroU64::new(2).unwrap());
        assert!(reaches_mention_limit(&names, 2));
    }

    #[test]
    fn repeated_mentions_keep_extra_at_signs_out_of_click_targets() {
        let text = "@sl星宫六喰 @sl星宫六喰 @@@@@@@@sl星宫六喰";
        let uid = NonZeroU64::new(570041658).unwrap();
        let names = BTreeMap::from([("sl星宫六喰".into(), uid)]);
        let hits = mention_ranges(text, &names)
            .map(|(range, id)| (&text[range], id))
            .collect::<Vec<_>>();
        assert_eq!(hits, [("@sl星宫六喰", uid); 3]);
        assert!(only_mentions(text, &names));
        assert!(!only_mentions("@@@", &names));
        assert!(!only_mentions("@sl星宫六喰 @@@", &names));
        assert!(!only_mentions("@@@sl星宫六喰 你好", &names));
    }

    #[test]
    fn names_are_matched_at_boundaries_and_longest_first() {
        let names = BTreeMap::from([
            ("小明".into(), NonZeroU64::MIN),
            ("小明 同学".into(), NonZeroU64::MIN),
            ("Alice".into(), NonZeroU64::MIN),
        ]);
        let text = "回复@小明 同学：@Alice@小明，test@Alice @Alice2 https://example.org/@Alice";
        let hits = mention_ranges(text, &names)
            .map(|(range, _)| &text[range])
            .collect::<Vec<_>>();
        assert_eq!(hits, ["@小明 同学", "@Alice", "@小明"]);
    }

    #[test]
    fn mentions_require_actual_names_and_a_nonempty_body() {
        let uid = NonZeroU64::new(1).unwrap();
        let mentions =
            BTreeMap::from([("小明".into(), uid), ("小明 同学".into(), uid), ("Alice".into(), uid)]);
        assert!(only_mentions(" @小明 同学 @Alice\n", &mentions));
        assert!(only_mentions("回复 @小明 同学： @Alice@小明", &mentions));
        assert!(!only_mentions("回复 @小明:", &mentions));
        assert!(!only_mentions("@小明 后续文字", &mentions));
        assert!(!only_mentions("@Alice@example.com", &mentions));
        assert!(!only_mentions("@Alice2", &mentions));
        assert!(!only_mentions("@普通文本", &mentions));
    }
}
