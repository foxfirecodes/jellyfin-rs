function readPreference(key) {
    try {
        return localStorage.getItem(key);
    } catch {
        return null;
    }
}

function savePreference(key, value) {
    try {
        localStorage.setItem(key, value);
    } catch {
        // The server-rendered form and navigation still work when storage is unavailable.
    }
}

const reportProjectKey = "jellyfin.report-project";
const reportProject = document.querySelector("[data-remember-project]");
if (reportProject) {
    const saved = readPreference(reportProjectKey);
    if (Array.from(reportProject.options).some(option => option.value === saved)) {
        reportProject.value = saved;
    }
}

const confirmation = document.querySelector("[data-reported-project]");
if (confirmation) {
    savePreference(reportProjectKey, confirmation.dataset.reportedProject);
    const dismiss = confirmation.querySelector(".toast-dismiss");
    dismiss.hidden = false;
    dismiss.addEventListener("click", () => confirmation.remove());

    const url = new URL(location.href);
    url.searchParams.delete("reported");
    history.replaceState(history.state, "", url);
}

function ticketFilters(params, toolbar) {
    const filters = new URLSearchParams();
    if (params.getAll("view").filter(Boolean).at(-1) === "board") {
        filters.set("view", "board");
    }
    for (const [key, values] of [["project", toolbar.dataset.projects], ["status", toolbar.dataset.statuses]]) {
        const value = params.getAll(key).filter(Boolean).at(-1);
        if (values.split(" ").includes(value)) {
            filters.set(key, value);
        }
    }
    return filters;
}

const toolbar = document.querySelector("[data-ticket-preferences]");
if (toolbar) {
    const ticketViewKey = "jellyfin.ticket-view";
    const url = new URL(location.href);
    if (["view", "project", "status", "before"].some(key => url.searchParams.has(key))) {
        savePreference(ticketViewKey, ticketFilters(url.searchParams, toolbar).toString());
    } else {
        const filters = ticketFilters(new URLSearchParams(readPreference(ticketViewKey)), toolbar);
        for (const [key, value] of filters) {
            url.searchParams.set(key, value);
        }
        if (filters.size) {
            location.replace(url);
        }
    }
}
