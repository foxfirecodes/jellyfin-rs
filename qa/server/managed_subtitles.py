# /// script
# requires-python = ">=3.11"
# dependencies = ["Pillow==13.0.0", "websocket-client==1.9.0"]
# ///
"""Drive pinned Web and native Desktop on the managed subtitle cargo-test fixture."""

from contextlib import ExitStack
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit

from smoke import chromium, cleanup_on_signal, fixture, until, web_login
from movie_srt import WebTrace, caption_at, web_select, web_visible
from flow_desktop import Candidate, DISPLAY_SIZE
from writable_desktop import choose_file, control, language, page, search, tap

USER = "operator"
PASSWORD = "subtitle-fixture-password"
TITLE = "Signal"
CUE = "Downloaded cue"
SRT = "1\n00:00:00,000 --> 00:00:28,000\nLocal editor cue\n"


def streams(server, item):
    return server.call(f"/Items/{item}")["MediaStreams"]


def managed(server, item):
    return {row["Index"]: row for row in streams(server, item)
            if row.get("JellyfinRustCanRemoveSubtitle")}


def web_editor(browser, server, item, local):
    before = managed(server, item)

    def added():
        new = managed(server, item)
        for index, row in new.items():
            if index not in before:
                return row

    def open_editor():
        browser.select("[...document.querySelectorAll('[data-action=menu], .btnMoreCommands')]"
                       ".find(e => e.checkVisibility())")
        browser.click("button, [role=option]", text="Edit subtitles")
        until("Stock Web did not load indexed subtitles", lambda: browser.js(
            "document.querySelector('.subtitleEditorDialog .subtitleList [data-index=\"0\"]')?.checkVisibility()"))

    open_editor()
    assert browser.js("!document.querySelector('.subtitleEditorDialog button.btnDelete[data-index=\"0\"]')")
    browser.click(".subtitleEditorDialog .btnOpenUploadMenu")
    until("Stock Web did not load the uploader", lambda: browser.js("!!document.querySelector('#uploadSubtitle')"))
    root = browser.invoke("DOM.getDocument")["root"]["nodeId"]
    node = browser.invoke("DOM.querySelector", nodeId=root, selector="#uploadSubtitle")["nodeId"]
    browser.invoke("DOM.setFileInputFiles", nodeId=node, files=[str(local)])
    until("Stock Web did not read the selected file", lambda: browser.js(
        "document.querySelector('.uploadSubtitleForm #fldUpload')?.checkVisibility()"))
    browser.js("""(() => {
        const form = document.querySelector('.uploadSubtitleForm');
        form.querySelector('#selectLanguage').value = 'deu';
        form.querySelector('#chkIsForced').checked = true;
        form.querySelector('#chkIsHearingImpaired').checked = true;
    })()""")
    browser.click(".uploadSubtitleForm button[type=submit]")
    upload = until("Stock Web did not create the selected subtitle", added)
    assert upload["Language"] in ("ger", "deu") and upload["IsForced"] and upload["IsHearingImpaired"]

    def remove(index):
        browser.click(f'.subtitleEditorDialog button.btnDelete[data-index="{index}"]')
        browser.click("button", text="Delete")
        until("Stock Web did not remove the selected subtitle", lambda: index not in managed(server, item))

    remove(upload["Index"])
    selector = ".subtitleEditorDialog #selectLanguage"
    browser.js(f"document.querySelector('{selector}').value = 'jpn'")
    browser.click(".subtitleEditorDialog .btnSearchSubtitles")
    until("Stock Web did not show the empty result", lambda: browser.js(
        "document.querySelector('.subtitleEditorDialog .noSearchResults')?.checkVisibility()"))
    browser.js(f"document.querySelector('{selector}').value = 'spa'")
    browser.click(".subtitleEditorDialog .btnSearchSubtitles")
    browser.select("[...document.querySelectorAll('.subtitleResults [data-subid]')]"
                   ".find(row => row.textContent.includes('Fixture Spanish'))?.querySelector('.btnDownload')")
    remote = until("Stock Web did not download the provider subtitle", added)
    assert remote["Language"] == "spa" and remote["IsForced"] and remote["IsHearingImpaired"]
    browser.click(".subtitleEditorDialog .btnCancel")
    open_editor()
    remove(remote["Index"])
    browser.click(".subtitleEditorDialog .btnCancel")
    assert managed(server, item) == before


def web(server, item, track, local, work):
    binary = os.environ.get("JELLYFIN_QA_SUBTITLE_CHROMIUM", "chromium")
    for name, bitrate in (("direct", 20_000_000), ("capped", 500_000)):
        logs = work / name
        logs.mkdir()
        with TemporaryDirectory(prefix="jfsub-") as temporary:
            alias = Path(temporary) / "run"
            alias.symlink_to(logs.resolve(), target_is_directory=True)
            with chromium(binary, alias, logs, server.origin, browser_type=WebTrace,
                          final_snapshot=False, temporary=alias) as browser:
                web_login(browser, server, USER, PASSWORD)
                until("Stock Web did not sign in", lambda: browser.js("location.hash.startsWith('#/home')"))
                browser.js(f"""(() => {{
                    for (const lan of ['true', 'false', 'undefined']) {{
                        localStorage.setItem('enableautobitratebitrate-Video-' + lan, 'false');
                        localStorage.setItem('maxbitrate-Video-' + lan, '{bitrate}');
                    }}
                }})()""")
                browser.invoke("Page.navigate", url=f"{server.origin}/web/#/details?id={item}")
                if name == "direct":
                    web_editor(browser, server, item, local)
                playback = len(browser.network)
                browser.click(".btnPlayOrResume, .btnPlay[data-action=resume]")
                until("Stock Web did not play video", lambda: web_visible(browser))
                label = managed(server, item)[track]["DisplayTitle"]
                web_select(browser, label)
                caption_at(browser, 0, CUE, margin=25)
                web_select(browser, "Off")
                caption_at(browser, 0, None, margin=27)
                assert any(".m3u8" in row["path"] for row in browser.network[playback:]) == (name == "capped")
                assert any(row.get("status") == 200 and f"/Subtitles/{track}/" in row["path"]
                           for row in browser.subtitles)
                print(f"Stock Web selected, rendered and cleared managed SRT on {name} playback.", flush=True)


def desktop(binary, server, item, local, work):
    before = managed(server, item)

    def added():
        for index, row in managed(server, item).items():
            if index not in before:
                return row

    with ExitStack() as stack:
        client = Candidate(stack, binary, work, DISPLAY_SIZE, server.origin, username=USER,
                           password=PASSWORD, profile=work / "native-profile")
        page(client, "home")
        search(client, TITLE)
        tap(client, "More", role="button")
        tap(client, "Edit subtitles")
        control(client, name="Choose file")
        assert not any(row["name"].startswith("Remove English") for row in client.snapshot()["controls"])

        choose_file(client, work, local, "Choose subtitle")
        upload = until("Desktop did not upload a subtitle", added)
        tap(client, "Remove " + upload["DisplayTitle"])
        tap(client, "Remove permanently")
        until("Desktop did not remove the uploaded subtitle", lambda: upload["Index"] not in managed(server, item))

        language(client, "Spanish")
        tap(client, "Search", role="button", group="")
        tap(client, "Download Fixture Spanish")
        remote = until("Desktop did not download a provider subtitle", added)
        assert remote["IsForced"] and remote["IsHearingImpaired"]
        tap(client, "Remove " + remote["DisplayTitle"])
        tap(client, "Remove permanently")
        until("Desktop did not remove the downloaded subtitle", lambda: remote["Index"] not in managed(server, item))
        tap(client, "Close")
        assert managed(server, item) == before
        print("Native Linux Desktop uploaded, searched, downloaded and removed managed SRT.", flush=True)


def main():
    origin, item, track, scratch = sys.argv[1:]
    work = Path(scratch) / "subtitle-replay"
    work.mkdir()
    local = work / "Fixture editor.srt"
    local.write_text(SRT)
    server = fixture.Server(urlsplit(origin).port)
    server.sign_in(USER, PASSWORD)
    with cleanup_on_signal():
        if binary := os.environ.get("JELLYFIN_QA_SUBTITLE_DESKTOP"):
            desktop(binary, server, item, local, work)
        if os.environ.get("JELLYFIN_QA_SUBTITLE_WEB"):
            web(server, item, int(track), local, work)


if __name__ == "__main__":
    main()
