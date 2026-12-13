// SPDX-License-Identifier: GPL-3.0-only
use super::trie::Trie;
use crate::test_error::{Required, TestResult};

fn keys() -> Vec<u64> {
    let spread = [0, 1, 63, 64, 1 << 12, 1 << 60, u64::MAX - 64, u64::MAX];
    spread.into_iter().chain(100..400).collect()
}

fn filled() -> Trie<u64> {
    let mut trie = Trie::default();
    for key in keys() {
        trie.insert(key, key);
    }
    trie
}

#[test]
fn every_inserted_key_finds_its_value_and_other_keys_find_none() {
    let mut trie = filled();
    for key in keys() {
        assert_eq!(trie.get(key), Some(&key));
    }
    for absent in [2, 65, 1 << 61, u64::MAX - 1] {
        assert_eq!(trie.get(absent), None);
        assert_eq!(trie.get_mut(absent), None);
    }
}

#[test]
fn inserting_a_present_key_replaces_its_value() {
    let mut trie = filled();
    trie.insert(64, 1);
    assert_eq!(trie.get(64), Some(&1));
    assert_eq!(trie.get(0), Some(&0));
}

#[test]
fn removed_keys_are_gone_and_the_others_stay_until_they_are_removed_too() {
    let mut trie = filled();
    let keys = keys();
    let (first, second) = keys.split_at(keys.len() / 2);
    for key in first {
        assert_eq!(trie.remove(*key).as_deref(), Some(key));
        assert_eq!(trie.remove(*key), None);
    }
    for key in first {
        assert_eq!(trie.get(*key), None);
    }
    for key in second {
        assert_eq!(trie.get(*key), Some(key));
    }
    for key in second {
        assert_eq!(trie.remove(*key).as_deref(), Some(key));
    }
    assert!(trie.is_empty());
}

#[test]
fn a_clone_keeps_its_values_and_shares_every_value_that_neither_side_changed() -> TestResult {
    let mut trie = filled();
    let clone = trie.clone();
    let (changed, removed, added) = (150, 64, 2);
    *trie.get_mut(changed).required("value of a present key")? += 1;
    assert_eq!(trie.remove(removed).as_deref(), Some(&removed));
    trie.insert(added, added);
    assert_eq!(trie.get(changed), Some(&151));
    assert_eq!(clone.get(changed), Some(&150));
    assert_eq!(clone.get(removed), Some(&removed));
    assert_eq!(clone.get(added), None);
    let is_shared = |key: &u64| match (trie.get(*key), clone.get(*key)) {
        (Some(mine), Some(theirs)) => std::ptr::eq(mine, theirs),
        _ => false,
    };
    let shared: Vec<u64> = keys().into_iter().filter(is_shared).collect();
    let untouched: Vec<u64> = (keys().into_iter())
        .filter(|key| ![changed, removed].contains(key))
        .collect();
    assert_eq!(shared, untouched);
    Ok(())
}

#[test]
fn removing_every_key_below_a_shared_branch_leaves_the_clone_whole() {
    let mut trie = filled();
    let clone = trie.clone();
    for key in [0, 1 << 60] {
        assert_eq!(trie.remove(key).as_deref(), Some(&key));
    }
    assert_eq!(trie.get(1 << 12), Some(&(1 << 12)));
    for key in keys() {
        assert_eq!(clone.get(key), Some(&key));
    }
}

#[test]
fn the_length_counts_each_present_key_once() {
    let mut trie = filled();
    assert_eq!(trie.len(), keys().len());
    trie.insert(64, 1);
    assert_eq!(trie.remove(2), None);
    assert_eq!(trie.len(), keys().len());
    assert_eq!(trie.remove(64).as_deref(), Some(&1));
    assert_eq!(trie.len(), keys().len() - 1);
}

#[test]
fn splitting_a_non_root_branch_prefix_in_either_slot_order_keeps_all_keys() {
    let mut trie = Trie::default();
    for key in [0x0001_u64, 0x1081, 0x1082] {
        trie.insert(key, key);
    }
    trie.insert(0x1040, 0x1040);
    trie.insert(0x10c0, 0x10c0);
    let expected = [0x0001_u64, 0x1040, 0x1081, 0x1082, 0x10c0];
    assert_eq!(trie.len(), expected.len());
    for key in expected {
        assert_eq!(trie.get(key), Some(&key));
    }
    for absent in [0x0000_u64, 0x1000, 0x1080, 0x1083, 0x1041, 0x2000] {
        assert_eq!(trie.get(absent), None);
    }
}

#[test]
fn refilling_an_emptied_root_works_for_single_and_multi_level_keys() {
    let mut trie = Trie::default();
    trie.insert(42, 42);
    assert_eq!(trie.remove(42).as_deref(), Some(&42));
    assert!(trie.is_empty());
    assert_eq!(trie.len(), 0);
    assert_eq!(trie.get(42), None);

    for key in [1_u64 << 60, (1_u64 << 60) + 1, 7] {
        trie.insert(key, key);
    }
    for key in [1_u64 << 60, (1_u64 << 60) + 1, 7] {
        assert_eq!(trie.remove(key).as_deref(), Some(&key));
    }
    assert!(trie.is_empty());
    assert_eq!(trie.len(), 0);

    let fresh = [u64::MAX, 0, 1_u64 << 18, (1_u64 << 18) + 65];
    for key in fresh {
        trie.insert(key, key.wrapping_add(1));
    }
    assert!(!trie.is_empty());
    assert_eq!(trie.len(), fresh.len());
    for key in fresh {
        assert_eq!(trie.get(key), Some(&key.wrapping_add(1)));
    }
    assert_eq!(trie.get(42), None);
    assert_eq!(trie.get(7), None);
}

#[test]
fn collapsing_single_child_branches_allows_reinserting_under_collapsed_leaf_and_branch() {
    let mut trie = Trie::default();
    for key in [0x0001_u64, 0x1001, 0x1002, 0x1040] {
        trie.insert(key, key);
    }

    assert_eq!(trie.remove(0x1001).as_deref(), Some(&0x1001));
    assert_eq!(trie.get(0x1002), Some(&0x1002));
    trie.insert(0x1003, 0x1003);
    assert_eq!(trie.get(0x1002), Some(&0x1002));
    assert_eq!(trie.get(0x1003), Some(&0x1003));

    assert_eq!(trie.remove(0x1040).as_deref(), Some(&0x1040));
    assert_eq!(trie.get(0x1002), Some(&0x1002));
    assert_eq!(trie.get(0x1003), Some(&0x1003));
    trie.insert(0x1080, 0x1080);
    assert_eq!(trie.get(0x1080), Some(&0x1080));

    assert_eq!(trie.remove(0x0001).as_deref(), Some(&0x0001));
    assert_eq!(trie.remove(0x1080).as_deref(), Some(&0x1080));
    assert_eq!(trie.remove(0x1002).as_deref(), Some(&0x1002));
    assert_eq!(trie.len(), 1);
    assert_eq!(trie.get(0x1003), Some(&0x1003));

    trie.insert(0x2001, 0x2001);
    assert_eq!(trie.len(), 2);
    assert_eq!(trie.get(0x1003), Some(&0x1003));
    assert_eq!(trie.get(0x2001), Some(&0x2001));
}

#[test]
fn snapshots_preserve_values_and_share_untouched_entries_across_splits_and_collapses() {
    let mut trie = Trie::default();
    let initial = [0x0001_u64, 0x0002, 0x1001, 0x1002];
    for key in initial {
        trie.insert(key, key);
    }

    let before_split = trie.clone();
    trie.insert(0x1040, 0x1040);
    assert_eq!(before_split.get(0x1040), None);
    for key in initial {
        assert_eq!(before_split.get(key), Some(&key));
        assert_eq!(trie.get(key), Some(&key));
        assert!(matches!(
            (trie.get(key), before_split.get(key)),
            (Some(a), Some(b)) if std::ptr::eq(a, b)
        ));
    }

    let before_collapse = trie.clone();
    assert_eq!(trie.remove(0x1001).as_deref(), Some(&0x1001));
    assert_eq!(trie.remove(0x1040).as_deref(), Some(&0x1040));
    assert_eq!(trie.remove(0x0001).as_deref(), Some(&0x0001));
    for key in [0x0001_u64, 0x0002, 0x1001, 0x1002, 0x1040] {
        assert_eq!(before_collapse.get(key), Some(&key));
    }
    for surviving in [0x0002_u64, 0x1002] {
        assert!(matches!(
            (trie.get(surviving), before_collapse.get(surviving)),
            (Some(a), Some(b)) if std::ptr::eq(a, b)
        ));
    }
}

#[test]
fn sparse_and_high_bit_keys_behave_deterministically_regardless_of_order() {
    let ascending = [
        0_u64,
        1,
        63,
        64,
        1 << 6,
        (1 << 6) + 63,
        1 << 12,
        1 << 18,
        1 << 54,
        1 << 60,
        1 << 63,
        u64::MAX - 64,
        u64::MAX - 1,
        u64::MAX,
    ];
    let mut unique = ascending.to_vec();
    unique.sort_unstable();
    unique.dedup();

    let mut descending = unique.clone();
    descending.reverse();

    let mut interleaved = Vec::with_capacity(unique.len());
    let (mut left, mut right) = (0_usize, unique.len());
    while left < right {
        interleaved.push(unique[left]);
        left += 1;
        if left < right {
            right -= 1;
            interleaved.push(unique[right]);
        }
    }

    for order in [&unique, &descending, &interleaved] {
        let mut trie = Trie::default();
        for &key in order {
            trie.insert(key, key ^ 0x55aa);
        }
        assert_eq!(trie.len(), unique.len());
        let found: Vec<u64> = unique
            .iter()
            .copied()
            .filter(|&key| trie.get(key) == Some(&(key ^ 0x55aa)))
            .collect();
        assert_eq!(found, unique);
        for absent in [2_u64, 62, 65, (1 << 60) + 1, (1 << 63) - 1, u64::MAX - 2] {
            assert_eq!(trie.get(absent), None);
        }
        for &key in order {
            assert_eq!(trie.remove(key).as_deref(), Some(&(key ^ 0x55aa)));
        }
        assert!(trie.is_empty());
        assert_eq!(trie.len(), 0);
    }
}
