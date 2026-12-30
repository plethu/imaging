# Changes in this fork

A fork of [forest-rs/imaging](https://github.com/forest-rs/imaging) that keeps its names, layout and
checks. Each section is one theme, with its own commit and tests, written so that upstream could take
it. This file has commits of its own. A theme goes once an upstream release covers it and the checks
of its users pass without it.

Who uses this fork names it by `rev`, with all 40 digits, and takes every Imaging crate from it. Types
of one revision don't match those of another, or of crates.io.

## Glyphs that are bitmaps

`imaging_vello_gpu` uploads the glyphs that a font keeps as bitmaps, such as the emoji of Noto Color
Emoji and Apple Color Emoji, and draws them as images. Vello GPU panics on them otherwise. A sink
without a renderer reports `UnsupportedImageBrush`, as for any image. Draws of the same font glyph and
strike share a decode and upload. The renderer keeps these textures within its image cache budget,
and encoded scenes keep the textures they use even after eviction.

Neither Vello backend refuses a scene for a glyph that the font has nothing to draw for, such as a
joiner in an emoji font, or for a damaged bitmap: it is left blank. A glyph that the font doesn't have
is still an error, and so is a PNG for `imaging_vello_cpu` without `std`, which can't read one.

## Font data and indices

Both Vello backends check that a glyph run's font can be read at the given index before passing it to
Glifo. Unreadable font data and out-of-range indices return `Error::InvalidFont`.
