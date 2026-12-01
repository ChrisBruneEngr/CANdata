#![recursion_limit = "256"]

use gpui::{prelude::*, *};

// Declare modules
mod app;
mod axis_ticks;
mod config;
mod controllers;
mod csv_export;
mod domain;
mod handlers;
mod library;
mod math;
mod models;
mod plot_image;
mod plot_lanes;
mod rendering;
mod ui;

// Import rendering utilities and app types
use app::CanDataApp;

// Re-export common types from models for use in other modules
pub use models::{AppConfig, ChannelMapping, ChannelType};

fn main() {
    // Capture panics with a full backtrace so crashes can be diagnosed.
    // Set RUST_BACKTRACE=1 (or =full) in the environment for symbol names.
    std::panic::set_hook(Box::new(|info| {
        eprintln!("PANIC: {info}");
        eprintln!("{}", std::backtrace::Backtrace::capture());
    }));

    // Initialize logger with debug level enabled
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("debug")).init();

    Application::new().run(move |cx| {
        // This must be called before using any GPUI Component features
        gpui_component::init(cx);

        cx.spawn(async move |cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::new(px(200.0), px(150.0)),
                    size: gpui::Size {
                        width: px(1600.0),
                        height: px(1000.0),
                    },
                })),
                titlebar: Some(TitlebarOptions {
                    title: Some("CANdata".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                kind: gpui::WindowKind::Normal,
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                let view = cx.new(|_cx| CanDataApp::new());
                // This first level on the window should be a Root for gpui-component
                cx.new(|cx| gpui_component::Root::new(view, window, cx))
            })?;
            Ok::<_, anyhow::Error>(())
        })
        .detach();
    });
}
