const status = document.querySelector("#status");
const report = document.querySelector("#report");

function sameServerToken() {
    const credentials = JSON.parse(localStorage.getItem("jellyfin_credentials") || "{}");
    return credentials.Servers?.find(server => server.AccessToken &&
        [server.ManualAddress, server.LocalAddress, server.RemoteAddress, server.Address]
            .filter(address => typeof address === "string")
            .some(address => {
                try { return new URL(address).origin === location.origin; }
                catch { return false; }
            }))?.AccessToken;
}

function field(list, label, value) {
    if (value === null || value === undefined || value === "") return;
    const name = document.createElement("dt");
    const display = document.createElement("dd");
    name.textContent = label;
    display.textContent = value;
    list.append(name, display);
}

function supported(values) {
    return Object.entries(values || {}).filter(([, available]) => available).map(([name]) => name).join(", ");
}

function render(data, token) {
    const settings = document.querySelector("#configuration");
    settings.replaceChildren();
    const playback = data.Playback;
    field(settings, "Mode", playback.Mode);
    field(settings, "Software available", supported(playback.Software));
    const hardware = playback.Hardware;
    if (hardware) {
        field(settings, "Render device", hardware.Device);
        field(settings, "Tested H.264 scale and encode", hardware.H264ScaleEncodeProbe ? "Passed" : "Unavailable");
        field(settings, "Tested HDR10 tone mapping", hardware.Hdr10ToSdrProbe ? "Passed" : "Unavailable");
        field(settings, "VA-API decode profiles", supported(hardware.DecodeProfiles));
        field(settings, "VA-API HEVC Main10 decode and encode", hardware.HevcHdr10DecodeEncodeAdvertised ? "Advertised" : "Unavailable");
        field(settings, "VA-API AV1 encoding", hardware.Av1EncodeEnabled ? "Enabled" : "Disabled");
    }
    const players = document.querySelector("#players");
    players.replaceChildren();
    document.querySelector("#idle").hidden = data.Sessions.length !== 0;
    for (const session of data.Sessions) {
        const article = document.createElement("article");
        const heading = document.createElement("h3");
        heading.textContent = session.NowPlayingItem.Name;
        const details = document.createElement("dl");
        const state = session.PlayState;
        const conversion = session.TranscodingInfo;
        const telemetry = session.RustPlaybackDiagnostics;
        field(details, "Viewer", session.UserName);
        field(details, "Device", [session.DeviceName, session.Client].filter(Boolean).join(" · "));
        const methods = {DirectPlay: "Direct Play", DirectStream: "Direct Stream", Transcode: "Transcoding"};
        field(details, "Method", methods[state.PlayMethod] || state.PlayMethod);
        field(details, "Position", `${(state.PositionTicks / 10000000).toFixed(1)} s${state.IsPaused ? " (paused)" : ""}`);
        field(details, "Reason", conversion?.TranscodeReasons?.join(", "));
        if (conversion?.Width && conversion?.Height) field(details, "Output", `${conversion.Width} × ${conversion.Height} · ${conversion.VideoCodec}`);
        field(details, "Last fragment wait", telemetry?.LastFragmentWaitMs == null ? null : `${telemetry.LastFragmentWaitMs} ms`);
        field(details, "Last fragment error", telemetry?.LastFragmentError);
        const stages = telemetry?.LastSuccessfulJob;
        if (stages) {
            field(details, "Video decode", stages.VideoDecode);
            field(details, "Scale", stages.Scale);
            field(details, "Tone mapping", stages.ToneMap);
            field(details, "Video encode", stages.VideoEncode);
            field(details, "Audio", stages.Audio);
            field(details, "Job time", `${stages.WorkerMs} ms`);
        }
        article.append(heading, details);
        players.append(article);
    }
    const issues = document.querySelector("#issues");
    issues.replaceChildren();
    document.querySelector("#no-issues").hidden = data.Attention.length !== 0;
    for (const issue of data.Attention) {
        const article = document.createElement("article");
        const heading = document.createElement("h3");
        heading.textContent = issue.Name || issue.Library;
        const detail = document.createElement("p");
        detail.textContent = `${issue.Library} · ${issue.Reason}`;
        const retry = document.createElement("button");
        retry.textContent = "Retry";
        retry.onclick = async () => {
            retry.disabled = true;
            try {
                const result = await fetch(`../Items/${encodeURIComponent(issue.RetryId)}/Refresh?MetadataRefreshMode=FullRefresh`, {
                    method: "POST", headers: {"X-Emby-Token": token}, signal: AbortSignal.timeout(8000),
                });
                retry.textContent = result.ok ? "Queued" : "Retry failed";
            } catch {
                retry.textContent = "Retry failed";
            }
        };
        article.append(heading, detail, retry);
        if (issue.IdentifyId) {
            const item = document.createElement("a");
            item.href = `./#/details?id=${encodeURIComponent(issue.IdentifyId)}`;
            item.textContent = "Open item to identify";
            article.append(" ", item);
        }
        issues.append(article);
    }
}

async function refresh() {
    let next = 5000;
    try {
        const token = sameServerToken();
        if (!token) {
            status.textContent = "Sign in to this server as an administrator.";
            report.hidden = true;
            return;
        }
        const result = await fetch("../ServerDiagnostics", {
            headers: {"X-Emby-Token": token},
            signal: AbortSignal.timeout(8000),
        });
        if (!result.ok) {
            report.hidden = true;
            status.textContent = result.status === 401 || result.status === 403
                ? "Sign in to this server as an administrator." : "Diagnostics unavailable.";
            return;
        }
        render(await result.json(), token);
        status.textContent = "";
        report.hidden = false;
    } catch {
        status.textContent = "Diagnostics unavailable.";
        next = 10000;
    }
    setTimeout(refresh, next);
}

refresh();
