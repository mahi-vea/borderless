# Contributing to Borderless

Thanks for your interest in contributing!

## Getting started

1. Fork the repository and clone it locally.
2. Install [Rust](https://rustup.rs/) (stable toolchain).
3. Build and run:
   ```bash
   cd app
   cargo build
   cargo run
   ```

## Development

- The app is a single Rust crate in `app/`.
- Platform code lives in `app/src/platform/` with modules for X11, Wayland, and Windows.
- Run tests with `cargo test` from the `app/` directory.
- Use `cargo clippy` to catch common issues.
- Use `BORDERLESS_DEBUG=1` for verbose Wayland logging during development.

## Pull requests

- Keep changes focused: one feature or fix per PR.
- Include tests when adding new logic (see `app/src/platform/wayland.rs` and `app/src/server.rs` for examples).
- Make sure `cargo test` and `cargo clippy` pass before submitting.
- Update `CHANGELOG.md` with a line under "Unreleased" describing your change.

## Reporting issues

Open an issue on GitHub with:
- What you expected to happen
- What actually happened
- Your OS and desktop environment (e.g. Ubuntu 24.04 with GNOME on Wayland)
- Any error output from running with `BORDERLESS_DEBUG=1`

## Code of conduct

Be respectful and constructive. We're all here to make a useful tool.
