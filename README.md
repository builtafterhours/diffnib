<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-wordmark-dark.svg">
    <img src="assets/logo-wordmark-light.svg" alt="DiffNib" width="360">
  </picture>
</h1>

<p align="center">
  <strong>Commit messages written from what you actually staged.</strong>
</p>

<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="docs/configuration.md">Configuration</a> ·
  <a href="docs/configuration.md#privacy-and-execution">Privacy</a>
</p>

DiffNib is a small Rust CLI and Git `prepare-commit-msg` hook. Stage your changes,
run `git commit`, and review the generated message in your usual editor.

- Writes from the staged diff, not unrelated unstaged changes.
- Uses recent commits as style examples, with explicit repo rules taking priority.
- Detects branch tickets and inserts the verified ID without asking the model to invent one.
- Supports Claude Code, Anthropic API, Codex CLI, OpenAI API, and [Grok Build CLI and Cloud Agents API](docs/configuration.md#grok-build) (formerly Cursor).
- Stores API keys in your OS credential store; no shell export needed.

## Quickstart

Requires Git 2.31 or newer and a POSIX shell (Git Bash on Windows). No Rust toolchain needed:
the installer downloads a prebuilt binary for macOS (Apple silicon or Intel),
Linux (x86_64 or arm64, any distribution), or Windows x86_64 into `~/.local/bin`.
Ensure that directory is on your `PATH`. See the [installation guide](docs/configuration.md#install)
for other locations and building from source.

```sh
curl -fsSL https://github.com/builtafterhours/diffnib/releases/latest/download/install.sh | sh

# Answer a few questions: this repository or all of them, provider, model, and where the hook goes.
cd /path/to/your/repo
diffnib setup

git add .
diffnib preview
git commit
```

Choose a provider, then pick a model by number or type its ID. Setup asks the
provider for its model list without sending your changes. It remembers your
choice for each provider. [See how model selection works](docs/configuration.md#choosing-a-model).

`diffnib setup` lists every change and makes none until you say yes. It works
beside the hooks you already have, in `.git/hooks`, a committed directory such as
`.githooks`, Husky, pre-commit or Lefthook. When DiffNib creates a personal hook
in the working tree, it keeps it out of `git add .` with a local ignore rule.
Your team's `.gitignore` stays unchanged. See
[guided setup](docs/configuration.md#guided-setup). `diffnib uninstall` undoes it.

Review the generated message, then save and close your Git editor to complete the
commit. DiffNib does not stage files or create a commit itself. API providers
charge for requests; the benchmarks below use the Anthropic API with
`claude-haiku-5-5`.

Use `git commit` **without `-m`**: explicit messages are preserved, not replaced.
To skip once, use
`DIFFNIB_SKIP=1 git commit`. On generation errors, the hook leaves the original
message untouched so you can write it yourself.
Large staged diffs are automatically abbreviated, with changed-file activity
and bounded patch excerpts, rather than stopping the commit. See
[large staged diffs](docs/configuration.md#large-staged-diffs) for the accuracy tradeoff.

Setting DiffNib up opts that repository, or all of them if you choose so, into sending staged patch contents and recent
commit message examples to your selected provider. Secrets are not redacted.
See [privacy and execution](docs/configuration.md#privacy-and-execution) before
enabling it on sensitive repositories.

## Try it without a hook

Stage a change with `git add <file>`, then run **`diffnib preview`**. It shows
the staged totals, provider, model, ticket and message rules locally. You can
do this before signing in. To [inspect the exact prompt](docs/configuration.md#local-preview),
run `diffnib preview --prompt` in a private terminal. It can show secrets.

When you're happy with the inputs, `diffnib generate` sends them to your
provider and prints a draft without committing. If you already use the Codex
CLI, try `diffnib generate --provider codex` with your existing login.

## Benchmarks

**Sub-second median commit-message generation with Claude Haiku.**

| Measurement | Median |
| --- | ---: |
| Staged diff to generated message, Anthropic API + Haiku | **0.94 s** |
| Local hook overhead, instant mock provider | **56 ms** |

Apple M4 Pro, release build, 7 November 2026. Haiku (`claude-haiku-5-5`): **10/10
successful requests**, 0.83–1.15 s, a 1.2 KB synthetic staged diff, and 10 recent
commit examples. Local overhead: 50 runs without a model/network wait. Provider
and network latency vary.
[Methodology and full results](docs/benchmarks.md).

## Documentation

- [Agent installation instructions](docs/agent-installation.md): give an agent this guide for guided binary, provider/model, and global hook setup.
- [Full configuration guide](docs/configuration.md): every setting, precedence, and examples.
- [Guided setup](docs/configuration.md#guided-setup): one repository or all, and how each kind of hook is handled.
- [Saved API keys](docs/configuration.md#save-an-api-key-once).
- [Claude Code models](docs/configuration.md#claude-code) and [Codex CLI models](docs/configuration.md#codex-cli).
- [Commit style, tickets, and repo rules](docs/configuration.md#commit-style-and-tickets).
- [Development commands](docs/configuration.md#development).
