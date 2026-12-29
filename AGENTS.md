# Working on DiffNib

Use Git and stable Rust with Cargo (edition 2024) and Clippy. On Linux,
the default keyring build also needs pkg-config and D-Bus development headers.
Run commands from the repository root. There is no separate setup step.
Cargo resolves dependencies from Cargo.lock on the first run.

- List tests with `cargo test --locked -- --list`.
- Run unit tests with `cargo test --locked`.
- Build with `cargo build --locked`.
- Lint with `cargo clippy --locked -- -D warnings`.
- Type-check with `cargo check --locked`.

Tests must run without provider credentials, network calls or a running service.
Do not source .env.example for tests. Use a disposable Git repository for
manual hook checks. Leave the developer's hooks, Git configuration and
keyring untouched. The release script test in `tests/release_version.rs` runs `python3`, so the tests need python3 on the PATH.

Never commit credentials or log API keys. Preserve the hook's refusal to
overwrite unmanaged hooks and its fallback to manual commit messages.
Do not weaken tests or change dependencies, Cargo.lock, CI or release
scripts unless the task explicitly requires it.
