---
name: jellyfin-triage
description: Triage private Jellyfin Rust bug reports, parity gaps, and feature requests from the control server. Use to inspect ticket screenshots, record findings, or mark fixes shipped.
---

# Jellyfin triage

Use the [control runbook](../../../control/README.md) for the private server and CLI. Set `JELLYFIN_CONTROL_URL` to the reachable private server. Start with `mise run tickets -- inbox` or pass `--since CURSOR` from the last sweep. Save the returned cursor in the private handoff. Use `show ID` for the full history, `trace ID` for playback evidence, and `screenshot ID PATH` for an image. Store attachments outside the checkout.

Record the observed problem, reproduction status, and next action as a private note. Use the Jellyfin visual QA skill to reproduce parity gaps with disposable fixture media. Keep personal library content, server addresses, credentials, and original ticket screenshots out of commits, public discussions, and release notes. When committing a verified Android fix batch on `main`, add an `Android-Release: 42, 43` trailer with the selected ticket IDs. Use `Android-Release: no-tickets` for a verified update without tickets. The local hook runs the signed release workflow and records the served build on the selected tickets. Add an `Android-QA` trailer in the same paragraph to request additional lifecycle replays. Keep blocked tickets out of the batch. The control runbook covers setup and release recovery.
