# Interactive latency

`run.sh` drives two real fullscreen clients against one ready, private app-server.
Each client resumes an unloaded synthetic thread in a 120 × 38 tmux pane.
The fixture has three tool calls per turn, Code Mode ownership facts and output,
user prompts and wrapped assistant prose. The default is paginated storage with scoped tool
ownership. The real migration
command materializes both synthetic histories before the server starts; it is
fixture creation, not attach time. `PROBE_STORAGE=full` leaves the historical
full-replay format in place. `PROBE_OWNERSHIP=unscoped` exercises the older flat
Code Mode attribution independently of storage format. No model is called.
Bubblewrap gives
the run its own PID/network namespaces, home, tmux server and `/run/user/$UID`;
it mounts only the executable, harness, system libraries and basic OS files.
It does not load a production account, terminal or daemon.

The clock starts before creating the pane or sending the key and stops when
`capture-pane` shows the expected transcript and composer. The warm sequence
focuses, folds and reopens the latest response, switches to raw, pages backward,
loads and verifies the first turn via Ctrl+Home on paginated storage, returns to
latest, then types and clears an unsent draft. It rejects the wrong
frame even if the process exits successfully. Samples include tmux IPC and the
1 ms polling interval. They are not hardware-display latency. Cold means fresh
client and unloaded thread, **not cold filesystem cache**. The second client
uses the same server after the first disconnects. The synthetic home is memory-backed; this is not a disk benchmark.
Worker CPU and peak RSS cover
the whole interaction; server resource counters are cumulative. Recorder stages
are inclusive, not additive. Results do not measure headless `codex exec`.

Build each source revision with the repository's symbolized profile:

```sh
cd codex-rs
../.cargo/launch cargo build --locked --profile profiling -p codex-cli --bin codex
```

Set `partition` to the measurement queue. From the repository root, with absolute paths to the two binaries:

```sh
results=$(mktemp -d)
srun -p "$partition" -n2 -c2 --threads-per-core=1 --ntasks-per-core=1 \
  --cpu-bind=threads --mem=6000M -t 00:07:00 \
  scripts/interactive_latency/compare.sh "$baseline" "$candidate" "$results"
```

Each rank exchanges binaries each round; compare matching size, round and
thread label. Run `PROBE_STORAGE=full` and `PROBE_STORAGE=full PROBE_OWNERSHIP=unscoped`
with fresh result directories for the historical comparisons. For a single trace,
sample separately from scoring; filter to key delivery through the verified frame
so fixture creation and migration do not pollute the stacks:

```sh
PROBE_TURNS=640 srun -p "$partition" -n1 -c2 --threads-per-core=1 \
  --ntasks-per-core=1 --cpu-bind=threads --mem=3000M -t 00:03:00 \
  perf record -m 64 -k mono -e cycles:u -F 127 --call-graph dwarf,16384 --no-buildid-cache \
  -o "$results/trace.perf" -- scripts/interactive_latency/run.sh "$candidate" >"$results/phases.json"
phase=$(jq -r '.Alpha.phase_ns.earliest_ms | map(. / 1e9 | tostring) | join(",")' "$results/phases.json")
perf report -i "$results/trace.perf" --time "$phase" --stdio --no-children
```
