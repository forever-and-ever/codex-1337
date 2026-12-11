# SGR thumb mouse buttons

This is crossterm 0.29.0 from the OpenAI fork at
[dba8a0c326f197ff20ad2653cbecd736eb8374d0](https://github.com/openai-oss-forks/crossterm/tree/dba8a0c326f197ff20ad2653cbecd736eb8374d0),
the revision previously pinned by Codex. The MIT license is retained.
Release automation and standalone documentation assets are omitted. The
repository formatter skips these sources to preserve the upstream bytes.

The workspace excludes this package from membership and patches crates.io
crossterm to this path. The Unix mouse parser decodes button codes 128 and
129 as Back and Forward, including SGR releases, drag, and modifiers.
Horizontal wheel codes 66 and 67 retain their existing meanings.

Run the parser regression with
`just test --profile default --manifest-path vendor/crossterm/Cargo.toml -p crossterm --locked --lib test_parse_sgr_mouse_thumb_buttons_and_horizontal_scroll`.
Remove this vendor when the pinned dependency can provide distinct Back and
Forward events with the same wire semantics.
