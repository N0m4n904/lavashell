// SPDX-License-Identifier: GPL-3.0-only
use envelope::{open_verified_body, seal_body};
use lavashell_enum_values::enum_with_values;
use lavashell_error_chain::erased_failure::ErasedFailure;
use lavashell_error_chain::next_step::{NamesNextStep, NextStep};
use std::error::Error;
use std::fmt;
use std::num::TryFromIntError;
use std::sync::Arc;

pub use envelope::CacheDefect;

mod envelope;

enum_with_values! {
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
    pub enum CacheEntry {
        PipelineCache,
        ShaderCalibration,
        DrawnPipelines,
    }
    pub const ALL;
}

impl CacheEntry {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::PipelineCache => "pipeline-cache",
            Self::ShaderCalibration => "shader-calibration",
            Self::DrawnPipelines => "drawn-pipelines",
        }
    }
}

impl fmt::Display for CacheEntry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

pub trait CacheStore: Send + Sync {
    type Error: Error + Send + Sync + 'static;

    fn read(&self, entry: CacheEntry) -> Result<Option<Vec<u8>>, Self::Error>;

    fn write(&self, entry: CacheEntry, bytes: &[u8]) -> Result<(), Self::Error>;
}

impl<T: CacheStore + ?Sized> CacheStore for Arc<T> {
    type Error = T::Error;

    fn read(&self, entry: CacheEntry) -> Result<Option<Vec<u8>>, Self::Error> {
        (**self).read(entry)
    }

    fn write(&self, entry: CacheEntry, bytes: &[u8]) -> Result<(), Self::Error> {
        (**self).write(entry, bytes)
    }
}

#[derive(Debug)]
struct StoreFailure<E>(E);

impl<E: fmt::Display> fmt::Display for StoreFailure<E> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, formatter)
    }
}

impl<E: Error + 'static> Error for StoreFailure<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        self.0.source()
    }
}

impl<E> NamesNextStep for StoreFailure<E> {
    fn next_step(&self) -> NextStep {
        NextStep::CheckCacheStorage
    }
}

trait StoredEntries: Send + Sync {
    fn read(&self, entry: CacheEntry) -> Result<Option<Vec<u8>>, ErasedFailure>;

    fn write(&self, entry: CacheEntry, bytes: &[u8]) -> Result<(), ErasedFailure>;
}

struct ErasedStore<S>(S);

impl<S: CacheStore> StoredEntries for ErasedStore<S> {
    fn read(&self, entry: CacheEntry) -> Result<Option<Vec<u8>>, ErasedFailure> {
        self.0
            .read(entry)
            .map_err(|error| ErasedFailure::of(StoreFailure(error)))
    }

    fn write(&self, entry: CacheEntry, bytes: &[u8]) -> Result<(), ErasedFailure> {
        self.0
            .write(entry, bytes)
            .map_err(|error| ErasedFailure::of(StoreFailure(error)))
    }
}

#[derive(Clone)]
pub struct CacheStorage {
    entries: Arc<dyn StoredEntries>,
}

impl CacheStorage {
    #[must_use]
    pub fn new(store: impl CacheStore + 'static) -> Self {
        Self {
            entries: Arc::new(ErasedStore(store)),
        }
    }

    #[must_use]
    pub fn slot(&self, entry: CacheEntry) -> CacheSlot {
        CacheSlot {
            entries: Arc::clone(&self.entries),
            entry,
        }
    }
}

#[derive(Clone)]
pub struct CacheSlot {
    entries: Arc<dyn StoredEntries>,
    entry: CacheEntry,
}

#[derive(Debug, thiserror::Error)]
pub enum CacheError {
    #[error("cannot read the {entry} cache entry")]
    Read {
        entry: CacheEntry,
        #[source]
        source: ErasedFailure,
    },
    #[error("the {entry} cache entry is corrupted")]
    Corrupted {
        entry: CacheEntry,
        #[source]
        defect: CacheDefect,
    },
    #[error("the {entry} cache entry is too large to record its length")]
    Oversized {
        entry: CacheEntry,
        #[source]
        source: TryFromIntError,
    },
    #[error("cannot write the {entry} cache entry")]
    Write {
        entry: CacheEntry,
        #[source]
        source: ErasedFailure,
    },
}

impl NamesNextStep for CacheError {
    fn next_step(&self) -> NextStep {
        match self {
            Self::Read { source, .. } | Self::Write { source, .. } => source.next_step(),
            Self::Corrupted { .. } => NextStep::LetTheAppRebuildTheCache,
            Self::Oversized { .. } => NextStep::ReportTheFailure,
        }
    }
}

impl CacheSlot {
    pub fn read(&self) -> Result<Option<Vec<u8>>, CacheError> {
        let Some(stored) = self
            .entries
            .read(self.entry)
            .map_err(|source| CacheError::Read {
                entry: self.entry,
                source,
            })?
        else {
            return Ok(None);
        };
        open_verified_body(stored)
            .map(Some)
            .map_err(|defect| CacheError::Corrupted {
                entry: self.entry,
                defect,
            })
    }

    pub fn replace(&self, body: &[u8]) -> Result<(), CacheError> {
        let framed = seal_body(body).map_err(|source| CacheError::Oversized {
            entry: self.entry,
            source,
        })?;
        self.entries
            .write(self.entry, &framed)
            .map_err(|source| CacheError::Write {
                entry: self.entry,
                source,
            })
    }
}

#[cfg(test)]
mod tests;
