# Contributing

Thanks for wanting to help. Issues and pull requests are welcome, in English or Dutch.

## Ground rules

- Teams HA Link is an independent, from-scratch implementation. Only contribute code you
  wrote yourself or that comes from a source with a compatible licence, and say where it
  came from. Do not copy code from other Teams-to-Home-Assistant projects.
- Never put real Teams log lines in issues, tests or commits: they contain personal and
  company data. Write synthetic examples with made-up names and IDs.
- The app must keep working as a standard user. No change may require administrator
  rights, write outside `%LOCALAPPDATA%\TeamsHaLink` / `HKCU`, or open a listening socket.
- `unsafe` only in small Windows FFI wrappers, each block with a `// SAFETY:` comment.

## Building

You need Rust (stable, see `rust-version` in `Cargo.toml`).

```sh
cargo test                                   # platform-independent logic, runs anywhere
cargo clippy --all-targets -- -D warnings
cargo fmt --all --check
```

The Windows app itself builds on Windows with `cargo build --release`, or from Linux with
[cargo-xwin](https://github.com/rust-cross/cargo-xwin):

```sh
cargo xwin build --release --target x86_64-pc-windows-msvc
cargo xwin build --release --target aarch64-pc-windows-msvc --cross-compiler clang
```

Supply-chain checks: `cargo deny check` and `cargo audit`. cargo-deny looks only at the two
Windows targets we ship (`[graph] targets` in `deny.toml`). cargo audit reads all of
`Cargo.lock`, Linux-only crates included: its `[target] os` filter only skips advisories that
declare an OS. So an advisory for a crate the Windows exe never compiles still needs an ignore
in `.cargo/audit.toml`, with its reason in `deny.toml` (`cargo xtask advisories --check` keeps
both lists in step).

A pull request that changes only text (Markdown, `LICENSE`, changelog fragments) into `main`
skips the Windows builds, the update verification and the security scans in CI; any other file
runs everything. See
`.github/workflows/text-only.yml`.

## Changelog fragment

Every pull request with a user-visible change adds a file `changelog.d/<pr-or-slug>.toml`:

```toml
type = "fixed"          # heads-up | new | improved | fixed | security
pr   = 42
[en]
summary = "One sentence: what the user notices."
detail  = "Optional, at most two sentences on why."
[nl]
summary = "Eén zin: wat de gebruiker merkt."
detail  = "Optioneel, hooguit twee zinnen over het waarom."
```

Write for users, not developers. Check it with `cargo xtask changelog --check`.
Releases are made by the maintainer with `cargo xtask changelog <version>`.
