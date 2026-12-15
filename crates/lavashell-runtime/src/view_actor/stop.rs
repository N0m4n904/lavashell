// SPDX-License-Identifier: GPL-3.0-only
use super::actors::ActorStops;
use super::{ViewActor, ViewError, ViewInput};
use lavashell_platform::RenderedPlatform;

pub(crate) enum StopInputs {
    Arrived(Vec<ViewInput>),
    SendersGone,
    #[cfg(unix)]
    Failed(ViewError),
}

pub(crate) struct ViewEnd<P: RenderedPlatform> {
    pub(crate) ran: Result<(), ViewError>,
    pub(crate) stops: ActorStops<P>,
}

pub(crate) enum Stopping<P: RenderedPlatform> {
    Waiting(ViewStop<P>),
    Ended(ViewEnd<P>),
}

pub(crate) struct ViewStop<P: RenderedPlatform> {
    view: Box<ViewActor<P>>,
    ran: Result<(), ViewError>,
    part: StopPart,
    part_stop_arrived: bool,
    stops: ActorStops<P>,
}

#[derive(Clone, Copy)]
pub(super) enum StopPart {
    Attached,
    Scheduler,
    Scene,
    CacheWriters,
}

impl StopPart {
    fn next(self) -> Option<Self> {
        match self {
            Self::Attached => Some(Self::Scheduler),
            Self::Scheduler => Some(Self::Scene),
            Self::Scene => Some(Self::CacheWriters),
            Self::CacheWriters => None,
        }
    }
}

impl<P: RenderedPlatform> ViewActor<P> {
    pub(crate) fn begin_stop(
        mut self: Box<Self>,
        ran: Result<(), ViewError>,
        wake: impl Fn() + Clone + Send + 'static,
    ) -> Stopping<P> {
        self.actors.request_stop(StopPart::Attached);
        self.actors.wake_when_joinable(wake);
        let stop = ViewStop {
            view: self,
            ran,
            part: StopPart::Attached,
            part_stop_arrived: false,
            stops: ActorStops::unjoined(),
        };
        stop.advance()
    }
}

impl<P: RenderedPlatform> ViewStop<P> {
    pub(crate) fn receive(mut self, inputs: StopInputs) -> Stopping<P> {
        match inputs {
            StopInputs::Arrived(items) => self.handle_arrived(items),
            StopInputs::SendersGone => {
                if let Some(notice) = self.view.actors.notice_of(self.part) {
                    self.fail(ViewError::Stopped(notice));
                }
            }
            #[cfg(unix)]
            StopInputs::Failed(error) => self.fail(error),
        }
        self.advance()
    }

    fn fail(&mut self, error: ViewError) {
        if self.ran.is_ok() {
            self.ran = Err(error);
        }
    }

    fn handle_arrived(&mut self, items: Vec<ViewInput>) {
        if self.ran.is_err() {
            return;
        }
        let Some(notice) = self.view.actors.notice_of(self.part) else {
            if let Err(error) = self.view.handle_batch(items) {
                self.ran = Err(error);
            }
            return;
        };
        let (stops_of_part, items): (Vec<_>, Vec<_>) = (items.into_iter())
            .partition(|input| matches!(input, ViewInput::Stopped(ended) if *ended == notice));
        self.part_stop_arrived |= !stops_of_part.is_empty();
        if let Err(error) = self.view.handle_batch(items) {
            self.ran = Err(error);
        }
    }

    fn advance(mut self) -> Stopping<P> {
        loop {
            let awaits_part_stop = self.ran.is_ok()
                && !self.part_stop_arrived
                && self.view.actors.notice_of(self.part).is_some();
            if awaits_part_stop || !self.view.actors.try_join_into(self.part, &mut self.stops) {
                return Stopping::Waiting(self);
            }
            let Some(next) = self.part.next() else {
                return Stopping::Ended(self.finish());
            };
            self.part = next;
            self.part_stop_arrived = false;
            self.view.actors.request_stop(next);
        }
    }

    fn finish(mut self) -> ViewEnd<P> {
        self.view.action_queue.close();
        self.view.transfers.close(self.view.surfaces.records_mut());
        ViewEnd {
            ran: self.ran,
            stops: self.stops,
        }
    }
}
