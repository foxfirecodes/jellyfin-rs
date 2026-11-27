---
name: jellyfin-triage
description: Triage private Jellyfin Rust bug reports, parity gaps, and feature requests from the control server. Use to inspect ticket screenshots, record findings, or mark fixes shipped.
---

# Jellyfin triage

Use the [control runbook](../../../control/README.md) for the private server and CLI. Set `JELLYFIN_CONTROL_URL` to the reachable private server. Start with `mise run tickets -- inbox` or pass `--since CURSOR` from the last sweep. Save the returned cursor in the private handoff. Use `show ID` for the full history, `trace ID` for playback evidence, and `screenshot ID PATH` for an image. Store attachments outside the checkout.

Record the observed problem, reproduction status, and next action as a private note. Use the Jellyfin visual QA skill to reproduce parity gaps with disposable fixture media. Keep personal library content, server addresses, credentials, and original ticket screenshots out of commits, public discussions, and release notes. When publishing verified Android fixes, use `mise run ship` with the selected ticket IDs. It verifies the served APK and records the release on those tickets.
