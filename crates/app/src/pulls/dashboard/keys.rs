//! What the keyboard does on the dashboard.

use gpui::{App, Context, Div, InteractiveElement as _, KeyBinding, Stateful, actions};
use gpui_component::menu::ShowContextMenu;

use super::Dashboard;

actions!(
    dashboard,
    [
        /// Opens the review, or the rest of a group.
        Activate,
        OpenOnSite,
        CopyLink,
        Menu,
        Next,
        Previous,
        First,
        Last,
        PageDown,
        PageUp,
        /// The next repository to narrow the list to.
        NextRepository,
        PreviousRepository,
        Filter,
        ReadAgain,
    ]
);

pub(super) const CONTEXT: &str = "Dashboard";

pub fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    let copy = if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    };
    cx.bind_keys([
        KeyBinding::new("enter", Activate, context),
        KeyBinding::new("o", OpenOnSite, context),
        KeyBinding::new(copy, CopyLink, context),
        KeyBinding::new("m", Menu, context),
        KeyBinding::new("down", Next, context),
        KeyBinding::new("j", Next, context),
        KeyBinding::new("up", Previous, context),
        KeyBinding::new("k", Previous, context),
        KeyBinding::new("home", First, context),
        KeyBinding::new("end", Last, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("right", NextRepository, context),
        KeyBinding::new("left", PreviousRepository, context),
        KeyBinding::new("/", Filter, context),
        KeyBinding::new("r", ReadAgain, context),
    ]);
}

impl Dashboard {
    /// Makes `list` the element these keys work in. The filter isn't in it, so there letters are
    /// letters.
    pub(super) fn on_keys(&self, list: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        list.key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Activate, window, cx| this.activate(window, cx)))
            .on_action(cx.listener(|this, _: &OpenOnSite, _, cx| {
                if let Some(pull) = this.current() {
                    cx.open_url(&pull.id.repository.web_pull(pull.id.number));
                }
            }))
            .on_action(cx.listener(|this, _: &CopyLink, _, cx| {
                if let Some(pull) = this.current() {
                    super::copy(pull.id.repository.web_pull(pull.id.number), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Menu, window, cx| this.menu_at_cursor(window, cx)))
            .on_action(cx.listener(|this, _: &ShowContextMenu, window, cx| {
                this.menu_at_cursor(window, cx);
            }))
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &First, _, cx| this.step(isize::MIN, cx)))
            .on_action(cx.listener(|this, _: &Last, _, cx| this.step(isize::MAX, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.step(this.page(), cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.step(-this.page(), cx)))
            .on_action(cx.listener(|this, _: &NextRepository, _, cx| {
                this.step_repository(true, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousRepository, _, cx| {
                this.step_repository(false, cx);
            }))
            .on_action(cx.listener(|this, _: &Filter, window, cx| this.focus_filter(window, cx)))
            .on_action(cx.listener(|this, _: &ReadAgain, _, cx| this.read_again(cx)))
    }
}
