//! A minimized window must not look like a tiny window to egui.
//!
//! What size a minimized window has is up to Windows, so this needs a real one.
#![cfg(target_os = "windows")]

use egui_winit::winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    platform::windows::EventLoopBuilderExtWindows as _,
    window::{Window, WindowId},
};

/// Runs a check once there is an event loop to make windows with, and exits.
struct Check(fn(&ActiveEventLoop));

impl ApplicationHandler for Check {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        (self.0)(event_loop);
        event_loop.exit();
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}
}

#[test]
fn a_minimized_window_without_decorations_keeps_its_last_size() {
    EventLoop::builder()
        .with_any_thread(true)
        .build()
        .unwrap()
        .run_app(&mut Check(|event_loop| {
            let window = event_loop
                .create_window(
                    Window::default_attributes()
                        .with_title("egui-winit test")
                        .with_decorations(false)
                        .with_visible(false)
                        .with_active(false)
                        .with_inner_size(PhysicalSize::new(640, 480)),
                )
                .unwrap();
            let ctx = egui::Context::default();
            let mut state = egui_winit::State::new(
                ctx.clone(),
                egui::ViewportId::ROOT,
                event_loop,
                Some(window.scale_factor() as f32),
                None,
                None,
            );
            let pass = |state: &mut egui_winit::State, window: &Window| {
                let mut output = ctx.run_ui(state.take_egui_input(window), |_| {});
                output.textures_delta.clear(); // Nothing is painted here
                // In pixels, since egui rounds points
                (ctx.content_rect().size() * ctx.pixels_per_point()).round()
            };

            assert_eq!(pass(&mut state, &window), egui::vec2(640.0, 480.0));

            window.set_minimized(true);
            assert_eq!(window.is_minimized(), Some(true));
            assert_ne!(
                window.inner_size(),
                PhysicalSize::new(0, 0),
                "Windows gives it a size, or there would be nothing to test"
            );

            assert_eq!(egui_winit::inner_size(&window), PhysicalSize::new(0, 0));
            // The ui still runs now and then, e.g. for `ViewportCommand::RequestPaintWhileHidden`:
            assert_eq!(pass(&mut state, &window), egui::vec2(640.0, 480.0));
        }))
        .unwrap();
}
