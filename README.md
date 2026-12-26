# ws-ai

The `ws` AI plugin and its reusable WeenSpace catalog live in
[`WeenSpace/ws-ai`](https://github.com/WeenSpace/ws-ai). The catalog is source
content in GitHub, not embedded in the executable:

```text
catalog/agents/<name>/AGENT.md
catalog/skills/<name>/SKILL.md
catalog/rules/<name>.md
```

The initial original catalog focuses on software engineering. Agents, skills,
and rules are instructions for AI tools; they do not call a model themselves.
Review catalog content before installing it.

## Install selected GitHub content

Install the AI plugin, then use the active `ws` workspace:

```sh
ws plugin install ai --latest
ws ai catalog list
ws ai catalog add --agent principal-reviewer,test-engineer --skill testing --rule evidence
ws ai catalog update --agent principal-reviewer --rule evidence
ws ai catalog remove --agent principal-reviewer --rule evidence
```

Repeat selection flags or pass comma-separated names. Use `--all` instead of
names to select every item in the chosen Git ref:

```sh
ws ai catalog add --all
ws ai catalog add --skill testing --exclude-target cursor,gemini
ws -w ./project ai catalog add --agent principal-reviewer --target copilot
ws ai catalog add --agent principal-reviewer --ref v0.2.0
```

`--target` selects only the named tools; otherwise all five are selected, with
optional `--exclude-target`. `--ref` selects a branch, tag, or commit and
defaults to `main`. Fetching requires `git` and network access. The resolved
commit is printed. Named removal works offline; `remove --all` fetches the
chosen ref and selects its current entries, so it does not include items that
were deleted upstream. Use their names explicitly to remove them.

Workspace selection follows `-w`, `--workspace-profile`, the active profile,
or the current directory. `--all-workspaces` explicitly selects all profiles.
Items and workspaces are processed sequentially; failures are reported and
other operations may have completed.

| Target | Agent | Skill | Rule |
| --- | --- | --- | --- |
| Claude | `.claude/agents/<name>.md` | `.claude/skills/<name>/` | `.claude/rules/<name>.md` |
| Codex | managed section in `AGENTS.md` | `.agents/skills/<name>/` | managed section in `AGENTS.md` |
| Copilot | `.github/agents/<name>.agent.md` | `.github/skills/<name>/` | `.github/instructions/<name>.instructions.md` |
| Gemini | `.gemini/agents/<name>.md` | `.gemini/skills/<name>/` | managed section in `GEMINI.md` |
| Cursor | `.cursor/agents/<name>.md` | `.cursor/skills/<name>/` | `.cursor/rules/<name>.mdc` |

Codex agent exports are project instructions, not delegated subagents. Managed
sections preserve surrounding user content and allow multiple named items.
Other existing destination files or skill directories are not adopted or
overwritten. Management snapshots are stored in `.ws/ai/managed/` in the
workspace and contain copies of installed content. Preserve them: updates and
removal check them to protect local edits. `--force` permits replacing or
removing modified managed content, not unrelated content. Symbolic links are
rejected. Avoid concurrent edits or operations on the same managed items.

## Local catalog

The original `agent`, `skill`, and `rule` commands manage a separate local
catalog. Their `copy` operations are unmanaged and are not adopted by GitHub
catalog operations. `ws ai workspace add/update/remove` manages local catalog
items separately. Use command help for details.

## Development

Build and test independently with `cargo test --locked`. The release workflow
publishes raw assets named `ws-plugin-ai-<rust-target>` with `.exe` on Windows;
the host verifies the GitHub-provided SHA-256 digest before installation.
