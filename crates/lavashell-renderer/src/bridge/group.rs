// SPDX-License-Identifier: GPL-3.0-only
use super::effect_layer::{self, PreparedEffectLayer};
use super::opacity;
use super::{
    BridgeError, LeafPlacement, TransformMapping, clip_rect, rounded_rect, transform_mapping,
};
use crate::source_filters::SourceFilters;
use lavashell_core::prelude::BlendMode;
use lavashell_core::scene::tree::{GroupScope, GroupValues};
use lavashell_draw::{AffineTransform, Group, LeafDraft, RoundedRect};

pub(crate) enum PreparedGroup {
    Collapsed,
    Shown(Box<ShownGroup>),
}

pub(crate) struct ShownGroup {
    transform: AffineTransform,
    clip: Option<RoundedRect>,
    opacity: Option<Group>,
    scope: Option<PreparedScope>,
}

enum PreparedScope {
    Clip(RoundedRect),
    Effect(PreparedEffectLayer),
}

impl ShownGroup {
    pub(crate) const fn has_filter(&self) -> bool {
        matches!(
            &self.scope,
            Some(PreparedScope::Effect(effect)) if effect.group.program.is_some()
        )
    }

    pub(crate) fn record(&self, leaf: &mut LeafDraft, inside: impl FnOnce(&mut LeafDraft)) {
        leaf.transformed(self.transform, |moved| {
            let record_inner = |shown: &mut LeafDraft| {
                let record_scope = |faded: &mut LeafDraft| match &self.scope {
                    None => inside(faded),
                    Some(PreparedScope::Clip(clip)) => faded.clipped(*clip, inside),
                    Some(PreparedScope::Effect(effect)) => {
                        faded.grouped(effect.group.clone(), |layer| {
                            layer.clipped(effect.bounds, inside);
                        });
                    }
                };
                match &self.opacity {
                    Some(group) => shown.grouped(group.clone(), record_scope),
                    None => record_scope(shown),
                }
            };
            match self.clip {
                Some(clip) => moved.clipped(clip, record_inner),
                None => record_inner(moved),
            }
        });
    }
}

pub(crate) fn prepare_group(
    values: &GroupValues,
    placement: LeafPlacement,
    source_filters: &SourceFilters,
) -> Result<PreparedGroup, BridgeError> {
    let transform = match transform_mapping(values.transform)? {
        TransformMapping::Shown(transform) => transform,
        TransformMapping::Collapsed => return Ok(PreparedGroup::Collapsed),
    };
    let clip = values.clip.map(rounded_rect).transpose()?;
    let opacity = opacity::prepare(values.opacity)?;
    let scope = match values.scope.as_deref() {
        None => None,
        Some(GroupScope::Clip { rect, corners }) => {
            Some(PreparedScope::Clip(clip_rect(*rect, *corners)?))
        }
        Some(GroupScope::Effect {
            bounds,
            blur,
            filter,
        }) => Some(PreparedScope::Effect(effect_layer::prepare(
            source_filters,
            *bounds,
            BlendMode::SourceOver,
            *blur,
            filter.as_ref(),
            |sigma| sigma * placement.pixels_per_dp,
        )?)),
    };
    Ok(PreparedGroup::Shown(Box::new(ShownGroup {
        transform,
        clip,
        opacity,
        scope,
    })))
}
