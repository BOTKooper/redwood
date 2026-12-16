// One socket per workspace. A suspended tab can lose its transport without
// losing its key tree or drafts. Only unsubmitted requests wait for a new socket.
export function installSessions(instance) {
    const url = new URL("/session", location.href);
    url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
    url.searchParams.set("instance", instance);
    const clients = new Map();
    let next = 0;
    window.redwoodOpen = reply => {
        const id = ++next;
        clients.set(id, new Client(url, reply));
        return id;
    };
    window.redwoodSend = (id, message) => {
        const client = clients.get(id);
        if (!client) return false;
        client.send(message);
        return true;
    };
    window.redwoodClose = id => {
        clients.get(id)?.close();
        clients.delete(id);
    };
}

class Client {
    socket = null;
    queue = [];
    pending = [];
    profile = null;
    db = null;

    constructor(url, reply) {
        this.url = url;
        this.reply = reply;
    }
    close() {
        const socket = this.socket;
        this.socket = null;
        if (socket) {
            socket.onopen = socket.onmessage = socket.onclose = null;
            socket.close();
        }
        this.queue = [];
        this.pending = [];
        this.profile = this.db = null;
    }
    send(message) {
        if (message === '"Disconnect"') return this.close();
        if (message === '"Cancel"') {
            // A batch still waiting for reconnect can be stopped before any key changes.
            const index = this.queue.findIndex(msg => msg.startsWith('{"Batch":'));
            if (index !== -1) {
                const [queued] = this.queue.splice(index, 1);
                const {Batch:[keys, action]} = JSON.parse(queued);
                this.reply(JSON.stringify({Ok:{Batch:{action, total:keys.length, done:[], error:"Stopped before sending."}}}));
            } else if (this.socket?.readyState === WebSocket.OPEN && !this.restoring) {
                this.socket.send(message);
            }
            return;
        }
        this.queue.push(message);
        if (!this.socket) this.open();
        else if (this.socket.readyState === WebSocket.OPEN && !this.restoring) this.flush();
    }
    flush() {
        for (const msg of this.queue) {
            // Keep only the profile handle or a marker, never a copy of a write.
            this.pending.push(msg.startsWith('{"Connect":') ? msg : null);
            this.socket.send(msg);
        }
        this.queue = [];
    }
    fail(reason) {
        const count = this.pending.length + this.queue.length;
        const {profile, db} = this;
        this.close();
        this.profile = profile;
        this.db = db;
        for (let i = 0; i < count; i++) this.reply(JSON.stringify({Err:reason}));
    }
    open() {
        const socket = this.socket = new WebSocket(this.url);
        this.restoring = this.profile ? "connect" : null;
        socket.onopen = () => {
            if (this.restoring) socket.send(this.profile);
            else this.flush();
        };
        socket.onclose = () => this.fail(this.pending.length
            ? "Connection lost. Check the result before retrying. No commands were replayed."
            : "Cannot reach Redwood. Check the network or reload if the server restarted.");
        socket.onmessage = ({data}) => {
            if (this.restoring) {
                const {Ok:ok, Err:error} = JSON.parse(data);
                if (error) return this.fail(error);
                if (this.restoring === "connect" && ok?.Connected) {
                    if (ok.Connected[1] !== this.db) {
                        this.restoring = "select";
                        socket.send(JSON.stringify({Select:[this.db,true]}));
                        return;
                    }
                } else if (this.restoring !== "select" || ok?.Selected?.[0] !== this.db) {
                    return this.fail("Could not restore the selected database. Reload Redwood.");
                }
                this.restoring = null;
                this.flush();
                return;
            }
            if (!data.startsWith('{"Ok":{"Progress":')) {
                const request = this.pending.shift();
                if (request && data.startsWith('{"Ok":{"Connected":')) {
                    this.profile = request;
                    this.db = JSON.parse(data).Ok.Connected[1];
                } else if (data.startsWith('{"Ok":{"Selected":')) {
                    this.db = JSON.parse(data).Ok.Selected[0];
                }
            }
            this.reply(data);
        };
    }
}
