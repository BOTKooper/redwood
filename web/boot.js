import {installSessions} from "./session.js";
import "./mobile.js";
import {installProfiles} from "./profiles.js";
// The canvas stays behind this region. Keep nodes and scroll momentum when
// INFO refreshes, updating only the cells whose text actually changed.
const info = document.createElement("section");
info.id = "redwood-info";
info.setAttribute("aria-label", "Server info");
info.hidden = true;
// Real cells keep wrapping, native selection and clipboard order aligned.
const table = document.createElement("table");
table.setAttribute("aria-label", "Redis INFO");
const columns = document.createElement("colgroup");
columns.append(document.createElement("col"), document.createElement("col"));
table.append(columns);
const body = table.createTBody();
info.append(table);
document.body.append(info);
let infoScope, infoRows, pendingRows;
function selectingInfo() {
    const selection = document.getSelection();
    return selection && !selection.isCollapsed &&
        (info.contains(selection.anchorNode) || info.contains(selection.focusNode));
}
document.addEventListener("selectionchange", () => {
    if (pendingRows && !selectingInfo()) updateInfo(pendingRows);
});
window.redwoodInfo = (x, y, width, height, scope, rows) => {
    if (!rows) {
        if (!info.hidden) {
            info.hidden = true;
            body.replaceChildren();
            pendingRows = infoScope = infoRows = undefined;
        }
        return;
    }
    info.hidden = false;
    Object.assign(info.style, {left:x+"px", top:y+"px", width:width+"px", height:height+"px"});
    if (scope !== infoScope) {
        if (selectingInfo()) document.getSelection().removeAllRanges();
        infoScope = scope;
        info.scrollTop = 0;
    }
    // A live refresh must never replace a text node under a selection handle.
    if (selectingInfo()) {
        pendingRows = rows;
        return;
    }
    updateInfo(rows);
};
function updateInfo(rows) {
    pendingRows = undefined;
    if (rows === infoRows) return;
    infoRows = rows;
    let index = 0, last = "";
    function next(header) {
        let row = body.rows[index];
        if (!row) row = body.insertRow();
        index++;
        if (header && row.firstChild?.localName !== "th") {
            const th = document.createElement("th");
            th.colSpan = 2;
            row.replaceChildren(th);
        } else if (!header && row.cells.length !== 2) {
            row.replaceChildren();
            row.insertCell();
            row.insertCell();
        }
        return row;
    }
    function text(el, value) {
        if (el.textContent !== value) el.textContent = value;
    }
    for (const [section, key, value] of JSON.parse(rows)) {
        if (section && section !== last) text(next(true).firstChild, section);
        last = section;
        const row = next(false);
        text(row.firstChild, key);
        text(row.lastChild, value);
    }
    if (!index) text(next(true).firstChild, "No matching fields.");
    while (body.rows.length > index) body.lastChild.remove();
}

// Some browsers lack the async Clipboard API. Supply plain text to the browser's
// user-initiated copy event without replacing the user's table selection.
window.redwoodCopyText = text => {
    if (navigator.clipboard?.writeText) return false;
    let handled = false;
    function write(event) {
        if (!event.clipboardData) return;
        event.clipboardData.setData("text/plain", text);
        event.preventDefault();
        handled = true;
    }
    document.addEventListener("copy", write, true);
    try {
        return document.execCommand("copy") && handled;
    } catch {
        return false;
    } finally {
        document.removeEventListener("copy", write, true);
    }
};
window.redwoodCompact = () => window.innerWidth < 800;
const status = document.querySelector("#status");
window.redwoodDownload = (name, data) => {
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([data.slice()]));
    a.download = name;
    a.click();
    setTimeout(() => URL.revokeObjectURL(a.href), 30000);
};
try {
    const [response, {default: init}] = await Promise.all([fetch("/profiles"), import("./app.js")]);
    if (!response?.ok) throw Error("This device cannot access this Redwood server.");
    const instance = response.headers.get("x-redwood-instance");
    installSessions(instance);
    installProfiles(instance, await response.text());
    await init();
    status.remove();
} catch (error) {
    status.querySelector("p").textContent = error.message;
    console.error(error);
}
