# Contributing to Aurelia

Thanks for your interest in Aurelia! This project and everyone participating in it is
governed by our [Code of Conduct](CODE_OF_CONDUCT.md) — by taking part, you agree to uphold
it. Contributions of every kind are welcome:

- Reporting a bug
- Discussing the current state of the code
- Submitting a fix
- Proposing or building a new feature
- Improving documentation

Aurelia is a pure-Rust command-line Steam client. If you're new to the codebase, start
with the [README](README.md) for the big picture and the [Usage page on the wiki](https://github.com/Drackrath/Aurelia/wiki/Usage) for what the
CLI actually does.

## Repositories

Aurelia is spread over several repositories. Send a change to the one that holds the code:

| Repository | What lives there |
| --- | --- |
| [Drackrath/Aurelia](https://github.com/Drackrath/Aurelia) | The `aurelia` command and its library (this repository) |
| [Drackrath/aurelia-steam-vent](https://github.com/Drackrath/aurelia-steam-vent) ([Codeberg mirror](https://codeberg.org/Drackrath/aurelia-steam-vent)) | Steam network protocol client, with the `-core` and `-crypto` crates |
| [Drackrath/aurelia-steam-cdn](https://github.com/Drackrath/aurelia-steam-cdn) | Depot downloads |
| [Drackrath/aurelia-steam-vent-chat](https://codeberg.org/Drackrath/aurelia-steam-vent-chat) | Friend chat |
| [Drackrath/proto](https://codeberg.org/Drackrath/proto) | Steam protobuf messages (`aurelia-steam-vent-proto`) |
| [Drackrath/Aurelia-TUI](https://github.com/Drackrath/Aurelia-TUI) | Terminal UI for your Steam library, built on `aurelia` |

## Getting set up

You'll need a [Rust toolchain](https://rustup.rs/) (edition 2024). On Linux, install the
system dependencies listed under [Prerequisites](README.md#prerequisites) first.

```bash
git clone https://github.com/Drackrath/Aurelia.git
cd Aurelia
cargo build
cargo test
```

## Changes happen through pull requests

Pull requests are the way to propose changes. The typical flow:

1. Check the [issues](https://github.com/Drackrath/Aurelia/issues) to see if someone is
   already working on it. For anything non-trivial, open an issue first so we can agree on
   the approach before you invest time.
2. Fork the repo and create a branch off `main`.
3. Make your change. Keep the PR focused — one logical change per PR is much easier to
   review than a large mixed one.
4. Make sure the checks below pass.
5. Open the PR with a clear description of *what* changed and *why*. Link any related
   issue. Draft PRs are great for work-in-progress or to ask for early feedback.
6. A maintainer will review when they have time. If it's gone quiet for a few days, feel
   free to ping.

## Before you submit

Run these locally and make sure they're clean:

```bash
cargo fmt --all          # format (CI expects `cargo fmt --all -- --check` to pass)
cargo clippy --all-targets   # lint — don't add new warnings
cargo test               # run the test suite
```

With Nix, `nix develop` gives the pinned toolchain, `nix fmt` formats, and
`nix flake check` runs the build, clippy, tests, docs, formatting, typos and
cargo-deny checks.

`markers_match_the_stand_in` compares the stand-in log markers with an aureliaworks
checkout. It looks next to this repository (`../aureliaworks`, also from
`.worktrees/<name>`) and skips with a note when none is found. To require the check, as
CI and testers should:

```bash
AURELIAWORKS_DIR=/path/to/aureliaworks AURELIAWORKS_STRICT=1 cargo test markers_match
```

A set `AURELIAWORKS_DIR` must point at a checkout (`src/log.rs`) or the test fails;
with `AURELIAWORKS_STRICT=1` a missing checkout or one without shared markers fails
too. Point `AURELIAWORKS_DIR` at the branch you want to compare against; the sibling
lookup takes whatever branch that checkout is on. The old names `AURELIA_STEAMWORKS_DIR` and
`AURELIA_STEAMWORKS_STRICT` still work but print a deprecation note.

A few expectations:

- **Formatting:** code is formatted with `rustfmt`. Run `cargo fmt` before committing.
- **Lints:** don't introduce new `clippy` warnings. The codebase has some pre-existing
  ones; you don't have to fix those, but don't add more.
- **Tests:** add or update tests for behavior you change. Pure logic (parsers, VDF/ACF
  handling, state derivation, etc.) should have unit tests; look at the existing
  `tests/` folders in `src/` for the style. Network- or Steam-dependent code can't be
  unit-tested directly, so factor the testable logic out into pure functions.
- **Arguments:** a function takes at most 7 parameters. Group the rest into a struct;
  CI rejects `#[allow]`/`#[expect]` for `clippy::too_many_arguments`.
- **Test layout:** unit tests live in `<module>/tests/<topic>.rs`, not inline, so source files stay small and readable.
  Lib unit tests get a throwaway `config_dir()`; tests under `src/app/` (the binary crate)
  don't, so they must not load or save config.
  Integration tests in the top-level `tests/` are prefixed by area (e.g. `launch_*`, `config_*`,
  `compat_*`) and share helpers through `tests/common/`.

## Coding style

- **Match the surrounding code.** Follow the conventions already in the file or module
  you're editing — naming, error handling, comment density, and structure.
- **Errors:** use `anyhow::Result` with `.context()` / `.with_context()` to add helpful
  messages, as the rest of the codebase does. Reserve `bail!` for genuine failures.
- **Comments explain *why*, not *what*.** The code says what it does; a comment should
  explain a non-obvious reason, a protocol quirk, or a Steam-specific gotcha.
- **Keep stdout clean.** Diagnostics go to stderr (via `tracing`) so that `--json` output
  on stdout stays machine-readable. Every user-facing command should support `--json`.
- **Async:** the client is built on `tokio`. Prefer the existing async patterns over
  blocking calls inside async contexts.

## Reporting bugs

We track bugs through [GitHub issues](https://github.com/Drackrath/Aurelia/issues).
[Open a new issue](https://github.com/Drackrath/Aurelia/issues/new) and include:

- A short summary and any relevant background
- Steps to reproduce — be specific
- What you expected to happen
- What actually happened (full error output helps; re-run with `--json` or with
  `RUST_LOG=debug` for more detail)
- Your OS and how you installed/built Aurelia

> ⚠️ Please **redact credentials, refresh tokens, and the contents of `session.json`**
> from any logs or screenshots you attach.

## License

By contributing, you agree that your contributions will be licensed under the project's
[GPL-3.0-or-later License](LICENSE), the same license that covers Aurelia.
