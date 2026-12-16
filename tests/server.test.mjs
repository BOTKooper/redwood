// Run against a packaged or freshly built dual-mode binary. No live Redis needed.
import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {mkdtemp, mkdir, readFile, stat, writeFile, rm} from "node:fs/promises";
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
        for (const key of ["DISPLAY","WAYLAND_DISPLAY","REDWOOD_SERVER_PROFILES","REDWOOD_DATA_DIR"]) delete env[key];
        async function profile(dir, name) {
            await mkdir(dir, {recursive:true});
            const file = join(dir, "connections.json");
            await writeFile(file, JSON.stringify([{name, url:"redis://private.example:6379/4", read_only:true}]));
            return file;
        }
        async function check(name, rename) {
            const proc = spawn(binary, ["--serve","--port","0"], {env, stdio:["ignore","pipe","inherit"]});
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
                assert.equal(profiles.headers.get("cache-control"), "no-store");
                assert.ok(profiles.headers.get("x-redwood-instance"));
                assert.deepEqual(await profiles.json(), [{name,url:"redis://profile-0/4",read_only:true}]);
                if (rename) {
                    const response = await fetch(url+"profiles/0", {
                        method:"PUT",
                        headers: {
                            origin:new URL(url).origin,
                            "x-redwood-instance":profiles.headers.get("x-redwood-instance"),
                            "content-type":"application/json",
                        },
                        body:JSON.stringify({name:rename,url:"redis://private.example:6379/4",read_only:true}),
                    });
                    assert.equal(response.status,200);
                }
                const index = await fetch(url);
                assert.equal(index.headers.get("cache-control"), "no-store");
                const html = await index.text();
                const prefix = html.match(/src="(\/assets\/[a-f0-9]{24}\/)boot\.js"/)[1];
                assert.ok(html.includes(`href="${prefix}app_bg.wasm"`));
                assert.ok(html.includes(`href="${prefix}favicon.svg"`));
                const assets = new URL(prefix, url).href;
                const icon = await fetch(assets+"favicon.svg");
                assert.equal(icon.headers.get("content-type"),"image/svg+xml");
                assert.match(await icon.text(), /<svg/);
                const fallback = await fetch(url+"favicon.ico");
                assert.equal(Buffer.from(await fallback.arrayBuffer()).readUInt32LE(), 65536);
                const font = await fetch(assets+"IBMPlexMono-Regular.ttf");
                assert.equal(font.headers.get("content-type"),"font/ttf");
                assert.equal(Buffer.from(await font.arrayBuffer()).readUInt32BE(),0x00010000);
                const wasm = await fetch(assets+"app_bg.wasm", {headers:{"accept-encoding":"gzip"}});
                assert.equal(wasm.headers.get("content-type"),"application/wasm");
                assert.match(wasm.headers.get("cache-control"), /immutable/);
                assert.equal(wasm.headers.get("vary"), "Accept-Encoding");
                assert.equal(wasm.headers.get("content-encoding"), "gzip");
                const bytes = Buffer.from(await wasm.arrayBuffer());
                assert.equal(bytes.readUInt32BE(),0x0061736d);
                assert.ok(Number(wasm.headers.get("content-length")) < bytes.length);
                const raw = await fetch(assets+"app_bg.wasm", {
                    method:"HEAD", headers:{"accept-encoding":"br, gzip;q=0"},
                });
                assert.equal(raw.headers.get("content-encoding"), null);
                assert.equal(Number(raw.headers.get("content-length")), bytes.length);
                assert.equal((await fetch(url+"assets/stale/app_bg.wasm")).status, 404);
            } finally {
                t.signal.removeEventListener("abort", stop);
                stop();
                await exited;
            }
        }
        if (process.platform === "linux") {
            await profile(join(env.XDG_CONFIG_HOME,"redwood"), "XDG");
            await check("XDG");
            const desktop = await profile(join(home,".config","redwood"), "Legacy");
            const original = await readFile(desktop,"utf8");
            await check("Legacy","Browser");
            await check("Browser");
            assert.equal(await readFile(desktop,"utf8"),original);
        }
        env.REDWOOD_DATA_DIR = join(home,"data");
        await profile(env.REDWOOD_DATA_DIR, "Volume");
        await check("Volume","Saved");
        await check("Saved");
        env.REDWOOD_SERVER_PROFILES = await profile(join(home,"explicit"), "Explicit");
        await check("Explicit");
    });

test("web connections persist, keep secrets server-side and retire stale handles",
    {skip: !binary, timeout: 15000}, async t => {
        const home = await mkdtemp(join(tmpdir(), "redwood-edit-"));
        const file = join(home, "profiles.json");
        const external = join(home, "external");
        await writeFile(external, "external-secret");
        await writeFile(file, JSON.stringify([{name:"Legacy",url:"redis://redis.local/1",password_file:external}]));
        t.after(() => rm(home, {recursive:true, force:true}));
        async function start() {
            const proc = spawn(binary, ["--serve","--host","127.0.0.1","--port","0"], {
                env: {...process.env, HOME:home, REDWOOD_SERVER_PROFILES:file, PATH:""},
                stdio:["ignore","pipe","inherit"],
            });
            t.after(() => proc.kill());
            const first = await createInterface({input:proc.stdout})[Symbol.asyncIterator]().next();
            const origin = first.value.match(/http:\/\/127\.0\.0\.1:\d+/)[0];
            const list = await fetch(origin + "/profiles");
            const instance = list.headers.get("x-redwood-instance");
            const request = async (method, suffix, body, code=200, headers={}) => {
                const res = await fetch(origin + "/profiles" + suffix, {
                    method, headers: {origin, "x-redwood-instance":instance, "content-type":"application/json", ...headers},
                    body: JSON.stringify(body),
                });
                const text = await res.text();
                assert.equal(res.status, code, text);
                for (const secret of ["external-secret", external, "s3cr", "replacement"]) {
                    assert.ok(!text.includes(secret));
                }
                if (res.ok) return JSON.parse(text);
            };
            return {proc, request, instance, profiles:await list.json()};
        }
        const {proc, request, instance} = await start();
        const draft = {name:"Cache",url:"rediss://alice:s3cr%40t@host:6379/4",read_only:true};
        await request("POST","",draft,403,{origin:"http://other.example"});
        await request("POST","",{...draft,password_file:external},400);
        await request("POST","",{...draft,url:"redis://host/1/.."},400);
        await request("POST","",{...draft,ssh:"jump"},400);
        const first = await request("POST","",draft);
        assert.equal(first.saved, 1);
        assert.equal(first.profiles[1].url,"redis://profile-1/4");
        assert.equal((await stat(file)).mode & 0o777, 0o600);
        await request("POST","",draft,409);
        const {profile,has_password} = await request("GET","/1");
        assert.equal(has_password,true);
        assert.equal(profile.url,"rediss://alice@host:6379/4");
        await request("PUT","/1",{...profile,url:"redis://elsewhere"},400);
        const renamed = await request("PUT","/1",{...profile,name:"New name",read_only:false});
        assert.equal(renamed.profiles[1].url,"redis://profile-2/4");
        await request("DELETE","/1",undefined,409);
        const saved = JSON.parse(await readFile(file));
        assert.equal(saved[1].password,"s3cr@t");
        assert.equal(saved[0].password_file,external);
        await request("PUT","/2",{...profile,password:"replacement"});
        assert.equal(JSON.parse(await readFile(file))[1].password,"replacement");
        const result = await request("DELETE","/0");
        assert.equal(result.profiles[0].url,"redis://profile-3/4");
        assert.equal(await readFile(external,"utf8"),"external-secret");
        proc.kill();
        const next = await start();
        assert.equal(next.profiles.length,1);
        await next.request("DELETE","/0",undefined,409,{"x-redwood-instance":instance});
        assert.equal((await next.request("GET","/0")).has_password,true);
        await next.request("PUT","/0",{...profile,forget:true});
        assert.equal((await next.request("GET","/1")).has_password,false);
        await next.request("DELETE","/1");
        assert.deepEqual(JSON.parse(await readFile(file)),[]);
        await writeFile(file,"invalid");
        await next.request("POST","",draft,500);
        assert.equal(await readFile(file,"utf8"),"invalid");
    });
