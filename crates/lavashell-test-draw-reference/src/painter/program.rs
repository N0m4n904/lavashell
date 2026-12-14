// SPDX-License-Identifier: GPL-3.0-only
use super::{OpenGroup, Painter};
use crate::REFERENCE_BACKEND_NAME;
use crate::blur::blur_region;
use crate::coverage::coverage_of_primitive;
use lavashell_draw::{
    AffineTransform, BlurPyramidPlan, DestinationBlur, DeviceProgramRead, DrawError,
    ErasedProgramCall, NonNegativeScalar, PixelRange, PixelRect, PlacedProgramCall, PrimitiveOp,
    ShapeArena, UnitInterval, WorkingImage,
};
use lavashell_error_chain::erased_failure::ErasedFailure;
use lavashell_test_draw_reference_programs::{
    BoundProgram, ProgramPlacement, ReferenceBindingFailure,
};

impl Painter<'_> {
    pub(super) fn run_program(
        self,
        image: &mut WorkingImage,
        open_groups: &[OpenGroup<'_>],
        op: &PrimitiveOp,
        shapes: &ShapeArena,
        area: PixelRect,
        call: &PlacedProgramCall,
    ) -> Result<(), DrawError> {
        let Some(region) = super::drawn_region(op, area, image.extent()) else {
            return Ok(());
        };
        let placement = ProgramPlacement::new(op.paint_from_device()?)?;
        let program = (self.programs.bind(call.call(), placement)).map_err(draw_error_of)?;
        let coverage = coverage_of_primitive(op, shapes)?;
        let mut covered = Vec::new();
        for y in region.rows.clone() {
            let row = coverage.row(y);
            for x in region.columns.clone() {
                let amount = row.at(x);
                if amount > 0.0 {
                    covered.push((x, y, UnitInterval::clamped(amount)?));
                }
            }
        }
        let outputs = match program {
            BoundProgram::Coverage(run) => (covered.into_iter())
                .map(|(x, y, covered)| Ok((x, y, covered, run((x, y))?)))
                .collect::<Result<Vec<_>, DrawError>>()?,
            BoundProgram::ReadingInput(run) => {
                let beneath = self.beneath(image, open_groups, shapes)?;
                let blurred = match call.read() {
                    DeviceProgramRead::Destination {
                        reach,
                        blur: Some(blur),
                    } => Some(blurred_under(&beneath, op, blur, reach)?),
                    DeviceProgramRead::Coverage
                    | DeviceProgramRead::Destination { blur: None, .. } => None,
                };
                let read = blurred.as_ref().unwrap_or(&beneath);
                (covered.into_iter())
                    .map(|(x, y, covered)| Ok((x, y, covered, run((x, y), read)?)))
                    .collect::<Result<Vec<_>, DrawError>>()?
            }
        };
        for (x, y, covered, output) in outputs {
            let (output, covered) = self.fragment(output, covered)?;
            let pixel = image.pixel_mut(x, y);
            *pixel = self.store(op.blend_over(output, *pixel, covered))?;
        }
        Ok(())
    }

    pub(super) fn filter_layer(
        self,
        layer: &WorkingImage,
        call: &ErasedProgramCall,
        range: &PixelRange,
    ) -> Result<WorkingImage, DrawError> {
        let placement = ProgramPlacement::new(AffineTransform::IDENTITY)?;
        let program = (self.programs.bind(call, placement)).map_err(draw_error_of)?;
        let mut filtered = layer.clone();
        for (x, y) in range.pixels() {
            let output = match &program {
                BoundProgram::Coverage(run) => run((x, y))?,
                BoundProgram::ReadingInput(run) => run((x, y), layer)?,
            };
            *filtered.pixel_mut(x, y) = self.store(output)?;
        }
        Ok(filtered)
    }
}

fn draw_error_of(failure: ReferenceBindingFailure) -> DrawError {
    match failure {
        ReferenceBindingFailure::Unregistered { program } => {
            DrawError::UnregisteredProgram { program }
        }
        undecodable @ (ReferenceBindingFailure::Parameters { .. }
        | ReferenceBindingFailure::PartialElement { .. }) => DrawError::BackendFailed {
            backend: REFERENCE_BACKEND_NAME,
            failure: ErasedFailure::of(undecodable),
        },
    }
}

fn blurred_under(
    image: &WorkingImage,
    op: &PrimitiveOp,
    blur: DestinationBlur,
    reach: NonNegativeScalar,
) -> Result<WorkingImage, DrawError> {
    let mut read = image.clone();
    let reached = (op.visible_bounds())
        .map(|bounds| bounds.grown(reach))
        .transpose()?
        .and_then(|reached| reached.pixel_range(image.extent()));
    if let Some(range) = reached {
        let plan = BlurPyramidPlan::plan(blur.sigma, blur.edge, image.extent())?;
        let blurred = blur_region(image, plan, &range)?;
        for (x, y) in range.pixels() {
            *read.pixel_mut(x, y) = blurred.pixel(x, y);
        }
    }
    Ok(read)
}
