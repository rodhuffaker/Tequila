# Oracle

Infrastructure for running probes against reference Windows VMs and
recording results (version/build, architecture, probe hash, inputs,
environment, result, timestamp) for differential comparison.

## What is here now

`tequila/observe_*.txt` are what Tequila currently prints for each
observation probe in `lab/probes` (regenerate with
`tools/record-tequila-probes.sh`). There is no Windows column yet. When a
Windows VM exists, run the same probes there, record the output next to
these with the Windows version, build, probe hash and date, and diff: every
differing line is a behavioral difference, and every line only Windows
answered upgrades an INFERRED entry in docs/BEHAVIOR_LEDGER.md.
