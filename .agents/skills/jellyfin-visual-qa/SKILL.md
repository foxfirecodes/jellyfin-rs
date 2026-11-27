---
name: jellyfin-visual-qa
description: Compare the Rust Jellyfin clients with official builds for visual and interaction parity. Use for screenshot diffs, paired flow replay and discovery, playback windowing, or documenting approved visual exemptions.
---

# Jellyfin visual QA

Read the [runbook](../../../qa/visual/README.md) for dependencies, pinned release assets, and platform capture settings. Run the `mise` tasks from the repo root. Use the disposable fixture so both builds start with the same artwork, account, and watch progress.

## Reproduce a difference

- For paired replay, choose a named flow from [flows.toml](../../../qa/visual/flows.toml). Use the paired official-client runner on Linux/X11. For Android lifecycle regressions, run `mise run visual:android` with the reported APK and the candidate. Its `results.json` records outcomes and screenshots for background wake, PiP dismissal, and delayed episode handoff. Use the standalone screenshot scenarios for pixel comparisons.
- Use separate artifact directories for before and after runs. Record the official build and identify the candidate commit and any local edits. If you started the fixture for the run, stop it afterward with `mise run visual:fixture down`.
- Start with the browsing flow to verify the setup. Pass the pinned official AppImage or its extracted `AppRun`.

```sh
mise run visual:fixture up
mise run visual:flow -- home-favorites-signal --official /path/to/AppRun --discover
```

## Read the evidence

- Open the printed `index.html` under `target/visual/flows`. Use `flow.json` and the checkpoint PNGs and inventories to locate the first divergence. Keep replay outcomes, exact pixel changes, control differences, and windowing assertions distinct. A successful replay means the real gestures reached the expected checkpoints and satisfied their assertions. Visible or reachable controls can still look different.
- For a missing control, check the screenshot, observed inventory, and actual gesture outcome. If the control works but the inventory omits it, investigate the probe. If a run stops before the checkpoint, report the blocker and the last available evidence.
- Run `desktop-playback` to check for an embedded player. Inspect the full-display captures and top-level window inventories. The initial run observed an embedded official player and a separate Rust player window, so the Rust checkpoint failed even though video started.
- For standalone screenshots, use `mise run visual:check` for the exact pixel gate. Keep differences visible. If an exemption is approved, record the smallest applicable rectangle and its reason in [scenarios.toml](../../../qa/visual/scenarios.toml) and review the raw and effective pixel counts.

## Add a checkpoint or flow

Use `--discover` on Linux to explore enabled navigation controls and detail cards. Review `discovery.json` for paths both builds reached, paths only one reached, and inconclusive attempts. Author a named flow in `flows.toml` using real gestures, expected screens, and reachable controls. Replay it on both builds and run `mise run visual:test` when changing the QA tooling.
