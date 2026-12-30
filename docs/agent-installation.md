# Agent Installation Instructions

Give this document to an agent with terminal access on the machine where you use
Git. You can ask: "Follow these instructions to install DiffNib and walk me
through choosing a provider, model, and repository or global hook setup."

## Your Task

Install the released DiffNib binary, make the command available on the user's
PATH, configure their chosen integration, and verify setup without creating a
commit. Work interactively: inspect first, explain choices briefly, and execute
the agreed setup. Do not just return a list of commands.

Use the [configuration guide](configuration.md) for full behavior and options.
If you only received this document, find that guide in the
[DiffNib repository](https://github.com/builtafterhours/diffnib).

### Guardrails

- Never request API keys, passwords, or OAuth tokens in chat. Do not read or print
  credential files or environment variable values. Let the user complete login
  in their own terminal or browser.
- Ask before changing global Git settings, shell startup files, existing hooks,
  or an existing DiffNib installation. Record the relevant previous values and
  whether they were absent so you can explain how to undo your changes.
- Explain that generation sends staged filenames and patches, recent commit
  messages, and configured prose rules to the chosen provider. Secrets are not
  redacted. Obtain consent before enabling hooks or making a live preview call.
  API and Cursor requests can incur charges; CLI subscription access does not
  imply API access.
- Do not stage, unstage, reset, or commit the user's files. Do not change unrelated
  configuration, switch providers silently, or fall back to another provider.
- Preserve hook managers, unrelated hooks, and symlinks. Never force an overwrite
  to get installation working. Do not use elevated privileges by default.
- If your environment is not the user's Git machine, explain that limitation
  before installing anything. Ask the user to run machine-local steps themselves
  rather than claiming a remote installation configures their computer.

## 1. Inspect And Agree On Scope

Check the OS/architecture, shell, Git, and any existing command:

```sh
uname -s
uname -m
git --version
command -v diffnib
```

If found, run `diffnib --version` and confirm before upgrading or replacing it.
Missing commands and absent Git settings can exit nonzero; distinguish absence
from actual errors. On Windows, use Git Bash, not PowerShell, for these commands
and the POSIX hook. Prebuilt support is macOS Apple silicon/Intel, Linux
x86_64/arm64, and Windows x86_64. Do not assume other architectures are supported.

Ask the user for their target repository and preferred integration. Offer these
two separate activation scopes:

1. **Global command, selected repositories (recommended):** install the binary
   once, then enable the hook only in repositories they choose.
2. **Global command and shared hook:** enable ordinary commits across existing
   and future repositories without a local hooks-path override. This changes
   hook lookup for **all Git hooks**, not just DiffNib, and broadens data sharing.

In the target non-bare repository, inspect:

```sh
git rev-parse --show-toplevel
git status --short
git config --show-origin --get-all core.hooksPath
git config --show-origin --get-all diffnib.provider
git config --show-origin --get-all diffnib.model
git rev-parse --git-path hooks/prepare-commit-msg
```

Inspect the resolved hook's existence, ownership marker, and symlink status
without executing it. Check relevant local and global settings separately before
changing them. A shared directory may already be active even when the user asks
for a per-repository installation. `diffnib install` follows the effective
`core.hooksPath`; do not assume it writes `.git/hooks`.

## 2. Install The Binary And PATH

Prefer the prebuilt installer over requiring Rust. Default to the user-owned
`$HOME/.local/bin`; this makes the command available across repositories for that
OS user, not for every account on the machine. Use `/usr/local/bin` or another
system directory only when explicitly requested and authorized.

With a source checkout, inspect and run its `install.sh`. Otherwise download the
release installer into a temporary directory, inspect it, then run it. For
example, with the GitHub CLI:

```sh
gh auth status
installer_dir="$(mktemp -d)"
gh release download --repo builtafterhours/diffnib \
  --pattern install.sh --output "$installer_dir/install.sh"
# Inspect the downloaded script before executing it.
sh "$installer_dir/install.sh" --dir "$HOME/.local/bin"
```

Stop if downloading fails; do not run a missing or partial script. While the
repository is private, the user needs a GitHub account with repository access and
must complete `gh auth login` themselves if needed. For a public repository, the
release installer can also be downloaded from
`https://github.com/builtafterhours/diffnib/releases/latest/download/install.sh`
using curl or wget with HTTP failures treated as errors. The installer selects
the archive and checks its SHA-256 against the release's `SHA256SUMS`. Never
bypass a checksum failure. A pinned release can use `--version X.Y.Z`; use an
actual published version, not the placeholder. Remove your temporary installer
directory when finished.

If the directory is missing from PATH, use `export PATH="$HOME/.local/bin:$PATH"`
for the current POSIX shell. With permission, add the equivalent once to the
appropriate startup file for the user's actual shell; do not blindly append to
every shell file. Explain how to open a new terminal to pick up the change.
Check command resolution for older copies or aliases:

```sh
command -v diffnib
diffnib --version
diffnib --help
```

If no compatible release is available, explain the blocker. Offer the documented
source build only with agreement; do not silently install a Rust toolchain.

## 3. Choose And Authenticate One Integration

Do not assume the agent assisting with setup must also be the provider. Ask which
account the user wants to use. Do not install all integrations.

| DiffNib provider | Prerequisite and user-run login | Model choice |
| --- | --- | --- |
| `claude-code` | Installed `claude` CLI; `claude auth login` | `sonnet`, `haiku`, `opus`, or an account-supported full ID; optional |
| `codex` | Installed `codex` CLI; `codex login` | Exact ID supported by that CLI/account; optional |
| `anthropic` | Messages API access; `diffnib auth login --provider anthropic` | Full Messages API model ID; required, not a Claude Code alias |
| `openai` | Responses API access; `diffnib auth login --provider openai` | Responses API model ID; required |
| `grok-build` | Installed `grok` CLI; `grok login` | Check `grok models`; optional |
| `grok-build-api` or legacy `cursor` | Cloud Agents API access; `diffnib auth login --provider grok-build-api` | Cloud Agents model ID, or account default; optional |

For standard Composer 2.5, see [Grok Build](configuration.md#grok-build).
Use `--model 'composer-2.5[fast=false]'`, not the bare model ID.

For CLI providers, check `command -v claude`, `command -v codex` or `command -v grok`, version, and
help. Claude Code must support `--safe-mode`; Codex must support
`--ignore-user-config` and `--ignore-rules`. If missing or incompatible, consult
that CLI's official installation documentation and agree on installing/updating
it. Do not invent package names or reuse CLI OAuth tokens as API keys.

Ask the user to enter API keys at DiffNib's hidden terminal prompt. If your tools
cannot safely hand off an interactive prompt, ask them to run the login command
locally and resume after they confirm completion. Never pass a literal key as a
command argument, write it to Git config, or capture it in tool output.

For the selected API provider, run `diffnib auth status --provider PROVIDER`
afterward, replacing `PROVIDER` with its actual name. This reports the credential
source, not validity or API access. Environment keys override saved credentials;
diagnose by source without printing their values. Do not unset an intentional
environment override without agreement. Saved keys use macOS Keychain, Windows
Credential Manager, or Linux Secret Service. There is no plaintext fallback;
headless systems can use a user-managed secret environment instead.

Agree on a model supported by the user's actual account. If unsure, consult the
provider's official model documentation rather than guessing a current ID. Cursor
IDs come from `GET https://api.cursor.com/v1/models`; never expose the request's
authentication header. Cursor uses remote no-repository Cloud Agents, not a local
Cursor editor login or an OpenAI-compatible chat API; note startup latency,
charges, and provider retention of prompts even after archival.

CLI model defaults are optional, but explicit selection is more predictable.
DiffNib runs Claude Code in safe mode and Codex with user config/rules ignored;
normal CLI customizations are not a reliable way to select DiffNib's model.

## 4. Configure And Enable

There is one `diffnib.model`, not a profile per provider. When switching providers,
set a compatible model at the same scope. For a CLI/Cursor default, inspect and
remove incompatible inherited model settings only with permission. Unsetting a
local model exposes a global value; an empty string is invalid. Do not remove a
global model merely to fix one repository without explaining the wider impact.

The following commands are templates: replace `PROVIDER`, `MODEL`, and repository
paths with the agreed values before running them.

### Selected Repositories

From each approved repository, when its effective hook path is safe to use:

```sh
diffnib install --provider PROVIDER --model MODEL
```

Omit `--model MODEL` only when intentionally using an optional provider default
and no incompatible saved model applies. Install flags write **local** Git config.
If an unrelated hook exists, stop and agree on hook-manager integration or manual
chaining with `diffnib hook "$@"`; do not overwrite the hook. If the effective
directory is shared, resolve that scope conflict before installation.

### Shared Hook Across Repositories

Obtain explicit approval for the global defaults, global hooks-path change, and
data-sharing scope. Record the prior global values. Preserve any existing shared
hooks and repository hook managers; do not replace their setup automatically.

```sh
git config --global diffnib.provider PROVIDER
git config --global diffnib.model MODEL
git config --global core.hooksPath "$HOME/.config/diffnib/hooks"
```

Omit the model-setting command only for a deliberately chosen optional default,
after resolving any old model. From an agreed existing non-bare repository, check
that `git rev-parse --git-path hooks/prepare-commit-msg` resolves into the intended
shared directory. Local, worktree, or included config can override the global
path. If it resolves elsewhere, stop and resolve that override with permission;
do not claim the global hook was installed. Then run:

```sh
diffnib install
```

Do not pass provider/model flags here: they would create local overrides. Existing
local DiffNib values still win over global defaults, and repositories with their
own hooks paths do not automatically use the shared hook. Explain that switching
global hooks lookup can bypass existing per-repository hooks of every type.

## 5. Verify Without Committing

- Confirm the resolved binary/version, effective provider/model and origins, and
  expected hook location. Inspect that the hook references the intended absolute
  binary path. If the binary moves later, reinstall the relevant hooks.
- Authentication status alone is not an end-to-end check. With separate consent
  for data transmission/cost, run `diffnib generate` on already staged, approved
  changes. Do not stage files for the user or paste their patch into chat.
- If nothing suitable is staged, offer a temporary non-sensitive test repository
  outside their project, using a harmless staged file and the same provider/model.
  Local hook/config behavior must still be checked in the actual target repository.
  Otherwise mark the live preview as skipped, not passed.
- `generate` prints a preview and does not commit or modify the commit message.
  An error or nonzero exit means setup is not verified. Diagnose missing CLI,
  credentials, model access, quota, credential-store access, or config precedence
  without exposing secrets. Do not retry paid requests indefinitely.
- For GUI Git clients, verify their ability to find provider CLIs and access the
  credential store. A terminal-only PATH/export does not configure other apps.
  The hook's absolute DiffNib path does not solve missing `claude`/`codex` PATH.

Tell the user to review generated messages in their normal Git editor when they
next run `git commit` **without `-m`**. Explicit messages are preserved. DiffNib
does not stage or commit for them, and generation failures preserve the ordinary
editor workflow. `DIFFNIB_SKIP=1 git commit` skips once; `--no-verify` does not skip
this prepare-commit-msg hook.

## 6. Handoff And Undo

Finish with a short report: binary location/version, provider/model, credential
source (never the key), local versus shared activation, settings/files changed,
verification passed or skipped, and anything the user still needs to complete.

Explain the applicable rollback, using the values you recorded:

- A selected-repository hook can be removed with `diffnib uninstall` from that
  repository. This retains provider/model configuration.
- For a shared hook, `diffnib uninstall` removes it for **all** repositories using
  that path. Run it from a repository resolving to that shared path before
  restoring the prior global `core.hooksPath` (or unsetting it if previously
  absent). Never use shared uninstall to opt out just one repository; consult the
  configuration guide for an opt-out preserving that repository's hooks/worktrees.
- Restore only the provider/model settings and shell PATH edits changed during
  this setup. An unset Git key can return nonzero if already absent.
- `diffnib auth logout --provider PROVIDER` removes that provider's saved key for
  this OS user across repositories, not an environment override. Do not revoke
  credentials automatically during hook removal.

Do not report completion while login, hook conflicts, or required model selection
are still unresolved. Clearly distinguish installation, hook activation, and a
successful live generation.
