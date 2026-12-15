// SPDX-License-Identifier: GPL-3.0-only
use super::{
    HOST_SCROLL_FACTORS, Host, HostConfiguration, KeptReports, MOUSE, Sent, configuration, create,
    first_surface, host_with, key_of, reports_sent_to, shown, window,
};
use crate::input::{MotionEvent, MouseAction};
use crate::scroll_factors::{
    ScrollFactorFallback, ScrollFactorReading, ScrollFactors, UnusableScrollFactors,
};
use crate::tests::motion::{hovering, mouse};
use crate::tests::simulated::{DisplaySurface, HostMessage, SIDE};
use crate::tests::{TestError, warnings};
use lavashell_actor::{Receiver, mailbox};
use lavashell_core::platform::{COLOR_SCHEME, ColorScheme};
use lavashell_core::prelude::{DpExt, Point};
use lavashell_core::units::{Finite, NumberError, Positive};
use lavashell_platform::{DeviceEvent, PlatformLinks, PlatformRequest};
use lavashell_renderer_vulkan::SwapchainImageAccess;
use std::{panic, thread};

fn rolled_toward_the_user() -> Result<MotionEvent, NumberError> {
    Ok(mouse(MouseAction::Scroll {
        position: hovering(10.0, 10.0),
        right: Finite::try_new(0.5)?,
        up: Finite::try_new(-1.0)?,
    }))
}

fn scrolled_by(right: f64, down: f64) -> Sent {
    Sent::Device(DeviceEvent::Axis {
        pointer: MOUSE,
        at: Point::new(10.dp(), 10.dp()),
        delta: Point::new(right.dp(), down.dp()),
    })
}

fn entered() -> Result<Sent, TestError> {
    Ok(Sent::Device(DeviceEvent::PointerEnter {
        pointer: MOUSE,
        surface: first_surface()?,
        at: Point::new(10.dp(), 10.dp()),
    }))
}

const UNUSABLE_SCROLL_FACTORS: UnusableScrollFactors = UnusableScrollFactors {
    reading: ScrollFactorReading {
        horizontal_pixels: f32::NAN,
        vertical_pixels: 64.0,
    },
    unusable: NumberError::NotFinite,
};

fn configure(
    host: &mut Host,
    scroll_factors: Result<ScrollFactors, UnusableScrollFactors>,
) -> Result<(), TestError> {
    let changed = HostConfiguration {
        scroll_factors,
        ..configuration(ColorScheme::Light)
    };
    host.handle(HostMessage::ConfigurationChanged(changed))?;
    let reported_locals = host.sent()?;
    assert!(
        (reported_locals.iter()).all(|sent| matches!(sent, Sent::Local(_))),
        "{reported_locals:?}"
    );
    Ok(())
}

#[test]
fn a_host_without_usable_scroll_factors_ignores_scrolls_and_warns_that_none_were_reported()
-> Result<(), TestError> {
    let mut host = shown()?;
    host.motion(rolled_toward_the_user()?)?;
    assert_eq!(host.sent()?, []);
    let warned = warnings(|| configure(&mut host, Err(UNUSABLE_SCROLL_FACTORS)))?;
    let none_yet = ScrollFactorFallback::NoneYet(UNUSABLE_SCROLL_FACTORS);
    assert_eq!(warned, [none_yet.to_string()]);
    host.motion(rolled_toward_the_user()?)?;
    assert_eq!(host.sent()?, []);
    Ok(())
}

#[test]
fn a_configuration_change_sets_the_scroll_factors_and_an_unusable_one_keeps_the_last_with_a_warning()
-> Result<(), TestError> {
    let mut host = shown()?;
    let warned = warnings(|| configure(&mut host, Ok(HOST_SCROLL_FACTORS)))?;
    assert_eq!(warned, Vec::<String>::new());
    host.motion(rolled_toward_the_user()?)?;
    assert_eq!(host.sent()?, [entered()?, scrolled_by(24.0, 64.0)]);

    let warned = warnings(|| configure(&mut host, Err(UNUSABLE_SCROLL_FACTORS)))?;
    let kept = ScrollFactorFallback::KeptPrevious(UNUSABLE_SCROLL_FACTORS);
    assert_eq!(warned, [kept.to_string()]);
    host.motion(rolled_toward_the_user()?)?;
    assert_eq!(host.sent()?, [scrolled_by(24.0, 64.0)]);

    let halved = ScrollFactors {
        horizontal_pixels: Positive::try_new(24.0)?,
        vertical_pixels: Positive::try_new(32.0)?,
    };
    configure(&mut host, Ok(halved))?;
    host.motion(rolled_toward_the_user()?)?;
    assert_eq!(host.sent()?, [scrolled_by(12.0, 32.0)]);
    Ok(())
}

fn is_device(sent: &Sent) -> bool {
    matches!(sent, Sent::Device(_))
}

fn take_until(sent: &Receiver<Sent>, last: &Sent) -> Result<Vec<Sent>, TestError> {
    let mut taken = Vec::new();
    while !taken.contains(last) {
        taken.extend(sent.take()?);
    }
    Ok(taken)
}

#[test]
fn a_served_host_scrolls_by_the_scroll_factors_of_its_start_configuration() -> Result<(), TestError>
{
    let (host, screen) = host_with(configuration(ColorScheme::Light))?;
    let changing = host.clone();
    screen.surface_created(window(&DisplaySurface::new(SIDE, SIDE)));
    let (requests, received) = mailbox();
    requests.deliver(PlatformRequest::Surface(create(first_surface()?)))?;
    let (sender, sent) = mailbox();
    let reports = reports_sent_to(&sender, &KeptReports::default());
    drop(sender);
    let devices = thread::scope(|scope| {
        let serving = scope.spawn(move || {
            let links = PlatformLinks {
                reports,
                requests: received,
            };
            host.serve(|link| link.serve(links, None))
        });
        let attached = take_until(
            &sent,
            &Sent::Attach(first_surface()?, SwapchainImageAccess::SampledSrgb),
        )?;
        assert!(!attached.iter().any(is_device), "{attached:?}");
        screen.motion(rolled_toward_the_user()?);
        changing.configuration_changed(configuration(ColorScheme::Light));
        let taken = take_until(&sent, &Sent::Local(key_of(&COLOR_SCHEME)))?;
        drop(requests);
        let served = (serving.join()).unwrap_or_else(|panicked| panic::resume_unwind(panicked));
        served??;
        Ok::<_, TestError>(taken.into_iter().filter(is_device).collect::<Vec<_>>())
    })?;
    assert_eq!(devices, [entered()?, scrolled_by(24.0, 64.0)]);
    Ok(())
}
