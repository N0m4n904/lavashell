// SPDX-License-Identifier: GPL-3.0-only
use super::release::ReleaseTracker;
use super::{
    BoundImport, BufferQueue, FrameDevice, FrameSource, ImportHandBack, Latch, LatchAccess,
    ProducedFrame, Stream, StreamBackend, Taken,
};
use crate::error::FailureList;
use crate::{Painter, Sampling, StreamFrames};
use lavashell_core::prelude::{Presented, StreamId, StreamImage};
use lavashell_core::scene::tree::LeafContent;
use std::collections::{BTreeMap, BTreeSet, HashMap, btree_map, hash_map};
use std::rc::Rc;

struct Latched<I: ImportHandBack> {
    image: StreamImage,
    frame: I::Frame,
    sampled: I::Sampled,
    import: Option<BoundImport<I::Import>>,
}

impl<I: ImportHandBack> Latched<I> {
    fn release(self, releases: &mut ReleaseTracker<I>, importer: &I) -> Result<(), I::Error> {
        if self.import.is_none() {
            self.frame.release(None);
            return Ok(());
        }
        releases.release(importer, self.frame)
    }
}

struct CachedImport<I: ImportHandBack> {
    stream: StreamId,
    queue: <I::Frame as ProducedFrame>::Queue,
    import: Rc<I::Import>,
}

pub struct LatchedFrames<I: ImportHandBack> {
    frames: StreamFrames,
    latched: HashMap<StreamId, Latched<I>>,
    imports: BTreeMap<<I::Frame as ProducedFrame>::BufferKey, CachedImport<I>>,
    importer: I,
    releases: ReleaseTracker<I>,
    detach_failures: FailureList<I::Error>,
}

impl<I: ImportHandBack> LatchedFrames<I> {
    #[must_use]
    pub fn new(importer: I) -> Self {
        Self {
            frames: StreamFrames::default(),
            latched: HashMap::new(),
            imports: BTreeMap::new(),
            importer,
            releases: ReleaseTracker::default(),
            detach_failures: FailureList::default(),
        }
    }

    #[must_use]
    pub fn importer(&self) -> &I {
        &self.importer
    }

    pub fn latch<S>(&mut self, painter: &Painter, stream: &mut Stream<S>) -> Result<Latch, I::Error>
    where
        S: FrameSource<Frame = I::Frame>,
        I::Error: From<S::Error>,
    {
        let access = LatchAccess(());
        let mut failures = FailureList::default();
        let removed: BTreeSet<_> = (stream.source.take_removed_buffers(&access))
            .filter_map(|removal| match removal {
                Ok(buffer) => Some(buffer),
                Err(failure) => {
                    failures.push(I::Error::from(failure));
                    None
                }
            })
            .collect();
        self.imports.retain(|buffer, _| !removed.contains(buffer));
        failures.into_result()?;
        self.releases.return_finished(&self.importer)?;
        let frame = match stream.source.take_newest(&access)? {
            Taken::Nothing => return Ok(Latch::Unchanged),
            Taken::Rejected(rejection) => {
                painter.reject_stream_frame(rejection);
                return Ok(Latch::Rejected(rejection));
            }
            Taken::Frame(frame) => frame,
        };
        let sampled = match self.importer.sample(&frame)? {
            Sampling::Sampled(sampled) => sampled,
            Sampling::Rejected(rejection) => {
                frame.release(None);
                painter.reject_stream_frame(rejection);
                return Ok(Latch::Rejected(rejection));
            }
        };
        let image = stream.next_image(&frame);
        let latched = Latched {
            image: image.clone(),
            frame,
            sampled,
            import: None,
        };
        let (latched, released) = match self.latched.entry(stream.id.clone()) {
            hash_map::Entry::Vacant(slot) => (slot.insert(latched), Ok(())),
            hash_map::Entry::Occupied(mut slot) => {
                let previous = slot.insert(latched);
                self.frames.retire(&stream.id);
                let released = previous.release(&mut self.releases, &self.importer);
                (slot.into_mut(), released)
            }
        };
        stream.source.record_latch(&access, &latched.frame);
        released?;
        Ok(Latch::Frame(image))
    }

    pub fn detach(&mut self, stream: &StreamId) {
        let released = self.unlatch(stream);
        self.detach_failures.add(released);
        self.imports.retain(|_, cached| cached.stream != *stream);
    }

    fn import(&mut self, painter: &Painter, tree: Presented<'_>) -> Result<(), I::Error> {
        self.prune();
        if self
            .latched
            .values()
            .all(|latched| latched.import.is_some())
        {
            return Ok(());
        }
        let drawn = (tree.paint_order().leaves()).filter_map(|leaf| match leaf.content {
            LeafContent::Stream(stream) => Some(&stream.image().stream),
            LeafContent::Packet(_) | LeafContent::Image(_) => None,
        });
        let mut failures = FailureList::default();
        for stream in drawn {
            let pending = self
                .latched
                .get(stream)
                .is_some_and(|latched| latched.import.is_none());
            if !pending {
                continue;
            }
            if let Err(cause) = self.bind(stream) {
                failures.add(self.unlatch(stream));
                painter.reject_stream_import(&cause);
            }
        }
        failures.into_result()
    }

    fn bind(&mut self, stream: &StreamId) -> Result<(), I::Error> {
        let importer = &self.importer;
        let Some(latched) = self.latched.get_mut(stream) else {
            return Ok(());
        };
        let frame = &latched.frame;
        let import = match self.imports.entry(frame.buffer_key()) {
            btree_map::Entry::Occupied(cached) => cached.get().import.clone(),
            btree_map::Entry::Vacant(slot) => {
                let cached = CachedImport {
                    stream: stream.clone(),
                    queue: frame.queue().clone(),
                    import: Rc::new(importer.import(&latched.sampled)?),
                };
                slot.insert(cached).import.clone()
            }
        };
        let color = importer.sampled_color(&import, frame.color());
        let image = self.frames.bind(&latched.image, frame.crop(), color);
        latched.import = Some(BoundImport { image, import });
        Ok(())
    }

    fn release(&mut self, gpu: &mut I::Gpu) -> Result<(), I::Error> {
        let imports = (self.latched.values())
            .filter_map(|latched| Some(Rc::clone(&latched.import.as_ref()?.import)))
            .collect::<Vec<_>>();
        let mut failures = FailureList::default();
        failures.add(self.releases.attach_completions(&self.importer, gpu));
        if !imports.is_empty() {
            let handed_back = self.importer.release(gpu, &imports);
            failures.add(self.releases.wait_for(&self.importer, gpu, handed_back));
        }
        failures.add(self.releases.return_finished(&self.importer));
        failures.add(self.importer.poll(gpu));
        failures.into_result()
    }

    fn unlatch(&mut self, stream: &StreamId) -> Result<(), I::Error> {
        let Some(latched) = self.latched.remove(stream) else {
            return Ok(());
        };
        self.frames.retire(stream);
        latched.release(&mut self.releases, &self.importer)
    }

    fn prune(&mut self) {
        self.imports.retain(|_, cached| cached.queue.exists());
        self.latched.retain(|stream, latched| {
            let exists = latched.frame.queue().exists();
            if !exists {
                self.frames.retire(stream);
            }
            exists
        });
    }
}

impl<I: ImportHandBack> StreamBackend for LatchedFrames<I> {
    type Gpu = I::Gpu;
    type Import = I::Import;
    type Error = I::Error;

    fn draw<T>(
        &mut self,
        gpu: &mut Self::Gpu,
        painter: &mut Painter,
        tree: Presented<'_>,
        draw: impl FnOnce(FrameDevice<'_, Self::Gpu, Self::Import>) -> T,
    ) -> (T, Result<(), I::Error>) {
        let mut failures = FailureList::default();
        failures.add(std::mem::take(&mut self.detach_failures).into_result());
        failures.add(self.import(painter, tree));
        let imports = (self.latched.values())
            .filter_map(|latched| Some(latched.import.as_ref()?.shared()))
            .collect();
        let drawn = draw(FrameDevice {
            gpu,
            painter,
            streams: &self.frames,
            imports,
        });
        failures.add(self.release(gpu));
        (drawn, failures.into_result())
    }
}
