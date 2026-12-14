// SPDX-License-Identifier: GPL-3.0-only
use super::BridgeError;
use lavashell_core::scene::fade_of_opacity;
use lavashell_draw::{Group, LeafDraft, UnitInterval};

pub(super) fn prepare(alpha: f64) -> Result<Option<Group>, BridgeError> {
    fade_of_opacity(alpha)
        .map(|fade| Ok(Group::with_opacity(UnitInterval::new(fade)?)))
        .transpose()
}

pub(super) fn record(
    alpha: f64,
    leaf: &mut LeafDraft,
    inside: impl FnOnce(&mut LeafDraft),
) -> Result<(), BridgeError> {
    match prepare(alpha)? {
        Some(group) => leaf.grouped(group, inside),
        None => inside(leaf),
    }
    Ok(())
}
