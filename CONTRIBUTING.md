# Contributing

Issues and pull requests are welcome.

## Build and check

Install Rust with rustup. The toolchain is pinned in `rust-toolchain.toml` (1.93.0), so `cargo` picks it up by itself.

```
cargo build --release
cargo test --release
cargo clippy --release --all-targets -- -D warnings
cargo fmt --check
```

All four must pass before a pull request is merged.

## Rules

- No third-party crates. Only the Rust standard library and Win32 through the hand-written FFI in `src/ffi.rs`.
- No network code.
- Tests must not depend on line endings (a checkout with CRLF must pass too): do not read the project's own source files
  in tests, and compare JSON after parsing, not line by line.
- Tests never touch real monitors, the real registry or the settings folder. They use made-up monitors (`src/demo.rs`),
  `FakeRegistry` for the Windows Night light (the tests in `src/night_light.rs`, never the real registry) and folders under
  the temp directory.
- To try a change without hardware, run `dimlark.exe --demo` (made-up monitors, nothing is written) or
  `dimlark.exe --snapshot out.bmp --scene panel` for a picture of the window.
- Window texts live in `src/i18n.rs`, in English and Slovak. Add both when you add a text.

## Release

After `cargo build --release`, `python scripts/package.py --target-dir target/release --out dist` builds the zip and `SHA256SUMS` from the release build. Its notes come from the section of
the current version in `CHANGELOG.md`.

What dimlark reads and writes is described in [PRIVACY.md](PRIVACY.md); keep it true when you change the code.
