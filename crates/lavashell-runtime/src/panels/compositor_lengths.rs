// SPDX-License-Identifier: GPL-3.0-only
use super::RequestedExtents;
use lavashell_core::panel::PanelGeometry;
use lavashell_core::units::Dp;
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Answer {
    asked: Dp,
    given: Dp,
}

impl Answer {
    fn of(asked: Option<Dp>, given: Option<Dp>) -> Option<Self> {
        Some(Self {
            asked: asked?,
            given: given?,
        })
    }

    fn length_for(self, requested: Dp) -> Option<Dp> {
        (self.asked == requested).then_some(self.given.min(requested))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Axis {
    Width,
    Height,
}

impl Axis {
    fn of(self, extents: RequestedExtents) -> Option<Dp> {
        match self {
            Self::Width => extents.width,
            Self::Height => extents.height,
        }
    }
}

pub(crate) struct CompositorLengths {
    committed: PanelGeometry,
    in_flight: VecDeque<PanelGeometry>,
    applied_ahead: Option<PanelGeometry>,
    applied: RequestedExtents,
    configured: (Option<Dp>, Option<Dp>),
    answers: (Option<Answer>, Option<Answer>),
}

impl CompositorLengths {
    pub(crate) fn new(opened: PanelGeometry) -> Self {
        Self {
            committed: opened,
            in_flight: VecDeque::new(),
            applied_ahead: None,
            applied: RequestedExtents::of(opened),
            configured: (None, None),
            answers: (None, None),
        }
    }

    pub(crate) fn committed(&mut self, geometry: PanelGeometry) {
        if geometry == self.committed {
            return;
        }
        if self
            .applied_ahead
            .take_if(|applied| *applied == geometry)
            .is_some()
        {
            self.in_flight.clear();
        } else {
            self.forget_lengths_configured_for_other_requests(geometry);
            self.in_flight.push_back(geometry);
        }
        self.committed = geometry;
    }

    pub(crate) fn applied(&mut self, geometry: PanelGeometry) {
        match self.in_flight.iter().position(|&sent| sent == geometry) {
            Some(position) => drop(self.in_flight.drain(..=position)),
            None if geometry != self.committed => {
                self.forget_lengths_configured_for_other_requests(geometry);
                self.applied_ahead = Some(geometry);
            }
            None => {}
        }
        self.applied = RequestedExtents::of(geometry);
        let (width, height) = self.configured;
        self.answers = (
            Answer::of(self.applied.width, width),
            Answer::of(self.applied.height, height),
        );
    }

    pub(crate) fn configure(&mut self, width: Option<Dp>, height: Option<Dp>) {
        self.configured = (width, height);
        if self.answers_for(Axis::Width) {
            self.answers.0 = Answer::of(self.applied.width, width);
        }
        if self.answers_for(Axis::Height) {
            self.answers.1 = Answer::of(self.applied.height, height);
        }
    }

    fn forget_lengths_configured_for_other_requests(&mut self, requested: PanelGeometry) {
        let (sent, requested) = (
            RequestedExtents::of(self.committed),
            RequestedExtents::of(requested),
        );
        let changes = |axis: Axis| axis.of(sent) != axis.of(requested);
        if changes(Axis::Width) {
            self.configured.0 = None;
        }
        if changes(Axis::Height) {
            self.configured.1 = None;
        }
    }

    pub(crate) fn has_committed(&self, geometry: PanelGeometry) -> bool {
        self.committed == geometry
    }

    pub(crate) fn has_applied(&self, geometry: PanelGeometry) -> bool {
        self.has_committed(geometry) && self.in_flight.is_empty()
    }

    pub(crate) fn answered(&self, requested: RequestedExtents) -> RequestedExtents {
        let length = |axis: Axis, configured: Option<Dp>, answer: Option<Answer>| {
            let requested = axis.of(requested);
            if !self.applied_along(axis, requested) {
                return None;
            }
            match requested {
                Some(requested) => Some(
                    (answer.and_then(|answer| answer.length_for(requested))).unwrap_or(requested),
                ),
                None => configured,
            }
        };
        RequestedExtents {
            width: length(Axis::Width, self.configured.0, self.answers.0),
            height: length(Axis::Height, self.configured.1, self.answers.1),
        }
    }

    fn applied_along(&self, axis: Axis, requested: Option<Dp>) -> bool {
        axis.of(self.applied) == requested && self.answers_for(axis)
    }

    fn answers_for(&self, axis: Axis) -> bool {
        let applied = axis.of(self.applied);
        (self.in_flight.iter()).all(|&sent| axis.of(RequestedExtents::of(sent)) == applied)
    }
}

#[cfg(test)]
mod tests;
