# Codex decision semantics

This file defines correctness for the decisions below. It incorporates the
**Holds** clauses of [fork policy](docs/teleology.md) for the user-visible
promises they serve. The [proof index](proofs/README.md) records evidence
and assumptions, not a second definition of correctness. A path that skips
a decision still owes its result.

## Execution domains

An execution domain belongs to one invocation, never to a conversation.
The installed shared executor starts headless or does not start. Its
descendants, including commands released from an inner sandbox, cannot
use the login display's pathname or abstract X sockets, terminal devices
or unfiltered session bus. A credential connection may reach Secret
Service only. They can create displays and buses of their own. The
desktop TUI retains its own display. This assumes local Unix X, trusted
installation and same-user cooperation: it prevents accidental capture,
not deliberate subversion via shared files, network or other services.

Host execution requires both a direct interactive request and fresh
operator authentication outside that domain. It grants the login user's
authority to one private local session. No title, resume, permission
preset, saved work or message to the shared server grants that authority.
The private UI identifies itself throughout. Closing it ends the grant.

An approved external command is a separate operation. The operator sees
the exact request and approves once. Neither the credential nor a reusable
grant travels back to the caller.

## Permission choices

Permission precedence belongs to a thread, not a window or its place in
the server's cache. A fresh thread without a permission choice inherits.
An accepted launch choice or explicit settings edit selects, even if its
value equals the current default. An ordinary turn, a model change and a
reconnection are not choices.

Launch defaults apply only to an inheriting thread. Selection survives
checkpoints, unload and resume. An older checkpoint with unknown origin
keeps its saved policy. An in-chat edit can replace a selection. All of
these choices remain subject to the executing server's constraints. A
rejected edit publishes neither its values nor its origin. Attaching to
live work never silently changes its authority.

## Histories

A history is a sequence of requests, decisions, effects and observations.
A client can disappear between any two. A receipt is evidence of one
particular decision about one particular operation, not a reusable vote.
A turn, thread, connection, generation, executor and registration are
different identities. Equal text, equal display names or a reused wire ID
do not identify equal operations.

Two prefixes are interchangeable only if every permitted continuation has
the same possible observations: what can run, which human can answer, which
effect may have landed, what remains owed, and what the user or model sees.
For example a request lost before dispatch and one whose reply was lost
can leave identical screens. Only the first is safe to resend on that basis.

An ordinary interactive fork appends one contextual notice to the child's
inherited prefix, never to the source. Its optional reason is user text,
not a command or a new turn. The first request reading the notice exposes
its text and estimated cost like other injections. Reopening a fork never
adds another notice. Side chats, retries and delegated work have their own
boundaries.

A side chat forks the history its parent had at the split. An ordinary
fork of that chat inherits this prefix and the side conversation, never
later work in the parent. Side-only instructions govern the side chat,
not its independent descendants. Promotion neither sends a prompt nor
transfers pending work. A saved side chat belongs to its parent whether
or not the sidebar is displayed. Closing its view leaves the chat intact;
the independent fork does not belong to that family. Temporary parents
do not acquire durable side chats.

## Model input and the feed

For each dispatch to the conversation model, every readable contribution
has a transcript owner. A prompt, reply, tool exchange or agent message can
own its own content. Preamble owns the opening instructions and declarations
of a window. Everything else is an Injection. Neither a user role nor text
which resembles a known fragment proves that a person supplied it.

Show the actual text, including client additions made for a particular
provider, and the declarations the client supplies. Preserve block boundaries.
Replaying a covered prefix or retrying the same input needs no second copy.
Two occurrences in one input require two witnesses. A changed payload is new
even if an ID survives. Restoring a thread may reuse recorded evidence, never
the absence of a bill. A child must not borrow a parent's usage measurement.
On the first side-chat request show both the developer policy and the
inherited-history delimiter before the direct question.

Compaction can retain a prompt but omit its transcript event from the
resume suffix. Restoring that suffix must preserve the prompt's ownership.
An identical second occurrence still needs its own witness.

The expanded Preamble shows the provider's whole-request input count
only for the request that opened it. A missing report stays absent; no
later step can supply it. The local census is independent of this count.

Disclosure is evidence of request preparation, not proof of delivery or a
charge. It must survive a missing usage report, a new model, cancellation
and an absent frontend. Recording the evidence must not change the request.
Only the client's readable contribution is observable: retain media as
attachments, not terminal bytes; never print credentials, encrypted payloads
or provider-private state. A provider's own hidden instructions and internal
rendering are outside this contract. Connection setup and separate auxiliary
requests (including titles, reviews, memory and compaction) require an
explicit exemption. Text they add to the conversation is not exempt.

## Authority

- For a trusted Git checkout, the branch owns its ordinary project files.
  The local clone owns one optional `info/AGENTS.md` in its common Git
  directory. Read it once after the root instructions and before deeper
  ones, through the same executor, read policy and byte budget. Linked
  worktrees share this file, never a sibling checkout's versioned text.
  An unrelated clone, untrusted project or unverified worktree pointer
  cannot select it. It conveys no additional tool permissions.
- Selecting a shimmer never starts an audio monitor. Only a listening
  recipe painting an enabled, animated status caption can request samples.
  Stop on deselection or exit, and expire the request when painting stops.
  Random selection still requires observed playback for a listening recipe.
- A distributable Linux build must pass the proof and binary-input checks.
  Build locations are not part of its interface. Reject a package that
  embeds the builder's home, checkout or target root before publishing it.
- A client update uses one trusted SSH alias for both the release manifest
  and the files. An explicit argument overrides the environment. A missing
  or invalid choice stops before connecting. Chat backends confer no right
  to supply executable code.
- A tool key is a pair (namespace, local name). Missing, empty and
  `functions` denote the same namespace. Never split punctuation out of a
  local name. Admission is intersection: absent allowlist = universe, empty
  list = ∅. Requirements accumulate; optional powers require both policies.
  A utility with no tools admits none. Web-only requires and admits exactly
  the public query and its native executor. Neither can relax the sandbox.
  A dynamic-only startup admits only the supplied client tools, never a
  built-in with the same name. A later restriction cannot enable a handler.
  Startup must confirm the exact requested ceiling.
- Dispatch requires a registration admitted both at startup and in the
  issuing step. Redemption binds that registration to the final reviewed
  invocation of the same key. A Code Mode name selects the structured winner
  of that step, not a later interpretation of the spelling.
- A raw app tool setting shadows the title, even for a veto. A disabled app
  stays disabled. Resolve app and risk independently; explicit tool and app
  defaults outrank risk hints. Approval precedence is managed, tool, link,
  app, then connector default or automatic.
- For a resolved path, intersect read and write rights separately. Turn
  grants belong to the originating turn. A session grant cannot depend on
  turn-only review. Publishing a grant changes only its executor's profile
  and never clears strict review.
- Only a person may answer a human-only prompt. A strict review belongs to
  the issuing reviewer. Full Access can settle an ordinary blank confirmation,
  never invent requested input. Only an ordinary human or hook decision may
  carry over to a local retry. A network retry requires a resolved denial,
  retains its target and keeps the sandbox if needed to deny reads.

## Custody

Think of a pending set as a partial map from identity to payload and
owner. Fresh insertion never displaces an owner. Answer and withdrawal
consume only the matching registration, at most once. Replay cannot
replace the live handle. Responses must match kind and MCP server as well
as identity. Addressing and ordinary replay admit recipients; disconnect
removes one. A private wait ends with its owner. Human-only additionally
requires the active recipient capability.

- A question call releases one ordered batch of its non-skipped answers
  when the last question is settled. Until then advance to the first
  unanswered sibling. A queued answer queues the batch. Send no empty batch.
  Switching chats does not settle a question. Live questions and answer
  receipts follow their originating backend and thread, including while its
  editor is parked. Historical display alone never creates a new question.
- While the client observes live compaction, expediting a pending steer
  leaves it queued. It neither interrupts the turn nor sends a second copy.
  An explicit stop still interrupts.
- A bound draft cannot change destination. Recovery precedes the old queue
  in lane order and restores a parent before its appends without duplication.
  A recovery hold or any uncertain send blocks automatic dispatch. Only
  the matching receipt resolves that send. Respect dependencies and require
  a current navigation ticket (ID, generation, epoch). Restore text only
  in its thread.
- After recovery an input cannot appear both as a draft and as a
  transcript prompt. Match by conversation and client message ID.
  Withdraw only provisional echoes. A refusal returns an unsent draft;
  unknown delivery retains the ID so a matching receipt wins in either
  order. Distinguish held drafts from sends of unknown outcome.
- A queued input reserves its own row and turn. A receipt fixes the owner
  and disposition. An equal replay is inert; a contradiction fails without
  mutation. Only confirmed agreement enables one cleanup. A veto never
  resumes the turn. Reordering is a permutation of the original band with
  enough fresh ranks or has no effect. At most one removal per thread may
  await its receipt; return the edit on success or uncertainty, not refusal.
- Agent mail retries must identify the stored row and agree on authority,
  origin, digest and any retained bytes. Recover only unowned rows before
  the first unfinished projection. Acknowledge the exact row generation
  only against a matching retained item or successful append.
- Waiting observes other tasks in request order up to the first wake.
  For each target the latest completed observation wins, including a
  reported read error. Expiry is not an observation: it cannot erase one
  or imply a task has stopped. Share one deadline across targets and
  rounds. A zero wait requests one bounded snapshot, not an expired read.
- An automatic reset of a named expiring credit is possible exactly before
  expiry and before its first claim on that account. Refusal changes
  nothing. Claim records it and preserves an arm for a different credit;
  otherwise the attempt is unconfirmed. No per-credit receipt without
  both ID and expiry.

### Runtime residency

A subscription delivers events. An explicit view also keeps the runtime
loaded. A saved worker's automatic progress subscription borrows that
right from the views of its ancestors held by the same connection at
creation. It loses the right when the last such view closes. Opening the
worker itself gives it an independent view.

Unload drops one runtime, not its history, queued input or family membership.
Automatic unload requires continuous absence of views and work for the
configured delay (default 60 seconds). Capacity pressure, reconfiguration
and explicit unload can omit the delay. Explicit unload of a saved chat
can release the requester's own view, never someone else's. A deferred
empty chat is not saved for handoff. Refusal keeps the view.
Admission and unload exclude one another on the same runtime:
a stale observation cannot close a replacement or overtake new work.
After commitment, cleanup owns the writer through shutdown even if the
requester leaves. Report success only after release. An MCP extension
lease ends with its connection, subscription or runtime, whichever ends
first. Reopening the same ID never restores an old lease.

Managed restart recovers viewers and outstanding obligations, including
interrupted turns and paid work. A detached, quiescent cache entry alone
is not a recovery obligation.

### Rollover call

Only a managed daemon already waiting for an idle upgrade can call for a
pause. Each call addresses the current regular turns of independent saved
chats that can continue on this server. It neither closes admission nor
starts, interrupts or waits for work. Each addressed turn receives at most
one notice, at its next inference. The notice never moves to another turn.

An orderly pause is a successful completion of that same turn after the
notice, with the requested acknowledgment as its final line. Neither a
normal finish, error, interruption nor matching text without the request
authorizes a restart. The pause belongs to that turn until superseded or
handed to the next daemon. It is not an aborted turn.

The successor may start one continuation from that checkpoint only if it
is still the latest turn, the thread is idle, and the recovery environment
and permission checks pass. New work wins. As with interrupted work, the
handoff is consumed before recovery; an uncertain start is never replayed.
Both the call and the continuation are visible model input, not human text.

## New chats

Before submission an interactive draft belongs to its window and backend,
not to a thread. A selection consists of a provider, model, effort, speed,
transport and payer. A model slot contains all but the payer. Changing
the selection cannot move or consume input, create a thread or send work.
Returning to a provider restores the payer selected for it in this draft.

Browsing folders for a new task observes only the active backend's direct
subdirectories. Browsing never selects a destination. Only an explicit
choice checked on that same connection can open a draft there. A cancelled
lookup or a response from a former connection cannot change the selection.

Each backend remembers the setup of the last new interactive chat whose
first submission it accepted, and a payer per provider. That acceptance
updates both; explicit account selection updates only that provider's payer.
No other draft or conversation activity updates these preferences. New
drafts use these choices in the absence of explicit launch settings, subject
to policy. A later preference change cannot retarget an open draft.

Only a current selection can settle a lookup or authorize the first send.
The displayed account, model catalogue, quota and new thread must agree
on the payer. Failure to honor the selection leaves the input recoverable;
never send to the previous destination, substitute another or retry an
uncertain submission. A successful start binds the draft to that thread.

## Live model discovery

Opening a Claude model list rechecks the selected account. Only the same
open picker can renew that request. Renewal preserves the filter and the
highlighted provider/model if still visible. Discovery never selects a
model, changes a payer, or rewrites an earlier turn.

A farm roster can adopt a newer publication for the same provider and
account without waiting on a network refresh. Before rejecting a missing
Claude ID, recheck the eligible subscription catalogue, then apply the
ordinary visibility, qualification and child eligibility rules.

## Weekly ChatGPT reserve

A saved personal login can reserve an integer percentage of the main
seven-day Codex window. Zero disables the reserve. An account change
selects another policy; a quota reset supplies another balance, not
another policy. Setting a reserve never redeems a reset credit.

The tray shows the configured percentage, not the remaining balance.
It follows the displayed chat’s payer across login changes and edits from
other clients. An unresolved payer or a disabled reserve has no indicator.

For a positive floor, admit new model requests only with a recent, unexpired
balance above that floor. Use the payer of the request, not the selected
login in another chat. A request already admitted may finish. The floor
therefore constrains dispatch against observed usage, not final billing.

Within one percentage point above the floor, tell each affected agent
to finish its turn. Tell a root on another provider to wind down affected
descendants at any depth, not to stop its own work. Report each warning
once per turn while it applies. A warning cannot authorize a request.

## Order, continuity and visibility

- In registration order, a fence depends on the preceding fence and all
  members since it. Parallel members depend only on that preceding fence.
  Thus by induction each fence covers its entire prefix. Foreground success
  needs an affirmative result and no outstanding member; detachment or
  abandonment cannot turn into success.
- A UI probe cannot transfer a proposed checkpoint. Keep the same payload
  across failure, retry and fallback. Only a ready current generation in
  an idle or replacing phase may take ownership.
- Idle rollover closes admission and finishes only when request permits,
  turn permits and observed running turns are all zero. A soft signal
  leaves admission open. Explicit shutdown closes immediately but still
  waits for zero unless forced by a second forceable signal. Each permit
  accounts for one acquisition and at most one release of its own kind.
- Rewind moves a head only at its expected generation, with a representable
  successor and a root exactly at initialization. A checkout watch commits
  an edit only on its generation and physical rollout's prompt. Project
  each ordered source row once, inserting the separately indexed answer.
  Page edges exclude lookahead. Versions match both turn and item; relative
  navigation never wraps. A split is visible only at a prompt in the
  selected page lineage. Siblings keep creation order. A version's
  default continuation is the most recently used admitted leaf containing
  it. A leaf contains its own prompts and inherits each source strictly
  before the recorded cut, including that source's inherited prefix.
  Merely browsing a leaf does not make it more recent.
- Logical frame ranges form a contiguous prefix [0, n) with n fitting in
  u64. Failure to extend leaves it unchanged. Lookup finds the containing
  frame exactly on that prefix. Empty frames contain no byte. Search at
  least halves the remaining interval at each step.
- Resolve transcript format and visibility independently by latest
  revision, breaking ties to the right. A visibility toggle preserves format.

### Agents list

Agents, Resume and the Fork picker rank the same eligible conversations.
Identify each by backend and thread; a family appears once under its most
urgent status. A blocking decision precedes running work, which precedes
stopped work. Pending asynchronous questions do not block. Loading and
eviction never change a stopped conversation's status.

Apply scope, search and status filters before ranking. In the default and
project views, a letter mark gives a conversation at least running priority
without changing its status. Include eligible marks even beyond the recent
page. Promote the five most recent remaining stopped conversations in the
current backend and directory above the other stopped conversations. Neither
age nor page boundaries exclude older conversations. Within each section show
newest first, breaking ties by identity. Project grouping orders directories
by their newest conversation. The activity clock advances on turn start,
accepted steering, completion or interruption. Rejected input, commentary,
tool output and housekeeping never advance it.

Delete fixes the whole target family before it can stop a writer. Until
the deletion finishes, list mutations and resumes of targets cannot pass.
An independent canonical root resume need not wait for the dependency
scan, shutdown or unlink. Aliases, paths and uncertain ownership retain
exclusive ordering. A late result never changes the newly selected chat.

### Chat marks

Marks are a partial bijection between letters a–z and conversations
in one TUI home. A conversation is a local or configured SSH destination
and a thread ID, never a title, row number or connection handle. Setting
a pair removes both previous associations; repeating the pair clears it.
A jump selects the marked conversation through ordinary navigation,
independent of the visible page. It cannot create a host, fork a chat,
or change the order of the browser.

### Live work

The projection belongs to one attached thread. An operation has one
custodian, a turn or an execution. An execution can claim a turn's
operation, never the reverse. A concrete item supersedes a bare call;
a bare result retires only the bare call. Owner completion retires
every remaining child. A completed wait supersedes its start.

Capacity limits replay evidence, never live work. Keep the most recent
item completions, the finished executions with the latest start times
and, per live execution, the most recent completed waits. A remembered
terminal excludes a late start. Reconnection discards the live projection
before rebuilding it. No finished execution needs its script to do this.

### Dialogue and work

Within one feed index, classify a scope by its distinct invocation IDs:
none, one (remember whether any occurrence is Code Mode), or several.
Only a shared ID makes a source and a result one call. Regrouping,
reordering or repeating evidence cannot affect this classification.
A member's input defaults open iff the union over its own steps contains
at most one ID. Linking two steps into one item does not by itself give
them each other's inputs.

A bill names one response. The first pending bill stands until a seal
or severance replaces it. A pending replay never reopens the bill. A
replacement withdraws obsolete call and message claims only if they
still point to that response.

Folding preserves the sum of the component bills. Output is already net
of separately reported reasoning. A step without that breakdown adds its
full output and zero separate reasoning; it cannot erase reasoning another
step reported. A sum outside the display counter's range is not a bill.

Fix the attachment, branch and history boundary. An occurrence has a
position, not just text. In chronological order, classify the ordinary
transcript after review suppression and question pairing:

- A visible prompt (including a steer) or question exchange is a boundary.
- A witnessed final reply is an answer. Other assistant messages are speech.
- Everything else is work.

Dialogue retains boundaries, answers and precisely the speech with no
answer before the next boundary. A running or interrupted turn need not
have an answer. Preserve order and multiplicity. Rendering dialogue from
pages must give the same result as hiding work in the ordinary transcript.
A partial page may need older evidence to settle review or question identity.

Two histories with equal dialogue need not have equal work. A sparse read
may skip work, never evidence needed by the classifier, and cannot advance
the full-history frontier. Read older dialogue in bounded pages of candidate
items, not one request per stretch of hidden work. Opening work recovers
the omitted interval on demand, preserving the reader's source position
or follow mode. Live events belong to neither read; never replace them
with a historical snapshot. Discard superseded results. Failure leaves
the last accepted boundary retryable. On a fixed finite history each
successful continuation advances or ends. Older peers may supply full pages.

## Accounting

For byte demands dᵢ, choose integer grants 0 ≤ gᵢ ≤ dᵢ subject to per-emission
and global caps. For **every** integer k ≥ 0, maximize Σᵢ min(gᵢ, k) among
all feasible allocations. This rules out starving one section to fill
another even when both allocations spend the full budget. Ties are free.
The optimum precedes UTF-8 rounding and notices. Before inward rounding,
a middle cut spends its budget and balances ends to within one byte.
Boundary remapping preserves order and zero; interior deleted offsets go
to the marker's end.

Charge a token delta only against a live baseline with usage, matching
response, model and history version, and a nonshrinking prompt. Carry the
captured arrivals with it. Shares less released context equal current input
less previous input and output. Unknown shares split the residual; otherwise
use proportional floors with the remainder to the first contributor, or
to the step if none. Missing slots or overflow give no bill.

Review overhead in a window W is the duration of W ∖ ⋃ child intervals,
not W minus the sum of their durations. Overlapping work counts once.

These laws require stable identities, faithful inputs, timestamps and
receipts, and serialized updates where the decision is atomic. They do
not imply that a provider reports usage correctly, a scheduler eventually
runs a task, or a process survives a crash. Storage, transport and adapter
obligations still apply wherever policy promises them.

## Offline workspace

The desktop launcher opens a dedicated terminal. In an interactive SSH
session under the ordinary account, it uses the foreground terminal instead.
No display forwarding is required. Both paths require the same local
offline account login and independent vault unlock for each session.
No direct SSH login to the offline account. No reusable grant.
No inference before both. Failure never selects
ordinary Codex or an empty substitute home. Quit, terminal loss and keyboard
expiry end the session and its descendants. A response, timer or repaint
cannot extend the lease. The private mount dies with the session; no
background service keeps it unlocked. External mounts are a separate
administrator operation while the session is closed.

The vault contains the private prompt, client home (including settings and
history) and working files. These survive logout. Inference state, tool
processes and scratch space do not. Public software and weights need no
unlock. The login takes one private read-only prompt snapshot. The catalog,
each inference and compaction use that snapshot. An unreadable, nonprivate
or invalid prompt stops startup. Neither worker, client nor tool can change
the file.

A session can use one local text model and at most one workspace tool.
The tool runs commands with read/write access to the working files, not
the client home, login terminal, model or prompt. Its authority ends at
completion, cancellation or timeout; prior writes are not rolled back.
Client, tool and model have no direct route to outside networks, ordinary
homes, desktop sockets, host accounts, other providers or MCP.
Compaction uses the same local route or fails. The offline profile has
no web broker. Only the explicitly provisioned reading profile may add
the broker below. Neither profile exports files.

Only a complete structured call to the advertised tool, with validated
arguments, can authorize a command. Text never does. Output items open
in index order. Their events may interleave: each item's own sequence
must be valid and match its entry in the final response. The adapter must
validate the whole response including accounting and transport completion
before publishing a call. Failure can leave a partial text preview, never
a successful completion or partial command. The startup and step policies
still intersect. A narrower caller cannot acquire the workspace tool.

The package, vault layout and session have independent lifetimes. Login
and maintenance exclude each other from unlock to last mount release.
A package exchange admits one verified generation, never a mixture. It
cannot change the vault, login or authentication policy. Rollback requires
layout compatibility. Splitting storage preserves the prompt byte for byte.
Working files have a separate block and inode budget. Missing work storage
is a startup failure, never permission to use the underlying directory.

An administrator may enroll one local production publisher. At each login
before unlocking the vault, select either the installed client pair or
one signed, compatible pair from the publisher. The pair is the Codex
client and the static reader. Both executables and the reported build
must refer to one immutable observation, even across concurrent publication
or removal. Only the installed pair is eligible without enrollment, or
if verification fails. Report a failed update. Staging, a different signer,
an older revision than the installed pair or a different set of supervisor
scripts cannot supply a replacement. The publisher is trusted to supply
those two confined programs, never login code, administrator code, model
files, configuration, a network route or access to any open session.

The command factory starts without the prompt. Only a fixed namespace
construction step precedes the command handler's privilege drop; no command
bytes are interpreted before it. No privileged operation resolves a worker
socket or parses a worker response. The keyboard lease starts at unlock;
pointer and focus reports are inert regardless of read boundaries. Startup
has an independent absolute deadline. Neither deadline depends on progress
at the worker.

Without a workspace declaration, or with tool choice `none`, no command
is permitted. Automatic choice permits one command, or up to sixteen with
explicit parallelism. Unsupported choices fail. A batch outside the
allowance authorizes no part of itself.

Trust the administrator, OS, installed software, login stack and desktop
(including programs with display access). Over SSH, also trust the client
machine, transport and terminal, including any recorder or multiplexer.
Encryption covers the closed
vault, not an external copy, memory, host swap or hibernation, screen
capture, privileged observation, physical erasure or side channels.

## Static web reading

Only the broker's transfer worker has a network route. The main model
can propose one to four explicit public HTTP(S) targets, including by
following observed links. A proposal authorizes nothing. Before DNS
or contact the trusted terminal displays the canonical GETs, their
provenance, route and local focus. The operator can decline, select a
subset or edit. Edits must be shown again. Each choice refers to one
pending review and the exact displayed version. Losing the requester,
expiry or denial before dispatch revokes the remaining choices. A dispatch
consumes that target even on failure. Cancellation cannot unsend a request.
No site data, tool reply, replay or synthetic key from the client is consent.

Only the approved URL (without fragment) and fixed transport parameters
leave. No ambient credentials, cookies, attestation, history, headers from
the caller, automatic retries, script or resource loads. An HTTP redirect
is a new link, never another automatic load. Ordinary destinations are
checked at resolution and pinned at connection. Public onion names require
a separately configured Tor route without local resolution or fallback.
A GET discloses its target; it does not guarantee server-side harmlessness.
The operator judges disclosure. Web text is untrusted even after extraction
and can influence later commands within the existing workspace grant.

One acquisition yields one immutable, bounded observation. An address
names a session, observation and optionally a block, link or continuation.
It cannot be rebound. Expiry is an error, not a fetch. Within an observation,
normalization defines a finite ordered sequence of retained blocks and
link occurrences. Omission from a view does not remove a block from literal
search or sequential reading. A sequential window partitions the remaining
sequence into a nonempty prefix and a strictly shorter suffix, except at
end. A ranked view returns only valid addresses with source context.
Under the same document, focus and budget the lexical selector is deterministic.
Reading, finding, focusing and continuing never authorize a transfer.
The presentation budget includes framing and continuation data. Report
truncation separately from an empty result. Extraction fidelity relative
to the website is an empirical property, not implied by these laws.
