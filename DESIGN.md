# Design

How Cairn looks and moves. `PRODUCT.md` says what it is for, and its first principle rules here too: speed is the feature. Colours live in `crates/app/src/theme.rs` and motion in `crates/app/src/motion.rs`. This file says what they are for, and never repeats their values.

## The idea

A cairn is a stack of stones that marks the way. Each commit is a stone somebody placed on purpose. So Cairn is **slate and stone**: quiet, cool, exact, and a little heavy. Things have weight. They come to rest and stay there, and nothing bounces, glows or sparkles.

The user has it open all day beside a terminal. It should feel calm in the first minute and still feel good in the thousandth hour. Delight is in how precisely it answers, and in one moment that is Cairn's own.

## Colour

- **Slate** carries everything: one cool hue, in small steps from background to panel to raised. A step says what lies on what. A border is only for where two things of one step meet.
- **Stone blue**, the icon's, means *current*: HEAD, the selection, focus, the one main action. It is never decoration.
- **Mineral lanes**: the graph's lines share one lightness and strength, so that no branch shouts. A badge has its line's colour wherever the ref is shown, and is neutral where no line is known.
- **Green, red, ochre and copper** mean added, removed, changed and conflicted, and nothing else.
- Text on any surface has a contrast of at least 4.5 to 1, in both themes. Muted is the quietest text gets, unless it is disabled.

## Type

The system's font, and one monospace font for code, ids and git's own words. Hierarchy comes from weight and from muted text, seldom from size: the body size, one step smaller for support, one larger for a title. A title is semibold. Labels are in sentence case, never in capitals.

## Shape and space

- Small controls, rows and menus have a radius of 6 px, and panels that float (dialogs, the palette, notices) have 10 px. A row that is highlighted inside a list is inset from the panel's edges, so it reads as an object. The graph's and a diff's rows run from edge to edge, because the lines and the code do.
- Spacing goes in steps of 4 px. Things that belong together are close, and groups are clearly apart.
- Only what floats has a shadow: soft, offset and quiet.
- Rows keep their heights. Density is a feature.

## Motion

Motion tells what happened: this came from there, this is done, this is still going on. If taking it away loses nothing, take it away.

- **Nothing waits.** The first frame after an Intent shows its result, and the text can be read: what comes up never starts out invisible. Only a highlight, a position or a strength still settles. What the user reads (a file list, a diff, a commit's details) never fades in, because that would be a delay in disguise.
- **One curve and three durations**, from `motion.rs`: `QUICK` for an answer, `SETTLE` for a move, `PLACE` for the stone. A trace of colour on what has just come moves nothing, and may fade for longer (`TRACE`). What leaves does so at once, or faster than it came.
- **It belongs to an event.** It is timed from what happened, which a view keeps, so nothing plays again when a row scrolls back in or a tab is shown again.
- **It can be interrupted.** A new goal sets off from where things are. Holding an arrow key down never leaves a highlight behind: one that would lag jumps.
- **Nothing loops**, except to say that a Job is running, and that stops with the Job. An idle window draws no frames.
- **Scrolling is sacred.** While the user scrolls, nothing else starts to move, and a frame costs what it did before.
- **Less motion** is respected everywhere, from the OS or from Cairn's settings. Colour and text still say everything that motion did.

### The stone

The one authored moment. When the user commits, the new commit's stone comes to rest on the line: it drops the short way from the working tree row to its place, lands with one soft ring in its line's colour, and the rows below make room. It takes `PLACE`, and it never blocks a key or a click. It is for the user's own commit, seen from the top of the graph. A fetch that brings fifty commits doesn't throw fifty stones.

The mark, the four stones, appears where there is nothing else to show: on the welcome page, where they stack up once in a launch and within 700 ms, and small and still where a list is empty for a good reason.

### The cairn of a pull request

A pull request stands on four stones, from the lowest: it merges, its checks pass, its threads are resolved, it is approved. A stone in place is solid, one that is waited for is an outline, and one with something wrong is red and has slipped out of line, so that it tells without its colour. Only a whole cairn is stone blue, because it is the one to act on. It looks the same in a list and in a review, the words are never further than the pointer, and it isn't used for anything else.

Merging a pull request is the second time a stone lands: the user's own deed again, once, in `PLACE`.

## Words

Plain, short, and git's own terms where it has them. A button names what it does. An empty list says why it is empty, and what to do if there is something to do. A list of pull requests says whose turn it is and why, in words, rather than show a row of badges. No exclamation marks, no jokes about lost work.

## Never

Gradients on text, glass and blur, glowing edges, a coloured stripe down the side of a card, emoji for icons, spring bounce, confetti, a page that assembles itself, or a spinner where the answer comes within the Budget.
