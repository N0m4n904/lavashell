// SPDX-License-Identifier: GPL-3.0-only
use super::*;

fn cards(count: u32) -> Vec<Arc<[Painted]>> {
    (0..count)
        .map(|index| Arc::from([leaf(None, f64::from(index) * 10.0)]))
        .collect()
}

fn card(items: &[Arc<[Painted]>], index: usize) -> Painted {
    let ordinal = u32::try_from(index).unwrap_or(0);
    component(
        u64::from(ordinal) + 1,
        f64::from(ordinal) * 20.0,
        &items[index],
    )
}

#[test]
fn scroll_window_shift_removes_leading_and_inserts_trailing_without_moving_survivors() -> TestResult
{
    let items = cards(8);
    let window = |range: std::ops::Range<usize>| -> Vec<Painted> {
        range.map(|index| card(&items, index)).collect()
    };
    let mut consumer = Consumer::default();
    let initial = consumer.show(&window(0..5))?;
    assert!(initial.iter().all(|kind| *kind == Received::Insert));
    let before_roots = consumer.sink.tree.children(SceneTree::ROOT, None)?.to_vec();
    let before = leaf_identities(&consumer.sink.tree);
    let shifted = consumer.show(&window(2..7))?;
    assert!(!shifted.contains(&Received::Move));
    let count = |kind| shifted.iter().filter(|k| **k == kind).count();
    assert_eq!((count(Received::Remove), count(Received::Insert)), (2, 4));
    assert_eq!(
        consumer.sink.tree.children(SceneTree::ROOT, None)?[..3],
        before_roots[2..5]
    );
    assert_eq!(leaf_identities(&consumer.sink.tree)[..3], before[2..5]);
    Ok(())
}

#[test]
fn placement_cursor_inserts_at_front_and_middle_without_moving_existing_children() -> TestResult {
    let items = cards(5);
    let mut consumer = Consumer::default();
    assert!(
        consumer
            .show(&[card(&items, 1), card(&items, 3)])?
            .iter()
            .all(|kind| *kind == Received::Insert)
    );
    let [n1, n3] = consumer
        .sink
        .tree
        .children(SceneTree::ROOT, None)?
        .to_vec()
        .exactly("two initial root children")?;

    let inserted_front = consumer.show(&[card(&items, 0), card(&items, 1), card(&items, 3)])?;
    assert!(!inserted_front.contains(&Received::Move));
    assert!(inserted_front.iter().all(|kind| *kind == Received::Insert));
    let [n0, front_n1, front_n3] = consumer
        .sink
        .tree
        .children(SceneTree::ROOT, None)?
        .to_vec()
        .exactly("three root children after front insert")?;
    assert_eq!([front_n1, front_n3], [n1, n3]);

    let inserted_middle = consumer.show(&[
        card(&items, 0),
        card(&items, 1),
        card(&items, 2),
        card(&items, 3),
    ])?;
    assert!(!inserted_middle.contains(&Received::Move));
    assert!(inserted_middle.iter().all(|kind| *kind == Received::Insert));
    let [mid_n0, mid_n1, n2, mid_n3] = consumer
        .sink
        .tree
        .children(SceneTree::ROOT, None)?
        .to_vec()
        .exactly("four root children after middle insert")?;
    assert_eq!([mid_n0, mid_n1, mid_n3], [n0, n1, n3]);
    assert_ne!(n2, n0);
    assert_ne!(n2, n1);
    assert_ne!(n2, n3);
    Ok(())
}

#[test]
fn placement_cursor_reorders_survivors_while_removing_skipped_leading_and_middle_nodes()
-> TestResult {
    let items = cards(6);
    let mut consumer = Consumer::default();
    assert!(
        consumer
            .show(&[
                card(&items, 0),
                card(&items, 1),
                card(&items, 2),
                card(&items, 3),
                card(&items, 4),
            ])?
            .iter()
            .all(|kind| *kind == Received::Insert)
    );
    let [n0, n1, n2, n3, n4] = consumer
        .sink
        .tree
        .children(SceneTree::ROOT, None)?
        .to_vec()
        .exactly("five initial root children")?;
    let before = leaf_identities(&consumer.sink.tree);

    let reordered = consumer.show(&[card(&items, 3), card(&items, 1), card(&items, 4)])?;
    let count = |kind| reordered.iter().filter(|k| **k == kind).count();
    assert_eq!(
        (
            count(Received::Insert),
            count(Received::Move),
            count(Received::Remove)
        ),
        (0, 1, 2)
    );
    let after_roots = consumer.sink.tree.children(SceneTree::ROOT, None)?;
    assert_eq!(after_roots, [n3, n1, n4]);
    assert!(!after_roots.contains(&n0));
    assert!(!after_roots.contains(&n2));
    assert_eq!(
        leaf_identities(&consumer.sink.tree),
        [before[3].clone(), before[1].clone(), before[4].clone()]
    );
    Ok(())
}
