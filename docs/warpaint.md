# Warpaint

Warpaint paints every color the TUI shows from one data pack. Widgets paint tokens, never
pack colors; the binder resolves every cell as the frame is flushed.

## Vocabulary

`codex-rs/tui/src/warpaint/paint.rs` declares four families: grounds, what a cell is
painted on; figures, text and glyphs painted over a ground; brackets, the strokes in the
transcript's gutter that mark the model's context and say who spoke it; and syntax classes, which only the scope theme names. One macro per family emits the enum, the table a pack must fill and the
family's token range. Three ramps complete a pack: `livery` for thread identities, `heat` for
activity, and `terminal`, tool output's sixteen colors in xterm order.

`warpaint/pairs.rs` declares every ground each figure, syntax class and ramp is painted on;
whatever the scope theme paints is declared over code's grounds as well, since highlighted
code lands there. Its `roles_json_matches_the_declaration` test writes the vocabulary and those
pairs to `scripts/warpaint/roles.json`, and the generator reads nothing else, so the vocabulary
has one source. A call site that paints a figure on a new ground extends its list first.

## Binding

A token is a `Color::Indexed` value in a reserved range. Cells hold tokens, so no cell, not
even a committed transcript cell, ever holds a pack color, and wearing another pack repaints
everything on the next frame. `custom_terminal.rs` binds each frame in place before diffing
it against the screen; `insert_history.rs` binds history lines before writing them. A bound
frame never meets the binder again: at 256 colors its xterm indices can equal tokens, so the
editor handoff repaints the frame on screen through `Terminal::replay`, which first publishes
the pack's ink and canvas again over the default colors the handoff gave back. The binder
(`warpaint/bind.rs`) resolves:

- tokens to the pack's colors, exact in truecolor and the nearest fixed xterm color at 256;
- upstream's named chrome colors to the figures they stand for: red to failure, green to
  success, yellow to caution, blue to link, magenta to accent, cyan to info, gray, dark gray
  and white to the ink ladder; a named background to the terminal ramp's color;
- green and red text over a diff line's ground to the diff figures, which are proven there,
  rather than to success and failure;
- dimmed ink to the faint ink, so the proof rather than the terminal decides how faint;
- bold default ink on the client's grounds, the canvas, dais and prompt, to the label: upstream's
  titles, keys and emphasis there. Lines the client quotes, such as tool output and every
  speaker's words in the transcript, carry the ink itself, so a quoted bold is never taken for a
  label;
- tool output, which `codex-ansi-escape` quarantines at ingestion: its palette colors become
  indices below 16, resolved through the terminal ramp, and its extended colors become RGB;
- RGB literals, unchanged in truecolor and quantized at 256;
- the pack's style: a syntax class's modifiers, bold or italic, added wherever the class is a
  cell's foreground, at every depth and over the modifiers the cell and the depth already
  carry. Captures are taken before binding, so they never carry style, and a preview or cancel
  restyles everything on the next frame as it recolors it. A terminal that draws bold as bright
  may brighten a bold class at sixteen colors.

At sixteen colors, tokens use the terminal's ANSI palette and modifiers. At unknown depth
(including `FORCE_COLOR=0`), the binder resets foreground, background and underline colors
in both frames and scrollback. Modifiers survive, including reverse video for selection.

At 256 colors `best_color` and contrast correction return RGB and leave quantization to
the binder. Upstream's light-terminal diff gutter still paints fixed indices, one of them
inside the livery's range; every pack is dark, so it is never drawn.

## Investiture

While a pack is worn its ink and canvas are the terminal's default colors, so window padding,
cleared rows and tool output's resets match the page. They are published over OSC 10 and 11
with the first frame after startup reports the terminal's own colors, and those colors are
restored whenever the TUI lets go of the screen. A terminal that reports no colors cannot be
restored and is never invested; the binder paints ink and canvas into every cell instead. A
process that re-executes itself restores them first, so its successor reads the terminal's
own. Where packs are not shown, upstream reads the terminal's own colors as the defaults.

## Upstream seams

Upstream sees packs as syntax themes. `[tui] theme` names a pack; `render/highlight.rs`
resolves theme names to packs, and a pack's scope theme maps TextMate scopes to tokens, so
syntax colors bind like everything else; `/theme` lists, previews and restores packs through
upstream's picker. The pack worn is the one the active syntax theme was resolved from; a theme
that is no pack's, such as upstream's `Theme::default()`, leaves the pack worn before it.
Warpaint follows upstream's theme revision rather than being told, so lazy initialization,
previews and cancel-restore cannot leave the two apart. `terminal_palette.rs` reports the
pack's ink and canvas as the default colors.

Upstream's palette helpers decide whether to compute a color. Where they settle on an RGB
or fixed index, the role's token replaces it (`Figure::repaint`, `Ground::repaint`); where
they fall back to the terminal's palette, that choice stands. So `style.rs` repaints its fills, accent, secondary and selection; `diff_render.rs` its two line backgrounds;
the pickers their active tab and the resume picker its rows; the activity chart replaces a
gradient it would show with the heat ramp. Explicit tokens and ink pass through
`readable_color_on` even at sixteen colors, but not at unknown depth. Markdown headings, whose lines carry their speaker's
ink, name the label themselves. Thread colors come from `warpaint/livery.rs`, mounted as
`thread_color`.

Animated flourishes are aesthetic isolates: the shimmers, the composer's sparkle and effort
ignition and the empty state's animation paint their own art, which no pack repaints; their
contrast with the pack is the point. Those that blend over a painted cell read its token's color
through `warpaint::rgb`.

## Pipeline

`docs/diagrams/warpaint.mmd` draws the whole arrangement. The fork's terminal renderer
draws a smaller flowchart grammar than Mermaid's and rejects `subgraph`, so render it with
`scripts/mermaid-render docs/diagrams/warpaint.mmd --pack <pack>`.

| Artifact | Role |
|---|---|
| `scripts/warpaint/specs/<pack>.toml` | the spec: ground, ink, voice, authored hues, livery; ranks, gain, surfaces, terminal floor and style where it restates them |
| `scripts/warpaint/smelt.py` | the gate and generator: spec to pack and proof; a uv script locked by `smelt.py.lock` |
| `scripts/warpaint/appearance.py` | the appearance frame: CAM16, APCA, dichromacy |
| `scripts/warpaint/laws.py` | the doctrine and every law, from spec to roles and ramps |
| `scripts/warpaint/proof.py` | every declared pair, distinctness rule and ramp law, checked |
| `scripts/warpaint/vocabulary.py` | the vocabulary and pairs, read from `roles.json` |
| `codex-rs/tui/src/warpaint/packs/<pack>.toml` | the generated pack |
| `scripts/warpaint/proofs/<pack>.md` | every role's appearance and 256-color projection, Lc over every declared ground, distinctness |
| `scripts/warpaint/swatch.py`, `flip.py` | render a capture, a chip sheet, a contact sheet or a flip page under any pack |
| `scripts/warpaint/captures/<frame>.json` | live frames of a fabricated conversation, exported before binding by `just warpaint-capture` |

To compare part of a frame, pass `--rows FIRST:LAST` (one-based, inclusive) and a positive
`--scale` to `render` or `contact`. The window excludes the contact sheet's pack labels.

```sh
p=codex-rs/tui/src/warpaint/packs
scripts/warpaint/swatch.py contact --packs "$p/slag.toml" "$p/eclipse.toml" \
  --capture scripts/warpaint/captures/conversation.json --rows 12:28 --scale 0.5 --out swatch.png
```

A spec makes the decisions that give a palette its character and nothing else: the ground's
hue, colorfulness and lightness; the ink's contrast; the voice's colorfulness,
`lean` and `naturalism`; and the hue of each authored role. Every color is derived from them
by law.

A spec may restate how its code speaks and how its surfaces are built, and its proof states
each restatement beside the doctrine's value:

| table | restates |
|---|---|
| `[ranks.<name>]` | syntax classes `members` re-levelled out of the voice: read at `lc` over their own ground where the voice reads at 55, asking `gain` times the voice's colorfulness, with their own `naturalism`. `least` is the dE the rank's voice classes stand apart, 9 unless stated; at 0 the rank is one tone, told from the others by level alone. |
| `[voice] least` | the dE the voice classes no rank holds stand apart, 9 unless stated |
| `[gain]` | each family's colorfulness: `signal`, `diff`, `terminal`, `comment` and `code` as multiples of the voice's (1, 1, 1, 0.4, 0.6) |
| `[surfaces]` | the elevations `dais`, `selection_rise` and `prompt_rise` (5, 9, 9.5 J') and the tints `selection_tint`, `diff_tint` and `prompt_tint` (9, 22, 2.25 M) |
| `[label]` | the label's `hue`, `colorfulness` and `contrast` |
| `[brackets]` | a bracket's hue, authored rather than sought, and `lc`, the Lc authored brackets read at over the canvas (55): each is as colorful as the gamut allows there and joins the livery where the spec puts it, while the other brackets keep their order round the circle among the rest |
| `[tab]` | the open tab's `hue`, `colorfulness` and `contrast` |
| `[terminal] least` | the dE tool output's hues, and their brights, stand apart (10) |
| `[style]` | modifiers, `bold` or `italic`, for syntax classes; the pack carries them for the binder |

Colors are constructed in the Hellwig-Fairchild 2022 revision of CAM16 with the
Hellwig-Stolitzka-Fairchild Helmholtz-Kohlrausch term, as apparent lightness, colorfulness and
hue, under fixed viewing conditions: a D65 panel at 100 cd/m² in a dim room, a dark interface
as the adapting field, and an IPS panel's glow at black added to every color it shows.
Distances are CAM16-UCS; legibility is APCA-W3 0.98G, which unlike the WCAG 2.x ratio reads
light text on a dark ground correctly.

- Surfaces are the canvas's material raised or recessed in equal perceptual steps at constant
  hue and saturation. The selection bar is that material tinted toward the accent; diff bands
  take their ink's hue outright. Every surface stands 2 dE from every other.
- The transcript lies on the canvas, and a bracket in its gutter stands beside the words the
  model's context holds and says who spoke them: the response, this thread's words to the user;
  a message, other agents' words; a call, the verbatim input of a tool call; the reasoning; the
  prompt, the user's words; and the harness, tool output, injected context and whatever else
  the harness says in the user's stead. Headings, summaries, the client's projections of a call
  and its notices hang none, so a bracket begins at its first word; a view that reflows words
  the model saw keeps their bracket. A fold is a hollow triangle in the same column. The brackets keep
  that order round the hue circle, nearest 30, 95, 125, 150, 240 and 300 degrees from reasoning
  to harness, and wear the livery's colors, so a palette marks its speakers only in colors it
  already has: of the identities at 12 M or more, they take the assignment that keeps their
  order and strays least, summed, from those hues. A speaker's color is also a thread's.
- The prompt ground, beneath the composer and the panels that open in its place, is the
  canvas's material raised 9.5 J' and tinted 2.25 M toward the prompt bracket's hue: the user's
  own surface.
- Labels, the chrome's bold words (titles, the keys a hint names, Markdown headings), speak in
  a pale tint of the accent: its hue at 9 M, 3 Lc beneath the ink's contrast, unless a spec's
  `[label]` states otherwise. Bold carries the rest of their prominence, and no label reads
  above Lc 95 over the canvas. The feed's headings are the ink, bold, since a hue would claim a
  meaning they lack; a heading that names its speaker, as User and Response do, wears the
  speaker's bracket. Only work still running wears the accent, and a verb that reports a
  failure or an interruption the failure figure. An open disclosure tab reads between the faint
  ink of the tabs beside it and the label: the accent's hue at 15 M, halfway between their
  contrasts, underlined rather than bold, unless a spec's `[tab]` states otherwise. Neither
  label nor tab may take a hue between 105 and 180 degrees, green from its yellow edge to teal,
  which the active thread's dot wears: a finished feed would read as one still at work.
- The ink carries no hue: body text, and the muted, faint and selected ink beneath it, are grays
  equal in every channel, not the frame's neutral, which its partial adaptation warms.
  Punctuation no rank holds speaks in such a gray; a variable no rank holds asks 6 M of its hue,
  the ground's unless the spec names one.
- The ink ladder is solved to APCA tiers. Every text role is lifted until it clears its floor
  over every ground the TUI paints it on; `composition` in `laws.py` holds the floors, the TUI's
  declaration in `roles.json` names the pairs, and the proof checks every declared pair. A
  declared pair without a floor is a fault.
- Chromatic roles speak in one voice, rings at one apparent lightness each: a text ring for
  the accent, links, diff ink and syntax, a deeper signal ring for status, which the TUI paints
  bold, and a terminal ring for tool output's six hues, whose brights stand above it. A ring is lifted as a whole until its worst composition clears its floor.
  `lean` concentrates colorfulness on the accent; `naturalism` lets each hue leave the common
  lightness toward its own natural lightness, so 0 is a strict iso-lightness ring. Status and
  diff colors are exempt from `lean`: character may not quiet a meaning.
- Colorfulness yields to the sRGB gamut; lightness and hue never do, and the proof reports
  every yield.
- Status and diff hues stay inside windows that carry learned meaning, and must stay apart for
  protan and deutan observers as well as trichromats. Diff ink defaults to lime against rose,
  the pair that survives dichromacy.
- Syntax classes at one level stand 9 dE apart, or a rank's or the voice's stated least; classes
  at different levels stand 9 apart or 5 Lc apart over the canvas, told apart by level.
- Inline code is solved alone at a fraction of the voice's colorfulness and set apart from
  prose: 10 dE from the ink, or beneath it by value, 5 Lc below it over the canvas. Comments,
  punctuation and variables stand 5 dE apart, unless both sit beneath prose by value, where
  they may share a tone.
- Heat rises from the faintest mark that clears the rule's floor to the accent, in steps the
  eye can tell apart.
- Tool output's sixteen colors keep their meaning, red is red and cyan is cyan, but are solved
  against the pack's grounds; the neutrals are the pack's own grounds and inks.
- The livery maximizes its least pairwise distance and keeps away from the status colors. A bracket
  a spec authors joins it where the spec puts it, and the proof advises when that is near one.
- The canvas may be tinted, analogous to the accent or not, up to a colorfulness ceiling that
  admits the canonical dark grounds.

`smelt.py --check` fails on a fault: a ground, contrast, window or distinctness law that a pack breaks.

## Changing a palette

Edit the spec, run `scripts/warpaint/smelt.py`, re-swatch, and look at the result. A generated
pack must not be edited: the value would be unprovable and the next smelt would overwrite it.
`just warpaint-check` fails when a pack or proof has drifted from its spec, a pack breaks the
doctrine, or a capture shows chrome no pack paints: a literal color, or bold default ink on the
client's grounds. When the TUI's painting changes, `just warpaint-capture` re-exports the captures.

A new pack is a spec file and an entry in `EMBEDDED` in `warpaint/pack.rs`; the
`embedded_packs_are_the_pack_directory` test fails until both exist. Nine packs ship: crucible,
eclipse, magnetar, prominence, pyrope, shadow-play, slag, sodium and uranium. The default is
`slag`; a default that names no embedded pack fails the build, and an embedded pack that fails
to parse stops the TUI at startup rather than leave it wearing a pack nobody chose.
