This is a count estimator, not an encoder. `o200k.dawg` recognizes the
199,998 ordinary tokens of OpenAI's public `o200k_base` vocabulary; it stores
neither ranks nor token IDs. Regenerate it with
`python3 scripts/pack_o200k.py INPUT OUTPUT`, where INPUT is
`assets/o200k_base.tiktoken` from the workspace's tiktoken-rs dependency.
The script pins and checks both SHA-256 digests. No network or training data is needed.

The four rows of nine Q6 control scores are fit on 24,558 public/synthetic
samples (upstream Codex, CPython, public translations, generated code and logs).
Private chats were used only to evaluate errors. Ordinary inputs sample 8 × 128
bytes; when ≥1/8 of the input bytes have their high bit set the sample grows
to 16 × 256 bytes. Greedy matching is not BPE, even for short inputs.
Use the real tokenizer for exact o200k contracts, provider receipts for usage,
and byte counts for byte-limited truncation.
