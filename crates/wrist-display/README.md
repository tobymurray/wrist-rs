# wrist-display

`glass` is the watch face, kept apart from the hardware so it can be checked on the host. The panel
is square behind a round window, so a layout that fits the buffer can still run under the
rim. `l10n` holds its words per locale, compiled from [`l10n/`](../../l10n); `panel` and
`vcom` hold the memory LCD's pixel bus, its timing and its `VCOM` rate.

| Check | Where | What it proves |
|---|---|---|
| [`tests/every_value.rs`](tests/every_value.rs) | `cargo test -p wrist-display` | every value of every line, in every built-in locale and both typefaces, fits the glass under its ink and touches no other line |
| [`tests/drawable.rs`](tests/drawable.rs) | the same | every string a built-in locale can put on a line is in that line's face |
| [`tests/on_the_glass.rs`](tests/on_the_glass.rs) | the same | the pages at their extremes: nothing under the ring, nothing lost to the disc's clip |
| [`tests/columns.rs`](tests/columns.rs) | the same | rewriting only `Glass::changed_columns` gives the frame a full rewrite does |
| [`tests/repaint.rs`](tests/repaint.rs) | the same | repainting the changed columns in strips, from any frame, every minute of a day, every charge, between every page and through every stress screen, leaves the frame a full render draws |
| [`tests/widgets.rs`](tests/widgets.rs) | the same | every kind of record at every size, current, old, missing and sought, in every scheme, on both grounds and sides: on the shared edge or the strip's axis, clear of the strip and the round edge, in the ink picked for what is under it, never part of a number, and repainted as a whole render draws it |
| [`tests/drawn/`](tests/drawn) | the same | that each widget and list is, to the pixel, what was last looked at |
| [`tests/figures.rs`](tests/figures.rs) | the same | a line centred on the panel that changes keeps every character that did not where it was |
| `--features preview` on those tests | on request | PNGs of each case under `target/tmp/wrist-display/`, one folder per typeface |
| [`examples/widgets.rs`](examples/widgets.rs) | `cargo run -p wrist-display --example widgets -- target/widgets` | every widget as a raw frame, which `tools/wrist-frame.py --raw` makes a PNG |
| [`examples/mockups.rs`](examples/mockups.rs) | `cargo run -p wrist-display --features preview --example mockups -- target/mockups` | PNGs of the face and the Bluetooth and sensor pages in each of the phone's states, and a labelled `sheet.png` of them all |

The text is [IncisedText](https://crates.io/crates/incised-text)'s. In `glass`, `pages::FACES` picks
the typeface, Poppins or Atkinson Hyperlegible Next, and `pages::Faces` the face of each
kind of line. `text` places lines on the disc, each character in its `Tint`: the line's ink, grey,
Bluetooth's blue or amber. `symbols` draws the glyph row's symbols, and `peers` decides them from
Bluetooth's status, once for the face and the pages that explain them (`phone_link`: the phone's
rune, its fill, colour, and whether it is news enough for the face). `pages` composes the face from a `Status` and
the system and about pages from theirs, `scene` lays a glass out once so a frame repaints only
the columns that changed, `stress` composes the screens the console's `page stress` puts in
place of a page to work the drawing hard, and `dump` codes a frame for the console's `page
dump`. Which page is up is [`wrist_logic::pages`](../wrist-logic/src/pages.rs)'.

Pages laid out on a `Sheet` are drawn from `scheme`, the colours by what they are for; `sheet`, the layout they
share: the strip beside Select and Back, one edge for text, the sizes of type; `icons`;
`lists`, the lists of pages and of sports; and `widgets`, which draw a [`record`](../wrist-logic/src/record.rs) as a mark on a strip, a line of a
list, a card that is a glance, or a page. `faces` holds their large figures, generated from
[`faces.json`](faces.json) by IncisedText's `Tools/atlas.py`.

A line that does not fit the glass loses characters from its end until it does, and its
bit in `Short` is set. To add a line, give it a face and a baseline in `pages` and add its extremes to
the tests' cases.
