# gpui-pre-macros 0.3.16 for Rust 1.97

This branch holds the published `gpui-pre-macros` 0.3.16 package from crates.io,
which gpui-component 1.1 depends on, with the changes Eidola needs to build it
on Rust 1.97. It is a Git source for `[patch.crates-io]`.

The package has no source repository in this form: crates.io holds a snapshot
of Zed's `gpui_macros` (zed@344bcda) that its publisher modified to resolve
GPUI through a facade. The first commit imports that archive unchanged, except
that `Cargo.toml.orig` is left out: Cargo reserves the name when it lists a
package's files, which Crane does while vendoring Git dependencies. The
registry-normalized `Cargo.toml` keeps the published package name, dependency
versions and features.

`provenance.json` records the archive's SHA-256, as listed in the crates.io
index, and the files changed since the import.
