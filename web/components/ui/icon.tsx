const P = {
  play: 'M4 2.5v11l9-5.5z', pause: 'M4 3h3v10H4zM9 3h3v10H9z', stepBack: 'M11 3v10L5 8zM3 3h1.5v10H3z', stepForward: 'M5 3v10l6-5zM11.5 3H13v10h-1.5z',
  prev: 'M8 3v10L2 8zM14 3v10L8 8z', next: 'M8 3v10l6-5zM2 3v10l6-5z',
} as const;
const S = {
  camera: 'M2 5h2.5l1-1.5h5l1 1.5H14v8H2zM8 11a2.3 2.3 0 1 0 0-4.6A2.3 2.3 0 0 0 8 11z', expand: 'M2.5 6V2.5H6M10 2.5h3.5V6M13.5 10v3.5H10M6 13.5H2.5V10', shrink: 'M6 2.5V6H2.5M13.5 6H10V2.5M10 13.5V10h3.5M2.5 10H6v3.5',
  down: 'M8 2v8M4.5 7 8 10.5 11.5 7M2.5 13.5h11', chevron: 'M4 6l4 4 4-4', close: 'M4 4l8 8M12 4l-8 8', check: 'M3 8.5l3.2 3L13 4.5', plus: 'M8 3v10M3 8h10', minus: 'M3 8h10', trash: 'M3 4.5h10M6.5 4V2.5h3V4M4.5 4.5l.6 9h5.8l.6-9M7 7v4M9 7v4',
  user: 'M8 8a2.6 2.6 0 1 0 0-5.2A2.6 2.6 0 0 0 8 8zM3 13.5c.4-2.6 2.3-4 5-4s4.6 1.4 5 4', clock: 'M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12zM8 4.5V8l2.5 1.5', calendar: 'M2.5 3.5h11v10h-11zM2.5 6.5h11M5.5 2v2.5M10.5 2v2.5', search: 'M7 11.5a4.5 4.5 0 1 0 0-9 4.5 4.5 0 0 0 0 9zM10.5 10.5 14 14',
  shield: 'M8 1.8l5 1.8v4c0 3.3-2 5.4-5 6.6-3-1.2-5-3.3-5-6.6v-4zM5.6 7.8l1.8 1.8 3.2-3.4', tag: 'M2.5 2.5h5l6 6-5 5-6-6zM5.3 5.3h.01', edit: 'M3 13l.6-2.8L10.8 3l2.2 2.2-7.2 7.2zM9.5 4.3l2.2 2.2', merge: 'M4 2.5V6c0 2 4 2 4 4v3.5M12 2.5V6c0 2-4 2-4 4M5.8 11.5 8 13.7l2.2-2.2', key: 'M6 10a3.2 3.2 0 1 0 0-6.4A3.2 3.2 0 0 0 6 10zM8.3 9l5.2 5M11.5 12l1.6-1.6', copy: 'M5.5 5.5h8v8h-8zM10.5 5.5v-3h-8v8h3',
  eye: 'M1.5 8S4 3.8 8 3.8 14.5 8 14.5 8 12 12.2 8 12.2 1.5 8 1.5 8zM8 9.8a1.8 1.8 0 1 0 0-3.6 1.8 1.8 0 0 0 0 3.6z', image: 'M2 3h12v10H2zM2 11l3.5-3.5L9 11l2-2 3 3M10.5 6h.01', left: 'M10 3.5 5.5 8l4.5 4.5', right: 'M6 3.5 10.5 8 6 12.5', reset: 'M3 8a5 5 0 1 0 1.6-3.7M3 2.5v3h3', film: 'M2 3h12v10H2zM5 3v10M11 3v10M2 6.3h3M2 9.6h3M11 6.3h3M11 9.6h3', target: 'M8 13A5 5 0 1 0 8 3a5 5 0 0 0 0 10zM8 1v4M8 11v4M1 8h4M11 8h4',
} as const;
export type IconName = keyof typeof P | keyof typeof S;
export function Icon({ name }: { name: IconName }) {
  const solid = name in P;
  return (
    <svg className="icon" viewBox="0 0 16 16" aria-hidden="true" fill={solid ? 'currentColor' : 'none'} stroke={solid ? 'none' : 'currentColor'} strokeWidth="1.4">
      <path d={solid ? P[name as keyof typeof P] : S[name as keyof typeof S]} />
    </svg>
  );
}
