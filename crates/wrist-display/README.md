# wrist-display

`glass` is the watch face, kept apart from the hardware so it can be checked on the host. The panel
is square behind a round window, so a layout that fits the buffer can still run under the
rim. `l10n` holds its words per locale, compiled from [`l10n/`](../../l10n); `panel` and
`vcom` hold the memory LCD's pixel bus, its timing and its `VCOM` rate.

| Check | Where | What it proves |
|---|---|---|
| [`tests/faces.rs`](tests/faces.rs) | `cargo test -p wrist-display` | the face and a ringing alarm for every time, date, charge and thing there is to say: every line whole, on its edge, clear of the others, the strip and the round edge |
| [`tests/pages.rs`](tests/pages.rs) | the same | the same of the alarms, Bluetooth, the sensors, the picker, the system and about pages and a restart, in every state, and that each says what it should |
| [`tests/lists.rs`](tests/lists.rs) | the same | the same of the lists and the editor of a setting |
| [`tests/widgets.rs`](tests/widgets.rs) | the same | the same of every kind of record at every size, current, old, missing and sought, and never part of a number |
| [`tests/drawn/`](tests/drawn) | the same | that the pages, lists and widgets are, to the pixel, what was last looked at |
| [`tests/workout.rs`](tests/workout.rs), [`tests/on_the_glass.rs`](tests/on_the_glass.rs) | the same | the workout page at its extremes: nothing under its ring, nothing lost to the disc's clip |
| [`tests/drawable.rs`](tests/drawable.rs) | the same | every string a built-in locale can put on a line is in that line's face |
| [`tests/columns.rs`](tests/columns.rs) | the same | rewriting only `Glass::changed_columns` gives the frame a full rewrite does |
| [`tests/repaint.rs`](tests/repaint.rs) | the same | repainting the changed columns in strips, every minute of a day, every charge and through every stress screen, leaves the frame a full render draws |
| [`examples/`](examples) | `cargo run -p wrist-display --example pages -- target/pages` | raw frames of the `pages`, the `lists` or the `widgets`, which `tools/wrist-frame.py --raw` makes PNGs |

The text is [IncisedText](https://crates.io/crates/incised-text)'s, in Atkinson Hyperlegible Next;
`faces` holds the large figures, generated from [`faces.json`](faces.json) by its
`Tools/atlas.py`. `text` places lines on the disc. Every page but the workout's is laid out with
`sheet`: the strip beside Select and Back, one edge for text and the sizes of type, in the colours
`scheme` gives by what they are for, with `icons` on the strip. `face`, `alarms`, `bluetooth`,
`sensor` and `system` compose the pages of those names, `lists` every list and the editor of a
setting, and `widgets` draw a [`record`](../wrist-logic/src/record.rs) as a mark on a strip, a line
of a list, a card that is a glance, or a page. `pages` holds what the pages are given to show, the
battery's glance, and the workout page, inside a ring and in Poppins, with the strap and the
receiver as `symbols`.
`scene` lays a glass out once so a frame repaints only the columns that changed, `stress` composes
the screens the console's `page stress` puts in place of a page to work the drawing hard, and `dump`
codes a frame for the console's `page dump`. Which page is up is
[`wrist_logic::pages`](../wrist-logic/src/pages.rs)'.

A line that does not fit the glass loses characters from its end until it does, and its
bit in `Short` is set. To add a line, give its page's tests its extremes.
