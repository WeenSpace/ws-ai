# ws-awesome

The `ws` AI plugin and reusable WeenSpace content live in
[`WeenSpace/ws-awesome`](https://github.com/WeenSpace/ws-awesome). Content lives directly
in GitHub, not in the executable:

```text
ai/agents/<name>/AGENT.md
ai/skills/<name>/SKILL.md
ai/rules/<name>.md
ai/kits/<name>.toml
ai/{hooks,harness,automation}/<name>/bundle.toml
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
ws ai list --files
ws ai add --hook change-check --harness engineering --automation workspace-check --workspaces dev,prod --dry-run
ws ai add --file hooks/change-check/scripts --workspaces dev,prod --target claude
ws ai update --hook change-check --workspaces dev,prod --target claude
ws ai remove --hook change-check --workspaces dev,prod --target claude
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
commit is printed. Named agent, skill, and rule removal works offline. Bundle,
nested-file, `--all`, and `--kit` removal fetch the chosen ref and select its
current entries; use the original ref for bundle files that have since moved.

The `ai/` layout requires the updated plugin in this branch. Existing released
plugins through v0.3.1 cannot read it from `main`; until an updated release is
published and installed, use `--ref v0.3.1` with those plugins. The updated
plugin also reads the older root and `catalog/` layouts.

Workspace selection follows `-w`, `--workspace-profile`, the active profile,
or the current directory. `--workspaces dev,prod` selects specific registered
names; it can also be repeated. `--all-workspaces` selects all profiles.
Items and workspaces are processed sequentially; failures are reported and
other operations may have completed.

`--file CATEGORY/NAME/PATH` selects a nested file or directory from a bundle
or a skill. Run `ws ai list --files` to see selectors. A partial skill copy
does not install the rest of the skill or automatically supply `SKILL.md`;
do not mix partial-file management with a whole managed skill at the same
destination. Bundle and nested-file removal fetch the selected `--ref`, so use
the original ref to remove files that no longer exist in the current ref.

### Bundles

Each named bundle contains a `bundle.toml` and source files beneath the same
directory. A manifest can map one source file to several destinations:

```toml
name = "example"
description = "Describe what this bundle provides."

[[files]]
source = "scripts/check.sh"
destination = ".claude/hooks/check.sh"
target = "claude"
```

`target` is optional for shared files; supported values are `claude`, `codex`,
`copilot`, `gemini`, and `cursor`. Paths are relative and cannot escape their
roots, use symbolic links, or write Git internals or ws management records.
Kits may reference bundles with `hooks`, `harnesses`, and `automation` arrays.
Duplicate selected destinations are rejected. Scripts retain executable
permissions on Unix.

The CLI only copies files; it does not run or register hooks. Review bundles
before installation: copied configuration or workflow files can cause tools
or services to execute code later. The included `change-check` hook script is
not registered automatically. `--force` applies only to previously managed files.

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
