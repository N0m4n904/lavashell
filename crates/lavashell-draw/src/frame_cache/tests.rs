// SPDX-License-Identifier: GPL-3.0-only
use super::FrameCache;
use std::cell::Cell;
use std::convert::Infallible;

#[test]
fn a_value_asked_for_in_this_or_the_last_frame_is_kept_and_any_other_is_made_again()
-> Result<(), Infallible> {
    let made = Cell::new(0);
    let mut cache = FrameCache::default();
    let ask = |cache: &mut FrameCache<&'static str, usize>, key: &'static str| {
        cache
            .get_or_try_insert_with(key, |_| {
                made.set(made.get() + 1);
                Ok::<usize, Infallible>(made.get())
            })
            .copied()
    };
    let first = ask(&mut cache, "kept")?;
    assert_eq!(ask(&mut cache, "dropped")?, first + 1);
    assert_eq!(ask(&mut cache, "kept")?, first);
    cache.start_frame();
    assert_eq!(ask(&mut cache, "kept")?, first);
    cache.start_frame();
    cache.start_frame();
    assert_eq!(ask(&mut cache, "kept")?, first + 2);
    assert_eq!(ask(&mut cache, "dropped")?, first + 3);
    Ok(())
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
