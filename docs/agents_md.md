# AGENTS.md

[Standard instruction discovery](https://developers.openai.com/codex/guides/agents-md/) selects one file per directory.

## Clone-local instructions

For rules that belong to one trusted Git clone, edit the file at:

```sh
git rev-parse --path-format=absolute --git-path info/AGENTS.md
```

Branches and linked worktrees share it. Git doesn’t commit or push it.
A separate clone gets its own file. Over SSH, edit the backend’s clone.

Codex reads this regular file after the root instructions and before
subdirectory instructions, even if the root has no instruction file.
The usual project byte limit applies. Its contents go to the model and
can appear in chat history. Don’t put secrets here.
