# Project Rules
- Engine: Bevy 0.20 (Rust 2024 edition). Never use deprecated Bevy 0.14–0.18 patterns (e.g., `EventReader` -> use `MessageReader` or Observers, `Camera3dBundle` -> use `Camera3d`).
- Architecture: Isolate every major feature as its own Bevy `Plugin` in `src/`.
- Verification: After every edit, run `cargo check` and fix all compiler errors before finishing.
