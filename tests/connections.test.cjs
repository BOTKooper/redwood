// Run with a dual-mode binary, playwright-core and a disposable loopback Redis.
const test = require("node:test");
const assert = require("node:assert/strict");
const {spawn} = require("node:child_process");
const {mkdtemp, readFile, rm} = require("node:fs/promises");
const {tmpdir} = require("node:os");
const {join} = require("node:path");
const {createInterface} = require("node:readline");
const {REDWOOD_TEST_BINARY: binary, REDWOOD_AUTH_TEST_URL: redis} = process.env;

for (const mobile of [true, false]) {
    test((mobile ? "mobile" : "desktop") + " web connection editor",
        {skip: !binary || !redis, timeout:30000}, async t => {
            const url = new URL(redis);
            assert.equal(url.hostname, "127.0.0.1");
            assert.ok(url.password);
            const dir = await mkdtemp(join(tmpdir(), "redwood-ui-"));
            const file = join(dir, "profiles.json");
            t.after(() => rm(dir, {recursive:true, force:true}));
            const proc = spawn(binary, ["--serve","--port","0"], {
                env: {...process.env, REDWOOD_SERVER_PROFILES:file}, stdio:["ignore","pipe","inherit"],
            });
            t.after(() => proc.kill());
            const first = await createInterface({input:proc.stdout})[Symbol.asyncIterator]().next();
            const origin = first.value.match(/http:\/\/127\.0\.0\.1:\d+/)[0];
            const browser = await require("playwright-core").chromium.launch({
                executablePath: process.env.REDWOOD_CHROMIUM,
            });
            t.after(() => browser.close());
            const page = await browser.newPage({
                isMobile:mobile, hasTouch:mobile,
                viewport:mobile ? {width:390,height:700} : {width:1250,height:840},
            });
            await page.goto(origin);
            await page.waitForSelector("canvas");
            await page.waitForFunction(() => !document.querySelector("#status") && document.fonts.status === "loaded");
            // Rune paints the first interactive canvas frame after mounting.
            await page.waitForTimeout(500);
            if (mobile) await page.touchscreen.tap(195,405);
            else await page.mouse.click(289,63);
            const editor = page.locator("#connection[open]");
            const name = editor.locator("[name=title]:enabled");
            const password = editor.locator("[name=password]");
            await name.fill("Local");
            const endpoint = editor.locator("[name=url]");
            await endpoint.evaluate((input, value) => {
                const clipboardData = new DataTransfer();
                clipboardData.setData("text/plain",value);
                input.dispatchEvent(new ClipboardEvent("paste",{clipboardData,cancelable:true}));
            }, redis);
            assert.equal(await password.inputValue(),decodeURIComponent(url.password));
            url.password = "";
            assert.equal(await endpoint.inputValue(),url.href);
            assert.ok(await editor.locator("[name=read_only]").isChecked());
            for (const title of ["Local","Renamed"]) {
                const connected = new Promise(resolve => page.once("websocket", socket =>
                    socket.on("framereceived", ({payload}) => {
                        if (JSON.parse(payload).Ok?.Reply?.Scan) resolve();
                    })));
                await editor.locator(".primary").click();
                await connected;
                await page.waitForTimeout(250);
                if (mobile) {
                    await page.touchscreen.tap(85,26);
                    await page.waitForTimeout(250);
                    // The pencil sits directly under Cancel when the dialog opens.
                    await page.touchscreen.tap(324,107);
                } else await page.mouse.click(260,97);
                assert.equal(await name.inputValue(),title);
                assert.equal(await password.inputValue(),"");
                if (title === "Local") await name.fill("Renamed");
            }
            page.once("dialog", dialog => dialog.accept());
            await editor.locator(".remove").click();
            await editor.waitFor({state:"hidden"});
            assert.deepEqual(JSON.parse(await readFile(file)),[]);
        });
}
