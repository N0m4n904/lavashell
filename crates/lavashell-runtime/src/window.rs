// SPDX-License-Identifier: GPL-3.0-only
use crate::background_blur::BackgroundBlur;
use crate::shape::WindowShape;
use crate::surface_records::{self, measure_content};
use lavashell_core::constant;
use lavashell_core::geometry::Size;
use lavashell_core::output::{HdrMetadata, OutputRequest};
use lavashell_core::units::{Dp, NonNegativeDp, NumberError, PositiveDp};
use lavashell_core::view::{Proposal, TextMeasurer, View};
use lavashell_platform::{
    OutputId, Role, SurfaceAppearance, SurfaceSpec, WindowPlacement, WindowRole,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OpeningSize {
    pub width: PositiveDp,
    pub height: PositiveDp,
}

impl OpeningSize {
    pub fn fill_zero_axes(self, measured: Size) -> Result<Size, NumberError> {
        let (width, height) = measured.to_non_negative()?;
        let length = |measured: NonNegativeDp, opening: PositiveDp| match measured.get() {
            Dp::ZERO => opening.get(),
            length => length,
        };
        Ok(Size::new(
            length(width, self.width),
            length(height, self.height),
        ))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WindowSizeRefusal {
    #[error("the window size {size:?} is not finite or is not above zero")]
    Size {
        size: Size,
        #[source]
        source: NumberError,
    },
    #[error("the minimum window size {size:?} is not finite or is below zero")]
    MinimumSize {
        size: Size,
        #[source]
        source: NumberError,
    },
}

#[derive(Clone)]
pub struct Window {
    pub title: String,
    pub output: OutputRequest,
    pub hdr_metadata: Option<HdrMetadata>,
    pub background_blur: Option<BackgroundBlur>,
    pub transparent: bool,
    pub shape: Option<WindowShape>,
    pub size: Option<Size>,
    pub app_id: String,
    pub min_size: Option<Size>,
    pub placement: WindowPlacement,
    pub opening_size: OpeningSize,
}

impl Window {
    pub const DEFAULT_OPENING_SIZE: OpeningSize = OpeningSize {
        width: constant!(PositiveDp::try_new(Dp::new(800.0))),
        height: constant!(PositiveDp::try_new(Dp::new(600.0))),
    };

    pub fn new(title: impl Into<String>, app_id: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            output: OutputRequest::default(),
            hdr_metadata: None,
            background_blur: None,
            transparent: false,
            shape: None,
            size: None,
            app_id: app_id.into(),
            min_size: None,
            placement: WindowPlacement::Windowed,
            opening_size: Self::DEFAULT_OPENING_SIZE,
        }
    }

    #[must_use]
    pub fn output(mut self, output: OutputRequest) -> Self {
        self.output = output;
        self
    }

    #[must_use]
    pub fn background_blur(mut self, blur: BackgroundBlur) -> Self {
        self.background_blur = Some(blur);
        self
    }

    #[must_use]
    pub fn hdr_metadata(mut self, metadata: HdrMetadata) -> Self {
        self.hdr_metadata = Some(metadata);
        self
    }

    #[must_use]
    pub fn transparent(mut self, transparent: bool) -> Self {
        self.transparent = transparent;
        self
    }

    #[must_use]
    pub fn shape(mut self, shape: WindowShape) -> Self {
        self.shape = Some(shape);
        self
    }

    #[must_use]
    pub fn size(mut self, width: Dp, height: Dp) -> Self {
        self.size = Some(Size::new(width, height));
        self
    }

    #[must_use]
    pub fn min_size(mut self, width: Dp, height: Dp) -> Self {
        self.min_size = Some(Size::new(width, height));
        self
    }

    #[must_use]
    pub fn fullscreen(mut self, enabled: bool) -> Self {
        self.placement = if enabled {
            WindowPlacement::Fullscreen { output: None }
        } else {
            WindowPlacement::Windowed
        };
        self
    }

    #[must_use]
    pub fn fullscreen_on(mut self, output: OutputId) -> Self {
        self.placement = WindowPlacement::Fullscreen {
            output: Some(output),
        };
        self
    }

    #[must_use]
    pub fn opening_size(mut self, width: PositiveDp, height: PositiveDp) -> Self {
        self.opening_size = OpeningSize { width, height };
        self
    }

    pub(crate) fn check_sizes(&self) -> Result<(), WindowSizeRefusal> {
        if let Some(size) = self.size
            && let Err(source) = size.to_positive()
        {
            return Err(WindowSizeRefusal::Size { size, source });
        }
        if let Some(size) = self.min_size
            && let Err(source) = size.to_non_negative()
        {
            return Err(WindowSizeRefusal::MinimumSize { size, source });
        }
        Ok(())
    }

    pub(crate) fn spec(
        &self,
        view: &mut View,
        text: &mut impl TextMeasurer,
    ) -> Result<SurfaceSpec, surface_records::Error> {
        let size = match self.size {
            Some(size) => size,
            None => self.size_of_content(view, text)?,
        };
        Ok(SurfaceSpec {
            size,
            appearance: SurfaceAppearance {
                transparent: self.transparent || self.shape.is_some(),
                output: self.output,
                hdr_metadata: self.hdr_metadata,
                background_blur: self.background_blur.is_some(),
            },
            role: Role::Window(WindowRole {
                title: self.title.clone(),
                app_id: self.app_id.clone(),
                min_size: self.min_size,
                placement: self.placement,
                draws_decorations: self.shape.is_some(),
            }),
        })
    }

    fn size_of_content(
        &self,
        view: &mut View,
        text: &mut impl TextMeasurer,
    ) -> Result<Size, surface_records::Error> {
        let unbounded = Proposal {
            width: None,
            height: None,
        };
        let measured = measure_content(view, unbounded, text)?;
        (self.opening_size.fill_zero_axes(measured))
            .map_err(|source| surface_records::Error::OpenAtContentSize { measured, source })
    }
}

#[cfg(test)]
mod tests;
