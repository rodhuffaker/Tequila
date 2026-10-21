# Next step: RootsMagic 12 now opens a real database and renders the
# family tree view; EnterCriticalSection/LeaveCriticalSection emulation
# is the clear next performance lever

The welcome-screen text-rendering goal `next_step.md` used to track here
is done and superseded — see `last_completed_step.md` for how (commit
`b165f37`, before this session, really implements
`IDWriteFactory::CreateGlyphRunAnalysis`/`GetAlphaTextureBounds`/
`CreateAlphaTexture`) and for everything found and fixed this session.
**RootsMagic 12 now opens a real `.rmtree` database (the user's own
`huffaker.rmtree`) and renders its actual family-tree editor** — sidebar
nav, pedigree chart, person panel — confirmed by screenshot. That is a
much bigger qualification milestone than "one startup screen renders,"
and changes what "next" means here.

Two different directions are both legitimately "next"; this session ended
by asking the user which to pick rather than assuming.

## Direction A: keep chasing database-open speed

The user's complaint ("the database loads really slow, that's not
normal") is confirmed real, not imagined: opening this *tiny* test
database (1 person, 0 events, 240 reference places — see
`last_completed_step.md` for how to reproduce it) took somewhere between
~20 and ~150 seconds, not the sub-second a real Windows machine would
need. This session fixed two layers of that (FMX style-loading text
churn, then `process_vm_readv`/`writev` syscall overhead on guest memory
access — both committed, see `last_completed_step.md`) and surfaced a
third, not yet touched:

**`EnterCriticalSection`/`LeaveCriticalSection` emulation
(`crates/tequila-runtime/src/behaviors/critsec.rs`) is now the dominant
cost.** After the memory-access fast path landed, an `strace -c` on the
same RootsMagic database-open probe showed `futex` at 76% of total
syscall time (109,484 calls) — up from negligible before either fix.
Likely mechanism, not yet confirmed: `critsec.rs`'s `get_or_create`
(and `get_or_create_srw`) look up the `KernelMutex` for a
`CRITICAL_SECTION` address through `s.critical_sections.lock()` (a plain
`std::sync::Mutex<HashMap<...>>`) on *every single*
`Enter`/`TryEnter`/`Leave` call, before even touching the `KernelMutex`
itself — and FireMonkey's own memory allocator appears to wrap very
frequent operations in critical sections, so this happens constantly.
Before assuming this mutex is the bottleneck the same way `VirtualSpace`'s
was (see `last_completed_step.md`'s account of the `Mutex`-vs-`RwLock`
lesson there — read it before touching locking here), confirm with
`strace -f -c` and a focused trace (`--trace --trace-file`, filter
`CRITSEC.ENTER`/`CRITSEC.LEAVE`/`CRITSEC.TRY_ENTER`) against the repro
command below, and check whether the cost is the lookup `Mutex`, the
`KernelMutex`/dispatcher wait itself, or something else entirely (a wait
that should be uncontended going through a real blocking path, say).

Reproduction (reuses the guest profile this session built — see
"Reproducing the RootsMagic repro state" in `last_completed_step.md` if
`/tmp/tequila-rootsmagic/app/` needs rebuilding):

```
cargo build -p tequila-cli --release
./target/release/tequila run --display headless --timeout-ms 20000 \
  --click 150,108 --click 240,155 \
  /tmp/tequila-rootsmagic/app/RootsMagic.exe
# or, for the syscall breakdown:
strace -f -c -o /tmp/strace.txt ./target/release/tequila run \
  --display headless --timeout-ms 12000 \
  --click 150,108 --click 240,155 \
  /tmp/tequila-rootsmagic/app/RootsMagic.exe
```

## Direction B: qualify further into the app instead of optimizing

The family tree view is real and interactive-looking (a pedigree chart
with "+" add-parent buttons, a person index, Places/Sources/Media/Tasks/
Addresses/Search/Publish sidebar items) but nothing past "it opens and
renders" has been qualified — no click inside the tree view itself has
been tried yet. The `--click X,Y` CLI flag this session added (commit
`5340b2d`) is the tool for this: chain more `--click` points to drive
further into the UI (clicking a person box, the "+" add-parent button, a
sidebar item like Places or Sources) and see what renders, same headless/
no-live-desktop approach this session used throughout. `--dump-frame`
each step to confirm visually, not just by exit code — a `--timeout-ms`
return can still be a live, correctly-rendered idle window (most of this
session's probes ended that way) or an actually-stuck one; only the
dumped frame tells those apart.

---

Linux has an embedded GTK3 picker with all filters visible in one dialog,
case-insensitive `*`/`?` matching, active filter index return, and native save
overwrite confirmation. The Zenity fallback maps `*.*` to `*`, expands ASCII
case variants, broadens non-ASCII letters to `*`, and broadens long patterns.
The picker opened from native WordPad in Xephyr and showed its filter
selector; end-to-end filter switching and overwrite confirmation still need
qualification. Exact Windows wildcard and non-ASCII case parity are also
unverified. Windows-oracle RichEdit evidence is outstanding. Keep unsupported
RTF destinations/controls and
non-CP1252 code pages explicit; font-specific encodings and extended format
properties should follow exercised application needs. Default formatting now
has separate state, but SCF_WORD remains outside the model. RichEdit
EM_SETSEL/EM_GETSEL and EM_EXSETSEL/EM_EXGETSEL now convert between UTF-16
offsets and the scalar-based edit model; offsets inside a surrogate pair
clamp to its preceding boundary.

The common-dialog adapter now fills `lpstrFileTitle` with the selected leaf
name for A/W calls when the optional caller buffer is large enough. A too-small
title buffer is left untouched to avoid writing past guest memory; Windows
parity for that edge case is not yet qualified.

Common-dialog A strings now decode and encode Windows-1252, including the
0x80–0x9F punctuation range, for initial paths, titles, filters, selected
paths, and custom-filter writeback. Other active ANSI code pages remain
unsupported, and this mapping has not been checked against a Windows oracle.
