// Idle prefetch of lazy views after the first route renders.
const ORDER = [
  '/assets/views/mempool.js',
  '/assets/views/block.js',
  '/assets/views/tx.js',
  '/assets/views/address.js',
  '/assets/views/network.js',
  '/assets/views/pools.js',
  '/assets/views/pool.js',
  '/assets/views/blocks.js',
  '/assets/views/search.js',
  '/assets/views/labels.js',
  '/assets/views/balances.js',
  '/assets/views/wallet.js',
  '/assets/views/trace.js',
];
const IDLE_TIMEOUT_MS = 3000;
const FALLBACK_MS = 1500;

export function prefetchViews() {
  if (navigator.connection?.saveData) return;
  const go = () => {
    const idle = () => importChain(ORDER, 0);
    if (typeof requestIdleCallback === 'function') {
      requestIdleCallback(idle, { timeout: IDLE_TIMEOUT_MS });
    } else {
      setTimeout(idle, FALLBACK_MS);
    }
  };
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', go, { once: true });
  } else {
    go();
  }
}

async function importChain(list, i) {
  if (i >= list.length) return;
  try {
    await import(list[i]);
  } catch (e) {
    console.warn(`prefetch: ${list[i]} failed to load: ${e.message}`);
  }
  importChain(list, i + 1);
}
