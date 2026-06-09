//! refhelper — a canvas for arranging reference images and notes.

mod app;
mod command;
mod config;
mod document;
mod editor;
mod input;
mod io;
mod ui;

use anyhow::Result;
use winit::event_loop::{ControlFlow, EventLoop};

fn main() -> Result<()> {
    // egui-winit logs an ERROR every time it probes the clipboard for text on a
    // paste with no text available (common on Wayland); silence that noise.
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("warn,egui_winit::clipboard=off"),
    )
    .init();

    let event_loop = build_event_loop()?;
    event_loop.set_control_flow(ControlFlow::Wait);

    let mut app = app::App::default();
    event_loop.run_app(&mut app)?;
    Ok(())
}

/// Build the event loop, honouring `REFHELPER_BACKEND` on Linux/BSD.
///
/// **X11 is the default** because winit's Wayland backend has no drag-and-drop,
/// whereas X11 (incl. XWayland) delivers file drops. Override with
/// `REFHELPER_BACKEND=wayland` to force Wayland, or `=auto` to use winit's
/// auto-detection (the right choice once winit's Wayland backend gains
/// drag-and-drop). If the preferred backend is unavailable, it falls back to
/// auto-detection.
#[cfg(all(unix, not(target_os = "macos")))]
fn build_event_loop() -> Result<EventLoop<()>> {
    use winit::platform::wayland::EventLoopBuilderExtWayland;
    use winit::platform::x11::EventLoopBuilderExtX11;

    let requested = std::env::var("REFHELPER_BACKEND").unwrap_or_default().to_ascii_lowercase();
    let mut builder = EventLoop::builder();
    let forced = match requested.as_str() {
        "wayland" => {
            log::info!("REFHELPER_BACKEND=wayland: forcing the Wayland backend");
            builder.with_wayland();
            true
        }
        "auto" => {
            log::info!("REFHELPER_BACKEND=auto: using winit backend auto-detection");
            false
        }
        "x11" => {
            log::info!("REFHELPER_BACKEND=x11: forcing the X11 backend");
            builder.with_x11();
            true
        }
        "" => {
            log::info!(
                "defaulting to the X11 backend (set REFHELPER_BACKEND=wayland or =auto to change)"
            );
            builder.with_x11();
            true
        }
        other => {
            log::warn!("unknown REFHELPER_BACKEND='{other}'; defaulting to the X11 backend");
            builder.with_x11();
            true
        }
    };

    match builder.build() {
        Ok(event_loop) => Ok(event_loop),
        Err(e) if forced => {
            log::warn!("preferred backend unavailable ({e}); falling back to auto-detection");
            Ok(EventLoop::builder().build()?)
        }
        Err(e) => Err(e.into()),
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
fn build_event_loop() -> Result<EventLoop<()>> {
    Ok(EventLoop::builder().build()?)
}
