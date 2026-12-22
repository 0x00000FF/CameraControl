import { currentLocale } from './i18n';

const KR = '"Noto Sans KR Variable"', JP = '"Noto Sans JP Variable"';
/** Font families for canvas text; the page gets the same through `--sans`. */
export const canvasFont = () => (currentLocale() === 'ja' ? `${JP}, ${KR}, sans-serif` : `${KR}, ${JP}, sans-serif`);

let loaded = 0;
if (typeof document !== 'undefined') document.fonts?.addEventListener('loadingdone', () => { loaded++; });
/** Changes when canvas text has to be drawn again: a font slice arrived, or the language changed. */
export const textVersion = () => `${loaded}${currentLocale()}`;
