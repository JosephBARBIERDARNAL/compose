# rust-template

Starter template for a Rust project with one executable. After creating a repository from this template, update the package name in `Cargo.toml` and run `cargo generate-lockfile`.

## Local checks

With stable Rust, `rustfmt`, and `clippy` installed, run `cargo test --locked`. If you use prek, run `prek install` to enable the commit hooks or `prek run --all-files` to run them once.

## Releases

Push a version tag such as `v0.1.0` to build and publish archives for Linux x86-64, Windows x86-64, and both Apple silicon and Intel Macs. The release workflow reads the executable name from Cargo. A manual workflow run builds and uploads the archives to the run for inspection.
