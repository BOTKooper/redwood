// Optional integration test. Set REDWOOD_TEST_URL to a running test server
// with a standalone Redis first. Requires playwright-core and its browsers.
// The only console command sent is INFO memory.
const test = require("node:test");
const assert = require("node:assert/strict");

for (const engine of ["webkit", "chromium"]) {
    test(engine + " mobile keyboard and console", {skip: !process.env.REDWOOD_TEST_URL, timeout:30000}, async t => {
        const browser = await require("playwright-core")[engine].launch({
            executablePath: engine === "chromium" ? process.env.REDWOOD_CHROMIUM : undefined,
        });
        t.after(() => browser.close());
        const page = await browser.newPage({
            viewport: {width:390, height:700}, hasTouch:true, isMobile:true, deviceScaleFactor:2,
        });
        await page.goto(process.env.REDWOOD_TEST_URL);
        await page.waitForSelector("canvas");
        // The connection picker and tab bar live on Rune's canvas.
        await page.waitForFunction(() => document.fonts.status === "loaded" && !document.querySelector("#status"));
        const connected = new Promise(resolve => page.on("websocket", socket =>
            socket.on("framereceived", ({payload}) => {
                if (payload.includes('"Connected"')) resolve();
            })));
        // A canvas can be mounted before the first interactive frame.
        await page.waitForTimeout(500);
        await page.touchscreen.tap(80,107);
        await connected;
        await page.waitForTimeout(250);
        await page.touchscreen.tap(190,675);
        const input = page.locator("#console-form input");
        await input.waitFor();
        await page.touchscreen.tap(67,280);
        await page.waitForFunction(() => document.querySelector("#console-form input").value === "INFO memory");
        assert.equal(await input.evaluate(el => el.matches(":focus")), false);
        await input.tap();
        await input.fill("");
        await input.pressSequentially("INFO memory");
        for (const [height,offsetTop] of [[550,10],[405,40],[700,0]]) {
            await page.evaluate(([height,offsetTop]) => {
                Object.defineProperties(visualViewport,{
                    height:{configurable:true,value:height},
                    offsetTop:{configurable:true,value:offsetTop},
                });
                visualViewport.dispatchEvent(new Event("resize"));
            },[height,offsetTop]);
            await page.waitForFunction(() => {
                const v = visualViewport;
                return [...document.querySelectorAll("canvas")].every(c => {
                    const r = c.getBoundingClientRect();
                    return r.top === 0 && r.height === innerHeight && r.width === innerWidth;
                }) && document.querySelector("#console-form").getBoundingClientRect().bottom === v.height + v.offsetTop - 84;
            });
            if (height === 405) {
                assert.equal(await input.inputValue(),"INFO memory");
                await page.locator("#console-form button").tap();
            }
        }
        await page.locator("#mobile-list article .output").first().waitFor();
        assert.equal(await page.locator("#mobile-list article").count(),1);
    });
}
