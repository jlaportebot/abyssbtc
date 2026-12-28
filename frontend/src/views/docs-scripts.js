// "Use it from a script": four tasks with curl and the Python standard library. Every example is
// run against the demo server by scripts/check-examples.py.
import { html } from '../lib/html.js';
import { copyBtn } from '../lib/ui.js';

const csv = (base) => `# The history known right now, saved as <address>-txs.csv.
# The header X-Abyss-Scan-Complete says whether it is the whole history.
curl -sS -D - -OJ "${base}/api/address/$ADDRESS/txs.csv"`;

const csvPy = (base) => `import sys, time, urllib.request

BASE = "${base}"
address = sys.argv[1]

for attempt in range(60):
    with urllib.request.urlopen(f"{BASE}/api/address/{address}/txs.csv") as answer:
        complete = answer.headers["X-Abyss-Scan-Complete"] == "true"
        body = answer.read()
    if complete:
        break
    time.sleep(5)  # the server is still reading older blocks

with open(f"{address}-txs.csv", "wb") as out:
    out.write(body)
print("complete" if complete else "PARTIAL: ask again later, or use txs.ndjson")`;

const balancesCurl = (base) => `# Balances after the last block of 30 September 2026 (UTC).
curl -sS -OJ -H 'content-type: application/json' \\
  -d "{\\"addresses\\":[\\"$ADDRESS\\"],\\"time\\":$(date -u -d '2026-09-30 23:59:59' +%s)}" \\
  "${base}/api/balances.csv"`;

const balancesPy = (base) => `import datetime, json, sys, time, urllib.request

BASE = "${base}"
# usage: balances.py addresses.txt 2026-09-30   (one address per line, at most 100)
addresses = open(sys.argv[1]).read().split()
day = datetime.date.fromisoformat(sys.argv[2])
end = datetime.datetime.combine(day, datetime.time(23, 59, 59), datetime.timezone.utc)


def post(path, body):
    request = urllib.request.Request(BASE + path, json.dumps(body).encode(),
                                     {"content-type": "application/json"})
    with urllib.request.urlopen(request) as answer:
        return answer.read()


query = {"addresses": addresses, "time": int(end.timestamp())}
for attempt in range(60):
    report = json.loads(post("/api/balances", query))
    if report["complete"]:
        break
    time.sleep(3)  # some histories are still being read

print(f"after block {report['height']}: total {report['total']} sats,"
      f" complete={report['complete']}")
# Download the file for that same block, so that it cannot move in between.
with open(f"balances-h{report['height']}.csv", "wb") as out:
    out.write(post("/api/balances.csv", {"addresses": addresses, "height": report["height"]}))`;

const proofPy = (base) => `import hashlib, json, sys, urllib.request

BASE = "${base}"
txid = sys.argv[1]


def get(path):
    with urllib.request.urlopen(BASE + path) as answer:
        return answer.read().decode()


def sha256d(data):
    return hashlib.sha256(hashlib.sha256(data).digest()).digest()


proof = json.loads(get(f"/api/tx/{txid}/proof"))
header = bytes.fromhex(get(f"/api/block/{proof['block_hash']}/header"))

node = bytes.fromhex(txid)[::-1]  # hashes are shown reversed
for level, sibling in enumerate(proof["merkle"]):
    other = bytes.fromhex(sibling)[::-1]
    is_left = (proof["pos"] >> level) & 1
    node = sha256d(other + node if is_left else node + other)

assert header[36:68] == node, "the path does not lead to the header's merkle root"
assert sha256d(header)[::-1].hex() == proof["block_hash"], "that is not the block's header"
print(f"{txid} is in block {proof['height']} {proof['block_hash']}")
print("Now check that hash against a node you trust: bitcoin-cli getblockhash", proof["height"])`;

const headerCurl = (base) => `curl -sS "${base}/api/tx/$TXID/proof"
curl -sS "${base}/api/block/$HEIGHT/header"   # 80 bytes as hex`;

const followCurl = (base) => `curl -sS -N "${base}/api/events"`;

const followPy = (base) => `import json, time, urllib.request

BASE = "${base}"


def blocks():
    """Yield every new block; reconnect when the stream drops."""
    while True:
        try:
            with urllib.request.urlopen(f"{BASE}/api/events", timeout=60) as stream:
                event = None
                for line in stream:
                    line = line.decode().rstrip("\\r\\n")
                    if line.startswith("event:"):
                        event = line[6:].strip()
                    elif line.startswith("data:") and event == "block":
                        yield json.loads(line[5:])
        except OSError as error:
            print("reconnecting:", error)
            time.sleep(5)


for block in blocks():
    print(block["height"], block["hash"], block["tx_count"], "transactions", flush=True)`;

const TASKS = [
  { id: 'api-script-history', title: 'Address history as CSV', note: 'Columns: txid, height, time, delta_sats; newest first. Mempool rows have no height or time.', curl: csv, python: csvPy },
  { id: 'api-script-balances', title: 'Balances of a list at a date', note: 'A date means the last block before the first block whose header time is later than 23:59:59 UTC of that day.', curl: balancesCurl, python: balancesPy },
  { id: 'api-script-proof', title: 'Verify a merkle proof', note: 'The proof shows that a transaction is committed to by a block header. It does not show that the header is in the best chain: check the block hash against your own node.', curl: headerCurl, python: proofPy },
  { id: 'api-script-follow', title: 'Follow new blocks (server-sent events)', note: 'The stream also carries mempool totals. Blocks found while disconnected are not replayed: read /api/blocks after reconnecting.', curl: followCurl, python: followPy },
];

const block = (label, text) => html`<p class="code-h">${label}</p><div class="code"><pre><code>${text}</code></pre>${copyBtn(text)}</div>`;

/** The group of script examples, with this server's address filled in. */
export const scripts = (origin) => html`<div class="doc-group" data-group="Use it from a script"><h2>Use it from a script</h2>
  ${TASKS.map((t) => html`<section class="doc-sec" id="${t.id}" data-toc="${t.title}"><h3>${t.title} <a class="anchor" href="/docs?tab=api#${t.id}" data-anchor="${t.id}" aria-label="Link to ${t.title}">#</a></h3>
    <p>${t.note}</p>${block('Shell', t.curl(origin))}${block('Python 3', t.python(origin))}</section>`)}</div>`;
