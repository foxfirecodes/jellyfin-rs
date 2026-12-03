# Saved servers and accounts

Open **Account → Saved servers** on Desktop or Android. **Add server** opens the usual sign-in form. **Add account** uses that server's address. Password sign-in and Quick Connect both remember the resulting session. The directory lists servers and accounts in most-recently-used order. Each server shows its address and its Jellyfin name when available.

Select a remembered account to connect with its saved token. The app checks the server and viewer before leaving the current account. Switching preserves the previous account's credentials and closes its playback and SyncPlay session through their normal teardown. A failed switch leaves the current account open. A rejected token clears that account's saved session and the directory offers sign-in for it. A connection failure leaves its credentials available to retry.

Restart restores the last selected account. Older settings with a single saved session become the first directory entry. Profiles use the authenticated viewer and server identity when available, with credentials scoped to the saved address. Different addresses for the same server remain separate saved connections. The settings file stores access tokens and account labels, and passwords are used only for the sign-in request.

**Sign out** clears the current account's token and asks the reachable server to revoke that session. It leaves the server address and account label in the directory. Use **Forget account** or **Remove server** on inactive entries to remove their saved credentials and attempt revocation. Sign out of the current account first to remove its entry.

On Android, a connection failure on startup exposes the downloads for the last authenticated account only. Selecting another saved account requires online verification before its shelf opens. A signed-out or expired account must sign in again to access its retained files. Playback and browsing preferences keep their existing account scopes.

Run `uv run --offline --script qa/server/native_saved_accounts.py --desktop target/debug/jellyfin-rs --evidence PATH` with a `flow-qa` build. Supply `--apk PATH` for Android and `--pinned` to pair the first server with stock Jellyfin 12.4. The Android replay needs the x86_64 QA APK built with `JELLYFIN_QA_DEBUGGABLE=1`.
