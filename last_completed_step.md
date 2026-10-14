# Last completed step: RichEdit RTF retention across an unedited round trip

The RichEdit control modelled text as plain characters, so loading an RTF
document with `EM_STREAMIN`/`SF_RTF` and saving it again destroyed all
formatting — `EM_STREAMOUT` reserialized a minimal `{\rtf1\ansi ...}` document
from plain text. The control now retains the exact bytes of a freshly
streamed-in RTF document (`ControlState::retained_rtf`) and streams them back
verbatim on an unmodified `SF_RTF` save, so an open/save round trip with no
edits preserves formatting. Any edit (`edit_replace` via typing, `EM_REPLACESEL`
or deletion) and `WM_SETTEXT` drop the retained document; output then falls back
to reserialized minimal RTF. Non-RTF stream-in and streams ending in error
retain nothing.

A new freestanding guest `entry_richedit_roundtrip` streams in a bold document
(with a `fonttbl`), confirms the unedited `EM_STREAMOUT` is byte-identical and
still carries `\b`/`fonttbl`, then edits the text and confirms the next save
reserialized minimal RTF without them. It ran red before implementation (failed
the byte-identity check) and passes now.

`cargo fmt --all --check` and `cargo test --workspace` (472 passed, 1 ignored)
are green. This is faithful byte retention for the unmodified case, not a
character-formatting model — edits still collapse the whole document to plain
RTF, and it was not compared against real WordPad's own reserialized output.
See docs/BEHAVIOR_LEDGER.md.
