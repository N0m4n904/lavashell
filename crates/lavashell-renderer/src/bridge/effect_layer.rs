// SPDX-License-Identifier: GPL-3.0-only
use super::{BridgeError, Recording, blend_mode, pixel_rect};
use crate::source_filters::SourceFilters;
use lavashell_core::prelude::{BlendMode, Rect, SourceFilter};
use lavashell_core::units::{Dp, NonNegativeDp};
use lavashell_draw::{Group, LeafDraft, PixelRect, PositiveScalar, UnitInterval};

pub(super) struct PreparedEffectLayer {
    pub group: Group,
    pub bounds: PixelRect,
}

pub(super) fn prepare(
    source_filters: &SourceFilters,
    bounds: Rect,
    blend: BlendMode,
    blur: NonNegativeDp,
    filter: Option<&SourceFilter>,
    device_pixels: impl FnOnce(f64) -> f64,
) -> Result<PreparedEffectLayer, BridgeError> {
    let program = (filter)
        .map(|filter| source_filters.program_call(filter))
        .transpose()?;
    let reach = filter.map_or(Dp::ZERO, |filter| filter.outset.get());
    let bounds = pixel_rect(bounds.outset(reach))?;
    let sigma = blur.get().get();
    let blur = (sigma > 0.0)
        .then(|| PositiveScalar::new(device_pixels(sigma)))
        .transpose()?;
    let group = Group {
        opacity: UnitInterval::ONE,
        blend: blend_mode(blend),
        blur,
        program,
    };
    Ok(PreparedEffectLayer { group, bounds })
}

pub(super) fn record(
    recording: &Recording<'_>,
    bounds: Rect,
    blend: BlendMode,
    blur: NonNegativeDp,
    filter: Option<&SourceFilter>,
    leaf: &mut LeafDraft,
    inside: impl FnOnce(&mut LeafDraft),
) -> Result<(), BridgeError> {
    let prepared = prepare(
        recording.source_filters(),
        bounds,
        blend,
        blur,
        filter,
        |sigma| recording.device_pixels(sigma),
    )?;
    leaf.grouped(prepared.group, |layer| {
        layer.clipped(prepared.bounds, inside);
    });
    Ok(())
}
