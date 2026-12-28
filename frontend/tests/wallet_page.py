#!/usr/bin/env python3
"""/wallet: private keys and phrases never leave the page, the public key is kept nowhere, figures
agree, empty and very large wallets, refining without jumps and only while shown, exports.

  python3 frontend/tests/wallet_page.py --base http://127.0.0.1:8787
"""
import csv
import io
import json
import re
import time

from marketkit import DESK, PHONE, WAIT_MS, answer, check, fetch, finish, main, open_page, saved

import fixtures as fx  # noqa: E402
import wallet as w  # noqa: E402

KEY = w.make_key("browser")
XPRV = "xprv9s21ZrQH143K3QTDL4LXw2F7HEK3wJUD2nW2nRk4stbPy6cq3jPPqjiChkVvvNKmPGJxWUtg6LnF5kejMRNNU3TGtRBeJgk33yuGBxrMPHi"
WIF = "L1aW4aubDFB7yfras2S1mN3bqg9nwySY8nkoLmJebSLD5BWv3ENZ"
HEX_KEY = "e9873d79c6d87dc0fb6a5778633389f4453213303da61f20bd67fc233aa33262"
PHRASE = "legal winner thank year wave sausage worth useful legal winner thank yellow"
SECRETS = [XPRV, f"[d34db33f/84h/0h/0h]z{XPRV[1:]}", WIF, HEX_KEY, PHRASE, "\n".join(f"{i}. {word}" for i, word in enumerate(PHRASE.split(), 1))]
BIP84_ZPUB = "zpub6rFR7y4Q2AijBEqTUquhVz398htDFrtymD9xYYfG1m4wAcvPhXNfE3EfH1r1ADqtfSdVCToUG868RvUUkgDKf31mGDtKsAYz2oz2AGutZYs"
DONE = "#wl-actions [data-export=json]"
ROWS = "#wl-addresses tbody tr"
# Lets a test hide the page the way a background tab is hidden.
HIDEABLE = """window.__hidden = false;
Object.defineProperty(document, 'hidden', { get: () => window.__hidden });
window.__hide = (on) => { window.__hidden = on; document.dispatchEvent(new Event('visibilitychange')); };"""
PASTE = """([type, text]) => { const data = new DataTransfer(); data.setData('text/plain', text);
  const ev = type === 'paste' ? new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true })
    : new DragEvent('drop', { dataTransfer: data, bubbles: true, cancelable: true });
  return !document.querySelector('#wl-key').dispatchEvent(ev); }"""


def wallet_page(browser, base, path="/wallet", **kw):
    """A /wallet page; `page.sent` and `page.said` record every request and console line."""
    page = open_page(browser, base, path, **kw)
    page.sent, page.said = [], []
    page.on("request", lambda r: page.sent.append((r.method, r.url, r.post_data or "")))
    page.on("console", lambda m: page.said.append(m.text))
    page.wait_for_selector("#wl-key", timeout=WAIT_MS)
    return page


def show(page, key, done=True):
    page.fill("#wl-key", key)
    page.click("#wl-form [type=submit]")
    if done:
        page.wait_for_selector(DONE, state="attached", timeout=WAIT_MS)


def asked(page):
    return [body for method, url, body in page.sent if method == "POST" and url.endswith("/api/wallet")]


def text(page, selector):
    return page.inner_text(selector).replace("\u2212", "-")


def number(page, selector):
    return int(text(page, selector).replace(",", ""))


def refused(page, secret, how):
    check(page.input_value("#wl-key") == "", f"{how}: the field still holds {page.input_value('#wl-key')[:12]!r}")
    message = page.inner_text("#wl-problem")
    check("not sent anywhere" in message, f"{how} {secret[:12]!r}: {message!r}")
    check("xpub, ypub or zpub" in message, f"{how}: does not say what to paste instead: {message!r}")
    page.fill("#wl-key", "")


def secrets_never_leave(browser, base):
    page = wallet_page(browser, base)
    for secret in SECRETS:
        for how in ("paste", "drop"):
            check(page.evaluate(PASTE, [how, secret]), f"{how} of {secret[:12]!r} was not stopped")
            refused(page, secret, how)
        if "\n" not in secret:
            page.fill("#wl-key", secret)
            refused(page, secret, "fill")
    page.focus("#wl-key")
    page.keyboard.type(XPRV[:5])
    check(page.input_value("#wl-key") == XPRV[4:5], f"typed xprv: {page.input_value('#wl-key')!r}")
    page.fill("#wl-key", "")
    page.keyboard.type(PHRASE)
    check(len(page.input_value("#wl-key").split()) < 2, f"typed phrase stayed: {page.input_value('#wl-key')!r}")
    page.keyboard.press("Enter")
    page.wait_for_timeout(500)
    for secret in (XPRV, PHRASE):
        page.click("#wl-forget")
        check(page.evaluate(PASTE, ["paste", secret]), f"submit paste of {secret[:12]!r} was not stopped")
        page.click("#wl-form [type=submit]")
        message = page.inner_text("#wl-problem")
        check("Never enter it anywhere but in your wallet" in message, f"submit cleared warning for {secret[:12]!r}: {message!r}")
    wire = json.dumps(page.sent)
    check(not asked(page), f"a request was made: {asked(page)}")
    check(not any(s in wire for s in (XPRV[:20], XPRV[20:40], WIF[:20], HEX_KEY[:20], "sausage", "winner")), "a secret is in a request")
    check(not any(s in line for line in page.said for s in ("xprv", "sausage", WIF[:10])), "a secret was logged")
    finish(page, "secrets")


def kept_nowhere(page, key, when):
    kept = page.evaluate("location.href + JSON.stringify(history.state) + document.title + JSON.stringify({...localStorage}) + JSON.stringify({...sessionStorage}) + document.cookie")
    check(key[:16] not in kept and key[-16:] not in kept, f"{when}: the key was kept: {kept[:200]}")
    check(not any(key[:16] in line for line in page.said), f"{when}: the key was logged")
    check(all(key[:16] not in url for _, url, _ in page.sent), f"{when}: the key is in an address asked for")


def public_key_is_kept_nowhere(browser, base):
    page = wallet_page(browser, base)
    show(page, f"  {KEY} ")
    kept_nowhere(page, KEY, "shown")
    check(json.loads(asked(page)[0]) == {"key": KEY, "gap": 20}, f"body: {asked(page)[0]}")
    for tab in ("transactions", "map", "addresses"):
        page.click(f"#tab-{tab}")
    page.click("#unit")
    page.wait_for_function("document.querySelector('#wl-sum .unit')?.textContent === 'BTC'", timeout=WAIT_MS)
    check(len(asked(page)) == 1, "a change of unit does not ask again")
    check(page.input_value("#wl-key").strip() == KEY and page.locator(ROWS).count() > 0, "a change of unit keeps the report")
    check(not page.locator("#wl-unit").count(), "a second unit switch on the page")
    page.click("#unit")
    page.wait_for_function("document.querySelector('#wl-sum .unit')?.textContent === 'sats'", timeout=WAIT_MS)
    kept_nowhere(page, KEY, "after tabs and units")
    page.reload()
    page.wait_for_selector("#wl-key", timeout=WAIT_MS)
    check(page.input_value("#wl-key") == "" and not page.locator("#wl-sum").count(), "a reload forgets the key")
    show(page, KEY)
    page.click("#wl-forget")
    check(page.input_value("#wl-key") == "" and not page.locator("#wl-sum").count(), "Forget clears page and field")
    check(not page.locator(DONE).count(), "Forget removes the exports")
    finish(page, "privacy")


def figures_agree(browser, base):
    page = wallet_page(browser, base)
    show(page, KEY)
    a = fetch_wallet(base, KEY)
    total = a["totals"]["balance"]
    check(number(page, "#wl-balance") == total, f"balance tile {text(page, '#wl-balance')} != {total}")
    cells = page.eval_on_selector_all(f"{ROWS} td:nth-child(4)", "els => els.map(e => e.innerText)")
    check(sum(int(c.replace(",", "")) for c in cells) == total, "the address balances add up to the total")
    lines = saved(page, "[data-export=chart-csv]").splitlines()
    check(lines[0] == "time_utc,balance_sats" and int(lines[-1].split(",")[1]) == total, f"chart CSV: {lines[0]} {lines[-1]}")
    check(len(lines) - 1 == len(a["balance_history"]), "the chart exports the history's points")
    check(page.get_attribute("#wl-chart", "data-series").find('"step"') > 0, "a step chart")
    chains = page.inner_text("#wl-chains")
    check(all(c["next_address"] in chains and f"index {c['next_unused']}" in chains for c in a["chains"]), f"next unused: {chains}")
    check(page.locator("#wl-chains [data-copy]").count() == 2, "a copy button per chain")
    check("pending" in page.inner_text("#wl-addresses"), "the pending address is marked")
    finish(page, "figures")


def fetch_wallet(base, key):
    import urllib.request
    req = urllib.request.Request(f"{base}/api/wallet", data=json.dumps({"key": key}).encode(), method="POST")
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.loads(r.read())


def links_open_elsewhere(browser, base):
    page = wallet_page(browser, base)
    show(page, KEY)
    with page.context.expect_page() as other:
        page.click(f"{ROWS} td.c-addr a >> nth=0")
    other.value.close()
    check(page.url.endswith("/wallet") and page.locator(ROWS).count() > 0, "the report stays")
    finish(page, "links")


def exports(browser, base):
    page = wallet_page(browser, base)
    show(page, KEY)
    names = []
    page.on("download", lambda d: names.append(d.suggested_filename))
    a = fetch_wallet(base, KEY)
    addresses = list(csv.DictReader(io.StringIO(saved(page, "[data-export=addresses]"))))
    check(sum(int(r["balance_sats"]) for r in addresses) == a["totals"]["balance"], "address CSV adds up")
    txs = list(csv.DictReader(io.StringIO(saved(page, "[data-export=transactions]"))))
    check(sum(int(r["net_sats"]) for r in txs) == a["totals"]["balance"], "transaction CSV adds up")
    doc = json.loads(saved(page, "[data-export=json]"))
    check(doc["totals"] == a["totals"], "JSON is the answer")
    check(len(names) == 3 and not any(KEY[4:20] in n for n in names), f"file names: {names}")
    bodies = [json.loads(body) for method, url, body in page.sent if url.endswith(".csv")]
    check(len(bodies) == 2 and all(b["height"] == doc["height"] for b in bodies), f"the CSVs are for the block shown: {bodies}")
    finish(page, "exports")


def inside_the_wallet(browser, base):
    a = fetch_wallet(base, KEY)
    could = [t for t in a["transactions"] if t["net"] < 0 and t["funded"] > 0]
    moves = [t for t in could if fetch(base, f"/api/tx/{t['txid']}")["fee"] == -t["net"]]
    check(moves and len(moves) < len(could), f"the fixture has both kinds: {len(moves)} of {len(could)}")
    page = wallet_page(browser, base, size=(1440, 2400))
    show(page, KEY)
    lookups = lambda: [url for _, url, _ in page.sent if "/api/tx/" in url]
    check(not lookups(), "nothing is looked up while the list is not on screen")
    page.click("#tab-transactions")
    page.wait_for_function("n => document.querySelectorAll('#wl-transactions td.c-where .badge').length === n", arg=len(moves), timeout=WAIT_MS)
    page.wait_for_timeout(1000)
    page.click("#tab-addresses")
    page.click("#tab-transactions")
    page.wait_for_timeout(500)
    urls = lookups()
    check(len(urls) == len(set(urls)) == len(could), f"each candidate once: {len(urls)}, {len(set(urls))}, {len(could)}")
    finish(page, "inside")


def two_lookups_at_most(browser, base):
    held = []
    page = wallet_page(browser, base, "/wallet?tab=transactions", size=(1440, 2400), init=HIDEABLE, routes=[("**/api/tx/*", lambda route: held.append(route))])
    show(page, KEY)
    page.wait_for_timeout(1000)
    check(len(held) == 2, f"at most two at a time: {len(held)}")
    page.evaluate("__hide(true)")
    held[0].continue_()
    page.wait_for_timeout(800)
    check(len(held) == 2, f"a hidden page starts none: {len(held)}")
    page.evaluate("__hide(false)")
    page.wait_for_timeout(800)
    check(len(held) == 3, f"shown again, it goes on: {len(held)}")
    page.click("#wl-forget")
    page.wait_for_timeout(500)
    check(len(held) == 3, f"after Forget none: {len(held)}")
    page.close()


def empty_wallet(browser, base):
    page = wallet_page(browser, base)
    show(page, w.EMPTY)
    said = page.inner_text("#wl-out")
    check("No address of this key has been used" in said, said[:200])
    check(not page.locator("#wl-out canvas, #wl-out .tabs, #wl-sum").count(), "an empty wallet has no chart, tabs or tiles")
    check("p2wpkh" in said and "0–19" in said and "gap limit" in said, f"what was looked at: {said}")
    check(not page.locator("#wl-out [data-script]").count(), "a zpub has one script type: none other to try")
    chains = fetch_wallet(base, w.EMPTY)["chains"]
    check(all(c["next_address"] in said for c in chains), "the two next addresses")
    page.click("#unit")
    check("No address of this key" in page.inner_text("#wl-out"), "a change of unit keeps it")
    empty_xpub = w.make_key("unused", "xpub")
    page.route("**/api/wallet", unused_xpub(base))
    show(page, empty_xpub)
    check(page.locator("#wl-out [data-script]").count() == 3, "an xpub: the other script types are offered")
    finish(page, "empty")


def unused_xpub(base):
    body = fetch_wallet(base, w.EMPTY) | {"script_from": "history"}
    return answer(body=json.dumps(body), content_type="application/json")


def thousand_addresses(browser, base):
    page = wallet_page(browser, base)
    show(page, w.BIG)
    check(page.locator(ROWS).count() == 1001, f"rows: {page.locator(ROWS).count()}")
    visible = page.locator(f"{ROWS}:visible").count()
    check(visible == 100, f"the first hundred are shown: {visible}")
    page.click("#wl-addresses button[data-sort=balance]")
    top = page.eval_on_selector_all(f"{ROWS} td:nth-child(4)", "els => els.map(e => Number(e.textContent.replaceAll(',', '')))")
    check(top == sorted(top, reverse=True), "sorted over all rows, not the shown hundred")
    page.check("#wl-funded-only")
    held = sum(v > 0 for v in top)
    check(page.locator(ROWS).count() == held, f"with balance: {page.locator(ROWS).count()} of {held}")
    page.uncheck("#wl-funded-only")
    page.click("#wl-all")
    check(page.locator(f"{ROWS}:visible").count() == 1001, "all shown on request")
    check("newest 200 of" in page.text_content("#wl-tx-count").lower(), page.text_content("#wl-tx-count"))
    finish(page, "thousand")


PLACES = "() => ['#wl-sum', '#wl-chart', '#wl-chains', '.tabs'].map(s => { const r = document.querySelector(s).getBoundingClientRect(); return [s, Math.round(r.top + scrollY), Math.round(r.height)]; })"


def incomplete_completes(browser, base):
    page = wallet_page(browser, base)
    show(page, w.PARTIAL, done=False)
    page.wait_for_function("document.querySelector('#wl-status')?.textContent.startsWith('Still reading')", timeout=WAIT_MS)
    before, early = page.evaluate(PLACES), number(page, "#wl-balance")
    check(page.locator("#wl-actions button:disabled").count() == 1, "no export of a partial report")
    page.wait_for_selector(DONE, state="attached", timeout=WAIT_MS)
    after = page.evaluate(PLACES)
    check(before == after, f"the page moved while refining: {before} -> {after}")
    check(page.inner_text("#wl-status").startswith("Complete"), page.inner_text("#wl-status"))
    bodies = asked(page)
    check(len(bodies) == 3 and len(set(bodies)) == 1, f"the same request again: {len(bodies)}")
    check(number(page, "#wl-balance") != early, "the figures were refined")
    finish(page, "refining")


def never_complete(base):
    body = fetch_wallet(base, KEY) | {"complete": False}
    return lambda route: route.fulfill(body=json.dumps(body), content_type="application/json")


def polling_stops(browser, base):
    page = wallet_page(browser, base, init=HIDEABLE, routes=[("**/api/wallet", never_complete(base))])
    show(page, KEY, done=False)
    page.wait_for_function("document.querySelector('#wl-status')?.textContent.startsWith('Still')", timeout=WAIT_MS)
    started = time.time()
    while len(asked(page)) < 2 and time.time() - started < 10:
        page.wait_for_timeout(200)
    check(len(asked(page)) >= 2, "asks again while incomplete")
    page.evaluate("__hide(true)")
    n = len(asked(page))
    page.wait_for_timeout(4500)
    check(len(asked(page)) == n, f"a hidden page asks nothing: {len(asked(page)) - n}")
    page.evaluate("__hide(false)")
    page.wait_for_timeout(500)
    check(len(asked(page)) == n + 1, "shown again, it asks at once")
    page.click("#wl-forget")
    page.wait_for_timeout(4500)
    check(len(asked(page)) == n + 1, "nothing after Forget")
    page.click("nav a[href='/blocks']")
    finish(page, "polling")


def options_and_refusals(browser, base):
    page = wallet_page(browser, base)
    for key, words in ((KEY[:-1] + ("2" if KEY[-1] != "2" else "3"), "checksum"), ("Zpub" + KEY[4:], "multisig"),
                       (fx.make_address("x"), "an address, not a public key"), ("", "Paste an account public key")):
        show(page, key, done=False)
        check(words in page.inner_text("#wl-problem"), f"{words}: {page.inner_text('#wl-problem')!r}")
    check(not asked(page), "nothing of these is sent")
    page.click(".wl-options > summary")
    page.fill("#wl-gap", "0")
    show(page, KEY, done=False)
    check("1 to 100" in page.inner_text("#wl-problem"), page.inner_text("#wl-problem"))
    page.fill("#wl-gap", "5")
    page.fill("#wl-date", "2026-01-31")
    show(page, KEY)
    body = json.loads(asked(page)[-1])
    check(body["gap"] == 5 and body["time"] == 1769903999, f"options: {body}")
    page.click("#wl-forget")
    show(page, w.HISTORY_XPUB)
    check("also has history as p2pkh" in page.inner_text("#wl-note"), page.inner_text("#wl-note"))
    page.click("#wl-note button[data-script=p2pkh]")
    page.wait_for_function("document.querySelector('#wl-note')?.textContent.includes('as chosen')", timeout=WAIT_MS)
    show(page, w.TOO_LARGE, done=False)
    page.wait_for_function("document.querySelector('#wl-problem').textContent.includes('more than 1,000 used addresses, which is more than one view')", timeout=WAIT_MS)
    check(not page.locator("#wl-sum").count(), "no empty report under an error")
    finish(page, "options", allowed=("Failed to load resource",))


def past_chains_say_now(browser, base):
    page = wallet_page(browser, base)
    show(page, KEY)
    check(not page.locator("#wl-chains-now").count(), "today's chains need no note")
    page.click(".wl-options > summary")
    page.fill("#wl-date", "2026-01-31")
    page.click("#wl-form [type=submit]")
    page.wait_for_function("document.querySelector('#wl-chains-now')?.textContent.startsWith('As of now')", timeout=WAIT_MS)
    finish(page, "past chains")


def busy_retries_and_stops(browser, base):
    page = wallet_page(browser, base)
    show(page, w.BUSY_ONCE, done=False)
    page.wait_for_function("document.querySelector('#wl-status')?.textContent.includes('Asking again in 1 s')", timeout=WAIT_MS)
    page.wait_for_selector(DONE, state="attached", timeout=WAIT_MS)
    check(len(asked(page)) == 2 and not page.locator("#wl-stop").count(), f"one retry: {len(asked(page))}")
    show(page, w.BUSY_ALWAYS, done=False)
    page.click("#wl-stop", timeout=WAIT_MS)
    check("Stopped asking" in page.inner_text("#wl-problem"), page.inner_text("#wl-problem"))
    before = len(asked(page))
    page.wait_for_timeout(4_000)
    check(len(asked(page)) == before, "still asking after Stop")
    finish(page, "busy", allowed=("Failed to load resource",))


def navigation_and_phone(browser, base):
    page = wallet_page(browser, base, size=PHONE)
    page.click("nav .more summary")
    check(page.is_visible("nav .more a[href='/wallet']"), "in the phone navigation")
    page.click("nav .more summary")
    show(page, w.BIG)
    for tab in ("transactions", "addresses"):
        page.click(f"#tab-{tab}")
        over = page.evaluate("document.documentElement.scrollWidth - innerWidth")
        check(over <= 0, f"phone {tab}: overflow {over}px")
    small = page.eval_on_selector_all("#wl-form .btn, .wl-options > summary, .tab, #wl-try", "els => els.filter(e => e.offsetHeight && e.offsetHeight < 44).map(e => e.textContent)")
    check(not small, f"targets under 44 px: {small}")
    finish(page, "phone")
    page = wallet_page(browser, base, size=DESK)
    page.keyboard.press("Control+k")
    page.fill("dialog.cmdk input", "wallet")
    page.wait_for_function("document.querySelector('#cmdk-list').textContent.includes('Wallet by public key')", timeout=WAIT_MS)
    page.keyboard.press("Escape")
    show(page, KEY)
    check(page.locator("a.how[href$='#method-wallet']").count() == 1, "links to its definition")
    page.goto(f"{base}/docs?tab=method#method-wallet")
    page.wait_for_selector("#method-wallet", timeout=WAIT_MS)
    finish(page, "docs")


def printed(browser, base):
    page = wallet_page(browser, base)
    show(page, KEY)
    page.emulate_media(media="print")
    check(not page.is_visible("#wl-input"), "the key is not printed")
    check(page.is_visible("#wl-addresses table") and page.is_visible("#wl-transactions table"), "both tables print")
    finish(page, "print")


HEADS = "els => els.map(e => e.innerText.trim())"
MIDDLES = "() => ['.wl-tools .filter', '#wl-addr-count'].map(s => { const r = document.querySelector(s).getBoundingClientRect(); return r.top + r.height / 2; })"
ENDS = """() => { const bottom = (e) => e.getBoundingClientRect().bottom;
  const [chart, chains] = document.querySelectorAll('.wl-cols > .panel');
  const gaps = [...chains.querySelectorAll('.wl-next')].map((e) => e.nextElementSibling.getBoundingClientRect().top - bottom(e));
  return { heights: [chart, chains].map((e) => Math.round(e.getBoundingClientRect().height)), gaps,
    spare: bottom(chains) - bottom(chains.querySelector('.wl-chain:last-child')) }; }"""


def words_and_layout(browser, base):
    page = wallet_page(browser, base)
    show(page, KEY)
    middles = page.evaluate(MIDDLES)
    check(abs(middles[0] - middles[1]) <= 1, f"toolbar texts on two lines: {middles}")
    ends = page.evaluate(ENDS)
    check(ends["heights"][0] == ends["heights"][1] <= 340, f"the two panels end together, about 300 px: {ends}")
    check(ends["spare"] <= 24 and max(ends["gaps"]) <= 8, f"dead space in Chains: {ends}")
    page.click("#tab-transactions")
    heads = page.eval_on_selector_all("#wl-transactions th", HEADS)
    check([h.split(" (")[0] for h in heads] == ["Time", "Net", "Received", "Spent", "Block", "Transaction", "Note"], f"columns: {heads}")
    finish(page, "words and layout")


def phone_tiles_and_field(browser, base):
    page = wallet_page(browser, base, size=PHONE)
    fits = page.eval_on_selector("#wl-key", """e => { const g = document.createElement('canvas').getContext('2d');
      g.font = getComputedStyle(e).font; return g.measureText(e.placeholder).width <= e.clientWidth - 2 * parseFloat(getComputedStyle(e).paddingLeft); }""")
    check(fits and page.get_attribute("#wl-key", "placeholder") == "xpub, ypub or zpub", "the placeholder is cut off")
    check(page.inner_text("#cmdk-open").strip() == "" and page.locator("#cmdk-open svg").is_visible(), "a phone has no Ctrl K key")
    check(page.get_attribute("#cmdk-open", "aria-label"), "the search button has a name")
    show(page, KEY)
    tops = page.eval_on_selector_all("#wl-sum .cell", "els => els.map(e => Math.round(e.getBoundingClientRect().top))")
    check(tops[1] == tops[2] and tops[3] == tops[4] and len(set(tops)) == 3, f"tiles in pairs under the balance: {tops}")
    page.click("#tab-transactions")
    cut = page.eval_on_selector_all("#wl-transactions td.c-time, #wl-transactions td.c-txid", "els => els.filter(e => e.scrollWidth > e.clientWidth).length")
    check(cut == 0, f"{cut} times or ids cut off")
    finish(page, "phone tiles")


def entry_and_test_wallet(browser, base):
    page = wallet_page(browser, base)
    check(3 <= page.locator("#wl-intro li").count() <= 4, "what the report shows")
    said = page.inner_text("#wl-intro")
    check("BIP 84" in said and "not yours" in said, f"whose key it is: {said}")
    page.click("#wl-try")
    page.wait_for_selector(DONE, state="attached", timeout=WAIT_MS)
    check(json.loads(asked(page)[0])["key"] == BIP84_ZPUB, f"asked: {asked(page)}")
    check(page.is_hidden("#wl-intro"), "the list makes way for the report")
    page.click("#wl-forget")
    check(page.is_visible("#wl-intro"), "and comes back")
    finish(page, "entry")


FORMS = """async () => { const { labelForms } = await import('/assets/graph/model.js');
  return document.querySelector('#wl-map').walletMap.model.nodes.flatMap((n, i) => labelForms(n, i)); }"""
FONTS = "() => [...self.fonts].filter(f => f.status === 'loaded').map(f => `${f.family.replaceAll('\"', '')} ${f.weight}`)"


def bubble_words(browser, base):
    """Bubbles say amounts in the header's unit, or nothing, in the page's font."""
    page = wallet_page(browser, base, "/wallet?tab=map")
    show(page, KEY)
    for unit, pattern in (("sats", r"[\d.]+[KMB]?( sats)?"), ("btc", r"[\d.]+( |\n)BTC")):
        page.wait_for_function("document.querySelector('#wl-map').walletMap", timeout=WAIT_MS)
        forms = page.evaluate(FORMS)
        odd = [f for f in forms if not re.fullmatch(pattern, f)]
        check(forms and not odd, f"{unit}: labels that are no amount: {odd[:4]}")
        if unit == "sats":
            page.evaluate("() => document.querySelector('#wl-map').walletMap.ready")
            fonts = page.workers[-1].evaluate(FONTS)
            check("Plex Sans 400" in fonts and "Plex Sans 600" in fonts, f"fonts of the label worker: {fonts}")
            page.click("#unit")
    finish(page, "bubble words")


def bubbles(browser, base):
    page = wallet_page(browser, base, "/wallet?tab=map")
    show(page, KEY)
    page.wait_for_function("document.querySelector('#wl-map').walletMap", timeout=WAIT_MS)
    page.evaluate("() => document.querySelector('#wl-map').walletMap.ready")
    a = fetch_wallet(base, KEY)
    funded = [x for x in a["addresses"] if x["balance"] > 0]
    check(page.evaluate("document.querySelector('#wl-map').walletMap.model.visible().length") == len(funded), "one bubble per funded address")
    first = page.evaluate("document.querySelector('#wl-map').walletMap.model.nodes[0].id")
    page.wait_for_function("id => document.querySelector('#wl-map').walletMap.locate(id).then(p => p.length >= 2)", arg=first, timeout=WAIT_MS)
    page.wait_for_timeout(1500)
    page.locator("#wl-map").scroll_into_view_if_needed()
    at = page.evaluate("id => document.querySelector('#wl-map').walletMap.locate(id)", first)
    box = page.locator("#wl-map canvas.gcanvas").bounding_box()
    with page.context.expect_page() as other:
        page.mouse.click(box["x"] + at[0], box["y"] + at[1])
    other.value.wait_for_url(f"**/address/{first}", timeout=WAIT_MS)
    other.value.close()
    check(page.locator("#wl-sum").count() == 1, "the report stays")
    finish(page, "bubbles")


if __name__ == "__main__":
    raise SystemExit(main("wallet_page", plain=[secrets_never_leave, public_key_is_kept_nowhere, figures_agree, links_open_elsewhere,
                                                exports, inside_the_wallet, two_lookups_at_most, empty_wallet, thousand_addresses,
                                                incomplete_completes, polling_stops, options_and_refusals, navigation_and_phone,
                                                printed, words_and_layout, phone_tiles_and_field, entry_and_test_wallet, past_chains_say_now, busy_retries_and_stops], gl=[bubbles, bubble_words]))
