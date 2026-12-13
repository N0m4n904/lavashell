// SPDX-License-Identifier: GPL-3.0-only
use super::FrameCache;
use std::cell::Cell;

#[test]
fn a_value_asked_for_in_this_or_the_last_frame_is_kept_and_any_other_is_made_again() {
    let made = Cell::new(0);
    let mut cache = FrameCache::default();
    let ask = |cache: &mut FrameCache<&'static str, usize>, key: &'static str| {
        *cache.get_or_insert_by(
            key,
            || key,
            || {
                made.set(made.get() + 1);
                made.get()
            },
        )
    };
    let first = ask(&mut cache, "kept");
    assert_eq!(ask(&mut cache, "dropped"), first + 1);
    assert_eq!(ask(&mut cache, "kept"), first);
    cache.start_frame();
    assert_eq!(ask(&mut cache, "kept"), first);
    cache.start_frame();
    cache.start_frame();
    assert_eq!(ask(&mut cache, "kept"), first + 2);
    assert_eq!(ask(&mut cache, "dropped"), first + 3);
}

#[test]
fn a_borrowed_lookup_builds_an_owned_key_only_on_a_miss() {
    let keys_built = Cell::new(0);
    let values_made = Cell::new(0);
    let mut cache: FrameCache<String, usize> = FrameCache::default();
    let ask = |cache: &mut FrameCache<String, usize>, lookup: &str| {
        *cache.get_or_insert_by(
            lookup,
            || {
                keys_built.set(keys_built.get() + 1);
                lookup.to_owned()
            },
            || {
                values_made.set(values_made.get() + 1);
                values_made.get()
            },
        )
    };
    let first = ask(&mut cache, "kept");
    assert_eq!((keys_built.get(), values_made.get()), (1, 1));
    assert_eq!(ask(&mut cache, "kept"), first);
    assert_eq!((keys_built.get(), values_made.get()), (1, 1));
    cache.start_frame();
    assert_eq!(ask(&mut cache, "kept"), first);
    assert_eq!((keys_built.get(), values_made.get()), (1, 1));
    cache.start_frame();
    cache.start_frame();
    assert_eq!(ask(&mut cache, "kept"), first + 1);
    assert_eq!((keys_built.get(), values_made.get()), (2, 2));
}

#[test]
fn get_mut_promotes_entries_from_last_frame_and_mutates_in_place() {
    let mut cache: FrameCache<String, usize> = FrameCache::default();
    cache.insert("kept".to_owned(), 1);
    cache.start_frame();
    if let Some(value) = cache.get_mut("kept") {
        *value = 2;
    }
    if let Some(value) = cache.get_mut("kept") {
        *value = 3;
    }
    assert_eq!(cache.get("kept"), Some(&3));
    cache.start_frame();
    assert_eq!(cache.get("kept"), Some(&3));
    assert_eq!(cache.get_mut("missing"), None);
}
