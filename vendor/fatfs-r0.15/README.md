# FatFs R0.15, for host tests only

ChaN's FatFs, release R0.15, from the author's own archive
<http://elm-chan.org/fsw/ff/arc/ff15.zip> (SHA-256
`e0d76654d877e6c74be5ea3c395808794d495169514e98cbf6046168b8f4f070`). It is under ChaN's
one-clause BSD-style licence, [LICENSE.txt](LICENSE.txt), which each source file keeps in its
header.

It is the code the stock firmware mounts and formats its eMMC volumes with, so
[`crates/exfat-append/fatfs-oracle`](../../crates/exfat-append/fatfs-oracle) builds it on the host
as a test oracle for `exfat-append`: it formats images as stock does and writes files into them
as a PC would. Nothing here is linked into any image or published crate.

`ff.c`, `ff.h`, `diskio.h`, `00readme.txt` and `00history.txt` are as released, but for their
line endings, which the repository keeps as LF where the release has CRLF. `ffunicode.c`
keeps only what a CP437 build compiles: the tables of the other code pages, each inside its own
`#if FF_CODE_PAGE == ...` block, are cut out (they are 1.9 MB), and an `#error` stops a build
for any other code page. Preprocessed with `FF_USE_LFN 2` and `FF_CODE_PAGE 437`, the cut file
and the released one give the same output. `ffconf.h` is the oracle's own.
