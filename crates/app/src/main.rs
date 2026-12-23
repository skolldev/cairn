//! The Cairn GPUI binary.
//!
//! `cairn [repo-path]` opens a window on the repository and shows its refs and status. Without
//! a path, it lists the recent repositories to choose from. `app` speaks to
//! the Repo service only in Intents, and hears back only through Snapshots drained by the
//! bridge. `RUST_LOG` filters the `tracing` output (default `info`).

// A release build is a windowed program: it opens no console of its own.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod bridge;
mod commit_panel;
#[cfg(windows)]
mod console;
mod details_panel;
mod diff_view;
#[cfg(debug_assertions)]
mod drive;
mod fetch;
mod file_list;
#[cfg(debug_assertions)]
mod frame_overlay;
mod graph_view;
mod icons;
mod jobs;
#[cfg(feature = "measure")]
mod measure;
mod open_file;
mod operations;
mod quit;
mod reach;
mod recent;
mod refs_view;
mod repo_model;
mod selection;
mod settings;
#[cfg(target_os = "macos")]
mod terminate;
#[cfg(test)]
mod testing;
mod theme;
mod when;
mod workspace;

use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;

use gpui::{App, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size};
use gpui_component::Root;

use recent::RecentRepos;
use workspace::Workspace;

/// Sets up what every window needs, before the first one opens.
fn init(cx: &mut App) {
    gpui_component::init(cx);
    settings::init(cx);
    theme::apply(true, cx);
    actions::bind_keys(cx);
    diff_view::keys::bind(cx);
    refs_view::bind_keys(cx);
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    use tracing_subscriber::fmt::format::FmtSpan;
    #[cfg(feature = "measure")]
    if let Some(first_publishes) = measure::first_publishes() {
        use tracing_subscriber::prelude::*;
        tracing_subscriber::registry()
            .with(
                tracing_subscriber::fmt::layer()
                    .with_span_events(FmtSpan::CLOSE)
                    .with_filter(
                        EnvFilter::try_from_default_env()
                            .unwrap_or_else(|_| EnvFilter::new("info")),
                    ),
            )
            .with(first_publishes)
            .init();
        return;
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_span_events(FmtSpan::CLOSE)
        .init();
}

/// Ends the app. By now nothing is left to ask about: the Repo service has quit, or the window
/// is gone and there is nowhere to ask.
fn exit(cx: &mut App) {
    #[cfg(target_os = "macos")]
    terminate::allow_exit();
    cx.quit();
}

fn main() -> ExitCode {
    // git runs this same program to ask for a token, and then no window may open.
    if let Some(answered) = cairn_auth::helper_mode(std::env::args_os()) {
        return answered;
    }
    #[cfg(feature = "measure")]
    measure::mark(cairn_budget::probe::Mark::Main);
    #[cfg(windows)]
    console::join_if_logging();
    init_tracing();
    #[cfg(feature = "measure")]
    measure::install_frame_source();
    let path = std::env::args_os().nth(1).map(PathBuf::from);
    gpui_platform::application()
        .with_assets(icons::Icons)
        .run(move |cx: &mut App| {
            #[cfg(feature = "measure")]
            measure::mark(cairn_budget::probe::Mark::Launched);
            init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(1280.), px(800.)), cx)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Cairn".into()),
                    ..Default::default()
                }),
                focus: !driven(),
                ..Default::default()
            };
            let opening = cx.open_window(options, move |window, cx| {
                #[cfg(feature = "measure")]
                measure::mark(cairn_budget::probe::Mark::Window);
                let workspace = cx.new(|cx| {
                    #[allow(unused_mut)]
                    let mut workspace = Workspace::new(
                        path,
                        RecentRepos::load(RecentRepos::default_file()),
                        Rc::new(exit),
                        window,
                        cx,
                    );
                    #[cfg(feature = "measure")]
                    workspace.probe_from_env(window, cx);
                    workspace
                });
                #[cfg(target_os = "macos")]
                terminate::route_to_close_flow(workspace.read(cx).quit.clone(), window, cx);
                #[cfg(debug_assertions)]
                if drive::enabled() {
                    drive::start(window.window_handle(), cx);
                }
                cx.new(|cx| Root::new(workspace, window, cx))
            });
            // Without its window Cairn would run on unseen, so a failure to open it is fatal.
            cx.spawn(async move |_| {
                opening.await.expect("open the Cairn window");
            })
            .detach();
            cx.on_window_closed(|cx, _| exit(cx)).detach();
            if !driven() {
                cx.activate(true);
            }
        });
    ExitCode::SUCCESS
}

/// Whether a script uses the window, which then opens without taking focus.
fn driven() -> bool {
    #[cfg(debug_assertions)]
    return drive::enabled();
    #[cfg(not(debug_assertions))]
    false
}
