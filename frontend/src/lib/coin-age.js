/** The eight age bands of spent coins, youngest first; a band includes its lower edge. */
export const AGE_BANDS = ['under 1 day', '1 to 7 days', '7 to 30 days', '30 to 182 days', '182 days to 1 year', '1 to 2 years', '2 to 5 years', '5 years or more'];
/** The same bands where there is little room. */
export const AGE_SHORT = ['<1d', '1–7d', '7–30d', '1–6mo', '½–1y', '1–2y', '2–5y', '≥5y'];
/** Positions of the fee ramp, which stays apart for colour-blind readers in both themes. */
export const AGE_COLORS = [2, 3, 4, 5, 7, 9, 11, 13].map((n) => `--fee-${n}`);
