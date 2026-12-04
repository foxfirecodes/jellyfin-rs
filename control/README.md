# App downloads and private tickets

Open **Updates & feedback** from the Android sign-in screen or account menu. Enter the control server's HTTP or HTTPS origin in **Control server**. This setting is independent of the Jellyfin server and stays on the phone across app updates.

On desktop, open **Feedback** from the sign-in screen or account menu. Enter the same control server origin, then select **Report a problem** to file a report in the app or **View tickets** to open the private portal in your browser. The desktop app remembers the origin. You can set `JELLYFIN_CONTROL_URL` to prefill it on first use. To include a screenshot, file the desktop report from the portal.

## Run the control server

```sh
mise run control:serve
```

The default listener is `http://127.0.0.1:8787`. Open this address in a browser for the ticket inbox, report form, Android APK, and Linux AppImage. For a tailnet reverse proxy, keep the loopback listener and pass its external origin with `--origin http://your-tailnet-host:8787`. If the server listens directly on a tailnet interface, pass its IP with `--bind` and the address the phone will use with `--origin`. Repeat `--origin` to accept more than one address.

Grant access to the listener only to the devices that should see your tickets. Clients on that listener can read and triage tickets. The server binds to loopback by default and accepts the configured hosts and same-origin browser forms. Release publishing happens on the filesystem.

The default data directory is `$XDG_DATA_HOME/jellyfin-rs-control`, with `~/.local/share` used when `XDG_DATA_HOME` is unset. Use `JELLYFIN_CONTROL_DATA` or `--data` to choose a different private data volume. SQLite stores the tickets, notes, and screenshot bytes in `tickets.sqlite3`. Back up the database using SQLite's backup command or while the service is stopped. Released APKs and the signed manifest are in `android/` under that same data directory.

## Integration and release workflow

The **Workflow** page shows jobs, their current step, and the tail of the log. Jobs have their own IDs and work independently of tickets. Configure an idle Paseo agent or a worktree where Paseo can start an agent for repairs. Each job type can override the default routing. With no matching idle agent or eligible workspace, the failure remains visible in the tracker.

Enable Workflow on the **direct loopback listener**. Keep the network-facing tracker listener for reports and downloads. Both can use the same private data directory.

```sh
mise run control:serve -- --workflow
mise run workflow:worker -- --repo /path/to/repo
```

Run the worker as a separate supervised process with the tools and credentials normally used to build and release the repository. Its repository argument must be the canonical checkout on clean local `main`. Keep the canonical checkout and signing and registry credentials under the operator or runner's control. This configuration trusts local users who can directly access the listener. Do not proxy the Workflow endpoints or grant untrusted users that host account. OS permissions or protected ref rules are needed to prevent someone with direct Git or publication access from bypassing the runner.

Agents commit normally and submit from their worktrees.

```sh
mise run submit
mise run submit -- --wait
mise run workflow:release -- android --notes "Improved playback" --wait
```

Use `linux` or `docker` for those releases. The queue pins full Git revisions. The runner stages integration in a temporary worktree, runs checks selected from the combined diff, then fast-forwards `main` only if the base still matches. A docs-only submission gets a diff check. Tracker and source changes add their relevant suites. Git commits and pushes stay outside this process. Releases are separate requests. Android uses the same signed APK for the mandatory PiP replay and publication, requires all three ABIs, and verifies the served APK against the signed feed.

A failed check leaves the previous release available or leaves `main` at its previous revision. After resolving a failure, submit the new commit. Resubmit an interrupted release after checking the live build. Duplicate active or successful submissions for the same kind and commit reuse their job. A paused queue finishes the running job before waiting.

Each job cleans up its temporary checkout, test outputs, and staged downloads. The runner keeps the most recent 64 finished jobs with at most 20 KB of log each, one Cargo cache with a 15 GiB pruning threshold, and up to four APKs published by this workflow for rollback. Previously published APKs and unrelated caches are outside that retention policy. Docker uses a disposable builder. The runner refuses jobs with less than 6 GiB free after cache cleanup and stops supervised commands if disk space falls below 2 GiB.

### Review with isolated data

From the review checkout, run `python3 -B control/server.py --workflow --port 18787 --data target/workflow-preview` and open **Workflow** at `http://127.0.0.1:18787/workflow`. To exercise the runner without changing the real checkout, use a throwaway repository with a clean `main` and run the worker with `--repo`, `--data`, and `--url` pointing to the fixture. Use `--once` for one job.

## File and triage reports

Use **Desktop**, **Android**, or **Server** to filter the tracker. **List** adds a status filter. **Board** shows status columns with the highest-priority tickets first. Use **Move** on a board card to update its status.

Select a ticket in List or Board to read, reply, or triage in a dialog. Choose **Fullscreen** to open the standalone ticket page, or close the dialog to return to the current view.

Choose a project and optionally assign **P0** through **P3** when filing a browser report. The **Triage** form can change the project or priority, or clear the priority with **Unassigned**. Existing reports keep their IDs, attachments, and history. The migration uses existing client metadata to route them, with Desktop as the fallback when the platform is unknown.

After submitting a ticket, choose **Submit another?** to open a blank form for the same project. The browser remembers the last submitted project for unfiltered report links. It also remembers the project filter, List status filter, and List or Board view. Links that specify a project or view open their specified settings.

The tracker loads a pinned, integrity-checked [Tailwind Play CDN](https://tailwindcss.com/docs/installation/play-cdn) script in the browser and serves its own base stylesheet. The tracker forms also work if the CDN is unavailable.

Pick **Report a problem** in the app menu or use the report button in the Android player. Choose **Server** for a server issue or keep the default project for the app you are using. Android includes the installed build, device and screen name. The preview shows the app window and adds the video frame when Android can capture the player surface. Choose **Attach screenshot** or pick an image from the device. The browser **New report** form accepts a PNG or JPEG up to 5 MB and works if the app cannot open. The app shows a ticket number after the private server saves the report.

In Android reports, **Preview trace** shows startup checkpoints, playback events, and the most recent three previous app processes with checkpoints from the past 24 hours. Choose **Attach playback trace** to send it. After a startup freeze, reopen the app and attach the trace when it responds again. The app saves the trace in app-private storage and snapshots it before the report button pauses playback. Each run stores up to 32 startup checkpoints, 64 playback and lifecycle events from the two minutes before the last save, and the last known player state and background duration. The trace uses relative times and fixed state codes. It excludes titles, library IDs, media positions, URLs, credentials, and freeform log messages.

In the trace, `startup` uses milliseconds since that process started. Codes 1–5 cover Android application start, Activity create start and finish, and Rust host initialization start and finish. Codes 6–8 cover settings read start and finish and the absence of a saved session. Codes 9–12 cover the session restore request and its accepted, rejected, or failed result. Codes 13–16 cover the start and finish of playback journal recovery and Home cache loading. Codes 17–20 cover the first UI update, first frame construction, and session initialization start and finish. A previous run's `checkpoint_ago_ms` measures time since its last saved checkpoint.

An `audio_focus` event with value `0` means Android denied a playback focus request. Value `1` means focus was granted or restored. Negative values reflect Android's focus-loss callbacks.

For an audio gap, reproduce it and use the player's report button within two minutes. Select **Attach playback trace**. The trace records the last AudioTrack encoding, channel count, and sample rate, plus output initialization and release. Initialization records the AudioTrack buffer size in bytes. Compare `audio_play_request` with `audio_position_advancing` to estimate the time until Android's audio clock moved. Play and pause requests and `audio_underrun_buffer` record the media buffer ahead in milliseconds. `audio_underrun` records the time since Media3 last fed the audio sink. A duration of `-1` means it was unavailable. Update the control server before distributing builds with these audio events so it can accept the trace.

Use **Reply** on an existing ticket to add details. Choose **Still happens** on a closed, shipped ticket to reopen it with the build you tested. **Open tickets** and **Open ticket** in the Android app fill in the installed build. The browser also accepts a build entered directly.

Start triage with the compact inbox. Keep its cursor in the private handoff and pass it on the next sweep to see changed tickets, including replies on closed ones. The inbox preview includes the latest relevant note and build. Open the ticket for the full history, original report, and attachment links.

```sh
export JELLYFIN_CONTROL_URL=http://your-tailnet-host:8787
mise run tickets -- inbox
mise run tickets -- inbox --project server
mise run tickets -- inbox --since 128
mise run tickets -- show 42
mise run tickets -- trace 42
mise run tickets -- screenshot 42 /tmp/jellyfin-ticket-42.png
mise run tickets -- update 42 --status triaged --note-file /tmp/jellyfin-triage.txt
mise run tickets -- update 42 --status blocked --note "Waiting for a reproduction on the affected device"
mise run tickets -- update 42 --project server --priority P1
```

Keep report data and screenshots on the private service. Use the disposable Jellyfin fixture for test artifacts and scrub private setup details from commits, PRs, and release notes.

## Publish Linux builds

```sh
mise run linux:appimage
mise run linux:publish
```

**Linux AppImage** in the tracker header downloads the latest published x86-64 build. Publishing replaces the previous download in `linux/` under the control data directory. Use `mise run linux:publish -- /path/to/build.AppImage` to publish a specific build, and pass `--data` if your control service uses a custom directory. After downloading, make the file executable with `chmod +x jellyfin-rs-linux-x86_64.AppImage`.

## Publish Android updates

Use JDK 17, OpenSSL, Python 3.11 or newer, and the existing Android build prerequisites. Initialize signing once. Publish each release with a higher numeric Android version code.

```sh
mise run android:release-init
mise run android:release -- 1 0.2.0 --notes "Android updates and private tickets"
mise run android:release -- 2 0.2.1 --notes-file /tmp/release-notes.txt
```

The signing directory defaults to `$XDG_STATE_HOME/jellyfin-rs-signing`, with `~/.local/state` used when `XDG_STATE_HOME` is unset. Override it with `JELLYFIN_SIGNING_DIR` or `--keys`. Back up the APK keystore, password file, and release feed key together. For a separate control host or service account, give it access to the published data volume and keep the signing directory accessible only to the release builder. The release task embeds the feed public key, signs the APK, and publishes its exact hash and version in the signed feed after the APK is ready.

### Ship a batch of fixes

On the private release machine, install the local Git hook once with `mise run android:auto-ship -- enable`. Add an `Android-Release` trailer to the commit on `main` when the batch is ready to ship.

Make ordinary commits during iteration and run the focused check for the fix you're working on. Put the trailer on the last fix commit, or use a release commit after the fixes are already committed.

```sh
git commit --allow-empty -m "Publish Android playback fixes" -m "Android-Release: 42, 43"
```

The commit waits for the release checks. A successful build goes to the private updater and the selected tickets receive the build number. Missing, blocked, and closed tickets are skipped. Use `Android-Release: no-tickets` for an app update without a ticket. Commits without the trailer and commits on other branches skip publishing. Put only ticket numbers in the trailer and keep private report details in the tracker.

The hook runs the standard Rust and tracker checks. It selects Android replays from the full diff against the last signed release. Native Android player and shared playback changes run the lifecycle suite. Queue changes run the episode handoff replay. If the previous revision is unavailable, the hook runs the full lifecycle suite. Add an `Android-QA: pip-dismiss-resume` trailer in the same paragraph as `Android-Release` to request an additional replay. Pass `--help` to `mise run visual:android --` for replay names. Use `all` to run the whole suite.

A failed build or check leaves the previous update available and adds the failing step to the selected open tickets. Retry the current commit with `mise run android:auto-ship`. If the updater already serves that revision, the retry reuses its build. To turn off Android autoship, run `mise run android:auto-ship -- disable`. The shared hook stays installed when [server image publishing](../server/README.md#build-and-tag) is enabled.

#### Manual publishing and recovery

Commit the fixes and use the same private data volume as the running control server.

```sh
mise run ship -- --ticket 42 --ticket 43 --android-flow all --notes "Improved playback recovery"
mise run ship -- --quick --ticket 44 --android-flow episode-handoff --notes "Fixed episode transitions"
```

The batch chooses the next version code and patch version by default. Use `--version` to choose a different version name or `--no-tickets` for a release without ticket changes. The default runs Rust lint and tests and the tracker tests. `--quick` runs the tracker tests and any additional checks you select. Use repeatable `--android-flow` to test the signed candidate on the emulator, and `--compare-previous` to capture the previous release in the same run. The [Android replay runbook](../qa/visual/README.md#android-playback-lifecycle-replays) lists cases and prerequisites.

The task verifies the signer and the signed feed before publishing. It then reads back the feed and APK from the configured server, verifies the exact APK hash, updates `dist/jellyfin-rs-android.apk`, and records the version and checks on the selected private tickets. A ticket with new activity during the batch stays available for triage. If delivery verification was interrupted, use `mise run ship -- --resume CODE` with the same server and directories while that build is current.

Install the first release from **Android APK** in the portal. The application ID is `dev.foxfirecodes.jellyfinrs`. Android treats pre-release prototypes with the former `org.jellyfin.rust` ID as separate apps, so configure the new installation once. Jellyfin retains server-side library and playback data. Android requires a matching signer for in-place updates to the same application ID.

After configuring the control origin, the app checks on launch and offers **Check for updates** in its menu. Tap **Download APK** to verify the feed and APK and save the file. Android 10 and newer save it in Downloads. On older versions, choose a location in Android's file picker. Open the saved APK from Files to install it. Same-signer upgrades retain app settings. For rollback, build the last good code under a new, higher version code.

`mise run android:build` still creates the debug APK for local development. Reports work in that APK. Installing signed updates requires a release build with the feed public key embedded.
