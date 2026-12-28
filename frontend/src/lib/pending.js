// Answers the server still has to prepare: it says 202 and is asked again.
const PENDING = 202;
const WAITS_S = [0.5, 1, 2, 4, 8, 8, 8, 8];

const sleep = (ms, signal) => new Promise((resolve, reject) => {
  const timer = setTimeout(resolve, ms);
  signal.addEventListener('abort', () => { clearTimeout(timer); reject(new DOMException('aborted', 'AbortError')); }, { once: true });
});

async function failure(response) {
  const body = await response.json().catch(() => null);
  return Object.assign(new Error(body?.error?.message || `HTTP ${response.status}`), { status: response.status });
}

/** The JSON at `url`, asking again while the server answers 202 (still being prepared). */
export async function whenReady(url, signal) {
  for (const wait of WAITS_S) {
    const response = await fetch(url, { signal, headers: { accept: 'application/json' } });
    if (response.status === PENDING) { await sleep(wait * 1000, signal); continue; }
    if (!response.ok) throw await failure(response);
    return response.json();
  }
  throw new Error('the server is still preparing this; try again in a moment');
}
