//! Lets a script use the real window, in debug builds: `CAIRN_DRIVE=1` reads one command a line
//! from stdin and gives the window the same events the platform would. `scripts/drive.py` sends
//! them and takes the pictures. Positions are in logical pixels from the window's top left,
//! below its title bar.
//!
//! `click X Y [COUNT]`, `right X Y`, `move X Y`, `drag X1 Y1 X2 Y2`, `scroll X Y LINES`,
//! `key KEYSTROKE`, `type TEXT`, `size W H`, `quit`.

use gpui::{
    AnyWindowHandle, App, Keystroke, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, PlatformInput, Point, ScrollDelta, ScrollEvent, Window, point, px, size,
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
                window.dispatch_keystroke(keystroke, cx);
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
        "size" => window.resize(size(at(0).x, at(0).y)),
        "quit" => crate::exit(cx),
        _ => eprintln!("drive: unknown command {command}"),
    }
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
