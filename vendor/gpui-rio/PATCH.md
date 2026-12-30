# Globe's gpui-rio patch

[gpui-rio 0.1.0](https://crates.io/crates/gpui-rio/0.1.0) pins `rio-vt` to
`=0.5.28`. Globe changes that pin to `=0.5.29`, the first release that fixes
[RUSTSEC-2026-0430](https://rustsec.org/advisories/RUSTSEC-2026-0430.html).
The exact upstream pin prevents a lockfile-only update.

`src/adapter.rs` also passes `-l` to the shell. An app opened from Finder gets
a minimal `PATH`, and only a login shell reads files such as `~/.zprofile`,
where Homebrew adds its own. Upstream has no option for shell arguments.

The adapter keeps the input method's UTF-16 selection with the marked text.
Upstream always reports a caret at the end, even during conversion.
Clipboard shortcuts follow GPUI's host OS so the terminal and Globe's keymap
agree when exercising Linux keyboard conventions on a Mac.

The crates.io archive has SHA-256
`89022313abd7e93ffc3b3eaae605d91a84686fdbe115493f6319f46e551fca45`.
Globe copied `README.md` and the rest of `src/` unchanged and used `Cargo.toml.orig`
as the manifest. The [upstream repository](https://github.com/cachix/agentaps/tree/59592f26e1dc54fda429b47b1cdd5bee98ba1ec4/crates/gpui-rio)
supplied the [Apache 2.0 license](LICENSE) at the commit recorded in the archive.

When a compatible gpui-rio release supports a patched rio-vt, a login shell,
and marked text selections, update the pin in `crates/globe/Cargo.toml`.
Remove this directory and its entries in
the workspace's `exclude` and `[patch.crates-io]`. Refresh `Cargo.lock` and
check the resolved version with `cargo tree --locked -i rio-vt`.
