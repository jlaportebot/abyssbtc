// Fixed-row-height virtual list inside a scroll container.
const OVERSCAN = 6;
/** Most rows of one list that go on paper. */
export const PRINT_ROWS = 1000;
/** Every list on the page, for lib/print.js. */
export const liveLists = new Set();

export class VList {
  constructor(host, { rowH, total = 0, row, onRange }) {
    this.host = host;
    this.rowH = rowH;
    this.total = total;
    this.row = row;
    this.onRange = onRange;
    this.range = [-1, -1];
    this.viewH = host.clientHeight;
    host.innerHTML = '<div class="vl-sizer"><div class="vl-rows"></div></div>';
    this.sizer = host.firstChild;
    this.rows = this.sizer.firstChild;
    this.pending = false;
    this.onScroll = () => this.schedule();
    host.addEventListener('scroll', this.onScroll, { passive: true });
    this.ro = new ResizeObserver(() => { this.viewH = host.clientHeight; this.schedule(); });
    this.ro.observe(host);
    this.setTotal(total);
    liveLists.add(this);
  }

  schedule() {
    if (this.pending) return;
    this.pending = true;
    requestAnimationFrame(() => { this.pending = false; this.paint(false); });
  }

  setTotal(n) {
    this.total = n;
    this.sizer.style.height = `${n * this.rowH}px`;
    this.paint(true);
  }

  refresh() { this.paint(true); }

  paint(force) {
    const top = this.host.scrollTop;
    const start = Math.max(0, Math.floor(top / this.rowH) - OVERSCAN);
    const end = Math.min(this.total, Math.ceil((top + this.viewH) / this.rowH) + OVERSCAN);
    if (!force && start === this.range[0] && end === this.range[1]) return;
    this.range = [start, end];
    let out = '';
    for (let i = start; i < end; i++) out += this.row(i).s;
    this.rows.innerHTML = out;
    this.rows.style.transform = `translateY(${start * this.rowH}px)`;
    if (this.onRange) this.onRange(start, end);
  }

  destroy() {
    liveLists.delete(this);
    this.host.removeEventListener('scroll', this.onScroll);
    this.ro.disconnect();
  }
}
