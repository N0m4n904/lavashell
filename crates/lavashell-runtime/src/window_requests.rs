// SPDX-License-Identifier: GPL-3.0-only
use lavashell_core::surface::SurfaceId;
use lavashell_core::window::WindowRequest;
use lavashell_platform::{InputPress, WindowControlRequest};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum WindowRequestRoute {
    Platform(WindowControlRequest),
    CloseSurface,
}

pub(crate) fn route_window_request(
    surface: SurfaceId,
    request: WindowRequest,
    last_press: Option<InputPress>,
) -> Option<WindowRequestRoute> {
    use WindowRequestRoute::{CloseSurface, Platform};
    match request {
        WindowRequest::BeginMove => match last_press {
            Some(InputPress::Pointer(press)) => {
                Some(Platform(WindowControlRequest::BeginMove { surface, press }))
            }
            Some(InputPress::Key(_)) | None => {
                log::warn!("{surface:?} does not move: no pointer press on it is known");
                None
            }
        },
        WindowRequest::SetMaximized(maximized) => {
            Some(Platform(WindowControlRequest::SetMaximized {
                surface,
                maximized,
            }))
        }
        WindowRequest::Minimize => Some(Platform(WindowControlRequest::Minimize { surface })),
        WindowRequest::SetFullscreen(fullscreen) => {
            Some(Platform(WindowControlRequest::SetFullscreen {
                surface,
                fullscreen,
            }))
        }
        WindowRequest::ShowMenu(at) => {
            if let Some(press) = last_press {
                Some(Platform(WindowControlRequest::ShowMenu {
                    surface,
                    press,
                    at,
                }))
            } else {
                log::warn!("the window menu of {surface:?} does not open: no press on it is known");
                None
            }
        }
        WindowRequest::Close => Some(CloseSurface),
    }
}

#[cfg(test)]
mod tests;
