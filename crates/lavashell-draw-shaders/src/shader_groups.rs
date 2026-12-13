// SPDX-License-Identifier: GPL-3.0-only
use lavashell_enum_values::flag_set;
use lavashell_enum_values::{FlagSet, SubsetTable};
use std::fmt;

flag_set!(
    pub enum ShaderFeature in ShaderFeatures {
        PartialCoverage,
        AxisRounded,
        Edges,
        Crossings,
        Paths,
        Clips,
        Shadow,
        Gradient,
        Fields,
    }
    pub const ALL;
);

flag_set!(
    pub enum MenuGroup in MenuGroups {
        Rects,
        PartialRects,
        AxisRounded,
        PureShadows,
        RectGradients,
        Curves,
        Shadows,
        Gradients,
        Fields,
        Clipped,
        Paths,
        ClippedGradients,
        Full,
    }
    pub const ALL;
);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShaderGroup(ShaderFeatures);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Partition {
    members: MenuGroups,
    menus: SubsetTable<ShaderFeatures, MenuGroup>,
}

impl ShaderFeature {
    const fn implied(self) -> Option<Self> {
        match self {
            Self::Paths => Some(Self::Crossings),
            Self::Crossings | Self::Clips | Self::Fields => Some(Self::Edges),
            Self::Edges => Some(Self::AxisRounded),
            Self::AxisRounded | Self::Shadow | Self::Gradient => Some(Self::PartialCoverage),
            Self::PartialCoverage => None,
        }
    }
}

impl ShaderFeatures {
    #[must_use]
    pub fn closed(self) -> Self {
        let implied = (self.iter())
            .filter_map(ShaderFeature::implied)
            .fold(self, Self::with);
        if implied == self {
            self
        } else {
            implied.closed()
        }
    }
}

impl ShaderGroup {
    #[must_use]
    pub fn full() -> Self {
        Self(ShaderFeatures::all())
    }

    pub fn every() -> impl Iterator<Item = Self> {
        ShaderFeatures::subsets()
            .filter(|features| features.closed() == *features)
            .map(Self)
    }

    #[must_use]
    pub const fn features(self) -> ShaderFeatures {
        self.0
    }

    #[must_use]
    pub fn serves(self, needs: ShaderFeatures) -> bool {
        needs.is_subset_of(self.0)
    }
}

impl fmt::Debug for ShaderGroup {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl MenuGroup {
    #[must_use]
    pub fn group(self) -> ShaderGroup {
        use ShaderFeature::{
            AxisRounded, Clips, Crossings, Edges, Fields, Gradient, PartialCoverage, Paths, Shadow,
        };
        ShaderGroup(match self {
            Self::Rects => ShaderFeatures::default(),
            Self::PartialRects => ShaderFeatures::new([PartialCoverage]),
            Self::AxisRounded => ShaderFeatures::new([PartialCoverage, AxisRounded]),
            Self::PureShadows => ShaderFeatures::new([PartialCoverage, Shadow]),
            Self::RectGradients => ShaderFeatures::new([PartialCoverage, Gradient]),
            Self::Curves => ShaderFeatures::new([PartialCoverage, AxisRounded, Edges]),
            Self::Shadows => ShaderFeatures::new([PartialCoverage, AxisRounded, Edges, Shadow]),
            Self::Gradients => ShaderFeatures::new([PartialCoverage, AxisRounded, Edges, Gradient]),
            Self::Fields => ShaderFeatures::new([PartialCoverage, AxisRounded, Edges, Fields]),
            Self::Clipped => {
                ShaderFeatures::new([PartialCoverage, AxisRounded, Edges, Clips, Crossings])
            }
            Self::Paths => {
                ShaderFeatures::new([PartialCoverage, AxisRounded, Edges, Paths, Clips, Crossings])
            }
            Self::ClippedGradients => ShaderFeatures::new([
                PartialCoverage,
                AxisRounded,
                Edges,
                Gradient,
                Clips,
                Crossings,
            ]),
            Self::Full => ShaderFeatures::all(),
        })
    }

    #[must_use]
    pub const fn rank_from_the_smallest(self) -> u8 {
        match self {
            Self::Rects => 0,
            Self::PartialRects => 1,
            Self::AxisRounded => 2,
            Self::PureShadows => 3,
            Self::RectGradients => 4,
            Self::Curves => 5,
            Self::Shadows => 6,
            Self::Gradients => 7,
            Self::Fields => 8,
            Self::Clipped => 9,
            Self::Paths => 10,
            Self::ClippedGradients => 11,
            Self::Full => 12,
        }
    }

    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Rects => 1,
            Self::Curves => 2,
            Self::Shadows => 3,
            Self::Gradients => 4,
            Self::Clipped => 5,
            Self::Full => 6,
            Self::Fields => 7,
            Self::Paths => 8,
            Self::ClippedGradients => 9,
            Self::PureShadows => 10,
            Self::RectGradients => 11,
            Self::AxisRounded => 12,
            Self::PartialRects => 13,
        }
    }

    #[must_use]
    pub fn of_code(code: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|menu| menu.code() == code)
    }

    #[must_use]
    pub fn smallest_serving(
        needs: ShaderFeatures,
        mut allowed: impl FnMut(Self) -> bool,
    ) -> Option<Self> {
        (Self::ALL.into_iter())
            .filter(|&menu| menu.group().serves(needs) && allowed(menu))
            .min_by_key(|menu| menu.rank_from_the_smallest())
    }

    #[must_use]
    pub fn class_of(needs: ShaderFeatures) -> Self {
        Self::smallest_serving(needs, |_menu| true).unwrap_or(Self::Full)
    }
}

impl MenuGroups {
    pub fn partitions() -> impl Iterator<Item = Self> {
        Self::subsets().filter(|members| members.contains(MenuGroup::Full))
    }
}

impl Partition {
    #[must_use]
    pub fn full() -> Self {
        Self {
            members: MenuGroups::new([MenuGroup::Full]),
            menus: SubsetTable::filled(MenuGroup::Full),
        }
    }

    #[must_use]
    pub fn specialized() -> Self {
        Self::of(MenuGroups::all(), |_menu, _needs| Some(0))
    }

    pub fn of(
        members: MenuGroups,
        cost: impl Fn(MenuGroup, ShaderFeatures) -> Option<u128>,
    ) -> Self {
        let mut partition = Self {
            members: members.with(MenuGroup::Full),
            ..Self::full()
        };
        for needs in ShaderFeatures::subsets() {
            let cheapest = (partition.members.iter())
                .filter(|menu| menu.group().serves(needs))
                .filter_map(|menu| Some((cost(menu, needs)?, menu.rank_from_the_smallest(), menu)))
                .min();
            if let Some((_cost, _rank, menu)) = cheapest {
                partition.menus[needs] = menu;
            }
        }
        partition
    }

    #[must_use]
    pub const fn members(&self) -> MenuGroups {
        self.members
    }

    #[must_use]
    pub fn menu_of(&self, needs: ShaderFeatures) -> MenuGroup {
        self.menus[needs]
    }

    #[must_use]
    pub fn group_of(&self, needs: ShaderFeatures) -> ShaderGroup {
        self.menu_of(needs).group()
    }
}

#[cfg(test)]
mod tests;
