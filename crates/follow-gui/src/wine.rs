//! The event loop for Windows builds running under Wine.
//!
//! Wine 9 loses count of paints asked for with `RDW_INTERNALPAINT`, which winit
//! uses for every frame. From then on it says one is waiting, so winit's wait
//! returns at once, and a window doing nothing used most of a CPU core. This
//! waits for new input first. Real Windows counts them properly, and isn't
//! given this.

use eframe::{EframeWinitApplication, UserEvent};
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::WindowId;

pub fn run(
    app_name: &str,
    options: eframe::NativeOptions,
    creator: eframe::AppCreator<'_>,
) -> eframe::Result {
    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    let inner = eframe::create_native(app_name, options, creator, &event_loop);
    event_loop.run_app(&mut WaitsForNewInput { inner })?;
    Ok(())
}

struct WaitsForNewInput<'a> {
    inner: EframeWinitApplication<'a>,
}

impl ApplicationHandler<UserEvent> for WaitsForNewInput<'_> {
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.about_to_wait(event_loop);
        if event_loop.exiting() {
            return;
        }
        let timeout = match event_loop.control_flow() {
            ControlFlow::Poll => return,
            ControlFlow::Wait => None,
            ControlFlow::WaitUntil(at) => Some(at.saturating_duration_since(Instant::now())),
        };
        follow_backend::wait_for_new_input(timeout);
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.resumed(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        self.inner.window_event(event_loop, id, event);
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
        self.inner.new_events(event_loop, cause);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        self.inner.user_event(event_loop, event);
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, id: DeviceId, event: DeviceEvent) {
        self.inner.device_event(event_loop, id, event);
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.suspended(event_loop);
    }

    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.exiting(event_loop);
    }

    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.memory_warning(event_loop);
    }
}
