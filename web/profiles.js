// The editor uses browser controls for password masking, paste and mobile keyboards.
// Only a successful save changes Rune's catalog. Drafts never enter session messages.
export function installProfiles(instance, initial) {
    const dialog = document.querySelector("#connection");
    const form = dialog.querySelector("form");
    const fields = form.elements;
    const endpoint = fields.url;
    const password = fields.password;
    const forget = fields.forget;
    const remove = dialog.querySelector(".remove");
    const error = dialog.querySelector("[role=alert]");
    let path, notify, saving = false;
    window.redwoodProfiles = () => initial;
    window.redwoodListenProfiles = callback => { notify = callback; };

    async function request(method, data) {
        const response = await fetch(path, {
            method,
            headers: {"x-redwood-instance": instance, "Content-Type": "application/json"},
            body: JSON.stringify(data),
        });
        if (!response.ok) throw Error(await response.text() || "Could not update connections.");
        return response.json();
    }

    // Rune dispatches on pointer-up. Let the following synthetic touch click
    // land on the canvas before opening a dialog under the user's finger.
    window.redwoodEditProfile = handle => requestAnimationFrame(() => openEditor(handle));

    async function openEditor(handle) {
        if (dialog.open) return;
        path = handle ? "/profiles/" + new URL(handle).hostname.slice("profile-".length) : "/profiles";
        form.reset();
        error.textContent = "";
        dialog.querySelector("h2").textContent = handle ? "Connection settings" : "Add connection";
        remove.hidden = !handle;
        forget.parentElement.hidden = true;
        password.placeholder = "Optional";
        fields.details.disabled = Boolean(handle);
        dialog.showModal();
        if (!handle) return;
        const loading = path;
        try {
            const {profile, has_password} = await request("GET");
            if (!dialog.open || path !== loading) return;
            fields.title.value = profile.name;
            endpoint.value = profile.url;
            fields.ssh.value = profile.ssh || "";
            fields.tls.checked = profile.url.startsWith("rediss:");
            fields.read_only.checked = profile.read_only;
            forget.parentElement.hidden = !has_password;
            if (has_password) password.placeholder = "Saved · enter a new password to replace";
            fields.details.disabled = false;
        } catch (e) {
            error.textContent = e.message;
        }
    }
    dialog.oncancel = event => { if (saving) event.preventDefault(); };
    dialog.onclose = () => form.reset();
    dialog.querySelector(".cancel").onclick = () => dialog.close();
    dialog.onkeydown = event => event.stopPropagation();

    forget.onchange = () => { if (forget.checked) password.value = ""; };
    password.oninput = () => { forget.checked = false; };
    endpoint.oninput = () => {
        fields.tls.checked = /^rediss:/i.test(endpoint.value.trim());
        password.value = "";
    };
    fields.ssh.oninput = () => { password.value = ""; };
    fields.tls.onchange = () => {
        const scheme = fields.tls.checked ? "rediss://" : "redis://";
        endpoint.value = scheme + endpoint.value.trim().replace(/^rediss?:\/\//i, "");
    };
    // Preserve the original path for server-side validation before URL normalization.
    endpoint.onpaste = event => {
        const raw = event.clipboardData?.getData("text/plain").trim();
        if (!/^rediss?:\/\//i.test(raw)) return;
        event.preventDefault();
        try {
            const url = new URL(raw);
            const secret = decodeURIComponent(url.password);
            endpoint.value = raw.replace(/^(rediss?:\/\/)[^/?#]*@/i,
                (_, scheme) => scheme + (url.username ? url.username + "@" : ""));
            endpoint.oninput();
            password.value = secret;
            if (secret) forget.checked = false;
            error.textContent = "";
        } catch {
            error.textContent = "Check the Redis URL and password encoding.";
        }
    };

    async function submit(method, data, connect) {
        if (saving) return;
        saving = true;
        fields.details.disabled = true;
        dialog.querySelector(".cancel").disabled = true;
        error.textContent = "";
        try {
            const update = await request(method, data);
            initial = JSON.stringify(update.profiles);
            notify(JSON.stringify({...update, connect}));
            dialog.close();
        } catch (e) {
            error.textContent = e.message;
        } finally {
            fields.details.disabled = false;
            dialog.querySelector(".cancel").disabled = false;
            saving = false;
        }
    }
    remove.onclick = () => {
        if (confirm("Remove this saved connection and disconnect its open sessions?")) {
            submit("DELETE", undefined, false);
        }
    };
    form.onsubmit = event => {
        event.preventDefault();
        submit(path === "/profiles" ? "POST" : "PUT", {
            name: fields.title.value, url: endpoint.value, password: password.value,
            ssh: fields.ssh.value, read_only: fields.read_only.checked, forget: forget.checked,
        }, event.submitter?.value !== "save");
    };
}
