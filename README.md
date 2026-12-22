> [!IMPORTANT]
> Remove this line to confirm you've reviewed this PR before submitting.

# Eidola GPUI 0.3.15 dependency export

This branch contains the five published gpui-pre packages requiring Eidola patches.
Source fixes live on `eidola-gpui-0.3.15`, `gpui-rust-197-compat`, and
`gpui-web-ios-keyboard-gesture` in eidola-ai/zed.

This branch adds accessibility on the web: `gpui-pre` builds its accessibility tree
there, and `gpui-pre-web` mirrors it into the DOM (`src/a11y_overlay.rs`,
`src/a11y_tree.rs`). Test windows can activate the tree too
(`TestAppContext::activate_accessibility`). Their tests run from this checkout with
`cargo test -p gpui-pre-web` and
`cargo test -p gpui-pre --features test-support --test accessibility`.

Cargo.toml.orig is deliberately excluded: Cargo reserves that filename during
packaging, including Crane Git dependency vendoring. Registry-normalized Cargo.toml
files retain the published package names, exact dependency versions and features.

See provenance.json for source revisions, archive SHA-256 hashes and changed files.
