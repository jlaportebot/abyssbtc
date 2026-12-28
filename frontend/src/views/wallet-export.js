// The exports of the report. The two CSVs are asked from the server for the block on screen; no
// file name carries the key.
import { download } from '../lib/export.js';

export async function post(path, body, signal) {
  const r = await fetch(path, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body), cache: 'no-store', signal });
  if (r.ok) return r;
  const data = await r.json().catch(() => ({}));
  const error = new Error(data.error?.message || `HTTP ${r.status}`);
  error.status = r.status;
  error.code = data.error?.code;
  error.retryAfter = Number(r.headers.get('retry-after')) || 0;
  throw error;
}

const CSV = { addresses: ['/api/wallet.csv', 'addresses'], transactions: ['/api/wallet/transactions.csv', 'transactions'] };

/** Download `kind` (addresses, transactions, json) of the finished report `answer`. */
export async function exportWallet(kind, { answer, body, signal }) {
  if (kind === 'json') {
    download(`abyss-wallet-h${answer.height}.json`, `${JSON.stringify(answer, null, 2)}\n`, 'application/json');
    return;
  }
  const [path, name] = CSV[kind];
  const { time, ...asked } = body;
  const r = await post(path, { ...asked, height: answer.height }, signal);
  download(`abyss-wallet-${name}-h${answer.height}.csv`, await r.text(), 'text/csv');
}
