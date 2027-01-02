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

The interactive Host launcher requires a direct request and fresh
operator authentication. It must identify itself throughout. Authentication
authorizes the controller, not ambient desktop access by a model. An
approved external command is a separate decision with its own result.

### Operator

Only a fresh, explicit Operator launch on the production desktop admits
desktop administration. A resume needs the same authentication as a new
window. Identify the mode for the life of the terminal. A saved thread,
profile, environment variable, grant or command result cannot enable it.
Keep its history, scratch and file tables separate from Host and Lands.

Operator uses Host's provider envelope, input rules and ordinary file
tools unchanged. A failed file operation never retries as a desktop
command. Only a direct administrative call from a user chat in the
authenticated Operator window may use the login account outside the
file view. Never delegate this route to an aside, worker, internal
review, batch or nested tool. Mandatory restrictions still apply.

A desktop command receives the chosen arguments, not the controller's
stdin or provider environment. It runs as the login user with ordinary
network and device access. A local administrator request instead needs
fresh graphical approval of that exact argument vector. Neither the
launch password nor a previous decision authorizes a privileged command.
Do not collect passwords, silently retry or promote a failed command.

This distinction prevents accidental disclosure through ordinary tools;
there is no confinement claim for Operator. Desktop actions can reach
the user's files, devices, services and remote accounts. Their output
enters the chat. Remote authority follows the destination's rules.

### Host batch

One desktop run owns one ephemeral ChatGPT thread. It cannot resume,
fork, join an interactive family or change grants. The caller supplies
text and optionally a schema, and selects where to receive the answer.
These data channels confer no file authority. No ambient project, skills,
hooks, MCP, account instructions or local login fallback enter the job.

Exactly one of three scopes applies:

- Text: no tools.
- Search: only public search, with a required output schema.
- Files: only the sealed Host adapters for one nonempty immutable table.
  The operator must freshly authorize all inspected objects, aliases and
  rights together. Revalidate before inference and at dispatch. No grant
  requests, ordinary executors or search.

Only the first two may run unattended. An unavailable account, rejected
selection or mismatched startup policy stops the job before inference.

### Host file access

An independent interactive Host thread starts with an empty table before its first
model input. Forks, side chats and workers refer to the same family, not a
copy. Rewind and resume never restore earlier rights. Unknown history is
not executable. Preserve the records. No thread in a land joins a Host family.

Only the operator may commit a batch against the displayed family and
revision. Publish the table as a unit. Persist only live grants. A canceled
request, stale answer, lost controller or missing grant cannot authorize work. A request
requires a concrete desktop path for every item. It is a suggestion, not
an existence oracle. The operator sees the paths, rights, audience and
scope. Only approved locations, including substitutions, enter the model
view. A browsing path, failed lookup or denial never discloses a new path.

For an interactive selection p on the desktop, its image is /files followed
by p. In particular / maps to /files. Insert only the ancestors needed to
reach selected objects; never import their siblings. The projection is
injective and preserves ancestry. No path category narrows interactive
authority: live files and trees are bounded by the operator's Unix
rights and the grant. Live kernel interfaces are not ordinary
files. The active controller profile is outside its own projection, even
through an ancestor. Report exclusions to the operator. This is not an
unconfined shell. Fixed batch grants keep their named handles and policy.
Do not disclose the sources of previously approved private handles on
upgrade; only an explicit selection may publish their paths.

Approval requires at least one retained request row. Partition the displayed
rows into grants G and errors E. Apply exactly G as one override of the
displayed table, then report G as projected paths (including repeated grants)
and each error against the original requested path. If G is empty, report
the errors without editing the table. Errors disclose no other paths.
Removed rows and denials report neither grants nor errors. None of these
omissions revoke existing access, including access through a tree.

An approval binds the selection reviewed by the operator. A failed commit,
deferral or cancellation is not a decision. Approval and denial carry the
operator's note, if any. Only explicit management edits replace the table.

An interactive file grant follows its absolute name on the approved mount.
Between actions a regular file may replace another at that name. A directory
grant names the original directory. Neither follows a symlink, a change of
kind or a different mount. A fresh approval of the exact path can replace
the grant. Pin and recheck the exact object for the duration of preparation,
including when approving a new selection. Include future ordinary
children of a tree. Exclude first mount boundaries **both** at selection
and in the dispatch snapshot, including same-device binds and files. A
boundary may reveal its name and an inert placeholder, never its contents
or the covered object. A separately approved mount has a separate handle.
Changing the mount layout alone never authorizes a new mounted source.
These are route guarantees, not a claim that the same bytes have no other name.

A listing is a snapshot of immediate names and entry kinds, never a
directory grant. It imports no child, link target, nested mount or file
contents. An independently approved child can coexist with it.

Administrator file access is explicit and confined to the Host or Operator
window. Only after the operator approves an exact batch and authenticates
may the controller copy directory listings or ordinary text files as root. Neither the executor nor the model receives an elevated
identity, a privileged handle or an authentication channel. Listings and
working copies belong to the requesting family, not the persistent grant
ledger. Their contents can still enter history through ordinary tool replies.
Revoke them like other grants. Never infer elevation from a failed lookup.

An administrator edit changes only the working copy. Only a separate
operator decision over the complete proposed changes, with fresh
authentication, may install them. Bind it to this family, request, table
revision, targets and exact bytes. Recheck every original's identity,
metadata and contents before writing any. Reject indirect, special or
multiply linked targets. Preserve ownership and mode. Creation requires
an explicit request for an absent name in an existing directory. Pin the
directory identity at approval; refuse replacement, even after review. Only
the operator can switch a new file from root:root 0600 to root:root 0644 in
the diff. No new directories, deletion, implicit retry or claim of atomicity
across files. Report partial or uncertain completion. No denied or stale
approval may publish a copy or release an install. Assume unrelated writers do not race the final checked
write; external changes while reviewing must invalidate the proposal.

The family table alone determines the interactive Host desktop grants.
Project each available grant or working copy's write bit unchanged. If a
path is absent, no longer matches or cannot supply that access, omit it
from this action, not from the table. List the reason alongside its saved
mode. Never silently downgrade it or block unrelated grants. A failed
inspection of the table itself still prevents dispatch. Ordinary chat
presets, including old Read Only selections, have no say. Do not send
Host context to Guardian. Reject an
incompatible mandatory policy instead of executing outside it. Fixed jobs
retain their own immutable table: every object must still match or the
whole job's view fails.

A pending request belongs to the family, not to a popup. A missed notice or
busy editor cannot hide the outstanding decision. Present it when input is
free; explicit deferral leaves a visible way back without taking focus again.
Do not attribute a relative's wait to the foreground thread. A new request
does not inherit the previous one's presentation or answer.

Every new model-directed operation requires the current family revision
and a verified private view of that layout. Preserve runtime and scratch as
explicit exceptions, alongside the published instruction tree. No cwd, home, project instructions, hooks, plugin,
user environment, session storage or implicit file tool comes with the
password, a broader sandbox preset or a model request. Only explicit user
input, reviewed assets, permitted history and scoped outputs may enter
the model context. Other operator edits and unapproved source paths stay outside it.
An attachment provides its bytes, not a path grant. Unsupported adapters
stay off. No retry with desktop authority.

An already dispatched operation keeps its original topology and may see
ordinary writes. Revocation does not retract disclosed bytes or terminate
running code. Never feed a stale executor a new operation. Verify the final
view before releasing any user-controlled payload; do not create desktop
mountpoints. Trust the kernel, installed runtime, private controller and
operator. A deliberate edit to files the desktop consumes can have effects
beyond the projection.

An approved external command is a separate operation. The operator sees
the exact request and approves once. Neither the credential nor a reusable
grant travels back to the caller.

Missing automatic workspace metadata stays protected from first creation.
At the filesystem root alone the kernel may already preclude creation:
an inherited read-only mount, or a root-owned directory the unprivileged
caller cannot modify. In that case create no placeholder. Keep existing
entries, symlinks and explicit restrictions in the mount plan.

## Lands

A land is one set of mutually visible work under one Linux account.
Development tools and the app server share a network and project tree.
Trust the administrator, OS, installed software, terminal and operator.
A land cannot choose another land's resources or the operator's authority.
No separation between conversations, models or tools in one land is promised.

A connected land has ordinary network access, but no login desktop,
operator home or sibling profiles. Application disclosure rules govern
harness requests, not arbitrary user or model commands. A shell with
internet access can disclose anything visible to it.

A project belongs to one land. The operator and that land may edit the
same files; the land sees neither the rest of the operator's home nor
another land's projects. Ownership in either view, absolute paths in
linked worktrees and the direction of a mount do not confer authority.
A missing assignment must fail closed, not create a shadow checkout.
Operator execution of a land product requires approval of a fixed snapshot.
No service, interpreter, updater, helper or instruction loader acting for
the operator may follow the live checkout for its program or instructions.
A later edit cannot change an approved installation. This applies equally
to a build script: build in the land, not under the operator's identity.

A desktop install binds one authenticated land, the destination, the
previous installation, the exact bytes and the requested actions to one
fresh operator decision. Neither a name nor an earlier decision conveys
ownership. A land can introduce a command or user service and update its
own unchanged installations. It cannot replace or shadow another command
or unit. An intervening change invalidates the decision. Until publication
commits, retain the prior files. Recovery restores only unchanged names,
never discards competing edits, and never replays activation.

Publication puts a command on the operator's PATH without running it.
An arbitrary user unit is executable desktop code. Show its contents and
any enable, start or restart action before approval. Report publication
and activation separately. Never return service logs to the land.

Only the operator-designated release land may propose a Codex channel
switch. One decision covers the reviewed controller, grant publisher and
workers together. Keep the previous release available for rollback.
Active server work finishes on its original release. Selecting a release
does not attest that the last worker has switched.

An open Lands terminal follows only its desktop channel's selector.
The supervisor pins the roster, transports and terminal for the window.
At a quiet handoff the renderer may change; the selected installation,
chat and custody of unsent input must not. A server version, label or
checkpoint cannot choose an executable. Probe the selected snapshot
before retiring the current writer. Defer while input cannot be retained.
On failure keep the old writer or restore its checkpoint; never replay
a submission or attach it to a different destination.

Old conversations stay in their original store. Only an explicit operator
transfer may import one. An ambiguous name, a writer, a conflicting
destination or an unsupported history must leave the source intact.
Retain the offline original even after verifying the complete destination.
Import the visible lineage, not siblings, queued work or executable authority.
Checkpoints can restore text and history cursors but not tool catalogs,
resource handles, approvals, runtime access or continuation authority.

The offline pilot has only its working set, fixed runtime, private temporary
space and loopback. It can accept connections on the operator's inherited
listener but cannot select or replace the public endpoint. It has no other
ingress, personal login, host services, desktop, or outside network. Every
descendant inherits the limit, even after approval or a permission change.

A controller admits only configured installations, never local work or
direct provider requests. A local socket and a pinned SSH relay identify
the same installation only
when the operator's registry says so. Each
installation has one durable opaque address and a distinct authorization.
Labels are for display. A combined search is local: no installation receives
the operator's search text. A controller chooses a destination before sending
user data. A thread, draft, bookmark or unfinished operation cannot change
destination on switch, retry, relabel, failure or replacement. Disconnect
preserves a live draft and does not imply cancellation or authorize replay.
A replacement closes old channels and retires the old authorization before
accepting new work. It cannot inherit pending input. This depends on the
operator never reassigning an installation identity or credential.

Receiving data is not authority to execute, open a browser, read a desktop
file, copy to the clipboard, change trusted UI or start an update. A transfer
requires an operator action and belongs to the displayed destination. In the
pilot, shell commands run only in the land and web addresses are text.

## Land access

Only the operator can edit land access. Address installed lands by ID.
Host and Operator have independent instruction selections, never a land's
provider or worker controls. Save all choices together or none. Reject a
stale edit. Neither editing nor requesting a land changes the controller's
destinations, their order, the default destination or any draft.

The operator's text file and /lands edit the same choices. Section names
identify lands through their installed records. The file carries no login,
command or deployment authority. An editor may change one land without
overwriting another land or comments on unrelated settings.

### Published instructions

For a managed land, interactive Host or Operator, first select an edition,
then discover and disclose from it. At /instructions publish the product
manuals, that audience's environment, its selected standing instructions
and its selected personal skill packages. No publication in desktop batch
jobs. Only the operator supplies personal material. No live pointers to
the source. Only read access through this route.

For each standing instruction and personal skill independently, the
audience's explicit choice overrides the shared default. An absent default
is off. Reset removes the choice. A default change reaches all inheriting
audiences, including future lands, without copying settings into them.
Existing skill lists are explicit inclusions. An exclusion wins over an
inclusion. Bind exceptions to the installation ID or desktop mode.

Neither a reference, an instruction, Git nor a worker selects a skill.
Intersect with the installed limits and library before reading payloads.
With that input fixed, changing any other skill in the library leaves the
edition and new model inputs unchanged. The operator's matrix is not a
model input. Missing or invalid authority cannot retain a prior selection.
Avoid changing the edition on an unrelated credential refresh.

Discoverability, the catalogue budget, invocation and tool activation
can narrow disclosure, never broaden the edition. A selected package
includes its regular supporting files. References confer no authority.
The prompt uses the published text and logical paths, not the operator's
source paths. No directory discovery on the desktop. Land project and
bundled skills retain their own scope. Withdrawal removes future access
through this route, not history, earlier copies or open descriptors.

### Provider access

Provider access permits a service to receive this land's data, including
existing conversations. It does not select a login. At publication, admit
only providers selected for the installation and allowed by its operator
ceiling. A login becoming available cannot raise that ceiling or turn a
provider on. Saving a choice is not evidence that grants have changed.
Missing or malformed access records close that installation's publication;
they cannot expose static policy as a fallback.

Depot eligibility is per land, not per model. Publish only the intersection
of selected workers and the installation's approved local snapshots. A
selection names a worker, never a path, URL, environment, command or login.
Each land imports its own copy. Never copy a worker's state, secrets, logs
or project files. Withdrawing it ends new Depot calls on adoption without
recalling completed disclosures, killing in-flight calls or erasing data.
New lands start with the operator's explicit default subset.

For a new chat with no explicit choice, use the land's tool preset,
initially Full Access, limited by the operator and execution policy.
Ordinary Land presets share one filesystem: the land's own. Ask me and
Approve for me keep network restrictions and route reviewable actions to
the human and automatic reviewer respectively. Full Access selects ordinary
land networking without routine approval. None of these choices authorizes
a desktop operation, supplies a file grant or weakens a mandatory rule.
Changing the default does not change an existing chat, a selected preset
or any shared preference.

Creating a land is an operator action, not an access edit. A live
controller may propose a name, providers, Depot workers and developer Git
or none. An offer has no authority. One approval binds the fresh identity,
choices, roster and release. Reject collisions and stale offers. Start
empty; append to the roster only after isolation and readiness checks.
A pending, failed or interrupted installation is not a destination.
A running controller keeps its pinned routes. Opening the result starts
a new controller by explicit choice.

A desktop view can be mounted beneath another. The innermost mount must
identify a registered view to select a land. An alias grants nothing to
the enclosing land: a source link may not cross a mount boundary.

Developer Git uses the operator's shared repository login and a fresh
signing key per land. No desktop signing or account-management credential
enters the land. Every managed land may propose desktop installations,
independent of Git. Only the designated release land may propose Codex.

## No product telemetry

For every installation, account and configuration, a product event causes
no upload, deferred submission or capture for later delivery. This includes
statistics derived from diffs. Local accounting and an operator fetching
an account report do not authorize reporting activity.

Changing the installation identifier, repository remotes, Git revision or
working-tree status alone must not change a model request or tool metadata.
This concerns implicit metadata, not content selected for the task (for
example, the result of asking a tool for a diff). Permission to make an
inference request does not authorize an accompanying analytics report.
Private execution records stay local even when the corresponding tool
result goes to a model. No remote setting supplies Git attribution policy.

## Internal data controls

These laws govern the controlled backend. They supersede provider parity.
The installation, not a conversation, determines the outside limit. Treat
everything observable in that domain as protected, including excerpts,
derived metadata and secondary requests. No automatic transfer between
domains, including by a controller showing both. A human transfer is a
separate, deliberate operation. Never infer origin from current focus.

A disclosure is the commitment of a request to a recipient. Permission to
use an account is necessary but not sufficient. A route identifies an
actual service. A direct subscription, an aggregator and an installed local
service are distinct even for the same model. Neither a provider name nor
a loopback address establishes the route. An unrecognized destination,
missing policy or unsupported operation authorizes nothing.

- The effective envelope is the intersection of all applicable restrictions.
  A nested operation, fallback or permission change cannot expand it.
- A commitment requires the route to be in that envelope, the operation to
  be supported there and the selected principal and policy to remain current.
  Once those conditions hold, this control must not withhold the operation.
  Independent billing, account and network restrictions still apply.
- Bind authority to one attempt. Prepare under the originating policy and
  redeem only for that route, operation and authorization lifetime. Reject
  substitutions. Retry, fallback and reconnect are new attempts. Revocation
  before commitment cancels permission; committed bytes cannot be recalled.
  Restoration needs fresh authority in the same domain. Broadening a store's
  envelope requires explicit operator authorization for its existing contents.
- An auxiliary cannot acquire an otherwise forbidden route to name a chat,
  name a farm or review an action. Use local naming when inference is denied.
  A forbidden review yields no approval. Neither failure permits silent
  substitution of a different payer.

Enrollment assigns one credential to one provider capability. It is
an operator decision, not a property inferred from a model or a key name.
The actual service and the enrolled credential must agree. An account
header cannot qualify an unknown token. A token approved for one route
cannot be used for another. Ambiguous enrollment is invalid. A new token
requires new authority. Expiry ends authority even between publications
and on an open stream. The operator sets retention policy at the provider.

A connected land admits authenticated ChatGPT, Claude subscription and
OpenRouter inference only for the capabilities it holds. Interactive Host
and file batches require fresh operator authorization. The Host ceiling is ChatGPT and OpenRouter;
the operator enrolls either or both. Adding a route does not change a
saved conversation's provider or authorize fallback. Bootstrap
reads include provider catalogs, usage, workspace routing and managed
policy. A shared operator login store is not itself a capability. Workers
receive only access grants for admitted providers, never the operator's
refresh tokens. Renewal must preserve the provider and account binding.
Reject provider-side batch, hosted Apps, automatic plugin sync and implicit cross-provider
delegation. Rename is manual; background summaries, scoring and reviewer
prewarming and cross-chat memory extraction are off. Changing a conversation's settings cannot change the
installation policy. A separate Host profile must not load the
operator's regular user configuration as a project at the home directory.

An attended history copy with a new identity retains the selected thread's
provider and payer, never an ancestor's or the destination default. Before
publication the resume decoder must accept the new owner's settings.

Standalone web search requires a current ChatGPT grant, including when
called from Claude or OpenRouter. It may send the search operations,
settings and session metadata with the existing context tail (up to two
user text messages and 1,000 tokens of assistant and agent text) to the
ChatGPT search endpoint. Project message text only, never media, opaque
content, annotations, log probabilities or message metadata. No other
service inherits that permission.

Only a connected installation whose operator ceiling excludes ChatGPT
can substitute a direct page reader. An unavailable login is not such a
ceiling. It needs current authority, live web access and permission for
the exact destinations. One operation may send up to four public GETs
without interactive approval. Sites see the requested URL. The reader
adds no credentials, history or cookies and never follows redirects or
loads subresources. Reading a retained page by ID never accesses the network;
unknown or evicted IDs cannot select a different page.

Synchronous automatic approval authorizes sending the proposed action and
its review context to the first available reviewer in this order: ChatGPT,
Claude subscription, human. Each model must have a current grant in the
originating installation. The issuing provider keeps its account; another
provider must use its own selected account. Encrypted calls stay with their
issuer. Unavailability can advance the order; a verdict, cancellation,
stale authorization or expired deadline cannot. If policy requires a model
review, a human cannot replace it. No failure constitutes approval.

An unnamed farm may use its task text alone for a short name. Prefer
ChatGPT, then Claude, then a local name. This grants no authority to
name ordinary chats, to search or to send history to a naming model.
An explicit name bypasses naming inference.

The disconnected rehearsal admits only its local receipt service with
synthetic credentials. Deployment must distinguish it from a connected
profile before startup; there is no unrestricted fallback.

## Land preferences

The operator has one set of client preferences, independent of the selected
land. Saving a preference changes its next read from any client using that
profile. Model slots name settings, not accounts or permission to use them.
Conversation-specific choices do not change global preferences.

A worker sees only portable defaults from that profile. Both the boolean
and table forms of multi-agent configuration are valid. Only enablement,
concurrency and wait limits cross this boundary. Changing a login,
endpoint, trust decision, hook, prompt, path or program must leave this
projection unchanged. A land override wins over a common default; neither
changes provider admission. A worker cannot write back to the profile,
the common defaults or another land. History and drafts are not settings.

Subscription defaults travel with grants, not the common settings layer.
One explicit account selection on the local controller chooses that
provider's default for all eligible local lands. Only the confirmed human
selection may update it. A worker, a remote server, first send, resume,
grant renewal or provider failure cannot make that choice. Project it
only into grants for that provider and account. An absent selection
inherits the operator's active login or sole account; never guess among
multiple accounts. An unavailable selection binds no new payer. Existing
bindings, including an open draft's, survive a change of default.

## Permission choices

Permission precedence belongs to a thread, not a window or its place in
the server's cache. A fresh thread without a permission choice inherits.
An accepted launch choice or explicit settings edit selects, even if its
value equals the current default. An ordinary turn, a model change and a
reconnection are not choices.

The land owns the launch default. It applies only to an inheriting thread.
An explicit edit commits the thread choice and the next regular model
step's authority together. Validate against both the saved selection and
the running model with its selected environments. Keep owner-supplied
environment policies. A step captures its policy, reviewer and inherited
permissions together. Its tool calls, pending decisions and background
work retain that authority; an edit never answers or repeats a request.

On cold resume, migrate ordinary Land Workspace and Read Only presets to
land-wide files with restricted networking, retaining reviewer and approval
policy. Never reinterpret custom profiles, managed restrictions, inherited
tool limits or an already running step as an ordinary preset.

Selection survives checkpoints, unload and resume. An older checkpoint with unknown origin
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
first submission it accepted. Outside managed lands, it also remembers
a payer per provider. That acceptance updates both; explicit account
selection updates only that provider's payer.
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
- A farm or permission receipt is visible without breaking the turn.
- Everything else is work.

Dialogue retains receipts, boundaries, answers and precisely the speech with no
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

## Inference windows

Compaction has a soft target and an absolute input ceiling. Neither a
configured target, a prefix exemption nor a fallback buffer can postpone
compaction past that ceiling. A lower configured target still wins.
Warn at session startup if an explicit target exceeds the effective limit.

For OpenRouter the context is shared by input and output. Intersect the
configured window and the advertised limits of the admitted routes. Reserve
one eighth of the shared window for generation, capped by the smallest
advertised output limit. Use the greatest remaining input allowance that
fits every prompt limit. Neither allowance may be zero. Send the reservation
explicitly, including through presets and batch. A summary can ask for less.
A model's maximum possible completion is not its default reservation.

Token counts before dispatch are estimates. On a definitive live input
overflow, a summarizing chat can compact and retry once per model step.
Do not reinterpret a different refusal, ambiguous submission, or partial
execution as authority to repeat it. A failed summary cannot replace history.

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
