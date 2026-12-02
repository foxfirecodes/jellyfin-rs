const ticketDialog = document.querySelector(".ticket-dialog");
const ticketContent = ticketDialog.querySelector("[data-ticket-content]");
const ticketNotice = ticketDialog.querySelector(".ticket-dialog-status");
const fullscreenLink = ticketDialog.querySelector("[data-ticket-fullscreen]");
const results = document.querySelector("[data-ticket-results]");
let openedTicket = null;
let resultsRequest = null;

async function loadMarkup(url, selector, options) {
    const response = await fetch(url, options);
    const page = new DOMParser().parseFromString(await response.text(), "text/html");
    const content = page.querySelector(selector);
    if (!content) {
        throw new Error(page.querySelector("main h1")?.textContent || "Could not load the ticket.");
    }
    return {content, saved: response.ok};
}

function ticketLink(url) {
    return Array.from(results.querySelectorAll("[data-open-ticket]")).find(link => link.href === url);
}

async function refreshTicketResults(ticket) {
    resultsRequest?.abort();
    const request = new AbortController();
    resultsRequest = request;
    try {
        const {content} = await loadMarkup(location.href, "[data-ticket-results]", {signal: request.signal});
        if (request.signal.aborted) return;
        const focused = document.activeElement.closest("[data-open-ticket]")?.href;
        results.replaceChildren(...content.childNodes);
        if (focused) {
            (ticketLink(focused) ?? document.querySelector(".page-heading a")).focus({preventScroll: true});
        }
    } catch (error) {
        if (error.name !== "AbortError" && openedTicket === ticket) {
            ticketNotice.textContent = "Saved. Reload Tickets to refresh the list.";
        }
    }
}

async function openTicket(link) {
    const ticket = {url: link.href, load: new AbortController(), saving: false};
    openedTicket = ticket;
    fullscreenLink.href = ticket.url;
    ticketContent.replaceChildren();
    ticketNotice.textContent = "Loading ticket…";
    ticketDialog.showModal();
    try {
        const {content} = await loadMarkup(ticket.url, "[data-ticket-details]", {signal: ticket.load.signal});
        if (openedTicket === ticket) {
            ticketContent.replaceChildren(content);
            ticketNotice.textContent = "";
        }
    } catch (error) {
        if (openedTicket === ticket) ticketNotice.textContent = error.message;
    }
}

function closeTicket() {
    const ticket = openedTicket;
    openedTicket = null;
    ticket?.load.abort();
    ticketDialog.close();
    if (ticket) {
        (ticketLink(ticket.url) ?? document.querySelector(".page-heading a")).focus({preventScroll: true});
    }
}

results.addEventListener("click", event => {
    const link = event.target.closest("[data-open-ticket]");
    if (!link || event.defaultPrevented || event.button !== 0 || event.metaKey || event.ctrlKey
        || event.shiftKey || event.altKey || typeof ticketDialog.showModal !== "function") {
        return;
    }
    event.preventDefault();
    void openTicket(link);
});

ticketDialog.querySelector("[data-close-ticket]").addEventListener("click", closeTicket);
ticketDialog.addEventListener("cancel", event => {
    event.preventDefault();
    closeTicket();
});
ticketDialog.addEventListener("click", event => {
    if (event.target === ticketDialog) closeTicket();
});

ticketDialog.addEventListener("submit", async event => {
    const form = event.target;
    const ticket = openedTicket;
    event.preventDefault();
    if (!ticket || ticket.saving) return;
    const body = new URLSearchParams(new FormData(form, event.submitter));
    const buttons = form.querySelectorAll("button");
    for (const button of buttons) button.disabled = true;
    ticket.saving = true;
    ticketNotice.textContent = "Saving…";
    try {
        const {content, saved} = await loadMarkup(form.action, "[data-ticket-details]", {method: "POST", body});
        if (openedTicket === ticket) {
            ticketContent.replaceChildren(content);
            ticketNotice.textContent = saved ? "Saved." : "";
            const heading = content.querySelector("h1");
            heading.tabIndex = -1;
            heading.focus({preventScroll: true});
            if (!saved) content.querySelector("[role=alert]")?.scrollIntoView({block: "nearest"});
        }
        if (saved) void refreshTicketResults(ticket);
    } catch (error) {
        if (openedTicket === ticket) ticketNotice.textContent = error.message;
    } finally {
        for (const button of buttons) button.disabled = false;
        ticket.saving = false;
    }
});
