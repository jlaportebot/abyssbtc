// The Methodology tab of /docs: how each figure is defined, computed and limited. The source of
// every statement is docs/API.md, docs/ARCHITECTURE.md or the code; change them together.
import { html } from '../lib/html.js';

const f = (text) => html`<code class="formula">${text}</code>`;
const list = (items) => html`<ul>${items.map((i) => html`<li>${i}</li>`)}</ul>`;
const p = (text) => html`<p>${text}</p>`;

const blocks = () => [
  ['method-block-fee-stats', 'Fee rates, medians and percentiles of a block', [
    p(html`A transaction's fee rate is ${f('fee / virtual size')}, in sat/vB. Virtual size is weight divided by 4, so it discounts witness data. The coinbase pays no fee and is left out.`),
    p(html`Percentiles (p10, p25, p50, p75, p90) are weighted by virtual size: sort the rates upwards; the p-th percentile is the first rate at which the cumulative size reaches p of the total. The "median fee rate" of a block is p50.`),
    p(html`Average fee rate: ${f('total fees x 4 / weight of the non-coinbase transactions')}. All rates are rounded to 2 decimals. A block with only a coinbase shows 0.`),
    p(html`Limit: until a block's transactions are resolved, the figures come from Bitcoin Core's ${f('getblockstats')}, which cuts percentiles, minimum and maximum to whole sat/vB. The page then shows ≈ or <1 instead of decimals.`),
  ]],
  ['method-block-totals', 'Block totals, fullness and confirmations', [
    p(html`Fees and total output add up the non-coinbase transactions. Inputs leave out the coinbase input; outputs include the coinbase outputs. Total output includes change, so it is not the amount that changed owner.`),
    p(html`Subsidy at height h: ${f('50 BTC >> (h / 210 000)')}, the division rounded down; 0 from the 64th halving. Fullness: ${f('weight / 4 000 000')}.`),
    p(html`Confirmations: ${f('tip height - block height + 1')}, computed by the browser from the newest block it has heard of.`),
  ]],
  ['method-block-audit', 'Expected against mined block, match rate', [
    p(html`When a block arrives, it is compared with the next block Abyss had projected from its latest mempool snapshot. Snapshots are rebuilt every 2 s; one older than 30 s is not compared, and the block then has no audit.`),
    p(html`Match rate: ${f('virtual size of the projected transactions that were mined / projected virtual size x 100')}.`),
    p(html`Missing: projected but not mined. Not projected: mined but not expected. Unseen: the part of "not projected" that Abyss never had in its mempool.`),
    p(html`Limit: a difference does not show a miner's intent. Nodes hold different mempools, and a transaction may have arrived too late. Only blocks that arrived while Abyss was running with a loaded mempool have an audit.`),
  ]],
];

const mempool = () => [
  ['method-projected-blocks', 'Projected blocks', [
    p(html`The mempool is filled the way Bitcoin Core builds a block template: the package with the highest ${f('(fee + unconfirmed ancestors\' fees) / (size + ancestors\' size)')} is taken first, ancestors included. A child can thereby pull its parent in (CPFP).`),
    p(html`Each block takes up to 4 000 000 weight units, 4 000 of them reserved for the coinbase. At most 8 blocks are projected; the last one takes everything left.`),
    p(html`A projected block's median fee rate and range use package rates; the median is weighted by virtual size. The fee histogram and the mempool minimum use each transaction's own rate.`),
    p(html`Limit: it is a forecast of one mempool at one moment. Miners see other mempools, accept transactions outside them, and new transactions keep arriving.`),
  ]],
  ['method-fee-estimates', 'Fee estimates', [
    p(html`The estimates are read from the projected blocks, not from Bitcoin Core's ${f('estimatesmartfee')}.`),
    list([
      'Fastest: median of the first projected block.',
      'Half hour and hour: medians of the second and third.',
      'Economy: the 10th percentile (by virtual size) of the last projected block.',
      'Minimum: the lowest rate in the mempool, never below 1 sat/vB.',
    ]),
    p(html`Each tier is capped by the one above it and never falls below the minimum. With fewer than 2 projected blocks all tiers equal the minimum. "Half hour" and "hour" are names of block positions, not promises.`),
  ]],
  ['method-mempool-history', 'Mempool history: sampling and gaps', [
    p(html`Abyss samples its own mempool every 10 s. A point is one interval: 10 s for 2 h, 60 s for 24 h, 10 min for 7 days, 1 h for 30 days. Only completed intervals are shown.`),
    p(html`Count, size, fees and fee bands are means over the interval's samples. The minimum rate and the estimates are those of the last sample. A transaction is banded by its own fee rate.`),
    p(html`An interval without a sample is absent, never filled in; points more than 3 intervals apart are not joined. Nothing is recorded while the mempool is still loading or has not been checked against the node recently. Minutes are kept for 30 days; the 2 h series starts empty after a restart.`),
  ]],
];

const network = () => [
  ['method-hashrate', 'Hashrate and difficulty', [
    p(html`Hashrate is not measured. It is estimated from the work in the headers: block work ${f('difficulty x 2^48 / 65535')} hashes.`),
    p(html`Over N blocks (144, 1 008, 4 320): ${f('work of the last N blocks / (latest time - earliest time of those N + 1 headers)')}. This is Core's ${f('getnetworkhashps')}.`),
    p(html`Error: finding blocks is random. No error bar is drawn; for a Poisson count of N blocks the relative standard error is about ${f('1 / sqrt(N)')}: 8 % for one day, 3 % for a week, 1.5 % for 4 320 blocks. Header times, set by miners, add to it.`),
    p(html`Daily series: the work of the blocks whose header time falls in that UTC day, divided by 86 400; only completed days. Epoch table: difficulty work divided by the epoch's average block time.`),
  ]],
  ['method-retarget', 'Retarget, halving and supply estimates', [
    p(html`With ${f('avg = (tip time - epoch start time) / blocks since the epoch start')}: next difficulty change ${f('1 209 600 / clamp(avg x 2015, 302 400, 4 838 400) - 1')}, retarget time ${f('tip time + blocks left x avg')} (600 s if there is no average yet).`),
    p(html`Halving time: ${f('tip time + blocks left x 600 s')}. Both times move with every block; early in an epoch the retarget estimate rests on few blocks.`),
    p(html`Supply issued is the sum of the scheduled subsidies up to the tip. Coins that miners did not claim or that can never be spent are not subtracted.`),
  ]],
  ['method-pools', 'Mining pool identification', [
    p(html`A pool is recognised from the coinbase transaction with the table of mempool/mining-pools: first by payout address, then by scriptSig tag. A block that matches no rule counts as "Unknown".`),
    p(html`Share: ${f('pool blocks / counted blocks x 100')}. Counted blocks are those in the window that Abyss holds statistics for and whose miner is determined. If that is fewer than the window, the figures are partial. The average fee rate is the plain mean of the blocks' averages.`),
    p(html`Limit: this is a guess from data the miner chooses. A tag can be forged or omitted, payout addresses change, and "Unknown" mixes unrecognised pools and solo miners. A share of blocks is not a share of hashrate; over short windows it is mostly luck.`),
  ]],
];

const address = () => [
  ['method-address-totals', 'Address totals and balance charts', [
    p(html`Confirmed and unconfirmed figures are kept apart. Balance = ${f('received outputs - spent outputs')}. Received and spent count every output, change included.`),
    p(html`Histories are built from the electrs index and the blocks themselves, newest first. Until the scan says complete, totals cover the scanned part only.`),
    p(html`Balance over time and monthly in and out are computed in the browser from the listed history (at most the newest 5 000 transactions), walking back from the confirmed balance. While the history scan is unfinished, the balance line instead starts at 0 before the oldest transaction found and adds them up: it is the change since then, not the balance. Time is the block header time; months are UTC; a transaction counts with its net effect on the address.`),
  ]],
  ['method-balances', 'Balances at a date or height', [
    p(html`"After block H" counts every confirmed transaction of the address up to and including block H. The mempool is left out.`),
    p(html`A time T selects the last block before the first block whose header time is later than T. So every block counted has time ≤ T. Header times are not strictly increasing; this rule still never picks an earlier block for a later T. A date in the forms means 23:59:59 UTC of that day. A time in the future answers with the newest block.`),
    p(html`Limit: the clock is the miner's header time, not the moment you saw the transaction. A list is read after one common block; an incomplete scan marks the result, and its total, as partial. A reorganisation of the last blocks can change a recent answer.`),
  ]],
  ['method-wallet', 'Wallet by public key', [
    p(html`From an account public key the server derives the receive (${f('m/0/i')}) and change (${f('m/1/i')}) addresses, and looks further until as many unused ones in a row as the gap limit (20 by default) follow the last used one. An address is used when it was ever paid; one that only an unconfirmed transaction pays is listed as pending.`),
    p(html`Without a script type, an xpub is read as the one of p2wpkh, p2tr, p2sh-p2wpkh and p2pkh whose first receive addresses have the most history. ypub and zpub say their type themselves.`),
    p(html`Balance = ${f('sum of the address balances')} = the sum of net over all transactions. Received and spent count every output, change included. A move within the wallet changes the balance by the fee only; a row is marked “inside the wallet” once its fee has been looked up and equals what left.`),
    p(html`The key is sent to this server only and is not kept there or in the browser. The history of each used address is kept like that of any address you open, with no link to the key or between the addresses. Private keys and recovery phrases are recognised in the page and never sent.`),
    p(html`Limit: a wallet that skips more addresses than the gap limit, uses other paths or holds several accounts is not seen whole. At most 1 000 used addresses.`),
  ]],
  ['method-flows', 'Counterparty flows', [
    p(html`Covers the newest transactions of the address (100 by default, up to 200), unconfirmed ones first. ${f('net = address outputs - address inputs')}.`),
    list([
      'net ≥ 0: the amount received is split over the other inputs in proportion to their value.',
      "net < 0: the address's share of the fee is fee x own input value / total input value. The rest is sent and split over the other outputs in proportion to their value.",
      'Splits round by largest remainder, so no sat is lost or created.',
    ]),
    p(html`Not attributed to anyone: newly mined coins (shown as coinbase), shares of inputs or outputs without an address, and everything a coinjoin moves. A transaction with an unknown input value is not analysed. Counterparties beyond the listed ones are summed as "others".`),
    p(html`Received and sent here are net per transaction, so change coming back is in neither and they are smaller than the address totals.`),
    p(html`Limit: a proportional split is an accounting convention. It cannot show which input paid which output. In a transaction funded by several owners it can name a co-funder whose change is among the outputs. Addresses grouped together spent in the same transaction, which usually, not always, means one owner.`),
  ]],
  ['method-exposure', 'Exposure to labelled entities', [
    p(html`How much of the address's money came from, and went to, labelled addresses. At every transaction the amount is split in proportion to value (the "haircut" rule), so every analysed sat ends in exactly one part.`),
    p(html`Starting points: the newest confirmed transactions (25 by default, up to 50). Depth: transactions walked on one path (3 by default, up to 4). Direct means the label is one transaction away, indirect further.`),
    list([
      'Incoming stops at a coinbase, at a labelled address, or at the depth limit ("frontier").',
      'Outgoing stops at a labelled address, an unspent output, or the depth limit; fees are counted apart.',
      'Coinjoins and transactions with more than 100 inputs or outputs are not followed.',
      'Failed lookups and unknown input values are counted as errors.',
    ]),
    p(html`Coverage: at most 3 000 transactions and 30 s per analysis. A partial answer says so.`),
    p(html`It does not prove that a particular coin moved from or to an entity, who controls the address, or that money is clean: unlabelled, frontier and unfollowed amounts are unexamined, and older history beyond the starting transactions is not looked at. A label is only as good as its source.`),
  ]],
  ['method-labels', 'Labels', [
    p(html`A label is a local claim, not a fact from the chain. It comes from a set loaded by the operator of this server (CSV files), or from the built-in list of mining pool payout addresses. Each label shows its source.`),
    p(html`Categories, most severe first: sanctioned, scam, darknet, mixer, gambling, exchange, mining pool, service, personal, other. Exposure credits an address with several labels to the most severe one.`),
    p(html`Limit: no label does not mean harmless. Sets go out of date. The Labels page shows each set's title and size; the title of the OFAC set includes its publication date.`),
  ]],
];

const transactions = () => [
  ['method-tx-heuristics', 'Coinjoin, change and transaction type', [
    p(html`Coinjoin: some output value of at least 10 000 sats occurs 3 or more times, and there are at least as many inputs as that count. Failure cases: batch payouts of equal amounts are flagged too; coinjoins with unequal outputs are missed.`),
    p(html`Change guess, first rule that singles out one output:`),
    list([
      'the only output that pays an address one of the inputs spends from;',
      "the only output whose script type matches every input's;",
      'the only output that is not a multiple of 100 000 sats, when another one is.',
    ]),
    p(html`Failure cases: a payment to a reused address or of a matching script type, a payment with an odd amount and round change, or change split over several outputs defeats these rules. No guess is made while an input's value is unknown.`),
    p(html`Type, first that fits: coinbase; coinjoin; consolidation (3 or more inputs, one output that is not OP_RETURN); self transfer (every such output goes back to an input address); batch (5 or more such outputs); payment.`),
  ]],
  ['method-trace', 'Trace graph: clusters, peel chains, taint', [
    p(html`A trace walks forward or backward from one transaction, up to the chosen depth and node limit. It does not expand past coinjoins or transactions with more than 100 inputs or outputs.`),
    p(html`Cluster: addresses that were inputs of one non-coinjoin transaction, plus guessed change addresses. Peel chain: at least 3 two-output transactions in a row, each spending the previous one's change.`),
    p(html`Taint is a proportional share, not a fact about coins. Forward, the root's outputs are 1.0 and a transaction's taint is the tainted share of its input value. Backward, it is the share of the root's value that came from the node.`),
  ]],
];

const general = () => [
  ['method-freshness', 'Freshness, caching and confirmations', [
    p(html`New blocks and mempool totals are pushed to the page. The mempool views are rebuilt at most every 2 s. A dropped connection shows as a grey dot next to the block height.`),
    p(html`Answers about data 6 or more blocks deep that cannot change are marked immutable and cached by the browser for a year. Everything else is revalidated. A transaction with unspent outputs is never immutable, because an output can still be spent.`),
    p(html`Limit: with fewer than 6 confirmations a block can be replaced by a reorganisation. Treat recent figures as provisional.`),
  ]],
  ['method-units', 'Rounding and units', [
    p(html`Amounts are whole satoshis on the wire; ${f('1 BTC = 100 000 000 sats')}. The sats / BTC button only changes the display; BTC shows 8 decimals. Exports keep satoshis.`),
    p(html`Fee rates: sat/vB, 2 decimals. Sizes: bytes with decimal kB and MB; weight in WU. Hashrate: 3 significant digits. Pictures shorten amounts to 3 significant digits.`),
    p(html`Times are UTC. "Ago" labels use your computer's clock.`),
  ]],
];

const composition = () => [
  ['method-composition', 'Block composition: script types, SegWit, RBF, OP_RETURN', [
    p(html`Outputs by script type count every output of the block, the coinbase's included. Inputs by script type count the outputs the block spends; the coinbase input spends none. A share is ${f('type / all of that side')}, by number or by value.`),
    p(html`Spending with SegWit: non-coinbase transactions with at least one witness. Signalling replacement: non-coinbase transactions with an input sequence below 0xfffffffe (BIP125). Both are shares of the non-coinbase transactions.`),
    p(html`OP_RETURN data: the lengths of the scripts of all OP_RETURN outputs, added up, so the opcodes are counted with the data.`),
    p(html`Limit: a script type says how coins are locked, not who owns them. Signalling says what the sender allowed, not whether a transaction was replaced. On the network page a block that has not been read yet is a gap, not a zero.`),
  ]],
  ['method-coin-days', 'Coin days destroyed', [
    p(html`Summed over the spent coins of a block: ${f('value in BTC x days between the funding and the spending block')}. 1 BTC that rested 100 days and 100 BTC that rested 1 day both destroy 100 coin days.`),
    p(html`Time is the header time of the two blocks. An age below zero, which header times allow, counts as zero.`),
    p(html`Limit: it cannot tell a sale from an owner moving old coins between own addresses. One large old output can outweigh the rest of the block.`),
  ]],
  ['method-age-bands', 'Age of spent coins', [
    p(html`Every spent output is put in one of 8 bands by the time between the block that created it and the block that spent it: under 1 day, 1 to 7 days, 7 to 30, 30 to 182, 182 days to 1 year, 1 to 2 years, 2 to 5, 5 years or more. A year is 365 days; a band includes its lower edge.`),
    p(html`Limit: it covers coins that were spent, not all coins that exist. Change is a new output, so its age starts again.`),
  ]],
];

const transfers = () => [
  ['method-moved', 'Moved and sent back to itself', [
    p(html`Sent back to itself: the outputs that pay a script the transaction also spends from. Moved: ${f('total output - sent back to itself')}.`),
    p(html`For an unconfirmed transaction the part sent back is not worked out: its moved is the total output, an upper limit, shown with ≤.`),
    p(html`The list covers the mempool and the newest 144 blocks, at most 20 transactions of each block: those that moved the most. Blocks not read yet are missing, and the line above the table says how many were read. The coinbase is left out.`),
    p(html`Limit: change sent to a new address counts as moved. Moved is therefore not the amount that changed owner.`),
  ]],
];

const replacing = () => [
  ['method-effective-rate', 'Effective fee rate and position in the mempool', [
    p(html`Own rate: ${f('fee / virtual size')} of the transaction alone. Effective rate: the rate at which the projection takes it, ${f('fees of the package / virtual size of the package')}, where the package is what is picked together with it. A child that pays for its parent raises the parent's effective rate. A transaction that stands alone has its own rate.`),
    p(html`The expected block and the size picked before it come from the projected blocks (see Projected blocks). Ancestors are the unconfirmed transactions it spends from, directly or through others; descendants spend from it. At most 50 of them are listed.`),
    p(html`Limit: it describes one mempool at one moment. It is no promise of a block or of a time.`),
  ]],
  ['method-versions', 'Replacements and versions', [
    p(html`A transaction is replaced when this server's node drops it for another that spends at least one of the same coins, whether that one waits in the mempool or is already in a block. The versions of a payment are listed newest first; what changed is compared with the version before.`),
    p(html`Only one of two transactions that spend the same coin can be mined. A miner that kept the older one can still mine it instead of the newer one.`),
    p(html`Transactions dropped because their parent was replaced are recorded, but are not versions of the payment. Records are kept for 7 days, at most 50 000.`),
    p(html`Limit: only what this node saw is listed. A replacement made before the record begins, or never relayed to this node, is unknown.`),
  ]],
];

const resources = () => [
  ['method-open-source', 'Open source & how Abyss works', [
    p(html`Abyss is open-source software (Rust + vanilla JavaScript + WebGL2/WASM). You can inspect every line of the server, chain engine, and browser frontend or run your own instance at <a href="https://github.com/jlaportebot/abyssbtc" target="_blank" rel="noopener noreferrer">github.com/jlaportebot/abyssbtc</a>.`),
    p(html`Every figure is read directly from a self-hosted Bitcoin Core node and local electrs index with zero third-party blockchain APIs, zero analytics, and zero trackers. Extended public keys sent to <code>/wallet</code> are processed in memory with <code>Cache-Control: no-store</code> and are never stored or logged.`),
  ]],
];

/** `[[group title, [[id, title, parts]]]]`, grouped by the page the figures appear on. */
export const METHOD = () => [
  ['Block pages', [...blocks(), ...composition()]], ['Transaction and trace pages', [...transactions(), ...replacing()]],
  ['Large transfers', transfers()], ['Address pages and balances', address()],
  ['Mempool', mempool()], ['Network and pools', network()], ['All pages', general()], ['Resources & open source', resources()],
];

export const methodBody = () => html`${METHOD().map(([group, items]) => html`<div class="doc-group" data-group="${group}"><h2>${group}</h2>
  ${items.map(([id, title, parts]) => html`<section class="doc-sec" id="${id}" data-toc="${title}"><h3>${title} <a class="anchor" href="/docs?tab=method#${id}" data-anchor="${id}" aria-label="Link to ${title}">#</a></h3>${parts}</section>`)}</div>`)}`;
