"use strict";
const { chromium } = require("playwright-core");
const { spawn } = require("child_process"); const fs = require("fs"); const assert = require("assert"); const path=require("path");
// Usage: node scripts/browser_example.cjs [screenshot folder]
// Set CHROME_PATH to use a specific Chromium. Otherwise this uses installed Google Chrome.
const repo = path.join(__dirname, "..");
const S = process.argv[2] || fs.mkdtempSync(path.join(require("os").tmpdir(), "openkait-"));
const browserOptions = process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: "chrome" };
(async () => {
  const data = fs.mkdtempSync(path.join(require("os").tmpdir(), "openkait-data-"));
  const srv = spawn(repo + "/target/debug/openkait", [], { env: { ...process.env, OPENKAIT_DATA_DIR: data } });
  const url = await new Promise((ok, no) => { let b=""; const f=(d)=>{b+=d; const m=b.match(/http:\/\/\S+#\S+/); if(m) ok(m[0]);}; srv.stdout.on("data",f); srv.stderr.on("data",f); setTimeout(()=>no(new Error("no url "+b)),10000); });
  const browser = await chromium.launch(browserOptions);
  try {
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, timezoneId: "Asia/Makassar" });
    const p = await ctx.newPage(); const errs=[];
    p.on("pageerror", e=>errs.push(e.message)); p.on("console", m=>{ if(m.type()==="error") errs.push(m.text()); });
    const shot = (n)=>p.screenshot({ path: `${S}/${n}.png` });
    const fits = async (n)=>{ for (const w of [412,820,980,1440]) { await p.setViewportSize({width:w,height:900}); const o=await p.evaluate(()=>{const m=[...document.querySelectorAll("main")].find(x=>!x.hidden);return [document.documentElement.scrollWidth-innerWidth, m.scrollWidth-m.clientWidth]}); assert(o[0]<=0&&o[1]<=0, `${n} overflows at ${w}: ${o}`); if (w!==1440) await shot(`${n}-${w}`);} };
    await p.goto(url); await p.click("#skip-first-run"); await p.waitForSelector("#view-chat:not([hidden])");
    await p.click('#section-nav >> text=Show an example');
    assert(await p.isDisabled("#example-draft"));
    await p.click("text=Use sample orders"); await shot("1-example"); await fits("1-example");
    await p.click("#example-draft"); await p.waitForSelector("#example-card:not([hidden])");
    assert.equal(await p.inputValue("#example-task"), "Add up Amount by Region"); assert.equal(await p.inputValue("#example-when"), "weekdays");
    assert(await p.isDisabled("#example-on"));
    // edit to something unsupported is refused, then fixed
    await p.fill("#example-task","Add up Amount by Region and email it"); await p.click("#example-try");
    await p.waitForSelector('#example-feedback[data-kind="error"]'); assert((await p.textContent("#example-feedback")).includes("email"));
    await p.fill("#example-task","Add up Amount by Customer"); await p.click("#example-try"); await p.waitForSelector("#example-receipt:not([hidden])");
    let t = await p.textContent("#example-result"); assert(t.includes("Harbor Cafe: 1,345") && t.includes("Total: 5,055.50"), t);
    await p.fill("#example-task","Add up Amount by Region"); assert(await p.isHidden("#example-receipt")); assert(await p.isDisabled("#example-on"));
    await p.click("#example-try"); await p.waitForSelector("#example-receipt:not([hidden])"); await shot("2-receipt"); await fits("2-receipt");
    await p.evaluate(()=>document.documentElement.dataset.theme="dark"); await shot("2-receipt-dark"); await p.evaluate(()=>document.documentElement.dataset.theme="light");
    await p.click("#example-on"); await p.waitForSelector("#view-jobs:not([hidden])"); await p.waitForFunction(()=>document.getElementById("job-toggle").textContent==="Turn off");
    const next = await p.textContent("#job-next"); assert(/8:00/.test(next), next); await shot("3-on"); await fits("3-on");
    const db = (sql)=>require("child_process").execFileSync("python3",["-c","import sqlite3,sys;c=sqlite3.connect(sys.argv[1]);print(c.execute(sys.argv[2]).fetchall());c.commit()",data+"/workspace.sqlite3",sql]).toString();
    const row = db("select cadence,enabled,strftime('%H:%M %w',next_due+8*3600,'unixepoch') from jobs where enabled=1"); assert(/'weekdays', 1, '08:00 [1-5]'/.test(row), row);
    await p.click("#show-routines"); await shot("4-routines"); await fits("4-routines");
    // make it due: scheduler ticks every 15s
    db("update jobs set next_due=1 where enabled=1");
    await p.click('#section-nav [data-view="inbox"]'); await p.waitForSelector('#inbox-approvals .job-run', {timeout:25000});
    const today = path.join(data,"today.csv"); fs.writeFileSync(today,"Region,Amount\nNorth,5\nEast,9\n");
    const pick = async (f)=>{ const [fc]=await Promise.all([p.waitForEvent("filechooser"), p.click("#inbox-approvals >> text=Use a newer file")]); await fc.setFiles(f); };
    const wrong = path.join(data,"wrong.csv"); fs.writeFileSync(wrong,"Branch,Amount\nNorth,5\n"); await pick(wrong);
    await p.waitForSelector('#inbox-feedback[data-kind="error"]'); await shot("5-wrong-file");
    await pick(today); await p.waitForFunction(()=>document.getElementById("inbox-feedback").textContent.includes("today.csv"));
    assert(db("select count(*) from job_runs where status='needs_approval'").includes("(1,)")); await shot("5-approval"); await fits("5-approval");
    await p.click("#inbox-approvals >> text=Approve & run"); await p.waitForFunction(()=>document.getElementById("inbox-results").textContent.includes("East: 9")); await shot("6-done");
    assert.equal(fs.readFileSync(today,"utf8"),"Region,Amount\nNorth,5\nEast,9\n");
    // own notes by drop, then edit + delete from Jobs
    await p.click('#section-nav >> text=Show an example');
    await p.evaluate(()=>{ const d=new DataTransfer(); d.items.add(new File(["- [ ] Call Budi\nSunny day\n"],"mine.txt")); document.getElementById("example-drop").dispatchEvent(new DragEvent("drop",{bubbles:true,cancelable:true,dataTransfer:d})); });
    await p.waitForFunction(()=>document.getElementById("example-file-name").textContent==="mine.txt");
    await p.fill("#example-wanted","list my to-dos"); await p.click("#example-draft"); await p.waitForSelector("#example-card:not([hidden])"); await p.click("#example-try"); await p.waitForSelector("#example-receipt:not([hidden])");
    assert((await p.textContent("#example-result")).includes("• Call Budi")); assert(await p.isHidden("#example-on"));
    await p.click("#example-open"); await p.click("#job-edit"); await p.fill("#example-name","My list"); await p.click("#example-try"); await p.waitForSelector("#example-receipt:not([hidden])");
    await p.click("#example-open"); await p.waitForFunction(()=>document.getElementById("job-title").textContent==="My list");
    p.once("dialog", d=>d.accept()); await p.click("#job-delete"); await p.waitForFunction(()=>!document.getElementById("job-gallery").textContent.includes("My list")); await shot("7-gallery"); await fits("7-gallery");
    await p.reload(); await p.click('#show-jobs'); await p.waitForFunction(()=>document.getElementById("job-gallery").textContent.includes("Totals from sample-orders"));
    const unexpected = errs.filter(e=>!/400 \(Bad Request\)/.test(e)); assert.deepEqual(unexpected, []);
    console.log("browser flow passed;", next);
  } catch(e) { const pg=browser.contexts()[0]?.pages()[0]; await pg?.screenshot({path:S+"/fail.png"}); throw e; }
  finally { await browser.close(); srv.kill(); }
})().catch(e=>{ console.error(e); process.exit(1); });
