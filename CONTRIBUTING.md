# Contributing to Windfall

Thanks for helping improve Windfall! Bug reports, docs fixes, app maps, and pull requests are all welcome.

## Ways to contribute

- **Report a bug** or **request a feature** using the [issue templates](.github/ISSUE_TEMPLATE).
- **Improve docs or safety notes** in `README.md` or `docs/`.
- **Fix code or add tests** across the five workspace crates (`windfall-core`, `windfall-llm`, `windfall-win`, `windfall-agent`, `windfall`).
- **Report security vulnerabilities** privately as described in [SECURITY.md](SECURITY.md) — please do not open public issues for security bugs.

## Local development (Windows 10 / 11)

1. Install stable Rust with the MSVC toolchain (`x86_64-pc-windows-msvc`).
2. Fork and clone the repository:

   ```powershell
   git clone https://github.com/<your-username>/windfall.git
   cd windfall
   ```

3. Use a short target directory to avoid Windows `LNK1104` path-length errors:

   ```powershell
   $env:CARGO_TARGET_DIR = "C:\wf-target"
   ```

4. Check and test before opening a PR:

   ```powershell
   cargo check --workspace --all-targets
   cargo test --workspace --no-fail-fast
   ```

5. If your change touches audio, voice, or optional features, also verify the lite build:

   ```powershell
   cargo build --release --no-default-features
   ```

## Pull request guidelines

- Keep PRs focused and small; explain *why* the change is needed and how you tested it on Windows.
- Follow the safety design: never weaken the safety gate, emergency stop (`Esc`×2 / `Esc`×3 / `Pause`), capture-excluded overlay guards, or audit secret redaction.
- Never commit API keys, personal logs, screenshots, or local `config.toml` files.
- Use the existing [pull request template](.github/PULL_REQUEST_TEMPLATE.md).
- By contributing, you agree that your contributions are licensed under the [MIT License](LICENSE).