// SPDX-License-Identifier: GPL-3.0-only
use crate::error::{CountedValue, GpuDrawError};
use std::num::NonZeroU64;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapacityLimit {
    pub bytes: u64,
    pub alignment: NonZeroU64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shrinking {
    BelowAQuarterUsed,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferGrowth {
    Kept,
    Replaced,
}

pub struct ReservedSpace<Buffer> {
    pub buffer: Arc<Buffer>,
    pub carried_from: Option<Arc<Buffer>>,
}

pub struct BufferRoom<Buffer> {
    pub buffer: Arc<Buffer>,
    pub growth: BufferGrowth,
}

pub struct HeldBuffer<Buffer> {
    shrinking: Shrinking,
    smallest: usize,
    held: Option<(Arc<Buffer>, NonZeroU64)>,
}

impl CapacityLimit {
    #[must_use]
    pub fn tightest(bounds: impl IntoIterator<Item = u64>, alignment: NonZeroU64) -> Option<Self> {
        (bounds.into_iter().min()).map(|bytes| Self { bytes, alignment })
    }

    const fn aligned_bytes(self) -> u64 {
        self.bytes - self.bytes % self.alignment.get()
    }
}

impl Shrinking {
    fn shrunk_capacity(
        self,
        size: NonZeroU64,
        limit: Option<CapacityLimit>,
        requested: u64,
        smallest: u64,
    ) -> Result<Option<NonZeroU64>, GpuDrawError> {
        match self {
            Self::Never => Ok(None),
            Self::BelowAQuarterUsed if size.get() / 4 <= requested => Ok(None),
            Self::BelowAQuarterUsed => {
                let shrunk =
                    grown_capacity(limit, requested, smallest.max(requested.saturating_mul(2)))?;
                Ok((shrunk < size).then_some(shrunk))
            }
        }
    }
}

fn grown_capacity(
    limit: Option<CapacityLimit>,
    requested: u64,
    smallest: u64,
) -> Result<NonZeroU64, GpuDrawError> {
    let too_large = GpuDrawError::TooLarge {
        value: CountedValue::BufferBytes,
    };
    let alignment = limit.map_or(NonZeroU64::MIN, |limit| limit.alignment);
    let doubled = (requested.max(smallest).checked_next_power_of_two())
        .and_then(|doubled| doubled.checked_next_multiple_of(alignment.get()));
    let capacity = match limit {
        None => doubled,
        Some(limit) => {
            let limit = limit.aligned_bytes();
            if requested > limit {
                return Err(GpuDrawError::BufferBeyondLimit { requested, limit });
            }
            Some(doubled.map_or(limit, |doubled| doubled.min(limit)))
        }
    };
    capacity.and_then(NonZeroU64::new).ok_or(too_large)
}

impl<Buffer> Clone for HeldBuffer<Buffer> {
    fn clone(&self) -> Self {
        Self {
            shrinking: self.shrinking,
            smallest: self.smallest,
            held: self.held.clone(),
        }
    }
}

impl<Buffer> HeldBuffer<Buffer> {
    #[must_use]
    pub const fn new(smallest: usize) -> Self {
        Self {
            shrinking: Shrinking::BelowAQuarterUsed,
            smallest,
            held: None,
        }
    }

    #[must_use]
    pub fn never_shrinking(self) -> Self {
        Self {
            shrinking: Shrinking::Never,
            ..self
        }
    }

    fn current(&self) -> Option<&Arc<Buffer>> {
        self.held.as_ref().map(|(buffer, _)| buffer)
    }

    pub fn with_room<Failure: From<GpuDrawError>>(
        &mut self,
        bytes: usize,
        limit: Option<CapacityLimit>,
        create: impl FnOnce(NonZeroU64) -> Result<Arc<Buffer>, Failure>,
    ) -> Result<BufferRoom<Buffer>, Failure> {
        let out_of_range = GpuDrawError::range(CountedValue::BufferBytes);
        let requested = u64::try_from(bytes).map_err(&out_of_range)?;
        let smallest = u64::try_from(self.smallest).map_err(out_of_range)?;
        let needed = grown_capacity(limit, requested, smallest)?;
        let replacement = match &self.held {
            Some((buffer, size)) if *size >= needed => {
                match self
                    .shrinking
                    .shrunk_capacity(*size, limit, requested, smallest)?
                {
                    None => {
                        return Ok(BufferRoom {
                            buffer: Arc::clone(buffer),
                            growth: BufferGrowth::Kept,
                        });
                    }
                    Some(shrunk) => shrunk,
                }
            }
            Some(_) | None => needed,
        };
        let buffer = create(replacement)?;
        self.held = Some((Arc::clone(&buffer), replacement));
        Ok(BufferRoom {
            buffer,
            growth: BufferGrowth::Replaced,
        })
    }

    pub fn reserve<Failure: From<GpuDrawError>>(
        &mut self,
        bytes: usize,
        limit: Option<CapacityLimit>,
        create: impl FnOnce(NonZeroU64) -> Result<Arc<Buffer>, Failure>,
    ) -> Result<ReservedSpace<Buffer>, Failure> {
        let previous = self.current().cloned();
        let room = self.with_room(bytes, limit, create)?;
        Ok(ReservedSpace {
            carried_from: previous.filter(|_| room.growth == BufferGrowth::Replaced),
            buffer: room.buffer,
        })
    }
}

#[cfg(test)]
mod tests;
