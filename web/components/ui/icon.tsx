// Font Awesome Free, solid style; licence in public/licenses. Drawn here, since its library injects a style tag that the CSP blocks.
import type { IconDefinition } from '@fortawesome/free-solid-svg-icons';
import { faArrowsRotate } from '@fortawesome/free-solid-svg-icons/faArrowsRotate';
import { faBackwardFast } from '@fortawesome/free-solid-svg-icons/faBackwardFast';
import { faBackwardStep } from '@fortawesome/free-solid-svg-icons/faBackwardStep';
import { faBox } from '@fortawesome/free-solid-svg-icons/faBox';
import { faCalendarDays } from '@fortawesome/free-solid-svg-icons/faCalendarDays';
import { faCamera } from '@fortawesome/free-solid-svg-icons/faCamera';
import { faCheck } from '@fortawesome/free-solid-svg-icons/faCheck';
import { faChevronDown } from '@fortawesome/free-solid-svg-icons/faChevronDown';
import { faChevronLeft } from '@fortawesome/free-solid-svg-icons/faChevronLeft';
import { faChevronRight } from '@fortawesome/free-solid-svg-icons/faChevronRight';
import { faClock } from '@fortawesome/free-solid-svg-icons/faClock';
import { faCodeMerge } from '@fortawesome/free-solid-svg-icons/faCodeMerge';
import { faCompress } from '@fortawesome/free-solid-svg-icons/faCompress';
import { faCopy } from '@fortawesome/free-solid-svg-icons/faCopy';
import { faDownload } from '@fortawesome/free-solid-svg-icons/faDownload';
import { faExpand } from '@fortawesome/free-solid-svg-icons/faExpand';
import { faEye } from '@fortawesome/free-solid-svg-icons/faEye';
import { faFilm } from '@fortawesome/free-solid-svg-icons/faFilm';
import { faFolder } from '@fortawesome/free-solid-svg-icons/faFolder';
import { faForwardFast } from '@fortawesome/free-solid-svg-icons/faForwardFast';
import { faForwardStep } from '@fortawesome/free-solid-svg-icons/faForwardStep';
import { faGlobe } from '@fortawesome/free-solid-svg-icons/faGlobe';
import { faImage } from '@fortawesome/free-solid-svg-icons/faImage';
import { faKey } from '@fortawesome/free-solid-svg-icons/faKey';
import { faMagnifyingGlass } from '@fortawesome/free-solid-svg-icons/faMagnifyingGlass';
import { faMinus } from '@fortawesome/free-solid-svg-icons/faMinus';
import { faObjectGroup } from '@fortawesome/free-solid-svg-icons/faObjectGroup';
import { faPause } from '@fortawesome/free-solid-svg-icons/faPause';
import { faPen } from '@fortawesome/free-solid-svg-icons/faPen';
import { faPlay } from '@fortawesome/free-solid-svg-icons/faPlay';
import { faPlus } from '@fortawesome/free-solid-svg-icons/faPlus';
import { faRightFromBracket } from '@fortawesome/free-solid-svg-icons/faRightFromBracket';
import { faRotateLeft } from '@fortawesome/free-solid-svg-icons/faRotateLeft';
import { faShieldHalved } from '@fortawesome/free-solid-svg-icons/faShieldHalved';
import { faTag } from '@fortawesome/free-solid-svg-icons/faTag';
import { faTrash } from '@fortawesome/free-solid-svg-icons/faTrash';
import { faUser } from '@fortawesome/free-solid-svg-icons/faUser';
import { faXmark } from '@fortawesome/free-solid-svg-icons/faXmark';

const ICONS = {
  play: faPlay, pause: faPause, stepBack: faBackwardStep, stepForward: faForwardStep, prev: faBackwardFast, next: faForwardFast,
  camera: faCamera, expand: faExpand, shrink: faCompress, down: faDownload, chevron: faChevronDown, close: faXmark, check: faCheck, plus: faPlus, minus: faMinus, trash: faTrash,
  user: faUser, clock: faClock, calendar: faCalendarDays, search: faMagnifyingGlass, shield: faShieldHalved, tag: faTag, edit: faPen, merge: faCodeMerge, key: faKey, copy: faCopy,
  eye: faEye, image: faImage, left: faChevronLeft, right: faChevronRight, reset: faRotateLeft, refresh: faArrowsRotate, film: faFilm, target: faObjectGroup, folder: faFolder, globe: faGlobe, exit: faRightFromBracket, archive: faBox,
} satisfies Record<string, IconDefinition>;
export type IconName = keyof typeof ICONS;
export function Icon({ name }: { name: IconName }) {
  const [w, h, , , path] = ICONS[name].icon;
  return <svg className="icon" viewBox={`0 0 ${w} ${h}`} aria-hidden="true" fill="currentColor"><path d={typeof path === 'string' ? path : path.join(' ')} /></svg>;
}
