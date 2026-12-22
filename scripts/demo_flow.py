"""The end to end demo: two or more users in separate browser contexts against the real `snd`
with chat on, the built web app and the real MLS wasm module, one PASS or FAIL line per step.

  python3 scripts/demo_flow.py            build the harness, bring the stack up, run, tear it down
  python3 scripts/demo_flow.py --attach   run against a stack that `demo_stack.py up` left running
  python3 scripts/demo_flow.py --keep     leave the stack up afterwards
  python3 scripts/demo_flow.py --chat-off a second pass against a server with chat.enabled = false

Needs the environment of demo_stack.py, a built web app (npm --prefix web run build), the
module in web/static/wasm, and Playwright for Python with Chromium. Every context is Chromium. The screens are driven wherever one
exists; a group of three, leaving a conversation and reading a user's directory have no screen yet,
so those steps call the client library through the harness bundle (web/test/demo/harness.ts) in a
page of the same origin and the same browser store. The second device is
added through the screens that exist (sign in, unlock with the recovery key, add this browser).
"""

import asyncio
import base64
import json
import os
import re
import secrets
import subprocess
import sys
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import demo_stack as stack  # noqa: E402
from playwright.async_api import async_playwright  # noqa: E402

ROOT = stack.ROOT
BASE = stack.ORIGIN
PASSWORD = "correct horse battery staple"
RUN = secrets.token_hex(3)
failed = 0
frames = {}  # label -> frame types the pages received over the socket
closes = {}  # label -> close codes of the pages' sockets
framelog = {}  # label -> the frame types received over the page's sockets, in order
INIT = """
window.__closes = [];
const Native = window.WebSocket;
window.WebSocket = function (...a) {
  const ws = new Native(...a);
  ws.addEventListener('close', (e) => window.__closes.push(e.code));
  return ws;
};
window.WebSocket.prototype = Native.prototype;
Object.assign(window.WebSocket, { CONNECTING: 0, OPEN: 1, CLOSING: 2, CLOSED: 3 });
"""
problems = []  # every console error, page error and non-2xx answer a page met


def step(name, ok, detail=""):
    global failed
    if not ok:
        failed += 1
    print(f"{'PASS' if ok else 'FAIL'}  {name}" + ("" if ok else f"  {detail}"), flush=True)


def note(text):
    print(f"      {text}", flush=True)


class User:
    def __init__(self, name):
        self.name = name
        self.ctx = None
        self.page = None
        self.key = ""
        self.id = ""


class Demo:
    async def start(self, pw):
        self.b = await pw.chromium.launch()
        self.users = {}

    async def new_user_context(self, label):
        ctx = await self.b.new_context(viewport={"width": 390, "height": 844})
        await ctx.add_init_script(INIT)
        page = await ctx.new_page()
        self.hook(page, label)
        return ctx, page

    def hook(self, page, label):
        def socket(ws):
            def got(payload):
                try:
                    t = json.loads(payload).get("t")
                except Exception:  # noqa: BLE001
                    t = "?"
                frames.setdefault(label, set()).add(t)
                framelog.setdefault(label, []).append(t)

            ws.on("framereceived", got)

        page.on("websocket", socket)
        page.on("console", lambda m: problems.append((label, "console." + m.type, m.text[:240])) if m.type in ("error", "warning") else None)
        page.on("pageerror", lambda e: problems.append((label, "pageerror", str(e)[:240])))

        def answered(r):
            if os.environ.get("DEMO_TRACE") and "/api/" in r.url:
                print(f"      [{label}] {r.status} {r.request.method} {r.url.split('/api/v1')[-1][:90]}", flush=True)
            if "/api/" in r.url and r.status >= 400:
                problems.append((label, f"{r.status} {r.request.method}", r.url.split("/api/v1")[-1][:120]))

        page.on("response", answered)

    async def signup(self, name):
        u = User(name)
        u.ctx, u.page = await self.new_user_context(name)
        pg = u.page
        await pg.goto(BASE + "/signup", wait_until="networkidle")
        await pg.fill("#signup-username", name)
        await pg.fill("#signup-password", PASSWORD)
        await pg.select_option("#signup-month", index=5)
        await pg.fill("#signup-year", "1990")
        await pg.check("#signup-terms")
        await pg.click("button.su-submit")
        await pg.wait_for_selector("ol.groups .g")
        u.key = "".join([await e.inner_text() for e in await pg.query_selector_all("ol.groups .g")])
        inputs = await pg.query_selector_all("input[id^=kit-check-]")
        for i, inp in enumerate(inputs):
            label = await pg.inner_text(f"label[for=kit-check-{i}]")
            m = re.search(r"character (\d+)", label)
            group = int(re.search(r"Group (\d+)", label).group(1))
            await inp.fill(u.key[(group - 1) * 4 + int(m.group(1)) - 1])
        await pg.click("text=I saved my kit, continue")
        await pg.wait_for_url(lambda url: not url.endswith("/signup"))
        me = await self.get(u, "/me")
        u.id = me["user"]["id"]
        self.users[name] = u
        return u

    async def login(self, name, key):
        u = User(name)
        u.key = key
        u.ctx, u.page = await self.new_user_context(name + "-2")
        pg = u.page
        await pg.goto(BASE + "/login", wait_until="networkidle")
        await pg.fill("input[type=text]", name)
        await pg.fill("input[type=password]", PASSWORD)
        await pg.click("button[type=submit]")
        await pg.wait_for_url(lambda url: not url.endswith("/login"))
        u.id = self.users[name].id
        return u

    async def get(self, u, path):
        r = await u.ctx.request.get(BASE + "/api/v1" + path)
        return await r.json() if r.ok else {"status": r.status}

    async def add_browser(self, u):
        await u.page.goto(BASE + "/settings/devices", wait_until="networkidle")
        await u.page.click('button:has-text("Add this browser")')
        await u.page.wait_for_selector("text=This browser is added as a device.", timeout=30000)

    async def goto(self, u, path):
        await u.page.goto(BASE + path, wait_until="networkidle")

    async def seen(self, u, text, timeout=20000):
        try:
            await u.page.wait_for_selector(f'li.msg:has-text("{text}")', timeout=timeout)
            return True
        except Exception:
            return False

    async def unseen(self, u, text, wait=6000):
        await u.page.wait_for_timeout(wait)
        return await u.page.locator(f'li.msg:has-text("{text}")').count() == 0

    async def understand(self, u):
        btn = u.page.locator('section[aria-label="Encryption"] button:has-text("I understand")')
        try:
            await btn.click(timeout=8000)
            await u.page.wait_for_timeout(900)
        except Exception:
            pass

    async def send(self, u, text):
        await self.understand(u)
        await u.page.fill("#draft", text)
        # A tap inside the half second after another action is ignored (ActionGuard), so a tap
        # that left the text in the field is made again, as a person would.
        for _ in range(4):
            await u.page.click('button[type=submit]:has-text("Send")')
            if await self.seen(u, text, 4000):
                return True
        return False

    async def conv_id(self, u):
        await u.page.wait_for_url(re.compile(r"/chat/\d+$"))
        return u.page.url.rsplit("/", 1)[1]

    async def message(self, u, to):
        await self.goto(u, "/chat/new")
        await u.page.fill("#who", to)
        await u.page.click('button:has-text("Message")')
        return await self.conv_id(u)

    async def accept(self, u, conv):
        await self.goto(u, "/chat")
        row = u.page.locator("li.row.request").first
        await row.locator('button:has-text("Accept")').click(timeout=20000)
        await u.page.wait_for_timeout(1500)
        await self.goto(u, f"/chat/{conv}")

    async def lib(self, u, action, arg=None):
        """Runs one action of the harness with the client library of user u."""
        await self.goto(u, "/settings/devices")
        await u.page.add_script_tag(url="/h/harness.js")
        return await u.page.evaluate("([a, uid, arg]) => H.run(a, uid, arg)", [action, u.id, arg])


def variants(text):
    """The ways a plaintext could sit in a dump: raw, hex, base64 at three alignments, base64url."""
    raw = text.encode()
    out = {"raw": raw, "hex": raw.hex().encode(), "HEX": raw.hex().upper().encode()}
    for k in range(3):
        padded = base64.b64encode(b"\0" * k + raw).decode().rstrip("=")
        skip = (k * 8 + 5) // 6 + (1 if k else 0)
        core = padded[skip : len(padded) - 2]
        out[f"b64+{k}"] = core.encode()
        out[f"b64url+{k}"] = core.replace("+", "-").replace("/", "_").encode()
    return out


def public(url_text):
    return "\n".join(l for l in url_text.splitlines() if "postgres://" not in l)


async def main(attach, keep):
    if not attach:
        out = ROOT / "web" / "build" / "index.html"
        if not out.exists():
            raise SystemExit("build the web app first: npm --prefix web run build")
        env = {**os.environ, "SN_HARNESS_OUT": str(stack.WORK / "harness")}
        built = subprocess.run(
            ["npx", "vite", "build", "--bypass-lock", "--config", "test/demo/harness.vite.mjs"],
            cwd=ROOT / "web", env=env, capture_output=True, shell=os.name == "nt",
        )
        step("the harness bundle builds", built.returncode == 0, built.stderr.decode(errors="replace")[:200])
        stack.up()
    meta = json.load(urllib.request.urlopen(BASE + "/api/v1/meta"))
    step("GET /meta reports chat_enabled true from the real server", meta.get("chat_enabled") is True, str(meta))
    secrets_seen = {}
    try:
        async with async_playwright() as pw:
            d = Demo()
            await d.start(pw)
            try:
                await run(d, secrets_seen)
            finally:
                await d.b.close()
        await plaintext_check(secrets_seen)
    except Exception as e:  # noqa: BLE001
        import traceback

        traceback.print_exc()
        step("the demo ran to the end", False, repr(e)[:300])
    finally:
        print("\nproblems the pages met (console errors, warnings, answers of 400 and above):")
        seen = set()
        for p in problems:
            if p not in seen:
                seen.add(p)
                print("   ", *p)
        if not keep:
            stack.down()
    print(f"\n{'ALL PASS' if failed == 0 else str(failed) + ' FAILED'}")
    return failed


async def run(d, said):
    ana, bob, cara, dan = [await d.signup(f"{n}{RUN}") for n in ("ana", "bob", "cara", "dan")]
    step("four users sign up on the real server through the sign up screen", all(u.id for u in (ana, bob, cara, dan)))
    # An account younger than 24 hours may message only a user it follows and who follows it back
    # (Graph::may_message, DESIGN 4.10.8), and a stranger's first message to anyone else needs an
    # older account. A demo cannot wait a day, so the four accounts are made three days old.
    stack.psql(
        "UPDATE users SET created_at = now() - interval '3 days' WHERE username IN ("
        + ",".join(f"'{u.name}'" for u in (ana, bob, cara, dan))
        + ")",
        stack.DB,
    )
    for u in (ana, bob, cara, dan):
        await d.add_browser(u)
    listed = [await d.get(u, "/me/devices") for u in (ana, bob, cara, dan)]
    step("each adds its browser as a device the server lists", all(len(items(x)) == 1 for x in listed), str(listed)[:200])
    await navigation(d, ana)
    conv_ab = await direct(d, ana, bob, said)
    conv_g = await group(d, ana, bob, cara, said)
    conv_da = await stranger(d, dan, ana, said)
    ana2 = await second_device(d, ana, bob, conv_ab, conv_g, said)
    await revoke_and_rotate(d, ana, ana2, bob, conv_ab, said)
    await leave_and_reopen(d, ana, dan, conv_da, said)
    await send_rate(d, cara, dan, said)
    sockets(d, ana2)


def items(x):
    return x.get("items", x) if isinstance(x, dict) else x


def token(said, label):
    t = f"{label}-{RUN}-{secrets.token_hex(4)}"
    said[label] = t
    return t


async def navigation(d, ana):
    """The chat entry in the bar, with GET /meta held back so its arrival can be measured."""
    pg = await ana.ctx.new_page()
    d.hook(pg, ana.name + "-nav")
    await pg.set_viewport_size({"width": 320, "height": 700})
    release = asyncio.Event()

    async def hold(route):
        await release.wait()
        await route.continue_()

    await pg.route("**/api/v1/meta", hold)
    await pg.goto(BASE + "/", wait_until="domcontentloaded")
    await pg.wait_for_selector("nav.tabs a")
    await pg.wait_for_timeout(500)
    cells = "nav.tabs li"

    async def boxes():
        return await pg.evaluate(
            "(sel) => [...document.querySelectorAll(sel)].map((li) => { const r = (li.querySelector('a,button') || li).getBoundingClientRect(); return [Math.round(r.x * 10) / 10, Math.round(r.width * 10) / 10, Math.round(r.height * 10) / 10]; })",
            cells,
        )

    before = await boxes()
    names_before = await pg.locator("nav.tabs a").all_inner_texts()
    release.set()
    await pg.wait_for_selector('nav.tabs a[href="/chat"]')
    await pg.wait_for_timeout(500)
    after = await boxes()
    names_after = await pg.locator("nav.tabs a").all_inner_texts()
    step("the bar shows no Chat entry while GET /meta is out", "Chat" not in names_before, str(names_before))
    step("the bar shows Chat once GET /meta says chat_enabled", "Chat" in names_after, str(names_after))
    step(
        "the bar holds a cell for Chat, so its arrival moves none of the seven cells (position and width) at 320 px",
        len(before) == len(after) == 7 and [b[:2] for b in before] == [a[:2] for a in after],
        f"{before} -> {after}",
    )
    step("each of the seven cells is at least 44 px wide and 44 px tall at 320 px", all(w >= 44 and h >= 44 for _, w, h in after), str(after))
    overflow = await pg.evaluate("document.documentElement.scrollWidth <= document.documentElement.clientWidth")
    step("the page does not overflow sideways at 320 px", overflow)
    await pg.close()


async def direct(d, ana, bob, said):
    conv = await d.message(ana, bob.name)
    t1 = token(said, "direct-ana-1")
    step("ana opens a direct conversation and sends the first message", await d.send(ana, t1))
    await d.goto(bob, "/chat")
    await bob.page.wait_for_selector("li.row.request")
    body = await bob.page.inner_text("main")
    step("bob sees it as a request that shows no text before he accepts", t1 not in body and ana.name in body, body[:160])
    await d.accept(bob, conv)
    step("bob accepts and reads the first message", await d.seen(bob, t1))
    t2 = token(said, "direct-bob-1")
    step("bob replies and ana receives it live over the socket", await d.send(bob, t2) and await d.seen(ana, t2))
    t3 = token(said, "direct-ana-2")
    step("ana answers and bob receives it live", await d.send(ana, t3) and await d.seen(bob, t3))
    return conv


async def group(d, ana, bob, cara, said):
    out = await d.lib(ana, "start", {"ids": [bob.id, cara.id], "names": {bob.id: bob.name, cara.id: cara.name}})
    conv = out["id"]
    step("ana starts a group of three through the client library (no screen starts a group yet)", bool(conv) and not out["reopened"], str(out))
    for u in (bob, cara):
        await d.accept(u, conv)
    await d.goto(ana, f"/chat/{conv}")
    g1 = token(said, "group-ana-1")
    ok1 = await d.send(ana, g1)
    ok2 = await d.seen(bob, g1) and await d.seen(cara, g1)
    step("ana sends in the group and bob and cara both read it", ok1 and ok2)
    g2 = token(said, "group-bob-1")
    ok = await d.send(bob, g2) and await d.seen(ana, g2) and await d.seen(cara, g2)
    step("bob sends in the group and ana and cara both read it", ok)
    g3 = token(said, "group-cara-1")
    ok = await d.send(cara, g3) and await d.seen(ana, g3) and await d.seen(bob, g3)
    step("cara sends in the group and ana and bob both read it", ok)
    return conv


async def stranger(d, dan, ana, said):
    conv = await d.message(dan, ana.name)
    s1 = token(said, "stranger-dan-1")
    step("dan, who ana does not follow, sends a first message", await d.send(dan, s1))
    await d.goto(ana, "/chat")
    await ana.page.wait_for_selector("li.row.request")
    body = await ana.page.inner_text("main")
    step("it arrives in ana's list as a request with no text", s1 not in body and dan.name in body, body[:160])
    await d.accept(ana, conv)
    step("ana accepts the request and reads the message", await d.seen(ana, s1))
    return conv


async def wait_added(d, ana, conv, device, seconds=150):
    """Until the server lists the device as a member of the conversation: the first device's add
    commit has landed. The add can take a minute (a claim that met no key package yet is tried again
    after 2, 10 and 30 seconds), and a message sent before it landed is one the new device must not
    read, so nothing is sent to it until then."""
    for _ in range(seconds // 5):
        n = stack.psql(
            f"SELECT count(*) FROM conversation_devices WHERE conversation_id = {int(conv)} AND device_id = {int(device)}",
            stack.DB,
        ).strip()
        if n == "1":
            return True
        await d.goto(ana, "/chat")
        await ana.page.wait_for_timeout(4000)
    return False


async def second_device(d, ana, bob, conv_ab, conv_g, said):
    first = {x["id"] for x in items(await d.get(ana, "/me/devices"))}
    ana2 = await d.login(ana.name, ana.key)
    await d.goto(ana2, "/settings/devices")
    step("a second browser signs in as ana and holds no chat key yet", await ana2.page.locator("#recovery-key").count() == 1)
    await ana2.page.fill("#recovery-key", ana.key)
    await ana2.page.click('button:has-text("Unlock this browser")')
    await ana2.page.wait_for_selector("text=This browser is unlocked and added as a device.", timeout=40000)
    listed = items(await d.get(ana, "/me/devices"))
    step("the second device registers, certifies itself with the unlocked key and the server lists two devices", len(listed) == 2, str(listed)[:200])
    second = next(x["id"] for x in listed if x["id"] not in first)
    # The first device performs the adds: it must be running its chat while the pending adds are waiting.
    await d.goto(ana, "/chat")
    step("the first device adds the second to the direct conversation: the server lists it there", await wait_added(d, ana, conv_ab, second))
    await d.goto(bob, f"/chat/{conv_ab}")
    t = token(said, "direct-bob-after-add")
    await d.send(bob, t)
    ok = False
    for _ in range(6):
        await d.goto(ana2, f"/chat/{conv_ab}")
        if await d.seen(ana2, t, 8000):
            ok = True
            break
    step("the second device reads a message sent in the direct conversation after the add", ok)
    step("the first device adds the second to the group: the server lists it there", await wait_added(d, ana, conv_g, second))
    await d.goto(bob, f"/chat/{conv_g}")
    g = token(said, "group-bob-after-add")
    await d.send(bob, g)
    ok = False
    for _ in range(6):
        await d.goto(ana2, f"/chat/{conv_g}")
        if await d.seen(ana2, g, 8000):
            ok = True
            break
    step("the second device is in the group too and reads a message sent after", ok)
    return ana2


async def revoke_and_rotate(d, ana, ana2, bob, conv_ab, said):
    directory = await d.get(bob, f"/users/{ana.id}/devices")
    key_before = directory.get("identity_key")
    await d.goto(ana2, f"/chat/{conv_ab}")
    await d.goto(ana, "/settings/devices")
    rows = ana.page.locator("li", has=ana.page.locator('button:has-text("Remove")'))
    other = rows.filter(has_not=ana.page.locator("text=This browser"))
    await other.locator('button:has-text("Remove")').first.click()
    await ana.page.fill("dialog input[type=password]", PASSWORD)
    await ana.page.click('dialog button:has-text("Confirm with password")')
    await ana.page.wait_for_selector("text=Device removed.", timeout=20000)
    left = items(await d.get(ana, "/me/devices"))
    step("ana removes her second device from the first, with her password", [x.get("state") for x in left].count("active") == 1 and [x.get("state") for x in left].count("revoked") == 1, str(left)[:200])
    await d.goto(ana, f"/chat/{conv_ab}")
    await d.goto(bob, f"/chat/{conv_ab}")
    t = token(said, "direct-bob-after-revoke")
    removed_label = ana.name + "-2"
    removed_id = next(x["id"] for x in left if x.get("state") == "revoked")
    mark = len(framelog.get(removed_label, []))
    sent = await d.send(bob, t)
    step("bob sends after the removal, and the first device receives it", sent and await d.seen(ana, t, 30000))
    await ana2.page.wait_for_timeout(6000)
    late = framelog.get(removed_label, [])[mark:]
    step("no msg frame reached the removed device's socket after bob's message", "msg" not in late, str(late))
    fetch = await ana2.ctx.request.get(f"{BASE}/api/v1/conversations/{conv_ab}/messages?device_id={removed_id}&after_seq=0&limit=50")
    step("the server refuses the removed device a fetch of the conversation", fetch.status in (401, 403, 404), str(fetch.status))
    step("the removed device's page shows nothing of it", await ana2.page.locator(f'li.msg:has-text("{t}")').count() == 0)
    me2 = await ana2.ctx.request.get(BASE + "/api/v1/me")
    step("the removed device's session is over", me2.status == 401, str(me2.status))
    codes = await ana2.page.evaluate("window.__closes")
    step("the server closed the removed device's socket with 4002 or 4003 and the client did not reconnect", len(codes) >= 1 and codes[-1] in (4002, 4003) and len(codes) <= 2, str(codes))
    await d.goto(ana, "/settings/devices")
    await ana.page.wait_for_selector("text=Change your chat key", timeout=20000)
    step("the remaining device is asked to change the chat key", True)
    await ana.page.fill("#rotate-step-up-password", PASSWORD)
    await ana.page.click('button:has-text("Confirm with password")')
    await ana.page.wait_for_selector("ol.groups .g", timeout=40000)
    newkey = "".join([await e.inner_text() for e in await ana.page.query_selector_all("ol.groups .g")])
    for i, inp in enumerate(await ana.page.query_selector_all("input[id^=kit-check-]")):
        label = await ana.page.inner_text(f"label[for=kit-check-{i}]")
        group = int(re.search(r"Group (\d+)", label).group(1))
        pos = int(re.search(r"character (\d+)", label).group(1))
        await inp.fill(newkey[(group - 1) * 4 + pos - 1])
    await ana.page.click("text=I saved my kit, continue")
    await ana.page.wait_for_selector("text=Your chat key is changed.", timeout=30000)
    ana.key = newkey
    after = await d.get(bob, f"/users/{ana.id}/devices")
    step(
        "the chat key rotates on the remaining device: a new identity key, signed by the old one",
        after.get("identity_key") != key_before and after.get("rotation_signature") is not None and after.get("identity_seq", 0) > directory.get("identity_seq", 0),
        f"seq {directory.get('identity_seq')} -> {after.get('identity_seq')}",
    )
    await d.goto(ana, f"/chat/{conv_ab}")
    t2 = token(said, "direct-ana-after-rotation")
    ok = await d.send(ana, t2)
    await d.goto(bob, f"/chat/{conv_ab}")
    seen = await d.seen(bob, t2, 20000)
    if not seen:
        note("bob's screen after the rotation: " + (await bob.page.inner_text("main"))[:300].replace("\n", " | "))
    step("a message sent after the rotation reaches bob", ok and seen)


async def leave_and_reopen(d, ana, dan, conv, said):
    before = await d.get(dan, f"/conversations/{conv}")
    await d.lib(ana, "leave", {"id": conv})
    await d.goto(ana, f"/chat/{conv}")
    step("ana leaves the direct conversation with dan and her screen says so", await ana.page.locator("text=You left this chat.").count() == 1)
    await ana.page.click('button:has-text("Start the chat again")')
    mine = {}
    for _ in range(30):
        mine = await d.get(ana, f"/conversations/{conv}")
        if mine.get("group_id"):
            break
        await ana.page.wait_for_timeout(500)
    theirs = await d.get(dan, f"/conversations/{conv}")
    listed = items(await d.get(ana, "/conversations"))
    with_dan = [c["id"] for c in listed if any(m["user"]["id"] == dan.id for m in c.get("members", []))]
    # The server holds the conversation under the same id with a new group, for both sides, and
    # ana has no second conversation with dan. A reopen that did nothing leaves her left (404) and
    # his group unchanged.
    step(
        "starting it again reopens the same conversation id: the server shows it to both sides with a new group",
        mine.get("id") == conv and theirs.get("id") == conv and mine.get("my_state") == "accepted"
        and mine.get("group_id") == theirs.get("group_id") and mine.get("group_id") != before.get("group_id") and with_dan == [conv],
        f"ana {str(mine)[:120]} dan {str(theirs)[:120]} before {str(before.get('group_id'))[:20]} list {with_dan}",
    )
    t = token(said, "reopen-ana-1")
    ok = await d.send(ana, t)
    await d.goto(dan, f"/chat/{conv}")
    # ana's chat key rotated since dan last saw it, so dan's screen holds the change for a tap
    # (Revision 57) before it trusts the new group.
    held = dan.page.locator('button:has-text("Got it")')
    try:
        await held.click(timeout=15000)
        step("dan's screen holds ana's key change until he confirms it", True)
    except Exception:
        step("dan's screen holds ana's key change until he confirms it", False, "no confirm button")
    # The reopened conversation is a request to dan again.
    await dan.page.wait_for_timeout(900)
    for _ in range(3):
        try:
            await dan.page.locator('button:has-text("Accept")').first.click(timeout=5000)
        except Exception:
            break
        await dan.page.wait_for_timeout(1500)
    seen = await d.seen(dan, t, 30000)
    if not seen:
        note("dan's screen: " + (await dan.page.inner_text("main"))[:300].replace("\n", " | "))
    step("a message sent in the reopened conversation reaches dan", ok and seen)


async def send_rate(d, cara, dan, said):
    out = await d.lib(cara, "start", {"ids": [dan.id], "names": {dan.id: dan.name}})
    conv = out["id"]
    await d.accept(dan, conv)
    prefix = f"burst-{RUN}"
    tally = await d.lib(cara, "burst", {"id": conv, "count": 135, "prefix": prefix})
    for i in range(135):
        said[f"burst-{i}"] = f"{prefix}-{i}"
    note(f"135 sends in a row came back as {tally}")
    step(
        "past the send burst of 120 the server answers 429 and the client keeps those messages as not sure sent, none lost as failed",
        tally.get("sent", 0) >= 100 and tally.get("unknown", 0) >= 1 and tally.get("failed", 0) == 0 and sum(tally.values()) == 135,
        str(tally),
    )
    await d.goto(cara, f"/chat/{conv}")
    waiting = await cara.page.locator("text=Not sure this was sent. Tap to try again.").count()
    step("the conversation shows each of them with a tap to try again", waiting == tally.get("unknown", 0), f"{waiting} shown, {tally}")
    # The rule refills one send every three seconds (1200 an hour).
    for _ in range(waiting):
        await cara.page.wait_for_timeout(3300)
        await cara.page.locator("button:has-text('Not sure this was sent')").first.click()
    await cara.page.wait_for_timeout(3000)
    left = await cara.page.locator("text=Not sure this was sent. Tap to try again.").count()
    step("a tap once the rate has refilled sends them", left == 0, f"{left} still waiting")


def sockets(d, ana2):
    got = set().union(*frames.values()) if frames else set()
    note(f"frame types received over the sockets: {sorted(got)}")
    need = {"ready", "msg"}
    step("the real server's frames reached the clients (ready, msg, and more)", need <= got, str(sorted(got)))


async def plaintext_check(said):
    # A real row of the database holds the control, so the search is shown to read the dump: the
    # base64 of a fresh token is set as the comment of a table, and the dump must carry it.
    control_text = token({}, "needle")
    stack.psql("COMMENT ON TABLE users IS '" + base64.b64encode(control_text.encode()).decode() + "'", stack.DB)
    dump_path = stack.WORK / "dump.sql"
    stack.dump(dump_path)
    blob = dump_path.read_bytes()
    log = stack.public_log("snd.log").encode(errors="replace")
    step("the dump and the log are readable and hold the users", len(blob) > 100_000 and b"ana" in blob)
    hits = []
    for label, text in said.items():
        for kind, needle in variants(text).items():
            if needle in blob:
                hits.append((label, kind, "dump"))
            if needle in log:
                hits.append((label, kind, "log"))
    step(
        f"the database dump ({len(blob)} bytes) and the server log hold none of {len(said)} plaintexts in raw, hex, base64 or base64url",
        not hits,
        str(hits[:5]),
    )
    step("the search finds the needle planted in the database as a comment on a table", variants(control_text)["b64+0"] in blob)


OFF_SENTENCES = ("You cannot message this person", "no device that can receive", "not set up for chats", "Opening your chats")


async def chat_off(keep):
    """A server that does not serve chat: the bar never shows Chat, and the chat screens say so
    plainly, with no sentence about a person or a device."""
    if os.environ.get("DEMO_CHAT") != "off":
        raise SystemExit("run it with DEMO_CHAT=off in the environment")
    stack.up()
    meta = json.load(urllib.request.urlopen(BASE + "/api/v1/meta"))
    step("GET /meta reports chat_enabled false from the real server", meta.get("chat_enabled") is False, str(meta))
    try:
        async with async_playwright() as pw:
            d = Demo()
            await d.start(pw)
            try:
                u = await d.signup(f"off{RUN}")
                pg = u.page
                await pg.goto(BASE + "/", wait_until="networkidle")
                await pg.wait_for_selector("nav.tabs a")
                await pg.wait_for_timeout(1500)
                names = await pg.locator("nav.tabs a").all_inner_texts()
                cells = await pg.locator("nav.tabs li").count()
                step("the bar never shows a Chat cell, and holds no empty one once /meta has answered", "Chat" not in names and cells == len(names), f"{names} {cells}")
                for path in ("/chat", "/chat/new", "/chat/123"):
                    await d.goto(u, path)
                    await pg.wait_for_selector("text=Chat is not available.", timeout=10000)
                    body = await pg.inner_text("main")
                    bad = [s for s in OFF_SENTENCES if s in body]
                    step(f"{path} says Chat is not available and no sentence about a person or a device", not bad, f"{bad} {body[:160]}")
                await d.goto(u, "/chat")
                await pg.wait_for_timeout(1500)
                asked = [p for p in problems if "/devices/" in p[2] or "welcomes" in p[2]]
                step("the chat screens opened no chat of their own: no device, welcome or conversation request failed", not asked, str(asked[:3]))
            finally:
                await d.b.close()
    except Exception as e:  # noqa: BLE001
        import traceback

        traceback.print_exc()
        step("the chat off pass ran to the end", False, repr(e)[:300])
    finally:
        if not keep:
            stack.down()
    print(f"\n{'ALL PASS' if failed == 0 else str(failed) + ' FAILED'}")
    return failed


if __name__ == "__main__":
    args = sys.argv[1:]
    if "--chat-off" in args:
        sys.exit(1 if asyncio.run(chat_off("--keep" in args)) else 0)
    sys.exit(1 if asyncio.run(main("--attach" in args, "--keep" in args)) else 0)
