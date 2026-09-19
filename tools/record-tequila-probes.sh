#!/usr/bin/env bash
# Runs each observation probe under Tequila and records what it printed in
# lab/oracle/tequila/<probe>.txt. These are Tequila's *current answers*, the
# baseline a Windows run of the same probe is diffed against; regenerate them
# (and read the diff) whenever a behavior deliberately changes.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
"$root/tools/build-lab-probes.sh" >/dev/null
cargo build -q -p tequila-cli --manifest-path "$root/Cargo.toml"
mkdir -p "$root/lab/oracle/tequila"

for exe in "$root"/lab/probes/bin/observe_*.exe; do
    name="$(basename "$exe" .exe)"
    "$root/target/debug/tequila" run "$exe" > "$root/lab/oracle/tequila/$name.txt"
    echo "recorded lab/oracle/tequila/$name.txt ($(wc -l < "$root/lab/oracle/tequila/$name.txt") lines)"
done
