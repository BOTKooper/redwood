// Run against a packaged or freshly built dual-mode binary. No live Redis needed.
import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {mkdtemp, mkdir, writeFile, rm} from "node:fs/promises";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {createInterface} from "node:readline";
import test from "node:test";

const binary = process.env.REDWOOD_TEST_BINARY;
test("headless startup, embedded UI and private profile handles",
    {skip: !binary, timeout: 15000}, async t => {
        const home = await mkdtemp(join(tmpdir(), "redwood-test-"));
        t.after(() => rm(home, {recursive:true, force:true}));
        const env = {...process.env, HOME:home, XDG_CONFIG_HOME:join(home,"xdg")};
        for (const key of ["DISPLAY","WAYLAND_DISPLAY","REDWOOD_SERVER_PROFILES"]) delete env[key];
        async function profile(dir, name) {
            await mkdir(dir, {recursive:true});
            const file = join(dir, "connections.json");
            await writeFile(file, JSON.stringify([{name, url:"redis://private.example:6379/4", read_only:true}]));
            return file;
        }
        async function check(name) {
            const proc = spawn(binary, ["--serve","127.0.0.1:0"], {env, stdio:["ignore","pipe","inherit"]});
            const exited = new Promise((resolve,reject) => {
                proc.once("error", reject);
                proc.once("exit", resolve);
            });
            const stop = () => proc.kill();
            t.signal.addEventListener("abort", stop);
            try {
                const lines = createInterface({input:proc.stdout});
                const first = await Promise.race([lines[Symbol.asyncIterator]().next(),exited]);
                const url = first.value.match(/http:\/\/127\.0\.0\.1:\d+\//)[0];
                const profiles = await fetch(url+"profiles");
                assert.ok(profiles.headers.get("x-redwood-instance"));
                assert.deepEqual(await profiles.json(), [{name,url:"redis://profile-0/4",read_only:true}]);
                const wasm = await fetch(url+"app_bg.wasm");
                assert.equal(wasm.headers.get("content-type"),"application/wasm");
                assert.equal(Buffer.from(await wasm.arrayBuffer()).readUInt32BE(),0x0061736d);
            } finally {
                t.signal.removeEventListener("abort", stop);
                stop();
                await exited;
            }
        }
        if (process.platform === "linux") {
            await profile(join(env.XDG_CONFIG_HOME,"redwood"), "XDG");
            await check("XDG");
            await profile(join(home,".config","redwood"), "Legacy");
            await check("Legacy");
        }
        env.REDWOOD_SERVER_PROFILES = await profile(join(home,"explicit"), "Explicit");
        await check("Explicit");
    });
