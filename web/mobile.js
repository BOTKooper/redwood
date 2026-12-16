// Rune lays out the viewport. Only native browser scrolling moves its contents.
const list = document.createElement("section");
list.id = "mobile-list";
list.hidden = true;
document.body.append(list);
let dispatch, scope, snapshot;
window.redwoodListen = handler => { dispatch = (op, index, value = "") => handler(op, index, value); };
function node(tag, name, text) {
    const el = document.createElement(tag);
    el.className = name;
    if (text !== undefined) el.textContent = text;
    return el;
}
function button(op, index, title) {
    const el = node("button", op, title);
    el.type = "button";
    el.onclick = () => dispatch(op, index);
    return el;
}
const glyphs = new Map([["string","T"],["hash","#"],["list","☷"],["set","◇"],["zset","⇅"],["stream","↦"]]);
function keys([readonly, rows]) {
    const height = 40;
    const container = node("div", "tree");
    container.style.height = rows.length * height + "px";
    list.append(container);
    // Overscan in both directions. Reuse mounted nodes through a fling.
    const mounted = new Map();
    function draw() {
        const first = Math.max(0, Math.floor(list.scrollTop / height) - 32);
        const end = Math.min(rows.length, first + Math.ceil(list.clientHeight / height) + 64);
        for (const [i, el] of mounted) {
            if (i < first || i >= end) { el.remove(); mounted.delete(i); }
        }
        for (let i = first; i < end; i++) {
            if (mounted.has(i)) continue;
            const [name, depth, kind, count, active] = rows[i];
            const group = count > 0;
            const row = node("div", "tree-row");
            row.style.top = i * height + "px";
            row.style.paddingLeft = Math.min(depth, 10) * 15 + "px";
            const open = button(group ? "folder" : "key", i);
            if (group) {
                open.setAttribute("aria-expanded", active);
                open.append(node("span","chevron",active ? "⌄" : "›"), node("i","folder-icon"));
            } else {
                if (active) row.classList.add("selected");
                const icon = node("span","symbol",glyphs.get(kind) || "·");
                icon.dataset.kind = kind;
                icon.setAttribute("aria-label",kind);
                open.append(icon);
            }
            open.append(node("span","name",name || "(empty)"));
            if (group) open.append(node("span","count",count));
            row.append(open);
            if (group && !readonly) {
                const add = button("add", i, "+");
                add.setAttribute("aria-label","New key in " + name);
                row.append(add);
            }
            container.append(row);
            mounted.set(i,row);
        }
    }
    list.onscroll = draw;
    return draw;
}
function collection([readonly,kind,rows]) {
    for (const [index,field,value] of rows) {
        const row = node("div","record");
        const open = button("entry",index);
        open.dataset.kind = kind;
        open.append(node("span","field",field));
        if (kind !== "set") open.append(node("span","value",value));
        row.append(open);
        if (!readonly) {
            const remove = button("remove",index,"−");
            remove.setAttribute("aria-label","Remove entry");
            row.append(remove);
        }
        list.append(row);
    }
}
function transcript(rows) {
    rows.forEach(([command, hidden, reply, error, elapsed], index) => {
        const entry = node("article","command-row");
        entry.append(node("code","line",command));
        const actions = node("div","actions");
        if (!hidden) actions.append(button("reuse",index,"Reuse"),button("command",index,"Copy command"));
        if (reply !== null) actions.append(button("reply",index,"Copy reply"),node("small","count",elapsed+" ms"));
        entry.append(actions,node("pre",error?"error":"output",reply ?? "Running…"));
        list.append(entry);
    });
}
function documentView([source,json,hit]) {
    const pre = node("pre","document");
    // All slices remain contiguous selectable text, including newlines.
    function append(text) {
        if (!json || source.length > 256*1024) { pre.append(text); return; }
        let offset = 0;
        for (const match of text.matchAll(/"(?:[^"\\]|\\.)*"|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?|true|false|null/g)) {
            const token = match[0];
            pre.append(text.slice(offset,match.index));
            offset = match.index + token.length;
            const type = token[0] === '"' ? (/^\s*:/.test(text.slice(offset)) ? "property" : "string") : "literal";
            pre.append(node("span",type,token));
        }
        pre.append(text.slice(offset));
    }
    if (!hit) append(source);
    else {
        const [start,length] = hit;
        append(source.slice(0,start));
        pre.append(node("mark","match",source.slice(start,start+length)));
        append(source.slice(start+length));
    }
    list.append(pre);
    return () => pre.querySelector("mark")?.scrollIntoView({block:"center"});
}
const offsets = new Map();
const renderers = {keys,collection,console:transcript,document:documentView};
window.redwoodPanel = (kind, id, data, rect) => {
    const next = kind + ":" + id;
    if (scope && scope !== next) {
        offsets.set(scope,list.scrollTop);
        if (offsets.size > 32) offsets.delete(offsets.keys().next().value);
    }
    if (!kind) {
        if (!list.hidden) {
            list.hidden = true;
            list.onscroll = null;
            list.replaceChildren();
            scope = snapshot = undefined;
        }
        return;
    }
    const [x,y,w,h] = rect;
    list.hidden = false;
    Object.assign(list.style,{left:x+"px",top:y+"px",width:w+"px",height:h+"px"});
    if (scope === next && (!data || snapshot === data)) { list.onscroll?.(); return; }
    const offset = scope === next ? list.scrollTop : offsets.get(next) || 0;
    const bottom = kind === "console" && (scope === next || !offsets.has(next));
    scope = next;
    snapshot = data;
    list.dataset.view = kind;
    list.onscroll = null;
    list.replaceChildren();
    const ready = renderers[kind](JSON.parse(data));
    list.scrollTop = bottom ? list.scrollHeight : offset;
    ready?.();
};

// Keep the input and submit button in a single browser form. An iOS keyboard
// transition must not refocus Rune's hidden textarea during a tap on Run.
const form = document.createElement("form");
form.id = "console-form";
form.hidden = true;
const command = document.createElement("input");
command.setAttribute("aria-label", "Redis command");
command.placeholder = "Enter a Redis command";
command.autocomplete = "off";
command.autocapitalize = "none";
command.setAttribute("autocorrect", "off");
command.spellcheck = false;
command.enterKeyHint = "go";
const run = document.createElement("button");
run.type = "submit";
run.textContent = "Run";
form.append(command,run);
document.body.append(form);
let blocked = false;
let composing = false;
function updateRun() {
    run.disabled = blocked || composing || !command.value.trim();
}
command.oncompositionstart = () => { composing = true; updateRun(); };
command.oncompositionend = () => {
    composing = false;
    updateRun();
    dispatch("input", 0, command.value);
};
command.oninput = () => {
    updateRun();
    if (!composing) dispatch("input", 0, command.value);
};
command.onkeydown = event => {
    if (event.isComposing || event.shiftKey || event.metaKey || event.ctrlKey) return;
    const shortcut = ["ArrowUp","ArrowDown","Tab","Escape"].indexOf(event.key);
    if (shortcut < 0) return;
    event.preventDefault();
    dispatch("shortcut", shortcut + 1, command.value);
};
// Let the button receive the click before focus loss resizes the viewport.
run.onpointerdown = event => event.preventDefault();
form.onsubmit = event => {
    event.preventDefault();
    if (run.disabled || composing) return;
    run.disabled = true;
    dispatch("submit", 0, command.value);
    command.blur();
};
window.redwoodPrompt = (rect, value, busy) => {
    if (!rect.length) {
        if (!form.hidden) {
            command.blur();
            command.value = "";
            composing = false;
            form.hidden = true;
        }
        return;
    }
    const [x,y,width,height] = rect;
    form.hidden = false;
    Object.assign(form.style,{left:x+"px",top:y+"px",width:width+"px",height:height+"px"});
    if (!composing && command.value !== value) command.value = value;
    blocked = busy;
    updateRun();
};
