/** Every script type the server names, in its order. */
export const SCRIPT_TYPES = ['p2pk', 'p2pkh', 'p2sh', 'p2wpkh', 'p2wsh', 'p2tr', 'p2a', 'op_return', 'multisig', 'unknown'];
/** The theme's colour of a script type; a type this page does not know gets a neutral one. */
export const typeColor = (type) => (SCRIPT_TYPES.includes(type) ? `--st-${type}` : '--faint');
/** The known types of `present` in the server's order, then the others under their own names. */
export const orderedTypes = (present) => [...SCRIPT_TYPES.filter((t) => present.includes(t)), ...present.filter((t) => !SCRIPT_TYPES.includes(t))];
