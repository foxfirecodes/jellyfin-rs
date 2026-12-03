# Native Quick Connect

Enter the server address and choose **Use Quick Connect**. On Android and Android TV, this option is in the **Connect** dialog. The requester displays a six-digit code. Open **Account → Quick Connect** on a signed-in desktop or phone, enter the code, and choose **Authorize**. Stock Jellyfin Web can participate in either role.

| Starting state and action | Expected behavior |
| --- | --- |
| Request a code from an enabled server | Show the six digits, including any leading zeros. Poll from the initiating device until approved or the request expires. |
| Approve the displayed code from a second client | The requester opens Home as the approving account with its library permissions. The requester saves its own token and restores the session on restart. |
| Cancel a pending request or close the app | Abandon the request locally. A later approval does not sign this client in. |
| Rotate the phone with a pending code | Keep the same code and continue waiting for approval. |
| Lose network connectivity while waiting | Keep the code visible and retry until the request expires. |
| Connect to a server where Quick Connect is disabled, or let the code expire | Show the reason and return to sign-in, where password sign-in is still available. |
| Enter a malformed, expired, or incorrect code | Show an error and keep the approval form available for another attempt. |

Keep the one-time secret in memory and out of diagnostics and settings. The client only persists the regular device ID and session data. The Android approval field uses the native numeric input and accepts remote navigation.

## Verification

Build the desktop client with `--features flow-qa` and supply a debug x86_64 APK for the optional phone leg. The replay launches a disposable server and client profiles. It checks both directions between the desktop and stock Web, then uses stock Web to approve Android and Android to approve a second desktop. It also checks cancellation, session restore, and the restricted viewer's library access. The Android legs use Tesseract to verify the visible library and locate the phone's account menu.

```sh
cargo build --locked --release --features flow-qa --bin jellyfin-rs
uv run --offline --script qa/server/native_quick_connect.py --pinned \
  --phone dist/jellyfin-rs-debug.apk --evidence target/quick-connect/pinned
```

Omit `--pinned` to exercise the Rust server with bundled stock Web. See [server Quick Connect](media-server.md#quick-connect) for the server replay.

For the remote-navigation replay, use the x86_64 APK built from the Android TV branch and pass `--tv APK --tv-image IMAGE_DIRECTORY` instead of `--phone APK`. The image directory is the installed Android TV system image containing `system.img`.

Add `--android-only` to run only the selected Android pairing. Supply a desktop build with the flow probe for that pairing's approval check.
