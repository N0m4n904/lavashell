// SPDX-License-Identifier: GPL-3.0-only
use ash::vk;
use lavashell_test_ash::create_headless_surface;
use lavashell_vulkan::{Error, ExtensionSet, Instance, SwapchainImageAccess, Window};

pub struct HeadlessWindow;

pub struct HeadlessWindowWithAccess(pub SwapchainImageAccess);

// SAFETY: A `Surface` destroys the handle that `create_surface` returns and cannot check it, so the trait is unsafe.
// `create_surface` creates a new headless surface of `instance`, and only the `Surface` that receives it destroys it.
// A headless surface has no native window that could be destroyed before it.
unsafe impl Window for HeadlessWindow {
    fn create_surface(&self, instance: &Instance) -> Result<vk::SurfaceKHR, Error> {
        instance.require(&[ash::ext::headless_surface::NAME])?;
        // SAFETY: The instance is alive and has the extension enabled, as `require` checked, and the `Surface` that
        // receives the handle destroys it before the instance.
        unsafe { create_headless_surface(instance.entry(), instance.ash()) }
            .map_err(Error::CreateSurface)
    }
}

// SAFETY: A `Surface` destroys the handle that `create_surface` returns and cannot check it, so the trait is unsafe.
// `create_surface` delegates to `HeadlessWindow`, which creates a new headless surface of `instance` destroyed only by
// the `Surface` that receives it. A headless surface has no native window that could be destroyed before it.
unsafe impl Window for HeadlessWindowWithAccess {
    fn create_surface(&self, instance: &Instance) -> Result<vk::SurfaceKHR, Error> {
        HeadlessWindow.create_surface(instance)
    }

    fn swapchain_image_access(&self) -> SwapchainImageAccess {
        self.0
    }
}
