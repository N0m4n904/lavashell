// SPDX-License-Identifier: GPL-3.0-only
use crate::Closed;
use std::sync::Arc;

pub struct Outlet<U> {
    push: Arc<dyn Fn(U) -> Result<(), Closed> + Send + Sync>,
    open: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl<U> Outlet<U> {
    pub fn new(push: impl Fn(U) -> Result<(), Closed> + Send + Sync + 'static) -> Self {
        Self {
            push: Arc::new(push),
            open: None,
        }
    }

    pub(crate) fn with_open(
        push: impl Fn(U) -> Result<(), Closed> + Send + Sync + 'static,
        open: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            push: Arc::new(push),
            open: Some(Arc::new(open)),
        }
    }

    pub fn push(&self, item: U) -> Result<(), Closed> {
        (self.push)(item)
    }

    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open.as_ref().is_none_or(|open| open())
    }
}

impl<U> Clone for Outlet<U> {
    fn clone(&self) -> Self {
        Self {
            push: Arc::clone(&self.push),
            open: self.open.as_ref().map(Arc::clone),
        }
    }
}
