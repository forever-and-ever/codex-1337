# Transcript entries

Rich transcript rows reserve six columns for a local `HH:MM` clock, six for
a right-aligned five-character token bill and separator, four for `[+]`/`[-]`
disclosure, and two for the entry marker. Content starts at column
19; nested rows retain their extra indentation. Missing clocks, bills and controls
leave their columns empty. A captured clock appears only on an entry's first
content row, never continuation rows or copied source. Composer and status
geometry are independent.

**Tool entries** are the action/result records headed by Ran, Explored, Called,
Edited, etc. Consecutive tool entries are contiguous, including the live tail;
ordinary messages retain their surrounding separation. Expanded bodies retain
their internal formatting.
Subagent lifecycle entries share this spacing even when they have no expandable body.
Standalone wait/poll results use **Waited** with their known running/exit status;
**Returned** is reserved for other Code Mode results without an action header.

`[+]` means hidden output, a diff, or a truncated invocation. Empty results with
fully visible invocations have no control. Normal expansion omits execution
display-ritual slots owned by the runtime, not captured serialized wrappers.
Captured text blocks retain their emission order; each file expands only its own diff.

Shell activity uses source-preserving command rows. Named Read/Search/List labels
are row summaries, not separate grouping or lifecycle types. The header owns the
combined output fold and token bill; only truncated opaque commands own source folds.
Only outer `;`, `&&` and `||` split a script, with connectors retained on their rows.
Each outer tool call owns its header, output fold and token bill; adjacent invocations
never merge. Nested calls and `notify()` outputs within one Code Mode call share it.

Adjacent edits share one **Edited** heading, but each file retains its own
disclosure. Messages and other tool entries start a new group. Per-call token
bills remain on their owning file row when its heading is omitted.

# Expanded tool details

- **Raw:** exact captured text, using the terminal's default foreground/background,
  except mandatory terminal-safety escaping described below.
- **Fmt:** a useful, bounded JSON projection, using a readable foreground tint on
  the default background. Keep every field, duplicate key, key order, container,
  and numeric lexeme. Only complete object/array blocks qualify; do not extract
  fragments or parse JSON hidden inside strings. Escaped value whitespace may
  become multiline text, so Fmt need not remain valid JSON.
- **Client detail:** invocation details, private diff receipts, and reconstructed
  notices use a subtle theme-aware background, or reverse video when the terminal
  background is unknown. Stored results without exact capture use the same surface
  and `Stored result · exact capture unavailable`.

One `[Raw] [Fmt]` pair belongs to the expanded output owner's existing header,
including grouped Code Mode output. Offer it only when a distinct Fmt view exists;
Fmt is the default. Existing activity navigation focuses the choices; accept
applies them and left/right selects Raw/Fmt. Preserve independent command/diff
controls. Very narrow headers may clip the trailing choices; keep the token bill
and keyboard access rather than introducing another toolbar row.

Bodies remain ordinary selection surfaces. Copy uses the displayed representation
and excludes gutters, soft wraps, token bills, controls, and client notices.
Selection/focus must remain distinct from provenance; PRIMARY copy is unchanged.
Captured source is never rewritten to obtain a display projection. Literal control
characters other than ordinary LF/TAB are visibly escaped before captured text
reaches the terminal, including when JSON formatting exceeds its limits. Affected
blocks are tinted even in Raw mode, with one Client notice per capture:
`Control characters escaped for display`. Keep these blocks in their safety
projection in both modes; optional JSON layout must not erase literal controls.
In this safety exception, copy uses the displayed escapes, not silently filtered
original bytes; global clipboard/security policy and unrelated transcripts are unchanged.

# Headers, primary, and secondary text

- **Headers:** Use `bold`. For markdown with various header levels, leave in the `#` signs.
- **Primary text:** Default.
- **Secondary text:** Use `style::secondary_text_style()` for shared footer descriptions and
  status lines. It resolves a readable muted foreground when the terminal palette is known
  and clears inherited dim/bold modifiers. Other secondary surfaces may still use `dim`.

- **Keyboard hints:** Use `key_hint` span helpers for compact, uniformly bold shortcut labels
  and readable secondary descriptions. Include `+`, `/`, and chord separators in the label's
  emphasis. The `?` shortcut reference uses readable accent-colored keys
  without bold. Separate composer footer actions with `·`.
  For example, build `esc close` from the Escape binding's display label and the action
  `close`. Don't type `Esc` or choose a separate key color in a view or mockup.

# Foreground colors

- **Default:** Most of the time, just use the default foreground color. `reset` can help get it back.
- **Active controls and input emphasis:** Use `style::accent_style()` or
  `style::accent_color_on(background)` for text on a painted surface.
- **Semantic statuses:** Use `style::status_style(StatusTone)`; terminal-owned ANSI
  colors remain the fallback for limited palettes.
- **Success and additions:** Use ANSI `green`.
- **Errors, failures and deletions:** Use ANSI `red`.
- **Codex:** Use ANSI `magenta`.

# Avoid

- Avoid unchecked custom foreground colors. Use `style::readable_color_on(color, background)`
  for theme-derived text, passing the background actually painted behind it. `None` means
  the terminal background; color reduction is included in the contrast check. When the
  background is unknown, supported theme colors are preserved rather than guessed.
  Generic code renderers preserve configured syntax foregrounds; diff rendering resolves
  them against its add/delete fills.
- Avoid ANSI `black` & `white` as foreground colors because the default terminal theme color will do a better job. (Use `reset` if you need to in order to get those.) The exception is if you need contrast rendering over a manually colored background.
- Avoid ANSI `blue` and `yellow` because for now the style guide doesn't use them. Prefer a foreground color mentioned above.

(There are some rules to try to catch this in `clippy.toml`.)

# Menu descriptions

- Prefer concise built-in option descriptions and disabled-option explanations without trailing
  periods.
- When a description needs multiple sentences, keep normal punctuation, including the final period.
  Do not combine sentences at the expense of clarity.
- Preserve externally supplied descriptions as written.
