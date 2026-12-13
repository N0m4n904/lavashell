// SPDX-License-Identifier: GPL-3.0-only
use super::PieceSource;
use crate::frame_inputs::ExternalSamplingKey;
use crate::glyph_pages::AtlasPage;
use crate::steps::{ImageTexture, Shading};
use lavashell_draw::FastHashBuilder;
use lavashell_draw_shaders::{
    BlendRoute, Brushing, Partition, ShaderFeature, ShaderFeatures, ShaderGroup,
};
use lavashell_enum_values::FlagSet;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AxisShapeRunState {
    group: ShaderGroup,
    needs: ShaderFeatures,
    promoted_to_axis: bool,
}

#[derive(Debug, Default)]
pub(super) struct AxisShapeRuns {
    by_route: HashMap<BlendRoute, Vec<usize>, FastHashBuilder>,
}

pub(super) fn is_axis_coalescible(group: ShaderGroup) -> bool {
    let features = group.features();
    features.contains(ShaderFeature::PartialCoverage)
        && features.is_subset_of(ShaderFeatures::new([
            ShaderFeature::PartialCoverage,
            ShaderFeature::AxisRounded,
        ]))
}

pub(super) const fn is_solid_shape<Sampling>(source: &PieceSource<Sampling>) -> bool {
    matches!(
        source,
        PieceSource::Brushed {
            mask: None,
            image: None
        }
    )
}

impl AxisShapeRunState {
    pub(super) fn from_piece<Sampling>(
        source: &PieceSource<Sampling>,
        group: ShaderGroup,
        needs: ShaderFeatures,
    ) -> Option<Self> {
        (is_solid_shape(source) && is_axis_coalescible(group)).then_some(Self {
            group,
            needs,
            promoted_to_axis: false,
        })
    }

    pub(super) fn merge(self, incoming: Self, partition: &Partition) -> Option<Self> {
        let combined_needs = self.needs.union(incoming.needs);
        let (group, promoted_here) = if self.group == incoming.group {
            (self.group, false)
        } else {
            let promoted = partition.group_of(combined_needs);
            if !is_axis_coalescible(promoted) {
                return None;
            }
            (promoted, true)
        };
        Some(Self {
            group,
            needs: combined_needs,
            promoted_to_axis: self.promoted_to_axis || incoming.promoted_to_axis || promoted_here,
        })
    }

    pub(super) const fn shading<Sampling>(self) -> Shading<Sampling> {
        Shading::Built(Brushing::Shape, self.group)
    }

    pub(super) const fn promoted_to_axis(self) -> bool {
        self.promoted_to_axis
    }
}

impl AxisShapeRuns {
    pub(super) fn candidates(&self, route: BlendRoute) -> Option<&[usize]> {
        self.by_route.get(&route).map(Vec::as_slice)
    }

    pub(super) fn record(&mut self, route: BlendRoute, index: usize) {
        self.by_route.entry(route).or_default().push(index);
    }

    pub(super) fn clear(&mut self) {
        self.by_route.clear();
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct RunKey<Sampling> {
    pub(super) route: BlendRoute,
    pub(super) source: PieceSource<Sampling>,
    pub(super) shading: Shading<Sampling>,
}

#[derive(Debug)]
pub(super) enum RunState<Sampling> {
    AxisShape {
        route: BlendRoute,
        shape: AxisShapeRunState,
    },
    Exact(RunKey<Sampling>),
}

impl<Sampling: ExternalSamplingKey> RunState<Sampling> {
    pub(super) const fn route(&self) -> BlendRoute {
        match self {
            Self::AxisShape { route, .. } => *route,
            Self::Exact(key) => key.route,
        }
    }

    pub(super) fn shading(&self) -> Shading<Sampling> {
        match self {
            Self::AxisShape { shape, .. } => shape.shading(),
            Self::Exact(key) => key.shading,
        }
    }

    pub(super) fn promoted_to_axis(&self) -> bool {
        match self {
            Self::AxisShape { shape, .. } => shape.promoted_to_axis(),
            Self::Exact(_) => false,
        }
    }

    pub(super) fn take_textures(&mut self) -> (Option<AtlasPage>, Option<ImageTexture<Sampling>>) {
        match self {
            Self::AxisShape { .. } => (None, None),
            Self::Exact(key) => key.source.take_textures(),
        }
    }

    pub(super) fn matches_exact(&self, key: &RunKey<Sampling>) -> bool {
        matches!(self, Self::Exact(existing) if existing == key)
    }

    pub(super) const fn axis_shape(&self) -> Option<AxisShapeRunState> {
        match self {
            Self::AxisShape { shape, .. } => Some(*shape),
            Self::Exact(_) => None,
        }
    }
}
