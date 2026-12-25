//! Lets a script use the real window, in debug builds: `CAIRN_DRIVE=1` reads one command a line
//! from stdin and gives the window the same events the platform would. `scripts/drive.py` sends
//! them and takes the pictures. Positions are in logical pixels from the window's top left,
//! below its title bar.
//!
//! `click X Y [COUNT]`, `ctrl X Y` (a click with Ctrl, or with Cmd on macOS), `right X Y`, `move X Y`, `drag X1 Y1 X2 Y2`, `scroll X Y LINES`,
//! `key KEYSTROKE`, `type TEXT`, `size W H`, `quit`. `flick X Y PIXELS FRAMES` scrolls by that much
//! in each frame, and prints what the frames cost to build and paint: see `frame_overlay`.
//!
//! With the `pictures` feature, `picture FILE` writes what the window shows as a PNG in physical
//! pixels, and frames are drawn on a timer. Neither needs the window to be in view, where macOS
//! stops drawing it.

use gpui::{
    AnyWindowHandle, App, KeyUpEvent, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, PlatformInput, Point, ScrollDelta, ScrollEvent, Window, point, px, size,
};

pub fn enabled() -> bool {
    std::env::var_os("CAIRN_DRIVE").is_some()
}

/// Starts taking commands for `window`. The end of stdin quits, so Cairn never outlives a script.
pub fn start(window: AnyWindowHandle, cx: &mut App) {
    let (send, commands) = async_channel::unbounded();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            let _ = send.send_blocking(line);
        }
        let _ = send.send_blocking("quit".to_owned());
    });
    #[cfg(feature = "pictures")]
    draw_unseen(window, cx);
    cx.spawn(async move |cx| {
        while let Ok(line) = commands.recv().await {
            let run = window.update(cx, |_, window, cx| {
                run(&line, window, cx);
                window.refresh();
            });
            // The script waits for this, so that a command never races the one before.
            println!("drive: {}", if run.is_ok() { "ok" } else { "no window" });
        }
    })
    .detach();
}

/// Draws the frames that a covered window is never asked for.
#[cfg(feature = "pictures")]
fn draw_unseen(window: AnyWindowHandle, cx: &mut App) {
    const FRAME: std::time::Duration = std::time::Duration::from_millis(16);
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(FRAME).await;
            let drawn = window.update(cx, |_, window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
            if drawn.is_err() {
                break;
            }
        }
    })
    .detach();
}

fn run(line: &str, window: &mut Window, cx: &mut App) {
    let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
    let numbers: Vec<f32> = rest.split(' ').filter_map(|n| n.parse().ok()).collect();
    let at = |i: usize| -> Point<Pixels> {
        let number = |i: usize| px(numbers.get(i).copied().unwrap_or_default());
        point(number(i), number(i + 1))
    };
    match command {
        "click" => {
            let count = numbers.get(2).map_or(1, |n| *n as usize);
            for click_count in 1..=count {
                click(MouseButton::Left, at(0), at(0), click_count, window, cx);
            }
        }
        "ctrl" => {
            move_to(at(0), None, window, cx);
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: at(0),
                    modifiers: gpui::Modifiers::secondary_key(cx),
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            );
        }
        "right" => click(MouseButton::Right, at(0), at(0), 1, window, cx),
        "drag" => click(MouseButton::Left, at(0), at(2), 1, window, cx),
        "move" => move_to(at(0), None, window, cx),
        "scroll" => {
            move_to(at(0), None, window, cx);
            let lines = numbers.get(2).copied().unwrap_or_default();
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: at(0),
                    delta: ScrollDelta::Lines(point(0., -lines)),
                    ..Default::default()
                }),
                cx,
            );
        }
        // It wants a `&'static str`, and a script presses few keys.
        "key" => match Keystroke::parse(Box::leak(rest.to_owned().into_boxed_str())) {
            Ok(keystroke) => {
                window.dispatch_keystroke(keystroke.clone(), cx);
                // A focused button is pressed when its key is let go.
                window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
            }
            Err(e) => eprintln!("drive: {e}"),
        },
        "type" => {
            for character in rest.chars() {
                let keystroke = Keystroke {
                    key: character.to_lowercase().to_string(),
                    key_char: Some(character.to_string()),
                    ..Default::default()
                };
                window.dispatch_keystroke(keystroke, cx);
            }
        }
        "flick" => {
            let distance = numbers.get(2).copied().unwrap_or_default();
            let frames = numbers.get(3).copied().unwrap_or_default() as usize;
            move_to(at(0), None, window, cx);
            crate::frame_overlay::start_measuring();
            flick(at(0), distance, frames, window);
        }
        "size" => window.resize(size(at(0).x, at(0).y)),
        #[cfg(feature = "pictures")]
        "picture" => {
            window.draw(cx).clear(cx);
            let written = window
                .render_to_image()
                .and_then(|picture| Ok(picture.save(rest)?));
            if let Err(e) = written {
                eprintln!("drive: no picture: {e}");
            }
        }
        "quit" => crate::exit(cx),
        _ => eprintln!("drive: unknown command {command}"),
    }
}

/// Scrolls by `distance` pixels in each of the next `frames` frames.
fn flick(at: Point<Pixels>, distance: f32, frames: usize, window: &mut Window) {
    window.on_next_frame(move |window, cx| {
        if frames == 0 {
            let mut costs = crate::frame_overlay::measured();
            costs.sort();
            let ms = |part: f64| {
                let at = (costs.len() as f64 * part) as usize;
                let cost = costs.get(at.min(costs.len().saturating_sub(1)));
                cost.map_or(0., |cost| cost.as_secs_f64() * 1000.)
            };
            println!(
                "flick: {} frames, median {:.2} ms, 99% {:.2} ms, worst {:.2} ms",
                costs.len(),
                ms(0.5),
                ms(0.99),
                ms(1.)
            );
            return;
        }
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: at,
                delta: ScrollDelta::Pixels(point(px(0.), px(-distance))),
                ..Default::default()
            }),
            cx,
        );
        flick(at, distance, frames - 1, window);
    });
}

/// Presses `button` at `from` and lets go at `to`.
fn click(
    button: MouseButton,
    from: Point<Pixels>,
    to: Point<Pixels>,
    click_count: usize,
    window: &mut Window,
    cx: &mut App,
) {
    move_to(from, None, window, cx);
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            button,
            position: from,
            click_count,
            ..Default::default()
        }),
        cx,
    );
    if from != to {
        for step in 1..=4 {
            let part = step as f32 / 4.;
            let between = point(
                from.x + (to.x - from.x) * part,
                from.y + (to.y - from.y) * part,
            );
            move_to(between, Some(button), window, cx);
        }
    }
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            button,
            position: to,
            click_count,
            ..Default::default()
        }),
        cx,
    );
}

fn move_to(to: Point<Pixels>, held: Option<MouseButton>, window: &mut Window, cx: &mut App) {
    window.dispatch_event(
        PlatformInput::MouseMove(MouseMoveEvent {
            position: to,
            pressed_button: held,
            ..Default::default()
        }),
        cx,
    );
}
