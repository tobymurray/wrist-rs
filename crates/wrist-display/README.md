# wrist-display

`glass` draws the watch's pages, kept apart from the hardware so it can be checked on the host. The panel
is square behind a round window, so a layout that fits the buffer can still run under the
rim. `l10n` holds its words per locale, compiled from [`l10n/`](../../l10n); `panel` and
`vcom` hold the memory LCD's pixel bus, its timing and its `VCOM` rate.

| Check | Where | What it proves |
|---|---|---|
| [`tests/faces.rs`](tests/faces.rs) | `cargo test -p wrist-display` | every face and a ringing alarm for every time, date, charge and thing there is to say, large text too: every line whole, on its edge, clear of the others, the strip, the round edge, the hands and the sun |
| [`tests/art.rs`](tests/art.rs) | the same | a route, the sky and the dial: the same in parts as whole, the hands and the sun where the time puts them, and what a minute redraws |
| [`tests/pages.rs`](tests/pages.rs) | the same | the same of the alarms, Bluetooth, the sensors, the picker, the system and about pages and a restart, in every state, and that each says what it should |
| [`tests/lists.rs`](tests/lists.rs) | the same | the same of the lists and the editor of a setting |
| [`tests/widgets.rs`](tests/widgets.rs) | the same | the same of every kind of record at every size, current, old, missing and sought, and never part of a number |
| [`tests/drawn/`](tests/drawn) | the same | that the pages, lists, widgets and a workout's screens are, to the pixel, what was last looked at |
| [`tests/workout.rs`](tests/workout.rs) | the same | the same of every screen of every sport, that what changes is large enough to read on the move, and that a route's picture touches nothing |
| [`tests/drawable.rs`](tests/drawable.rs) | the same | every string a built-in locale can put on a line is in that line's face |
| [`tests/columns.rs`](tests/columns.rs) | the same | rewriting only `Glass::changed_columns` gives the frame a full rewrite does |
| [`tests/repaint.rs`](tests/repaint.rs) | the same | repainting the changed columns in strips, every minute of a day and of a dial, every charge and through every stress screen, leaves the frame a full render draws |
| [`examples/`](examples) | `cargo run -p wrist-display --example pages -- target/pages` | raw frames of the `pages`, the `faces`, the `lists`, the `workouts` or the `widgets`, which `tools/wrist-frame.py --raw` makes PNGs |

The text is [IncisedText](https://crates.io/crates/incised-text)'s, in Atkinson Hyperlegible Next;
`faces` holds the large figures and words, generated from [`faces.json`](faces.json) by its
`Tools/atlas.py`. `art` draws what comes from numbers: a route, the sky and a dial. `text` places
lines on the disc. Every page is laid out with `sheet`: the sizes of type, and, but on a face that
fills the glass, the strip beside Select and Back, with its `icons`, and one edge for text, in the
colours `scheme` gives by what they are for. `face`, `alarms`, `bluetooth`, `sensor`, `system` and
`workout` compose the pages of those names, `lists` every list and the editor of a setting, and
`widgets` draw a [`record`](../wrist-logic/src/record.rs) as a mark on a strip, a line of a list, a
card that is a glance, or a page. `pages` holds what the pages are given to show and the battery's
glance.
`scene` lays a glass out once so a frame repaints only the columns that changed, `stress` composes
the screens the console's `page stress` puts in place of a page to work the drawing hard, and `dump`
codes a frame for the console's `page dump`. Which page is up is
[`wrist_logic::pages`](../wrist-logic/src/pages.rs)'.

A line that does not fit the glass loses characters from its end until it does, and its
bit in `Short` is set. To add a line, give its page's tests its extremes.
