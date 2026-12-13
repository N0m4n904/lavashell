// SPDX-License-Identifier: GPL-3.0-only
use lavashell_draw::{PixelRect, Placement};

const INLINE_QUADS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FewCount {
    Two,
    Three,
    Four,
}

impl FewCount {
    const fn get(self) -> usize {
        match self {
            Self::Two => 2,
            Self::Three => 3,
            Self::Four => 4,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) enum DrawnQuads {
    #[default]
    Empty,
    One(PixelRect),
    Few {
        len: FewCount,
        quads: [PixelRect; INLINE_QUADS],
    },
    Many {
        bounds: PixelRect,
        quads: Box<[PixelRect]>,
    },
}

impl PartialEq for DrawnQuads {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl DrawnQuads {
    pub(super) fn from_slice(quads: &[PixelRect]) -> Self {
        match *quads {
            [] => Self::Empty,
            [a] => Self::One(a),
            [a, b] => Self::Few {
                len: FewCount::Two,
                quads: [a, b, a, a],
            },
            [a, b, c] => Self::Few {
                len: FewCount::Three,
                quads: [a, b, c, a],
            },
            [a, b, c, d] => Self::Few {
                len: FewCount::Four,
                quads: [a, b, c, d],
            },
            [first, ref rest @ ..] => {
                let bounds = rest.iter().copied().fold(first, PixelRect::union);
                Self::Many {
                    bounds,
                    quads: Box::from(quads),
                }
            }
        }
    }

    pub(super) fn bounds(&self) -> Option<PixelRect> {
        match self {
            Self::Empty => None,
            Self::One(rect) | Self::Many { bounds: rect, .. } => Some(*rect),
            Self::Few { len, quads } => Some(
                quads[1..len.get()]
                    .iter()
                    .copied()
                    .fold(quads[0], PixelRect::union),
            ),
        }
    }

    pub(super) fn as_slice(&self) -> &[PixelRect] {
        match self {
            Self::Empty => &[],
            Self::One(rect) => std::slice::from_ref(rect),
            Self::Few { len, quads } => &quads[..len.get()],
            Self::Many { quads, .. } => quads,
        }
    }

    pub(super) fn placed_by(&self, placement: Placement) -> Self {
        let clip_bounds = placement.clip().and_then(|clip| clip.bounds());
        match (self, clip_bounds) {
            (Self::Empty, _) => Self::Empty,
            (Self::One(rect), None) => Self::One(placement.device_rect(*rect)),
            (Self::One(rect), Some(clip)) => placement
                .device_rect(*rect)
                .intersect(clip)
                .map_or(Self::Empty, Self::One),
            (Self::Few { len, quads }, None) => {
                let mut placed = [placement.device_rect(quads[0]); INLINE_QUADS];
                for index in 1..len.get() {
                    placed[index] = placement.device_rect(quads[index]);
                }
                Self::Few {
                    len: *len,
                    quads: placed,
                }
            }
            (Self::Few { len, quads }, Some(clip)) => quads[..len.get()]
                .iter()
                .filter_map(|&quad| placement.device_rect(quad).intersect(clip))
                .collect(),
            (Self::Many { bounds, quads }, None) => Self::Many {
                bounds: placement.device_rect(*bounds),
                quads: quads
                    .iter()
                    .map(|&quad| placement.device_rect(quad))
                    .collect(),
            },
            (Self::Many { bounds, quads }, Some(clip)) => {
                if placement.device_rect(*bounds).intersect(clip).is_none() {
                    return Self::Empty;
                }
                quads
                    .iter()
                    .filter_map(|&quad| placement.device_rect(quad).intersect(clip))
                    .collect()
            }
        }
    }
}

impl FromIterator<PixelRect> for DrawnQuads {
    fn from_iter<I: IntoIterator<Item = PixelRect>>(quads: I) -> Self {
        let mut iter = quads.into_iter();
        let Some(first) = iter.next() else {
            return Self::Empty;
        };
        let Some(second) = iter.next() else {
            return Self::One(first);
        };
        let Some(third) = iter.next() else {
            return Self::Few {
                len: FewCount::Two,
                quads: [first, second, first, first],
            };
        };
        let Some(fourth) = iter.next() else {
            return Self::Few {
                len: FewCount::Three,
                quads: [first, second, third, first],
            };
        };
        let Some(fifth) = iter.next() else {
            return Self::Few {
                len: FewCount::Four,
                quads: [first, second, third, fourth],
            };
        };
        let mut bounds = [first, second, third, fourth]
            .into_iter()
            .fold(fifth, PixelRect::union);
        let mut collected = Vec::with_capacity(INLINE_QUADS + 1 + iter.size_hint().0);
        collected.extend([first, second, third, fourth, fifth]);
        for quad in iter {
            bounds = bounds.union(quad);
            collected.push(quad);
        }
        Self::Many {
            bounds,
            quads: collected.into_boxed_slice(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lavashell_draw::{
        AffineTransform, DrawError, FramePlanner, FrameSession, Paint, PixelExtent, PrimitiveOp,
        RetainedLeaf, RoundedRect, WorkingColor,
    };

    #[derive(Debug, thiserror::Error)]
    enum QuadsTestFailure {
        #[error(transparent)]
        Draw(#[from] DrawError),
        #[error("expected a planned op with placement")]
        MissingPlacement,
    }

    fn rect(left: f64, top: f64, right: f64, bottom: f64) -> Result<PixelRect, DrawError> {
        PixelRect::from_edges(left, top, right, bottom)
    }

    fn placement_for(
        offset: [i32; 2],
        clip: Option<PixelRect>,
    ) -> Result<Placement, QuadsTestFailure> {
        let probe = RoundedRect::sharp(rect(-512.0, -512.0, 512.0, 512.0)?);
        let paint = Paint::solid(WorkingColor::from_srgb_u8(255, 255, 255, 255));
        let leaf = RetainedLeaf::record(|leaf| leaf.fill_rounded_rect(probe, paint))?;
        let mut session = FrameSession::default();
        let mut draft = session.begin(PixelExtent::new(512, 512)?);
        let shift = AffineTransform::translation(f64::from(offset[0]), f64::from(offset[1]))?;
        draft.draw(|frame| {
            let place = |inner: &mut lavashell_draw::LeafDraft| {
                inner.transformed(shift, |moved| moved.place_retained(&leaf));
            };
            match clip {
                Some(clip_rect) => frame.clipped(RoundedRect::sharp(clip_rect), place),
                None => place(frame),
            }
        });
        let plan = FramePlanner::default().plan(draft.finish_borrowed())?;
        let placement = plan
            .ops()
            .first()
            .map(PrimitiveOp::placement)
            .ok_or(QuadsTestFailure::MissingPlacement)?;
        assert_eq!(placement.offset(), offset);
        assert_eq!(placement.clip().is_some(), clip.is_some());
        Ok(placement)
    }

    fn reference_placed(quads: &[PixelRect], placement: Placement) -> Vec<PixelRect> {
        quads
            .iter()
            .filter_map(|&quad| placement.visible(quad))
            .collect()
    }

    #[test]
    fn from_slice_and_from_iter_use_inline_storage_up_to_four_quads() -> Result<(), DrawError> {
        let sample = [
            rect(0.0, 0.0, 10.0, 10.0)?,
            rect(20.0, 5.0, 30.0, 15.0)?,
            rect(5.0, 30.0, 25.0, 40.0)?,
            rect(40.0, 10.0, 55.0, 25.0)?,
            rect(60.0, 0.0, 70.0, 50.0)?,
            rect(80.0, 20.0, 95.0, 35.0)?,
        ];
        for len in 0..=sample.len() {
            let slice = &sample[..len];
            let from_slice = DrawnQuads::from_slice(slice);
            let from_iter: DrawnQuads = slice.iter().copied().collect();
            assert_eq!(from_slice, from_iter);
            assert_eq!(from_slice.as_slice(), slice);
            let expected_bounds = slice.iter().copied().reduce(PixelRect::union);
            assert_eq!(from_slice.bounds(), expected_bounds);
            assert_eq!(from_iter.bounds(), expected_bounds);
            match len {
                0 => assert!(matches!(from_slice, DrawnQuads::Empty)),
                1 => assert!(matches!(from_slice, DrawnQuads::One(_))),
                2 => assert!(matches!(
                    from_slice,
                    DrawnQuads::Few {
                        len: FewCount::Two,
                        ..
                    }
                )),
                3 => assert!(matches!(
                    from_slice,
                    DrawnQuads::Few {
                        len: FewCount::Three,
                        ..
                    }
                )),
                4 => assert!(matches!(
                    from_slice,
                    DrawnQuads::Few {
                        len: FewCount::Four,
                        ..
                    }
                )),
                _ => assert!(matches!(from_slice, DrawnQuads::Many { .. })),
            }
        }
        Ok(())
    }

    #[test]
    fn placed_by_matches_placement_visible_across_all_variants_and_clips()
    -> Result<(), QuadsTestFailure> {
        let quads = [
            rect(0.0, 0.0, 10.0, 10.0)?,
            rect(15.0, 0.0, 25.0, 10.0)?,
            rect(30.0, 0.0, 40.0, 10.0)?,
            rect(45.0, 0.0, 55.0, 10.0)?,
            rect(60.0, 0.0, 70.0, 10.0)?,
            rect(75.0, 0.0, 85.0, 10.0)?,
        ];
        let placements = [
            Placement::ROOT,
            placement_for([12, 8], None)?,
            placement_for([10, 5], Some(rect(0.0, 0.0, 200.0, 200.0)?))?,
            placement_for([10, 5], Some(rect(12.0, 7.0, 52.0, 13.0)?))?,
            placement_for([10, 5], Some(rect(12.0, 7.0, 18.0, 13.0)?))?,
            placement_for([10, 5], Some(rect(300.0, 300.0, 340.0, 340.0)?))?,
        ];
        for len in 0..=quads.len() {
            let source = DrawnQuads::from_slice(&quads[..len]);
            for placement in placements {
                let placed = source.placed_by(placement);
                let expected = reference_placed(&quads[..len], placement);
                assert_eq!(placed.as_slice(), expected.as_slice());
                assert_eq!(
                    placed.bounds(),
                    expected.iter().copied().reduce(PixelRect::union)
                );
            }
        }

        let degenerate = [rect(5.0, 5.0, 5.0, 10.0)?, rect(10.0, 10.0, 20.0, 20.0)?];
        let source = DrawnQuads::from_slice(&degenerate);
        let unclipped = placement_for([4, 6], None)?;
        assert_eq!(
            source.placed_by(unclipped).as_slice(),
            reference_placed(&degenerate, unclipped).as_slice()
        );
        let clipped = placement_for([4, 6], Some(rect(0.0, 0.0, 100.0, 100.0)?))?;
        assert_eq!(
            source.placed_by(clipped).as_slice(),
            reference_placed(&degenerate, clipped).as_slice()
        );
        assert!(matches!(source.placed_by(clipped), DrawnQuads::One(_)));
        Ok(())
    }
}
