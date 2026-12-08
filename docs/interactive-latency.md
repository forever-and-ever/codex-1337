# Interactive latency: long chats

**The win is in admitting history, not in every keystroke.** On a synthetic
640-turn chat with paginated storage, Ctrl+Home to the first rendered turn fell
from **1,628 to 1,126 ms** (31%). Cold resume changed from 670 to 662 ms, too
little to establish an improvement. On older storage that replays all history
on attach, the same work instead comes due at startup.

Median milliseconds, baseline → optimized. Each entry covers four paired Slurm
rounds, exchanging binary placement, and two separately verified thread
resumes per round. Both clients share one private server within a run; the
eight observations are not eight independent machines.

| Storage / ownership | Turns | Cold attach to correct frame | Ctrl+Home to first turn | Client CPU, whole exercise |
| --- | ---: | ---: | ---: | ---: |
| Paginated / scoped (current) | 16 | 572 → 585 | 61 → 59 | 105 → 120 |
| | 160 | 602 → 589 | 312 → 293 | 235 → 220 |
| | 640 | 670 → 662 | 1,628 → 1,126 | 1,290 → 830 |
| Full replay / scoped | 160 | 757 → 742 | — | 195 → 160 |
| | 640 | 1,592 → 1,085 | — | 860 → 360 |
| Full replay / unscoped | 160 | 737 → 655 | — | 195 → 150 |
| | 640 | 2,136 → 1,371 | — | 1,350 → 660 |

All eight matched 640-turn traversals favored the change (median paired
difference −492 ms), as did all eight full-history attaches in each ownership
format (−482 and −740 ms). Short and intermediate timings varied. The 16-turn
full-history controls gave 578 → 560 ms scoped and 573 → 585 ms unscoped.

**Warm behavior.** On the current 640-turn thread, focusing and folding the
latest response took 5 → 4 and 15 → 15 ms; raw view 28 → 33 ms, PageUp 16 → 12
ms, return to latest after traversal 76 → 72 ms, draft character 4 → 4 ms.
Small rises as well as falls occurred; these samples do not establish a
general warm-input win. The oracle checks actual terminal content, including
the raw tool result, rather than treating the first flush as the correct
frame. In a separate instrumented full-history run the recorder reported a
4.5 ms reaction for a return-to-latest whose correct visible result took
100 ms; those endpoints answer different questions.

**Cause.** Before the changes, the TUI compared complete disclosure lists to
identify one already-owned Code Mode block, repeatedly formatting its thread
and execution IDs. The profiler captured `App::set_code_mode_cell`,
`CodeModeCell::activity_ids`, `identity` and `alloc::fmt`; the comparison now
uses borrowed identities, keeping the original disclosure keys intact.
Live-work rendering also traversed the operation ledger for executions that
had finished and already reaped their children. Skipping those scans alone
saved 120 ms median paired client CPU on the 640-turn full/scoped control.

Older, unscoped blocks must still reconcile children and waits across
out-of-order events and independently loaded pages. Test overlap on borrowed
IDs instead of constructing every earlier block's deduplicated list. A page
with no legacy block cannot need legacy reconciliation. This matters even on
current storage: in samples restricted to the two 640-turn Ctrl+Home intervals,
`split_code_mode_members → split_members` appeared on stacks representing
about 663 million sampled client cycles before and on none after. Sampling is
diagnostic; the unprofiled, frame-checked pairs above adjudicate the gains.

**Limits.** On the current long case, client peak RSS was 154 → 153 MiB and
server peak RSS 214 → 213 MiB; server CPU was 580 → 585 ms across the exercise
(median of cumulative snapshots). No extra persistent index or cache was
added. Startup in detached tmux included a verified 249 ms terminal-capability
timeout; shortening it would weaken support for late replies. Directly
fetching the oldest page without traversing intervening pages would require a
representation for discontiguous history that preserves navigation and selection.
Neither change is justified by this result. These are loopback, memory-backed, plain-text/tool-output fixtures,
not measurements of a remote daemon, cold SSD, a real account, or headless
`codex exec`.

[Harness and reproduction](../scripts/interactive_latency/README.md).
Baseline `300a8e9922`, ELF `5b68676c5d831be482098134db02aac361c15dcb`; optimized Rust `bc43bef678`,
ELF `a7efeaa10e6a20eac0f3a755e54771a699ecec70`. Both used the repository
`profiling` profile, Rust 1.99.1, Linux x86-64, Slurm benchmark, two physical
cores per arm, and tmux 3.8 at 120 × 38. Fixture construction, migration,
server readiness and profile capture are outside the scored attach interval.

Verification: `just test -p codex-tui --lib` passed 6,060 tests (7 skipped);
`scripts/check_fork_lints.py`, Ruff and `ty check` passed. Every scored run
passed its transcript and composer assertions.
