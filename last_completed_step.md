# Last completed step: RichEdit font faces (fonttbl)

`CharFmt` gained an interned font index (`face: Option<u16>`) into a per-control
font table (`ControlState::fonts`), keeping `CharFmt` `Copy`. `EM_SETCHARFORMAT`
with `CFM_FACE` reads `CHARFORMATW::szFaceName` (UTF-16 at offset 26, up to 32
units), interns the name (deduplicated, never shrinks) and records its index on
the run. `EM_GETCHARFORMAT` reports `CFM_FACE` when the range shares one face
and writes the name back into `szFaceName` within the caller's `cbSize`.
`EM_STREAMOUT`/`SF_RTF` emits a `{\fonttbl{\fN\fnil name;}...}` ahead of the
color table and a `\fN` wherever a run's face changes.

A new freestanding guest `entry_richedit_font` types `Hi`, sets the whole
control to `Courier New`, confirms `EM_GETCHARFORMAT` returns `CFM_FACE` with
`szFaceName` `Courier New`, and that the RTF carries a `\fonttbl`, the face name
and `\f0`. It ran red before implementation and passes now.

`cargo fmt --all --check` and `cargo test --workspace` (474 passed, 1 ignored)
are green. Only the face name is modeled — not pitch/charset (`\fnil` for every
font), faces are not matched against installed fonts, and nothing was compared
against a real RichEdit. See docs/BEHAVIOR_LEDGER.md.
