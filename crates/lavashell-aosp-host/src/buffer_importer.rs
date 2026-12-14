// SPDX-License-Identifier: GPL-3.0-only

use crate::buffer_sampling;
use crate::error::Error;
use crate::native_api::ForeignImports;
use crate::surface_stream::QueuedFrame;
use lavashell_draw::ExternalColor;
use lavashell_renderer::{
    CompletionStatus, Completions, FrameImporter, FrameSampler, ImportHandBack, Sampling,
};
use std::os::fd::OwnedFd;
use std::rc::Rc;

pub(crate) struct HardwareBufferImporter<P: ForeignImports>(pub(crate) P::Importer);

impl<P: ForeignImports> HardwareBufferImporter<P> {
    pub fn new(gpu: &P::Gpu) -> Result<Self, Error<P>> {
        let importer = P::importer(gpu).map_err(Error::Importer)?;
        Ok(Self(importer))
    }
}

impl<P: ForeignImports> Completions for HardwareBufferImporter<P> {
    type Completion = P::Completion;
    type Error = Error<P>;

    fn status(&self, completion: &P::Completion) -> Result<CompletionStatus, Error<P>> {
        P::completion_status(completion).map_err(Error::CompletionStatus)
    }
}

impl<P: ForeignImports> FrameSampler for HardwareBufferImporter<P> {
    type Frame = QueuedFrame<P>;
    type Sampled = P::Sampled;

    fn sample(&self, frame: &QueuedFrame<P>) -> Result<Sampling<P::Sampled>, Error<P>> {
        buffer_sampling::read_sampling::<P>(&self.0, &frame.buffer).map_err(Error::BufferProperties)
    }

    fn copy_release_fence(&self, fence: &OwnedFd) -> Result<OwnedFd, Error<P>> {
        P::copy_release_fence(&self.0, fence).map_err(Error::CopyReleaseFence)
    }
}

impl<P: ForeignImports> FrameImporter for HardwareBufferImporter<P> {
    type Gpu = P::Gpu;
    type Import = P::Import;

    fn import(&self, sampled: &P::Sampled) -> Result<P::Import, Error<P>> {
        P::import(&self.0, sampled).map_err(Error::ImportBuffer)
    }

    fn sampled_color(&self, import: &P::Import, produced: ExternalColor) -> ExternalColor {
        P::sampled_color(import, produced)
    }
}

impl<P: ForeignImports> ImportHandBack for HardwareBufferImporter<P> {
    fn release(
        &mut self,
        gpu: &mut P::Gpu,
        imports: &[Rc<P::Import>],
    ) -> Result<Option<OwnedFd>, Error<P>> {
        P::release(&mut self.0, gpu, imports).map_err(Error::HandBack)
    }

    fn completion(&self, gpu: &mut P::Gpu) -> Result<P::Completion, Error<P>> {
        P::completion(&self.0, gpu).map_err(Error::SubmitCompletion)
    }

    fn poll(&mut self, gpu: &mut P::Gpu) -> Result<(), Error<P>> {
        P::poll(&mut self.0, gpu).map_err(Error::RetireImports)
    }
}
