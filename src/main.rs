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

    let event_loop = EventLoop::new()?;
    event_loop.set_control_flow(ControlFlow::Wait);

    let mut app = app::App::default();
    event_loop.run_app(&mut app)?;
    Ok(())
}
