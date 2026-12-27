# Contributing to Backtrail

Thanks for your interest in contributing to **Backtrail**!

## Development Prerequisites (Windows)

- Rust stable toolchain (`rustup` / `cargo`)
- Visual Studio Build Tools with **MSVC C++ build tools** (`link.exe`) and **Windows 10/11 SDK** (`kernel32.lib`)

## Running Locally

From a **Developer PowerShell for VS**:

```powershell
# Run unit & integration tests
cargo test

# Run linter
cargo clippy --all-targets

# Build optimized release binary
cargo build --release

# Launch
.\target\release\backtrail.exe
```

## Pull Request Guidelines

1. Keep PRs focused on a single bug fix or feature.
2. Make sure `cargo test` passes and no new `cargo clippy` warnings are introduced.
3. Do **not** commit real credentials, repository URLs, or personal config files.
4. For UI changes, include a before/after screenshot in the PR description.
