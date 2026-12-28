"""Mining-pool analytics for the mock API.

Computes pool shares and per-pool detail from the mock chain (fixtures.block_summary),
mirroring the server contract in docs/API.md ("Mining pools").
"""
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import fixtures as fx  # noqa: E402
import audit  # noqa: E402

UNKNOWN = "Unknown"
UNKNOWN_SLUG = "unknown"


def pool_slug(name):
    """Slug of a pool name, same rule as the server's pool_slug."""
    slug = ''
    for c in name:
        if c.isascii() and c.isalnum():
            slug += c.lower()
        elif slug and not slug.endswith('-'):
            slug += '-'
    while slug.endswith('-'):
        slug = slug[:-1]
    return slug


def _stats_rows(n):
    """Blocks with statistics over the newest n heights ending at the tip."""
    tip = fx.tip_height()
    lo = max(0, tip - n + 1)
    rows = []
    for h in range(lo, tip + 1):
        b = fx.block_summary(h)
        if 'stats' in b and not (fx.stats_unread(h) or fx.miner_unread(h)):
            rows.append(b)
    return rows


def pools_window(blocks):
    """PoolsWindow over the newest `blocks` heights ending at the mock tip."""
    blocks = min(4032, max(1, int(blocks)))
    rows = _stats_rows(blocks)
    counts = {}
    for b in rows:
        name = b.get('pool') or UNKNOWN
        e = counts.setdefault(name, {'blocks': 0, 'empty': 0, 'fees': 0, 'rate': 0.0,
                                     'last': b['height']})
        e['blocks'] += 1
        e['last'] = b['height']
        if b['tx_count'] == 1:
            e['empty'] += 1
        e['fees'] += b['stats']['fees']
        e['rate'] += b['stats']['fee_rate_avg']
    total = len(rows)
    pools = []
    for name, e in counts.items():
        pools.append({'name': name, 'slug': pool_slug(name), 'blocks': e['blocks'],
                      'share': round(e['blocks'] / total * 100, 2) if total else 0.0,
                      'empty_blocks': e['empty'], 'fees': e['fees'],
                      'avg_fee_rate': round(e['rate'] / e['blocks'], 2),
                      'last_height': e['last']})
    # By blocks desc, then name asc; unknown last.
    pools.sort(key=lambda p: (p['slug'] == UNKNOWN_SLUG, -p['blocks'], p['name']))
    return {'from': max(0, fx.tip_height() - blocks + 1), 'to': fx.tip_height(),
            'blocks': total, 'pools': pools}


def _pool_window_share(name, n, newest):
    """The pool's share of the newest n heights, taken from already built rows."""
    first = fx.tip_height() - n + 1
    rows = [b for b in newest if b['height'] >= first]
    total = len(rows)
    pb = sum(1 for b in rows if b.get('pool') == name)
    return {'window': n, 'blocks': pb,
            'share': round(pb / total * 100, 2) if total else 0.0}


# Blocks older than the block page's audits that still have a stored match rate here.
AUDITED_WINDOW = 1008


def _match_rate(height):
    """The block's stored match rate, or None; two thirds of the last week have one."""
    stored = audit.block_audit(height)
    if stored:
        return stored['match_rate']
    if height <= fx.tip_height() - AUDITED_WINDOW or height % 3 == 0:
        return None
    return round(fx.rng('match', height).uniform(93.0, 100.0), 2)


def _add_audits(detail, name, rows):
    for block in detail['blocks']:
        rate = _match_rate(block['height'])
        if rate is not None:
            block['match_rate'] = rate
    week = fx.tip_height() - 1007
    rates = [_match_rate(b['height']) for b in rows if b.get('pool') == name and b['height'] >= week]
    rates = [r for r in rates if r is not None]
    detail['audited_blocks'] = len(rates)
    if rates:
        detail['avg_match_rate'] = round(sum(rates) / len(rates), 2)


def pool_detail(slug, limit):
    """PoolDetail for `slug`; raises KeyError when no pool has that slug."""
    limit = min(100, max(1, int(limit)))
    slug = str(slug)
    if slug == UNKNOWN_SLUG:
        raise KeyError(slug)
    rows = _stats_rows(4032)
    names = {b.get('pool') or UNKNOWN for b in rows}
    match = sorted(name for name in names if name != UNKNOWN and pool_slug(name) == slug)
    if not match:
        raise KeyError(slug)
    name = match[0]

    detail = {'name': name, 'slug': slug,
              'tags': [f'/{name}/'],
              'addresses': [fx.make_address(f'pool-{slug}', 'p2wpkh')],
              'link': f'https://example.com/{slug}',
              'windows': [_pool_window_share(name, n, rows) for n in (144, 1008, 4032)],
              'days': [], 'blocks': []}

    days = {}
    for b in rows:
        day = b['time'] // 86400
        e = days.setdefault(day, {'day': day, 'blocks': 0, 'total': 0})
        e['total'] += 1
        if b.get('pool') == name:
            e['blocks'] += 1
    detail['days'] = [days[d] for d in sorted(days)]

    out = []
    for b in reversed(rows):
        if b.get('pool') == name:
            out.append({'height': b['height'], 'time': b['time'], 'tx_count': b['tx_count'],
                        'fees': b['stats']['fees'],
                        'avg_fee_rate': round(b['stats']['fee_rate_avg'], 2)})
            if len(out) == limit:
                break
    detail['blocks'] = out
    _add_audits(detail, name, rows)
    return detail
