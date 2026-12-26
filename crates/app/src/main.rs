//! The Cairn GPUI binary.
//!
//! `cairn [path]` opens a window on the repository the path is in. Without a path, it opens the
//! repositories of the last session, or lists the recent ones to choose from. `app` speaks to
//! the Repo service only in Intents, and hears back only through Snapshots drained by the
//! bridge. `RUST_LOG` filters the `tracing` output (default `info`).

// A release build is a windowed program: it opens no console of its own.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod app_data;
mod banner;
mod blame_view;
mod bridge;
mod clone_dialog;
mod command_palette;
mod commit_panel;
mod compare_view;
mod conflict_view;
#[cfg(windows)]
mod console;
mod details_panel;
mod diff_view;
mod drafts;
#[cfg(debug_assertions)]
mod drive;
mod file_history;
mod file_list;
#[cfg(debug_assertions)]
mod frame_overlay;
mod graph_view;
mod icons;
mod jobs;
mod lfs_notice;
#[cfg(feature = "measure")]
mod measure;
mod motion;
mod open_file;
mod operations;
mod pulls;
mod quit;
mod reach;
mod rebase_view;
mod recent;
mod refs_view;
mod repo_model;
mod selection;
mod session;
mod settings;
mod settings_view;
mod shortcuts;
mod tabs;
#[cfg(target_os = "macos")]
mod terminate;
#[cfg(test)]
mod testing;
mod theme;
mod toolbar;
mod welcome;
mod when;
mod workspace;

use std::path::PathBuf;
use std::process::ExitCode;
use std::rc::Rc;

use cairn_repo::Tokens;
use gpui::{App, AppContext, WindowBounds, WindowOptions, point, px, size};
use gpui_component::{Root, TitleBar};

use recent::RecentRepos;
use session::{LEAST_HEIGHT, LEAST_WIDTH, SessionFile};
use tabs::{Launch, Tabs};

/// Sets up what every window needs, before the first one opens, with the settings in `file`, or
/// the defaults and nothing saved without one.
fn init_with(file: Option<PathBuf>, cx: &mut App) {
    gpui_component::init(cx);
    lfs_notice::init(
        file.as_ref()
            .map(|settings| settings.with_file_name("lfs-told.txt")),
        cx,
    );
    settings::init(file, cx);
    theme::follow_settings(cx);
    motion::follow_settings(cx);
    actions::bind_keys(cx);
    command_palette::bind_keys(cx);
    diff_view::keys::bind(cx);
    blame_view::keys::bind(cx);
    conflict_view::keys::bind(cx);
    refs_view::bind_keys(cx);
    rebase_view::bind_keys(cx);
    pulls::dashboard::bind_keys(cx);
    // After the diff's, which it takes a key from while a review is open.
    pulls::review_view::keys::bind(cx);
    pulls::new_pull::bind_keys(cx);
}

/// The same for a test, which must not touch the user's own settings.
#[cfg(test)]
fn init(cx: &mut App) {
    init_with(None, cx);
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

/// Ends the app. By now nothing is left to ask about: every Repo service has quit, or the window
/// is gone and there is nowhere to ask.
fn exit(cx: &mut App) {
    app_data::flush();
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
    // Absolute, because it may be written down for the next launch, from another folder.
    let path = std::env::args_os()
        .nth(1)
        .map(|path| std::path::absolute(&path).unwrap_or_else(|_| PathBuf::from(path)));
    gpui_platform::application()
        .with_assets(icons::Icons)
        .run(move |cx: &mut App| {
            #[cfg(feature = "measure")]
            measure::mark(cairn_budget::probe::Mark::Launched);
            init_with(app_data::dir().map(|dir| dir.join("settings.toml")), cx);
            if let Some(dir) = app_data::dir() {
                drafts::keep_in(dir.join("drafts"), cx);
                pulls::kept::keep_in(dir.join("reviews"), cx);
                let index = dir.join("accounts");
                settings_view::accounts::keep_in(move || Tokens::in_keyring(&index).ok(), cx);
            }
            #[cfg(target_os = "macos")]
            cx.set_menus(actions::menus());
            #[cfg(feature = "pictures")]
            demo(cx);
            let session = SessionFile::load(SessionFile::default_file());
            let place = session.last.window.and_then(|place| place.restore(cx));
            let mut titlebar = TitleBar::title_bar_options();
            titlebar.title = Some("Cairn".into());
            // Centred in the toolbar, which is higher than a plain title bar.
            titlebar.traffic_light_position = Some(point(px(12.), px(toolbar::HEIGHT / 2. - 7.)));
            let options = WindowOptions {
                window_bounds: Some(place.unwrap_or_else(|| {
                    WindowBounds::centered(None, size(px(1280.), px(800.)), cx)
                })),
                titlebar: Some(titlebar),
                window_min_size: Some(size(px(LEAST_WIDTH), px(LEAST_HEIGHT))),
                focus: !driven(),
                ..TitleBar::window_options()
            };
            let opening = cx.open_window(options, move |window, cx| {
                #[cfg(feature = "measure")]
                measure::mark(cairn_budget::probe::Mark::Window);
                let launch = Launch {
                    path,
                    recent: RecentRepos::load(RecentRepos::default_file()),
                    session,
                    exit: Rc::new(exit),
                };
                let tabs = cx.new(|cx| Tabs::new(launch, window, cx));
                #[cfg(feature = "measure")]
                tabs.read(cx)
                    .active()
                    .clone()
                    .update(cx, |workspace, cx| workspace.probe_from_env(window, cx));
                #[cfg(target_os = "macos")]
                terminate::route_to_close_flow(tabs.read(cx).quit.clone(), window, cx);
                #[cfg(debug_assertions)]
                if drive::enabled() {
                    drive::start(window.window_handle(), cx);
                }
                cx.new(|cx| Root::new(tabs, window, cx))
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

/// With `CAIRN_DEMO_FORGE` naming a folder of `scripts/pulls-demo.py`'s, the pull requests are made
/// up and no forge is asked.
#[cfg(feature = "pictures")]
fn demo(cx: &mut App) {
    use cairn_forge::{ForgeService, fake::Demo};
    let Some(folder) = std::env::var_os("CAIRN_DEMO_FORGE").map(PathBuf::from) else {
        return;
    };
    let demo = Demo::at(folder);
    pulls::shared(cx).update(cx, |pulls, _| pulls.always(demo.clones()));
    let web = demo.web();
    pulls::start_with(
        move |wake| ForgeService::start(wake, pulls::Clones(None), web.clone()),
        cx,
    );
}

/// Whether a script uses the window, which then opens without taking focus.
fn driven() -> bool {
    #[cfg(debug_assertions)]
    return drive::enabled();
    #[cfg(not(debug_assertions))]
    false
}
