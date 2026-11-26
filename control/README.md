# Android updates and private tickets

Open **Updates & feedback** from the Android sign-in screen or account menu. Enter the control server's HTTP or HTTPS origin in **Control server**. This setting is independent of the Jellyfin server and stays on the phone across app updates.

On desktop, open **Feedback** from the sign-in screen or account menu. Enter the same control server origin, then select **Report a problem** to file a report in the app or **View tickets** to open the private portal in your browser. The desktop app remembers the origin. You can set `JELLYFIN_CONTROL_URL` to prefill it on first use. To include a screenshot, file the desktop report from the portal.

## Run the control server

```sh
mise run control:serve
```

The default listener is `http://127.0.0.1:8787`. Open this address in a browser for the ticket inbox, report form, and Android APK download. For a tailnet reverse proxy, keep the loopback listener and pass its external origin with `--origin http://your-tailnet-host:8787`. If the server listens directly on a tailnet interface, pass its IP with `--bind` and the address the phone will use with `--origin`. Repeat `--origin` to accept more than one address.

Grant access to the listener only to the devices that should see your tickets. Clients on that listener can read and triage tickets. The server binds to loopback by default and accepts the configured hosts and same-origin browser forms. Release publishing happens on the filesystem.

The default data directory is `$XDG_DATA_HOME/jellyfin-rs-control`, with `~/.local/share` used when `XDG_DATA_HOME` is unset. Use `JELLYFIN_CONTROL_DATA` or `--data` to choose a different private data volume. SQLite stores the tickets, notes, and screenshot bytes in `tickets.sqlite3`. Back up the database using SQLite's backup command or while the service is stopped. Released APKs and the signed manifest are in `android/` under that same data directory.

## File and triage reports

Pick **Report a problem** in the Android menu or use the report button in the player. The form collects the report type, title, and description. It includes the installed build, Android version and model, and a screen name. The preview shows the app window and adds the video frame when Android can capture the player surface. Check **Attach screenshot**, leave it unchecked, or choose a screenshot from the device. The browser **New report** form accepts a PNG or JPEG up to 5 MB and works if the app cannot open. The app shows a ticket number after the private server saves the report.

Change a ticket's status, append a private note, or record the shipped version from its browser page. The same operations are available in the workspace.

```sh
export JELLYFIN_CONTROL_URL=http://your-tailnet-host:8787
mise run tickets -- list --status new
mise run tickets -- show 42
mise run tickets -- screenshot 42 /tmp/jellyfin-ticket-42.png
mise run tickets -- update 42 --status triaged --note-file /tmp/jellyfin-triage.txt
mise run tickets -- update 42 --status blocked --note "Waiting for a reproduction on the affected device"
mise run tickets -- update 42 --status closed --shipped-in 0.2.1
```

Keep report data and screenshots on the private service. Use the disposable Jellyfin fixture for test artifacts and scrub private setup details from commits, PRs, and release notes.

## Publish Android updates

Use JDK 17, OpenSSL, Python 3.11 or newer, and the existing Android build prerequisites. Initialize signing once. Publish each release with a higher numeric Android version code.

```sh
mise run android:release-init
mise run android:release -- 1 0.2.0 --notes "Android updates and private tickets"
mise run android:release -- 2 0.2.1 --notes-file /tmp/release-notes.txt
```

The signing directory defaults to `$XDG_STATE_HOME/jellyfin-rs-signing`, with `~/.local/state` used when `XDG_STATE_HOME` is unset. Override it with `JELLYFIN_SIGNING_DIR` or `--keys`. Back up the APK keystore, password file, and release feed key together. For a separate control host or service account, give it access to the published data volume and keep the signing directory accessible only to the release builder. The release task embeds the feed public key, signs the APK, and publishes its exact hash and version in the signed feed after the APK is ready.

Install the first release from **Android APK** in the portal. The application ID is `dev.foxfirecodes.jellyfinrs`. Android treats pre-release prototypes with the former `org.jellyfin.rust` ID as separate apps, so configure the new installation once. Jellyfin retains server-side library and playback data. Android requires a matching signer for in-place updates to the same application ID.

After configuring the control origin, the app checks on launch and offers **Check for updates** in its menu. Tap **Download APK** to verify the feed and APK and save the file. Android 10 and newer save it in Downloads. On older versions, choose a location in Android's file picker. Open the saved APK from Files to install it. Same-signer upgrades retain app settings. For rollback, build the last good code under a new, higher version code.

`mise run android:build` still creates the debug APK for local development. Reports work in that APK. Installing signed updates requires a release build with the feed public key embedded.
