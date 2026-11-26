---
name: jellyfin-triage
description: Triage private Jellyfin Rust bug reports, parity gaps, and feature requests from the control server. Use to inspect ticket screenshots, record findings, or mark fixes shipped.
---

# Jellyfin triage

Use the [control runbook](../../../control/README.md) for the private server and CLI. Run `mise run tickets -- list --status new` with `JELLYFIN_CONTROL_URL` set to the reachable control server. Use `show ID` for details and `screenshot ID PATH` to inspect an attachment. Store attachments outside the checkout.

Record the observed problem, reproduction status, and next action as a private note. Use the Jellyfin visual QA skill to reproduce parity gaps with disposable fixture media. Keep personal library content, server addresses, credentials, and original ticket screenshots out of commits, public discussions, and release notes. Use `--shipped-in` when the fix is available in that signed release.
