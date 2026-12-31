# Configuration Guide

[Back to the quickstart](../README.md#quickstart) | [Benchmarks](benchmarks.md)

DiffNib uses Git config for provider selection and repo rules, and the OS
credential store for saved API keys. This guide covers repository-local and
global setup without changing how you stage or review commits.

- [Installation](#install)
- [Guided setup](#guided-setup)
- [Providers and authentication](#providers)
- [Saved API keys](#save-an-api-key-once)
- [Claude Code models](#claude-code) and [Codex CLI models](#codex-cli)
- [All configuration settings](#configuration)
- [Commit style and tickets](#commit-style-and-tickets)
- [Local preview](#local-preview)
- [Privacy and execution](#privacy-and-execution)
- [Development](#development)

## Install

Requires Git 2.31 or newer and a POSIX shell for the hook (macOS, Linux, or Git Bash on Windows).

### Prebuilt Binary

Each [release](https://github.com/builtafterhours/diffnib/releases) has binaries for:

| Platform | Archive |
| --- | --- |
| macOS, Apple silicon and Intel | `diffnib-<version>-universal2-apple-darwin.tar.gz` |
| Linux x86_64, any distribution (static) | `diffnib-<version>-x86_64-unknown-linux-musl.tar.gz` |
| Linux arm64, any distribution (static) | `diffnib-<version>-aarch64-unknown-linux-musl.tar.gz` |
| Windows x86_64 | `diffnib-<version>-x86_64-pc-windows-gnu.zip` (or `.tar.gz`) |

`install.sh` picks the right archive, verifies it against the release's
`SHA256SUMS`, and installs it. It uses the GitHub CLI when signed in and
otherwise curl or wget:

```sh
sh install.sh                          # latest release into ~/.local/bin
sh install.sh --version 0.2.0          # a specific release
sh install.sh --dir /usr/local/bin     # or set DIFFNIB_INSTALL_DIR
```

Run it again to upgrade. To install by hand, extract the archive and put
`diffnib` (`diffnib.exe` on Windows) anywhere on your `PATH`. The Linux binaries
include their own D-Bus client, so saved API keys work without extra packages
wherever a Secret Service (GNOME Keyring, KWallet) is running.

### From Source

Requires Rust/Cargo (edition 2024) and a C compiler. On Linux, either install
the D-Bus development libraries and `pkg-config` (for example, `libdbus-1-dev`
and `pkg-config` on Debian), or add `--features vendored` to build libdbus from
source instead.

```sh
cargo install --path /path/to/diffnib --locked
```

## Guided Setup

```sh
cd /path/to/your/repo
diffnib setup
```

Setup asks whether to cover this repository or all of them, which provider and
model to use, and, where there is a choice, where the hook should go. It then
lists every change and makes none until you answer yes. Running it again updates
what is there, which is also how to change provider or repair the hook after
moving the `diffnib` executable.

To skip the questions, give the answers as options:

```sh
diffnib setup --repo --yes --provider claude-code --model haiku
diffnib setup --global --yes --provider anthropic --model claude-haiku-5-5
diffnib setup --repo --yes --dry-run      # Show the changes only.
```

### Choosing a model

Run `diffnib setup` again to change models. For example, `diffnib setup --repo
--provider codex` goes straight to Codex for this repository. Pick a number,
type a model ID, or press Enter to accept the suggestion in brackets. Use
`n` and `p` for more pages. Where available, `0` removes the model at this
scope. Check the displayed fallback because a global setting can still apply.

| Provider | Where the list comes from |
| --- | --- |
| Claude Code | The installed CLI's initialisation response, including aliases such as `haiku` |
| Codex | Visible entries from `codex debug models`, which can include bundled models |
| Grok Build CLI | IDs reported by `grok models` |
| Grok Build API and `cursor` | [Cloud Agents models and variants](https://docs.grok.com/build/agents-window/cloud-agent/api/endpoints#list-models), excluding variants that require Max Mode |
| Anthropic API | [Models available to your API key](https://platform.claude.com/docs/en/api/models/list) |
| OpenAI API | [Organisation model list](https://developers.openai.com/api/reference/resources/models/methods/list), filtering out common non-text models by name |

Setup requests the list before showing the plan. It sends no diff, history or
generation prompt. For API providers it uses the environment key or saved key.
If neither exists you can enter one at a hidden prompt. Setup uses it immediately
for the lookup and saves it only after a successful lookup and your approval.
If you decline, you can still type a model ID and use `diffnib auth login` later.

A listed model may still require additional access or be incompatible with the
generation endpoint. CLI versions can differ. If a lookup fails or times out
after eight seconds, type the model ID manually. `--model`, `--dry-run` and
`--yes` skip discovery. Commits never request a model list.

### One Repository

Setup finds what the repository uses for its hooks:

| The repository uses | The hook file DiffNib can use |
| --- | --- |
| `.git/hooks` | `.git/hooks/prepare-commit-msg` |
| `core.hooksPath`, such as `.githooks` | `prepare-commit-msg` in that directory |
| Husky | `.husky/prepare-commit-msg` |
| pre-commit, with its own `prepare-commit-msg` hook | `prepare-commit-msg.legacy`, which pre-commit runs first and keeps when it is installed again |
| Lefthook | a new `lefthook-local.yml`; run `lefthook install` afterwards |

An existing shell hook keeps all its lines. DiffNib adds its own between
`# >>> diffnib >>>` and `# <<< diffnib <<<`, near the top so that an early `exit`
does not skip them. Setup refuses, and changes nothing, when the hook is written
in another language, is a symlink, or is not executable, and when
`lefthook-local.yml` already exists.

With Git 2.54 or newer there is a second way, `--via config`: a hook in this
clone's own Git configuration (`hook.diffnib.command`). Git runs it as well as
the repository's hooks, whatever manages them, and no hook file changes. Setup
recommends it when a hook file already exists or is shared with other people. A
program that brings its own older Git, as some Git GUIs do, ignores it; choose
`--via file` for those.

**Personal hooks.** For a named hook that lives entirely in your local Git
configuration, use `diffnib setup --repo --via config` on Git 2.54 or newer.
Git registers `hook.diffnib` for the `prepare-commit-msg` event. Your team can
keep using its existing pre-commit checks without installing DiffNib.

File-based hooks must use the name Git or the hook manager expects. When
`setup` or `install` creates a personal file in the working tree, DiffNib adds
a marked rule for just that path to `.git/info/exclude` if needed. For example,
`/.githooks/prepare-commit-msg` leaves `.githooks/pre-commit` visible. The same
applies to a personal Husky script or `lefthook-local.yml`. No rule is needed
inside `.git/hooks`. DiffNib never edits the team's `.gitignore` or hides an
existing team hook. If a repository rule explicitly includes the new file,
DiffNib refuses that file installation and rolls back its local rule.

`git add .` skips ignored files. Avoid force-adding a personal hook, which
can contain your local executable path. Uninstall removes DiffNib's rule
with the file unless another linked worktree still has that path.

**Files you share.** A hook file that is committed with the repository never
holds a path from your computer. Its lines do nothing unless `diffnib.enabled` is
true in the Git configuration of the person committing, so nobody's changes are
sent to a provider because you committed the file. Setup turns it on for you;
other people run `diffnib setup` themselves. These lines find `diffnib` on `PATH`.

If the repository has a `.githooks` directory that Git is not using, setup says so
and leaves it off: turning it on would run all of its hooks.

### All Repositories

`diffnib setup --global` covers the repositories you have and those you clone
later. It opts all of them into sending staged patches to your provider.

- **Git 2.54 or newer:** the hook goes in your global Git configuration. Every
  repository keeps its own hooks, and `core.hooksPath` does not change.
- **Older Git:** if you already have a global `core.hooksPath`, DiffNib joins the
  hook there. Otherwise it creates `~/.config/diffnib/hooks` (under
  `XDG_CONFIG_HOME` if that is set) and points `core.hooksPath` at it. Git then stops looking in each
  repository's `.git/hooks`, so the directory has a small script for each hook that
  passes it on. The exception is `push-to-checkout`, because having that hook at
  all changes how Git handles a push. A repository with its own `core.hooksPath`,
  as Husky sets, does not use the directory: run `diffnib setup --repo` there.

A repository's own `diffnib.*` settings win over the global ones. To leave one
repository out:

```sh
git config diffnib.enabled false
```

### Undo

```sh
diffnib uninstall             # This repository.
diffnib uninstall --global    # The setup for all repositories.
```

Both keep your provider and model settings and saved keys, and leave other hooks
as they were. If DiffNib's lines are committed in a shared hook file, uninstall
opts you out and leaves the file for the others.

### Install Without Questions Or Merging

`diffnib install` writes the hook to the directory Git uses and saves `--provider`
and `--model` in the repository's Git configuration. It refuses to touch any hook
or symlink that is already there. To call DiffNib from a hook you maintain
yourself, add `diffnib hook "$@"` to it.

## Providers

| Provider | Authentication | Model |
| --- | --- | --- |
| `claude-code` (default) | Existing `claude` CLI login | CLI default, or `--model` |
| `anthropic` | Saved OS credential or `ANTHROPIC_API_KEY` | Required |
| `codex` | Existing `codex` CLI login | CLI default, or `--model` |
| `openai` | Saved OS credential or `OPENAI_API_KEY` | Required |
| `grok-build` | Existing `grok` CLI login | CLI default, or `--model` |
| `grok-build-api` | Saved OS credential or `GROK_BUILD_API_KEY` | Cloud Agents default, or `--model` |
| `cursor` (legacy) | Same saved key or `CURSOR_API_KEY` | Same Cloud Agents API |

Use a current Claude Code CLI supporting `--safe-mode` and a current Codex CLI
supporting `--ignore-user-config` and `--ignore-rules`. Authenticate each CLI
before using the hook. The CLI providers use their own login mechanism; DiffNib
does not extract or reuse their OAuth tokens for API requests. On Windows, DiffNib
starts `claude`, `codex` and `grok` from an `.exe` or `.cmd` file found on PATH, so a CLI
installed through npm, which is a `.cmd` file, works.

### Save An API Key Once

No shell export is needed for normal use. Run this in your terminal and paste
the API key at the hidden prompt (not here in chat or as a command argument):

```sh
diffnib auth login --provider anthropic
diffnib auth status --provider anthropic

# With your provider/model configured and the hook installed:
git add .
git commit
```

The key is saved in your OS credential store: macOS Keychain, Windows Credential
Manager, or a Secret Service-compatible store on Linux/BSD. The entry's service
is `diffnib` and its account is the provider name (`anthropic`, `openai`, or
`cursor`). One key per API provider is shared across your repositories for your
OS user account. It is not saved in the repository, Git config, or a plaintext
credentials file. Run login again to replace that provider's saved key.

```sh
diffnib auth login --provider openai
diffnib auth login --provider cursor
diffnib auth logout --provider anthropic
```

`status` reports only the effective credential source, never the secret, and
does not verify API access or make a paid request. `logout` removes the saved
credential, not any environment override. Claude Code and Codex CLI continue
using their own existing logins; these auth commands apply only to API providers.

For automation, `auth login --provider anthropic --stdin` reads a single key
from a pipe (for example, from a secret manager), allowing one trailing LF/CRLF.
Avoid putting keys in literal shell commands, shell history, or command arguments.
Empty, multiline, whitespace-containing, and oversized keys are rejected without
printing them. Saving a key does not test whether it is valid with the provider.

Credential precedence is **environment variable first, OS credential store
second**. `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, and `CURSOR_API_KEY` remain
supported for CI and temporary overrides. An invalid or empty environment value
is an error, not a silent fallback: unset it to use the saved key.

```sh
unset ANTHROPIC_API_KEY
diffnib auth status --provider anthropic
```

Your credential store must be unlocked and accessible to the process running
Git. macOS may request Keychain access, particularly after an executable update;
approve access only for your trusted DiffNib executable. Linux requires a running
Secret Service and a user D-Bus session. Headless CI should use environment keys.
Generation never asks for a key interactively: missing or inaccessible credentials
produce an error, and the hook preserves the normal editor workflow. There is no
plaintext fallback. Other unsupported platforms can still use environment keys.

### Claude Code

Authenticate using `claude auth login`, then select `claude-code` (not
`anthropic`, which uses an API key and separate API access).

```sh
# Save provider and model for the current repository and install its hook.
diffnib install --provider claude-code --model sonnet

# Change a saved model without reinstalling the hook.
git config --local diffnib.model haiku
git config --local diffnib.model opus

# Preview with a one-off model override; does not change saved settings.
diffnib generate --provider claude-code --model sonnet

# Or set defaults for every repository without a local override.
git config --global diffnib.provider claude-code
git config --global diffnib.model sonnet
```

`sonnet`, `haiku`, and `opus` are Claude Code model aliases, not pinned versions.
You can instead pass a full model ID supported by your account to pin a version.
See [Claude Code model configuration](https://code.claude.com/docs/en/model-config).
DiffNib passes this value as `claude --model`. It runs Claude Code in safe mode,
so do not rely on your normal project/user customizations for model selection;
set `diffnib.model` explicitly. With no saved model, DiffNib omits `--model` and
Claude Code resolves its own default under that invocation's environment/policy.

### Codex CLI

Authenticate using `codex login`, then select `codex` (not `openai`, which uses
a saved OpenAI API key or `OPENAI_API_KEY` directly). Replace `YOUR_CODEX_MODEL_ID`
below with an exact model ID supported by your Codex account and installed CLI. Consult the
[official OpenAI documentation](https://developers.openai.com/codex/models)
for model availability; a Claude alias such as `sonnet` is not a Codex model ID.

```sh
# Save provider and model for the current repository and install its hook.
diffnib install --provider codex --model YOUR_CODEX_MODEL_ID

# Change the model later without reinstalling.
git config --local diffnib.model YOUR_CODEX_MODEL_ID

# Preview a specific provider/model without changing saved settings.
diffnib generate --provider codex --model YOUR_CODEX_MODEL_ID

# Or choose machine-wide defaults for repositories without local overrides.
git config --global diffnib.provider codex
git config --global diffnib.model YOUR_CODEX_MODEL_ID
```

DiffNib forwards the model to `codex exec --model`. It deliberately uses
`--ignore-user-config` and `--ignore-rules`: your usual model setting in
`~/.codex/config.toml` is **not** used by this integration. Set the model through
DiffNib's Git configuration or `generate --model`, not through that file.
Without a saved model, the installed CLI chooses its default with user config
ignored. Stored CLI authentication is still used.

### Grok Build

Choose one of these setups for standard Composer 2.5. Quote the brackets so
your shell passes them literally. A bare `composer-2.5` can default to Fast.

```sh
# Local CLI: check the models available to your account.
grok login
grok models
diffnib install --provider grok-build --model 'composer-2.5[fast=false]'

# Alternatively, use the Cloud Agents API.
diffnib auth login --provider grok-build-api
diffnib install --provider grok-build-api --model 'composer-2.5[fast=false]'
```

In guided setup, the Cloud Agents list shows Standard and Fast separately when
the provider advertises these variants. For example, choosing Standard for
Composer 2.5 saves `composer-2.5[fast=false]`. A bare model ID leaves the
variant up to the provider.

The CLI runs `grok -p` in a temporary directory and receives the prompt on
stdin. DiffNib passes the model string unchanged; check that your CLI version
supports the requested variant. The API sends `fast=false` as a model parameter.
Neither option retries with a different model. Use `generate` instead of
`install` to preview a message for staged changes.

Existing `cursor` configurations still work. Both API names share the saved
`cursor` credential. Each checks its own environment variable first, then the
other name's variable, then the saved key. Logging out of either removes the
shared saved key.

### API Providers And Cursor

The CLI integrations above are separate from the API integrations below. API
model IDs and account access need not match what a CLI subscription provides.
Replace the uppercase model placeholders with IDs supported by that provider.

```sh
# Preview without installing a hook or changing a commit message.
diffnib generate --provider claude-code
diffnib generate --provider codex

# Use an exact model ID available to your API account.
diffnib auth login --provider anthropic
diffnib install --provider anthropic --model YOUR_CLAUDE_MODEL_ID

diffnib auth login --provider openai
diffnib install --provider openai --model YOUR_OPENAI_MODEL_ID

diffnib auth login --provider cursor
git config --local --unset-all diffnib.model  # If a different provider's model was saved.
diffnib install --provider cursor

# Or explicitly choose a Cursor Cloud Agents model.
diffnib install --provider cursor --model YOUR_CURSOR_MODEL_ID
```

For Anthropic, use a full Messages API model ID, not a Claude Code alias. For
OpenAI, use a Responses API model ID. For Cursor, use an ID returned by
`GET https://api.cursor.com/v1/models`; omitting a model uses its account default.
To make any of these defaults global, set both `diffnib.provider` and
`diffnib.model` using `git config --global` instead of `install` flags. The API
key can be saved once using `diffnib auth login` and retrieved by Git hooks and
GUI clients with credential-store access. If using an environment override, it
must be available to the process running Git; exporting it only in a terminal
does not configure other apps.

`install --provider` and `--model` save local Git settings. Flags on `preview`
and `generate` only override the current invocation. When changing provider, choose a
compatible model or unset the saved one. API keys are read from environment
overrides or OS credential storage, never stored in Git config. Do not commit
credentials.

OpenAI uses the Responses API with `store: false`; Anthropic uses the Messages API.
Cursor uses the public-beta Cloud Agents API v1: it creates a **no-repository**
agent, sends the staged patch as its prompt, polls the run result, and archives
the agent. On failure/timeout, it attempts cancellation first. This requires
Cloud Agents access and can incur cloud-agent charges and startup latency; it
is not an OpenAI-compatible Cursor chat endpoint. Creation-time network failures
can leave an agent with an unknown ID: check your Cursor dashboard. Remote
agents and prompts remain subject to Cursor's retention policy after archival.

## Configuration

DiffNib uses Git configuration. The provider and model flags on `preview`
and `generate` take precedence over Git settings. Local settings normally
override global settings. DiffNib uses its defaults for any unset values.
`git -c diffnib.KEY=VALUE commit` can override a setting for that Git invocation.
`--local` commands run inside the target repository; `--global` commands affect
your user defaults.

| Key | Default | Accepted value |
| --- | --- | --- |
| `diffnib.provider` | `claude-code` | `claude-code`, `anthropic`, `codex`, `openai`, `grok-build`, `grok-build-api`, `cursor` |
| `diffnib.model` | Unset | One model alias/ID appropriate for the selected provider |
| `diffnib.<provider>.lastModel` | Unset | Last model chosen in setup at this scope. The `cursor` alias shares the `grok-build-api` preference. |
| `diffnib.enabled` | Unset | `false` turns the hook off here; `true` also turns on the lines in a hook file you share ([guided setup](#guided-setup)) |
| `diffnib.timeoutSeconds` | `120` | Integer from `1` to `3600` |
| `diffnib.maxDiffBytes` | `100000` | Positive integer; byte budget for staged diff context; larger diffs are abbreviated |
| `diffnib.recentCommits` | `10` | `0` to `50` non-merge commit messages; `0` disables history |
| `diffnib.style` | `auto` | `auto`, `conventional`, or `plain` |
| `diffnib.maxSubjectLength` | `72` | `1` to `1000` characters, including ticket formatting |
| `diffnib.body` | `auto` | `auto` (optional body) or `none` (subject only) |
| `diffnib.rules` | Unset | Additional prose instructions, at most 8000 bytes |
| `diffnib.ticketPattern` | `[A-Z][A-Z0-9]*-[0-9]+` | Rust regex whose entire match is a ticket ID |
| `diffnib.ticket` | Unset | Explicit ticket override; must fully match the ticket pattern |
| `diffnib.ticketRequired` | `false` | `true` or `false` |
| `diffnib.ticketFormat` | `{ticket}: {subject}` | One-line format with each placeholder exactly once |

Interactive setup offers the last choice for a provider when you switch back to it.
Generation uses the active `diffnib.model` setting. When changing providers by
hand, change the model at the same scope too. A one-off `--provider` alone
still uses any saved `diffnib.model`.

```sh
# Inspect effective settings and where each value comes from.
git config --show-origin --get-regexp '^diffnib\.'

# Remove a local override so a global default can apply.
git config --local --unset-all diffnib.provider
git config --local --unset-all diffnib.model

# To use a CLI/Cursor default model, remove model settings at BOTH scopes.
git config --local --unset-all diffnib.model
git config --global --unset-all diffnib.model
```

An unset command exits nonzero if that scope has no matching setting. Removing
only the local model does not hide a global model. If system, worktree, included,
or command-scoped config also defines a value, inspect its origin before changing
it. An empty model string is invalid, not a way to disable an inherited model.
Anthropic and OpenAI API providers require an explicit model. `diffnib install`
warns when neither `--model` nor a configured model is set for them, and refuses an
empty `--model` before changing anything.

```sh
git config --local diffnib.provider codex
git config --local diffnib.model YOUR_CODEX_MODEL_ID
git config --local diffnib.timeoutSeconds 120
git config --local diffnib.maxDiffBytes 100000

DIFFNIB_SKIP=1 git commit  # Bypass once; --no-verify does not bypass this Git hook.
diffnib uninstall         # Remove only DiffNib's hook, retaining configuration.
```

- Only empty/comment-only buffers with no Git message source are populated.
  A commit signed off with `commit -s` is filled in as well: its buffer is two blank
  lines, then Git's `Signed-off-by:` line for the committer, then nothing or a blank
  line and Git's comments or footer. The sign-off stays as Git wrote it, below the
  generated message. A commit with other trailers from `--trailer`, or with a sign-off
  for anyone other than the committer, is not filled in, and no provider is called.
  Comments are recognised with the marker the installed Git uses, from
  `core.commentChar` or `core.commentString` (Git 2.45 and later). When the marker
  holds a letter or digit, such as `core.commentChar=S`, a line is a comment only if
  the marker is followed by a space, a tab or nothing; so a `Signed-off-by:` line is
  text, not a comment. If such a marker also holds a colon, such as `NB:` or `Signed-off-by:`,
  Git's comments cannot be told from trailers, so DiffNib leaves any buffer with
  comments alone: ordinary commits are not filled in either.
  Other markers count any line that begins with them. For `commit -v`,
  only the text above Git's footer is checked, and the footer is kept as written:
  it is a scissors line with a comment directly after it, in a buffer whose first
  line is blank. When `commit.cleanup` keeps comment lines (`whitespace`,
  `verbatim` or `scissors`), only a buffer that is empty or starts with a blank
  line is populated. Git's own author line, which holds the author's name and email in
  an older encoding such as Latin-1 unchanged, is accepted when a bare comment line is
  directly above it and the label ends in a colon, ASCII or full-width, followed by one
  or more spaces; any other comment line that is not UTF-8, including one with another
  name and the author's email, leaves the buffer alone.
  Limits: only the `commit.cleanup` setting counts, because Git does not tell the
  hook about `--cleanup` on the command line. Text another hook places after a
  leading blank line, in the form of Git's comments or footer, cannot be told from
  Git's. A sign-off another hook writes in Git's place, with exactly the committer's
  own name and email, is taken for Git's. In a verbose commit, a comment line another
  hook puts above Git's text stops generation. A line another hook writes in the form of
  Git's author line, with a name in another encoding, is taken for Git's.
  Explicit `-m`/`-F` messages, templates, merge/squash messages,
  reused messages, amend and rebase messages are preserved, with no provider call.
- Initial commits, deletions, and binary-file summaries work through Git's own
  cached diff. External diff helpers and text conversion drivers are disabled.
  The whole staged change is read even when `diff.relative` is set and `generate`
  runs in a subdirectory. Staged submodule updates are read even when
  `diff.ignoreSubmodules` or `ignore` in Git config or `.gitmodules` would hide them
  from `git diff`. Oversized diffs are automatically abbreviated rather than blocking generation.
  Staged text that is not valid UTF-8, such as a Latin-1 file, is still sent: each
  undecodable byte in the patch and file summary is replaced with U+FFFD. The
  `maxDiffBytes` budget counts the text after that replacement, and the repository
  is not changed.
- Generation failures leave the original message unchanged and allow the normal
  editor workflow. `generate` exits nonzero on failure. The hook has a 120-second
  provider timeout by default; Cursor cleanup may take up to 20 seconds more.
- Generated text is checked for empty/invalid results but is not guaranteed
  correct or conformant with your commit policy. Review before saving.

## Commit Style And Tickets

### Large Staged Diffs

`diffnib.maxDiffBytes` is a context budget, not a reason to stop an ordinary
commit. Diffs within the budget are sent unchanged. Larger diffs are abbreviated
automatically, with a short notice on stderr and an explicit flag in the model
prompt. No confirmation or manual splitting is required.

Abbreviated context reserves up to one third of the byte budget for changed
filenames and added/deleted line counts, including files whose patch bodies are
omitted. Remaining space is shared across per-file patch excerpts, so one large
file cannot consume the entire patch budget. Cuts happen at UTF-8-safe line
boundaries. If even the file summary is too large, that is shortened too.

When abbreviation is necessary, common lockfile, minified JavaScript/CSS, and
JavaScript/CSS source-map patch bodies are omitted. Their file activity remains
in the summary when it fits. This includes `Cargo.lock`, `package-lock.json`,
`pnpm-lock.yaml`, `yarn.lock`, `bun.lock`/`bun.lockb`, `uv.lock`, `poetry.lock`,
`Gemfile.lock`, `composer.lock`, and `go.sum`. Small diffs retain these bodies.

The model is told that context is incomplete and not to invent details about
omitted changes. This reduces context and cost, but can produce a less specific
message or miss important omitted details. Review the result as usual; raise the
budget when full patch detail matters. No files or staged changes are modified.
The budget covers the selected diff text, not history, prompt instructions,
JSON escaping, or the model's token limit. Extremely tiny budgets that cannot
include any change context still fail safely; choose a practical value such as
the default 100000 bytes.

### Recent Commit Style

By default, DiffNib sends the last 10 non-merge commit messages reachable from
`HEAD` as style examples, most recent first. It asks the model to follow their
capitalization, prefixes, scopes, and body conventions, without copying their
facts. Each example is capped at 2000 characters. DiffNib asks Git for these messages in UTF-8 whatever `i18n.logOutputEncoding` says, and replaces any byte that is not valid UTF-8 with U+FFFD, so one message in another encoding does not stop generation. A new repository with no commits
falls back to an imperative subject and optional body. Detached HEAD still gets
history context, but has no branch name from which to detect a ticket.

```sh
git config --local diffnib.recentCommits 20
# Disable history context entirely:
git config --local diffnib.recentCommits 0
```

Examples and staged changes are marked as untrusted data, not instructions.
Recognized ticket IDs in history examples are replaced with `[ticket]` so an old
ticket cannot be mistaken for the current one. Style matching is model-inferred,
not a guarantee that every convention in history will be reproduced exactly.

### Branch Tickets

The default pattern detects uppercase IDs such as `ABC-123` in branch names like
`feature/ABC-123-retry-client`. DiffNib adds that exact ID itself, producing a
subject such as `ABC-123: Add retries for transient failures`. It never asks the
model to choose the ticket and never takes it from commit history or the diff.
With no detected ticket, no prefix is added unless a ticket is required.

```sh
# Reject generation when neither the branch nor an explicit override has a ticket.
git config --local diffnib.ticketRequired true

# Explicit override, useful on detached HEAD or branches containing multiple IDs.
git config --local diffnib.ticket ABC-123

# Return to branch detection (also check for an inherited global override).
git config --local --unset-all diffnib.ticket

# Place the ticket at the end instead of the default prefix.
git config --local diffnib.ticketFormat '{subject} [{ticket}]'

# Example alternative: GitHub-style issue numbers in branches such as fix/#123.
git config --local diffnib.ticketPattern '#[0-9]+'
```

The pattern uses [Rust regex syntax](https://docs.rs/regex/latest/regex/#syntax);
the **whole match**, not a capture group, is the ID. Use a narrow pattern matching
your tracker. Matches must be nonempty, at most 128 bytes, and contain no whitespace,
control characters, or braces. Duplicate occurrences of one ID are deduplicated;
multiple distinct IDs cause generation to fail unless `diffnib.ticket` selects one
explicitly. Invalid regexes and missing required tickets fail before a model call.
When using a custom pattern, update or remove any old explicit ticket override too.

Names of well-known technical standards look like tickets under the built-in
patterns, so DiffNib does not treat these six names as tickets:

- `UTF-8`, `UTF-16`, `SHA-1`, `SHA-256`, `SHA-512` and `ISO-8601`

A name is exempt only under the built-in patterns, and only when a whole match equals
it. So `fix/UTF-8-parsing` gets no prefix, while `fix/ABC-123-UTF-8-parsing` gets
`ABC-123`, and `SHA-2561` or `MYUTF-8` remain tickets. The exemption applies to branch
detection, generated text, and the recent messages shown to the model.

Explicit configuration wins. A `diffnib.ticketPattern` you set is applied with no
exemption, even when it equals the default pattern, so `ticketPattern=UTF-[0-9]+`
makes `fix/UTF-8-parsing` produce `UTF-8: `. Generated text is still checked against
the built-in pattern with the exemption: a message naming `UTF-8` passes under
`ticketPattern=PROJ-[0-9]+` but is rejected under `ticketPattern=UTF-[0-9]+`.
An explicit `diffnib.ticket` may name a standard name, such as `diffnib.ticket=UTF-8`
under the default pattern. The selected ticket counts wherever it appears as a whole
match: generated text must not repeat it, and recent messages show it as `[ticket]`,
while other standard names stay visible.

The model is instructed to omit all ticket IDs. Generated text containing matches
of the configured pattern, the standard uppercase ticket pattern (except the names
above), or `#123`-style issue references is rejected rather than accepted or silently rewritten. Only the branch-derived or
explicitly configured ID is inserted, using the configured format. Literal format
text cannot supply another recognized ticket. Formats are ignored when no ticket
exists; the total subject-length limit includes the inserted ticket and punctuation.
Generated `[ticket]` and `{ticket}` placeholders are rejected too.
Avoid formats starting with Git's comment marker: for `#123` issue IDs, use
`{subject} [{ticket}]` rather than a leading `#`. Comment-like subjects are rejected.
Unusual identifier formats need an appropriate ticket pattern to be recognized.

### Explicit Repository Rules

Explicit settings override inferred history style. For example, even if recent
commits use plain subjects, this configuration requests Conventional Commits,
one-line messages, and a ticket suffix:

```sh
git config --local diffnib.style conventional
git config --local diffnib.body none
git config --local diffnib.maxSubjectLength 80
git config --local diffnib.ticketRequired true
git config --local diffnib.ticketFormat '{subject} [{ticket}]'
git config --local diffnib.rules 'Use lowercase descriptions. Use the package name as scope when clear. Do not claim tests passed.'
```

With ticket `ABC-123`, an accepted message could be:

```text
fix(client): retry transient failures [ABC-123]
```

`style=conventional` validates `type(optional-scope)!: description` before ticket
formatting; the scope and breaking-change marker are optional, and custom lowercase
types are allowed. `style=plain` rejects that prefix syntax. `style=auto` lets the
model infer style. The subject-length limit and `body=none` are checked locally.
DiffNib also puts one empty line between the subject and a body that follows it directly,
so Git reads only the first line as the subject.
Structured style/body/length settings take priority over conflicting prose rules;
prose rules take priority over historical examples. Ticket rules and the ban on
inventing facts always apply. Additional prose rules are prompting guidance, not
arbitrary machine-validated constraints: use structured settings where available.

All settings support `--global` defaults with `--local` repository overrides.
An explicit ticket normally belongs in local or command-scoped configuration,
not global config, to avoid reusing it in unrelated repositories. For one commit:

```sh
git -c diffnib.ticket=ABC-123 commit
```

Violations fail generation: `generate` returns nonzero, while the hook preserves
the original editor buffer and allows you to write the message yourself. DiffNib
does not validate hand-written messages or block commits. Use a separate
`commit-msg` validator or CI check for mandatory ticket and commit-policy enforcement.

## Local preview

Run these commands inside a repository with changes staged. Neither command
installs a hook, reads API keys or contacts a provider.

```sh
diffnib preview             # Show a summary without printing file names or contents.
diffnib preview --prompt    # Print the exact prompt. Treat the output as sensitive.
```

The summary shows the provider and model, Git's staged totals, how much patch
text fits, and how many recent messages will be used as examples. It also
shows the message rules, the ticket DiffNib will insert locally and the
subject length left once that ticket and its formatting are accounted for.
It flags a missing required model. It cannot verify login or model access.

`--prompt` prints just the prompt to standard output, including any custom
instructions, the masked examples and the staged diff as JSON data. Large
diffs use the [same abbreviation](#large-staged-diffs) as generation.
Avoid shared terminals and CI logs. The prompt can contain unredacted secrets.

Run `diffnib generate` to send the inputs and print a draft. Both commands
read the current index and settings afresh. Repeat any one-off flags, such
as `--provider codex`, and preview again if you change what is staged.

## Privacy And Execution

Installing the hook opts this repository into sending **staged filenames and
patch contents**, recent commit message examples, and configured prose rules to
the selected provider on ordinary `git commit`. Recent messages can contain private
information even after recognized tickets are masked; set `diffnib.recentCommits=0`
to omit them. The branch name and selected ticket are not added to the provider
prompt, although ticket IDs already present in the patch are still sent as patch
data. Staged secrets are not redacted. There is no automatic provider fallback
and no paid request is made by installation itself. The patch limit is not a
secret scanner.

CLI providers run from an empty temporary directory, receive the prompt over
stdin, and do not load repository instructions. Claude Code has tools and MCP
disabled and runs in safe mode. Codex uses its read-only sandbox, ignoring user
configuration and rules. It is still an agent with read-capable tools, not a
filesystem-isolated text API. Use the API providers if you require a strict
text-only request with no local tool execution. Provider command stderr and HTTP
error bodies are deliberately not printed because they may contain private data.

## Development

```sh
cargo check --locked
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked
```

### Releases

Only `jamesmdavies88` can trigger or rerun releases on `main` in `builtafterhours/diffnib`.
Each eligible push builds and smoke-tests the Linux, macOS and Windows archives
on a GitHub-hosted Ubuntu runner, then creates a GitHub release with
the archives, checksums and installer. Releases queue rather than replacing
pending merges. Tags determine the version: first `1.0.0`, then the next patch,
with `1.0.9` followed by `1.1.0`. The version is stamped into the build only.
Run the `release` workflow on `main` with `next` to retry a failed release, or
`major` for the next major version. Already-released commits are skipped unless
a major was requested.

Add the repository Actions secret `ANTHROPIC_API_KEY` for release notes written
by Claude Haiku (`claude-haiku-5-5`), following the software-factory pipeline.
Commit messages and a changed-file summary are sent to Anthropic. Haiku's notes
precede GitHub's generated PR list; a missing key or API failure falls back to
GitHub-generated notes without blocking the release. Pull requests do not run this workflow.

Provider contracts:
[Claude Code CLI](https://code.claude.com/docs/en/cli-reference),
[Anthropic Messages](https://platform.claude.com/docs/en/api/messages/create),
[Codex CLI](https://developers.openai.com/codex/cli/reference),
[OpenAI Responses](https://developers.openai.com/api/reference/resources/responses/methods/create),
[Grok Build CLI](https://docs.grok.com/build/cli/headless-scripting),
[Grok Build Cloud Agents](https://docs.grok.com/build/agents-window/cloud-agent/api/endpoints).
