# Building from source

Heron Brush is written in Rust; the window and its controls use egui and eframe, the 3D
view wgpu (or OpenGL). Install a stable Rust toolchain, then from the repository root:

```sh
cargo run -p heron-brush --release -- assets/crate.map
cargo run -p heron-brush --release --no-default-features   # the OpenGL 3D view
cargo run -p heron-brush --features iroh                   # internet collaboration
cargo test --workspace
cargo clippy --workspace --all-targets
```

`cargo test --workspace` builds the default features for the machine it runs on. A change
to code behind a feature or a target needs that variant checked as well:

```sh
cargo check -p heron-brush --features iroh                 # internet collaboration
cargo check -p heron-brush --no-default-features           # the OpenGL 3D view
cargo check -p heron-brush-web --target wasm32-unknown-unknown
python3 scripts/check_portable_core.py                     # the portable crates on Android
python3 -m unittest discover -s scripts/tests -p 'test_*.py'
node --test scripts/tests/*.test.mjs
```

The source tree holds no CI configuration, so nothing runs these on its own. The workflows
under `.github/workflows` that other pages name are not part of it.

The optional `iroh` feature enables internet collaboration; collaboration on a local
network works without it.

## Packages

- macOS: `scripts/install-macos.sh` builds an app bundle and installs it to
  `/Applications`.
- Windows: [Windows release builds](windows-release.md).
- Linux: [Linux release](linux-release.md).
- Web: [Web](web.md).
- Android: [Android](android.md).

## The workspace

Each crate under `crates/` has a README of its own: the application (`heron-brush`),
the editor without a user interface (`editor_core`), the map model, the renderers, the
exporters and their helpers.

## Contributing

Use standard Rust collection, iterator, formatting and error-handling APIs. Keep UI
ownership and external-library calls at the application boundaries; geometry and
parsing libraries use safe Rust. Preserve file-format conventions and numerical
invariants when refactoring, and add regression tests for changed behaviour.
