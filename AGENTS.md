# Project Rules
- Engine: Bevy 0.20 (Rust 2024 edition). Never use deprecated Bevy 0.14–0.18 APIs.
- Cross-Platform: Always use `std::path::PathBuf` and lowercase asset/file paths so builds work identically on Linux and Windows.
- Architecture: Isolate major features into dedicated Bevy `Plugin` modules in `src/` (`player_camera`, `bot_movement`, `sce_parser`, `benchmark_ui`, `steam_workshop`, `scenario_runtime` / `ScenarioRuntimePlugin`).
- Verification: Never run `cargo run` (it blocks indefinitely and locks the cursor in fullscreen). Instead, always run `cargo check --all-targets && cargo test` and ensure an integration test runs `app.update()` on a headless `App` containing all game plugins.
