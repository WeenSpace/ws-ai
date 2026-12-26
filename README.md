# ws-ai

The `ws` AI plugin and reusable WeenSpace content live in
[`WeenSpace/ws-ai`](https://github.com/WeenSpace/ws-ai). Content lives directly
in GitHub, not in the executable:

```text
agents/<name>/AGENT.md
skills/<name>/SKILL.md
rules/<name>.md
kits/<name>.toml
```

The initial original content focuses on software engineering. Agents, skills,
and rules are instructions for AI tools; they do not call a model themselves.
Review content before installing it.

## Install selected GitHub content

Install the AI plugin, then use the active `ws` workspace:

```sh
ws plugin install ai --latest
ws ai list
ws ai list --search security
ws ai validate
ws ai add --agent principal-reviewer,test-engineer --skill testing --rule evidence
ws ai update --agent principal-reviewer --rule evidence
ws ai remove --agent principal-reviewer --rule evidence
```

Repeat selection flags or pass comma-separated names. Use `--all` instead of
names to select every item in the chosen Git ref:

```sh
ws ai add --all
ws ai add --kit software-engineering --dry-run
ws ai add --kit engineering-review --exclude-target cursor,gemini
ws -w ./project ai add --agent principal-reviewer --target copilot
ws ai add --agent principal-reviewer --ref v0.3.0
```

Kits are declarative groups of named agents, skills, and rules, stored in the
repository. Combine `--kit` with item selections or select several kits.
`--dry-run` previews destinations and known conflicts without changing the
workspace; permissions and concurrent changes can still cause an actual run to
fail. It is also available for update and removal.

`--target` selects only the named tools; otherwise all five are selected, with
optional `--exclude-target`. `--ref` selects a branch, tag, or commit and
defaults to `main`. Fetching requires `git` and network access. The resolved
commit is printed. Named removal works offline. Removal with `--all` or
`--kit` fetches the chosen ref and selects its current entries; items removed
from the ref or kit must be removed explicitly by name.

The layout changed in v0.3.0: upgrade older plugins before using the current
`main` branch. This version can also read the older v0.2.0 Git ref.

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

## Local library

The original `agent`, `skill`, and `rule` commands manage a separate local
library. Their `copy` operations are unmanaged and are not adopted by GitHub
operations. `ws ai workspace add/update/remove` manages local items separately.
Use command help for details.

## Development

Run `ws ai validate --local .` in a checkout to check item metadata, bodies,
symlinks, and kit references. Build and test independently with
`cargo test --locked`. The release workflow
publishes raw assets named `ws-plugin-ai-<rust-target>` with `.exe` on Windows;
the host verifies the GitHub-provided SHA-256 digest before installation.
