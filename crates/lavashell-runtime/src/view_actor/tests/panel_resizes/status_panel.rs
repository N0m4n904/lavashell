// SPDX-License-Identifier: GPL-3.0-only
use super::super::frames::start_frame;
use super::super::*;
use crate::renderer_actor::{Rendered, RendererInput};
use crate::scheduler::{SchedulerInput, ViewState};
use crate::test_host::attachment;
use lavashell_core::panel::{
    AxisPlacement, ContentSize, ExclusiveZone, Extent, LayerLayout, LayerMargins, PanelGeometry,
};
use lavashell_core::prelude::Modifier;
use lavashell_core::reactive::State;
use lavashell_core::surface::{ConfigureToken, SurfaceChange};
use lavashell_core::units::Dp;
use lavashell_enum_values::enum_with_values;
use lavashell_platform::{CommitOutcome, Drawn, FrameOutcome, SurfaceContents, SurfaceEvent};
use lavashell_test_platform_stand_ins::NoControl;

pub(super) fn pill() -> Size {
    Size::new(174.dp(), 48.dp())
}

pub(super) fn grown() -> Size {
    Size::new(300.dp(), 48.dp())
}

pub(super) fn bar() -> Size {
    Size::new(300.dp(), 36.dp())
}

pub(super) fn pill_layout() -> LayerLayout {
    LayerLayout {
        margins: LayerMargins::default(),
        horizontal: AxisPlacement::End(Extent::Content),
        vertical: AxisPlacement::Start(Extent::Content),
        exclusive_zone: ExclusiveZone::IgnoreOthers,
    }
}

pub(super) fn bar_layout() -> LayerLayout {
    LayerLayout {
        horizontal: AxisPlacement::Fill,
        ..pill_layout()
    }
}

pub(super) fn geometry(layout: LayerLayout, content: Size) -> Result<PanelGeometry, TestError> {
    Ok(PanelGeometry::of(layout, ContentSize::try_from(content)?))
}

pub(super) fn requested(
    layout: LayerLayout,
    content: Size,
) -> Result<Option<SurfaceChange>, TestError> {
    Ok(Some(SurfaceChange::Panel(geometry(layout, content)?)))
}

enum_with_values! {
    #[derive(Clone, Copy, Debug)]
    pub(super) enum CompositorOrder {
        AppliesThenConfigures,
        ConfiguresThenApplies,
    }

    pub(super) const ALL;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FrameFate {
    Drawn,
    Abandoned,
}

pub(super) struct StatusPanel {
    pub(super) surface: SurfaceId,
    pub(super) views: Views,
    pub(super) layout: State<LayerLayout>,
    pub(super) content: State<Size>,
    sequence: u64,
}

impl StatusPanel {
    pub(super) fn open() -> Result<Self, TestError> {
        let layout = State::new(pill_layout());
        let content = State::new(pill());
        let shown = content.clone();
        let surface = LayerSurface::new("status").layout_state(layout.clone());
        let layer = Layer::new(surface, move |ui| {
            let size = shown.get();
            ui.spacer(size.width, size.height, Modifier::new());
        });
        let views = views_of(vec![SurfaceSetup::Panel(layer)], Capability::ALL)?;
        let renderer = (views.actor.actors.renderer()).ok_or(TestError::Missing("the renderer"))?;
        let surface = surface_0()?;
        renderer.send(RendererInput::Surface(attachment(surface, NoControl)))?;
        Ok(Self {
            surface,
            views,
            layout,
            content,
            sequence: 0,
        })
    }

    pub(super) fn configure(&mut self, width: Option<Dp>, height: Option<Dp>) -> TestResult {
        self.configure_as(width, height, ConfigureToken::default())
    }

    pub(super) fn configure_with_token(
        &mut self,
        width: Option<Dp>,
        height: Option<Dp>,
    ) -> Result<ConfigureToken, TestError> {
        let token = ConfigureToken::default();
        self.configure_as(width, height, token.clone())?;
        Ok(token)
    }

    fn configure_as(
        &mut self,
        width: Option<Dp>,
        height: Option<Dp>,
        token: ConfigureToken,
    ) -> TestResult {
        let configured = SurfaceEvent::Configured {
            width,
            height,
            token: Some(token),
            window: None,
        };
        self.views
            .play([PlatformEvent::Surface(self.surface, configured)])
    }

    pub(super) fn commit_state(&mut self, outcome: CommitOutcome) -> TestResult {
        let commit = SchedulerOutput::CommitState(self.surface);
        self.views.actor.handle(ViewInput::Scheduler(commit))?;
        self.views.actor.turn()?;
        self.take_until_committed(drop)?;
        let committed = RendererOutput::Committed(self.surface, outcome);
        self.views.actor.handle(ViewInput::Renderer(committed))?;
        self.views.actor.turn()?;
        Ok(())
    }

    pub(super) fn build_state(&mut self) -> TestResult {
        self.views.play([])?;
        loop {
            let Arrival::Received(Received::Items(items)) = self
                .views
                .inputs
                .take_until(None)
                .map_err(ViewError::from)?
            else {
                return Err(TestError::Missing("the built state of the panel"));
            };
            for item in items {
                if let ViewInput::Builder(report @ BuilderReport::StateChanged { surface, .. }) =
                    item
                    && surface == self.surface
                {
                    self.views.actor.scene_report(report);
                    return Ok(());
                }
            }
        }
    }

    pub(super) fn frames_wait(&self) -> bool {
        matches!(
            self.views.actor.surfaces.wanted_frame(
                self.surface,
                false,
                self.views.actor.clock.now()
            ),
            Some(SchedulerInput::Wants {
                view: ViewState::AwaitsCompositorLayout,
                ..
            })
        )
    }

    pub(super) fn wants_frame(&self) -> bool {
        matches!(
            self.views.actor.surfaces.wanted_frame(
                self.surface,
                false,
                self.views.actor.clock.now()
            ),
            Some(SchedulerInput::Wants {
                view: ViewState::Changed,
                ..
            })
        )
    }

    pub(super) fn acknowledges(&self, token: ConfigureToken) -> bool {
        let built = self.views.actor.built_surface(self.surface);
        built.state.contains(&SurfaceChange::Configure(token))
    }

    pub(super) fn compositor_applies(&mut self, layout: LayerLayout, content: Size) -> TestResult {
        let applied = SurfaceEvent::PanelApplied(geometry(layout, content)?);
        self.views
            .play([PlatformEvent::Surface(self.surface, applied)])
    }

    pub(super) fn show(&mut self, layout: LayerLayout, content: Size) {
        self.layout.set(layout);
        self.content.set(content);
    }

    pub(super) fn present_frame(&mut self) -> TestResult {
        assert_eq!(self.compose_and_render()?, FrameFate::Drawn);
        Ok(())
    }

    pub(super) fn compose_and_render(&mut self) -> Result<FrameFate, TestError> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or(TestError::Missing("a next frame sequence"))?;
        compose_until_built(&mut self.views, self.sequence)?;
        let time = FrameTime {
            sequence: self.sequence,
            ..FrameTime::default()
        };
        start_frame(&mut self.views, FrameKind::Render, time)?;
        if self.fate(time)? == FrameFate::Abandoned {
            return Ok(FrameFate::Abandoned);
        }
        let scaled_viewport = (self.views.actor.surfaces.records())
            .open_scaled_viewport(self.surface)
            .ok_or(TestError::Missing("the scaled viewport of the panel"))?;
        let rendered = Rendered {
            surface: self.surface,
            time,
            scaled_viewport,
            drawn: Drawn::unmeasured(FrameOutcome::Shown),
            contents: SurfaceContents::Current,
            next_change: None,
            cpu_time: Ok(Duration::ZERO),
            work_duration: Duration::ZERO,
        };
        let report = ViewInput::Renderer(RendererOutput::Rendered(Box::new(rendered)));
        self.views.actor.handle(report)?;
        Ok(FrameFate::Drawn)
    }

    fn fate(&mut self, time: FrameTime) -> Result<FrameFate, TestError> {
        let renderer =
            (self.views.actor.actors.renderer()).ok_or(TestError::Missing("the renderer"))?;
        let built = self.views.actor.built_surface(self.surface);
        renderer.send(RendererInput::CommitState {
            surface: self.surface,
            built,
        })?;
        let mut fate = FrameFate::Abandoned;
        self.take_until_committed(|item| {
            if matches!(
                item,
                ViewInput::Renderer(RendererOutput::Rendered(frame))
                    if frame.time.sequence == time.sequence
            ) {
                fate = FrameFate::Drawn;
            }
        })?;
        Ok(fate)
    }

    fn take_until_committed(&mut self, mut arrived: impl FnMut(ViewInput)) -> TestResult {
        loop {
            let Arrival::Received(Received::Items(items)) = self
                .views
                .inputs
                .take_until(None)
                .map_err(ViewError::from)?
            else {
                return Err(TestError::Missing("the reply of the renderer"));
            };
            for item in items {
                if matches!(
                    item,
                    ViewInput::Renderer(RendererOutput::Committed(surface, _))
                        if surface == self.surface
                ) {
                    return Ok(());
                }
                arrived(item);
            }
        }
    }

    pub(super) fn size(&self) -> Result<Size, TestError> {
        (self
            .views
            .actor
            .surfaces
            .records()
            .open_viewport(self.surface))
        .map(|viewport| viewport.size)
        .ok_or(TestError::Missing("the viewport of the panel"))
    }

    pub(super) fn geometry(&self) -> Option<SurfaceChange> {
        self.views
            .actor
            .surfaces
            .panel_geometry_change(self.surface)
    }

    pub(super) fn view(&self) -> Result<&View, TestError> {
        (self.views.actor.surfaces.records().open_view(self.surface))
            .ok_or(TestError::Missing("the view of the panel"))
    }

    pub(super) fn opened(&mut self) -> TestResult {
        self.configure(Some(174.dp()), Some(48.dp()))?;
        self.present_frame()
    }

    pub(super) fn shown_in_the_bar(&mut self) -> TestResult {
        self.opened()?;
        self.show(bar_layout(), bar());
        assert_eq!(self.compose_and_render()?, FrameFate::Abandoned);
        self.commit_state(CommitOutcome::Committed)?;
        self.configure(Some(2036.dp()), Some(36.dp()))?;
        self.compositor_applies(bar_layout(), bar())?;
        self.present_frame()?;
        assert_eq!(self.size()?, Size::new(2036.dp(), 36.dp()));
        Ok(())
    }
}
