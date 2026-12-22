// Synthetic footage: a drawn office with a figure walking between the door and the far
// side on a fixed schedule, so the overlay's alignment with the video can be judged.
import { spawn, execFile } from 'node:child_process';
import { EventEmitter } from 'node:events';
import { existsSync } from 'node:fs';
import { mkdir, readFile, stat } from 'node:fs/promises';
import path from 'node:path';
import { promisify } from 'node:util';

const run = promisify(execFile);
export const W = 1280, H = 720, FPS = 30;
export const DOOR = { x: 0.07, y: 0.16, w: 0.17, h: 0.66 };
export const CYCLE = 20;
const BODY = { w: 0.12, h: 0.62, y: 0.27 };

/** Left edge of the figure at `t` seconds, or null while nobody is there. */
export function figureX(t) {
  const u = t % CYCLE;
  if (u < 2 || u > 12) return null;
  const p = (u - 2) / 10;
  return 0.095 + 0.92 * (Math.floor(t / CYCLE) % 2 ? 1 - p : p);
}
export const figureBody = (x) => ({ x, y: BODY.y, w: BODY.w, h: BODY.h });
export const figureFace = (x) => ({ x: x + BODY.w * 0.3, y: BODY.y + 0.012, w: BODY.w * 0.4, h: 0.125 });

const scene = [
  `drawbox=x=0:y=0:w=iw:h=ih*0.74:color=0x565b5e:t=fill`,
  `drawbox=x=0:y=ih*0.74:w=iw:h=ih*0.26:color=0x35383a:t=fill`,
  `drawbox=x=0:y=ih*0.735:w=iw:h=5:color=0x26292b:t=fill`,
  `drawbox=x=${DOOR.x * W}:y=${DOOR.y * H}:w=${DOOR.w * W}:h=${DOOR.h * H}:color=0x1b1e20:t=fill`,
  `drawbox=x=${DOOR.x * W + 10}:y=${DOOR.y * H + 10}:w=${DOOR.w * W - 20}:h=${DOOR.h * H - 10}:color=0x7a8488:t=fill`,
  `drawbox=x=${DOOR.x * W + 150}:y=350:w=26:h=8:color=0xc8ccce:t=fill`,
  `drawbox=x=440:y=120:w=330:h=180:color=0x8b979d:t=fill`,
  `drawbox=x=440:y=120:w=330:h=180:color=0x2c3032:t=6`,
  `drawbox=x=602:y=120:w=6:h=180:color=0x2c3032:t=fill`,
  `drawbox=x=850:y=400:w=380:h=16:color=0x6b5d4c:t=fill`,
  `drawbox=x=870:y=416:w=14:h=170:color=0x4a4035:t=fill`,
  `drawbox=x=1196:y=416:w=14:h=170:color=0x4a4035:t=fill`,
  `drawbox=x=930:y=300:w=150:h=90:color=0x17191b:t=fill`,
].join(',');
const figurePos = (() => {
  const u = `mod(t,${CYCLE})`, p = `((${u}-2)/10)`;
  return `if(between(${u},2,12),W*(0.095+0.92*if(mod(floor(t/${CYCLE}),2),1-${p},${p})),-w)`;
})();

const graph = (stamp) =>
  `[0:v]${scene},noise=alls=5:allf=t[bg];[bg][1:v]overlay=x='${figurePos}':y=${BODY.y}*H:eval=frame[v];` +
  `[v]drawtext=text='${stamp}':x=14:y=12:fontsize=24:fontcolor=white:box=1:boxcolor=black@0.5:boxborderw=5,format=yuv420p[o]`;
const inputs = (dir, realtime) => [
  ...(realtime ? ['-readrate', '1', '-readrate_initial_burst', '0.05'] : []), '-f', 'lavfi', '-i', `color=c=black:s=${W}x${H}:r=${FPS}`,
  '-loop', '1', '-framerate', String(FPS), '-i', path.join(dir, 'figure.png'),
];

export async function prepare(dir) {
  await mkdir(dir, { recursive: true });
  const ff = (...a) => run('ffmpeg', ['-v', 'error', '-y', ...a]);
  const w = Math.round(BODY.w * W), h = Math.round(BODY.h * H);
  const inEllipse = (cx, cy, rx, ry) => `lte(pow((X-${cx}*W)/(${rx}*W),2)+pow((Y-${cy}*H)/(${ry}*H),2),1)`;
  const head = inEllipse(0.5, 0.12, 0.17, 0.095), torso = `(${inEllipse(0.5, 0.42, 0.42, 0.22)}*lte(Y,0.6*H))`;
  const legs = `(between(Y,0.55*H,H)*(between(X,0.24*W,0.46*W)+between(X,0.54*W,0.76*W)))`;
  if (!existsSync(path.join(dir, 'figure.png'))) {
    await ff('-f', 'lavfi', '-i', `color=c=black:s=${w}x${h},format=rgba`, '-vf',
      `geq=r='if(${head},196,if(${torso},48,38))':g='if(${head},160,if(${torso},66,40))':b='if(${head},138,if(${torso},92,46))':a='255*gt(${head}+${torso}+${legs},0)'`,
      '-frames:v', '1', path.join(dir, 'figure.png'));
  }
  const faces = [];
  for (let i = 0; i < 24; i++) {
    const f = path.join(dir, `face${i}.jpg`);
    if (!existsSync(f)) {
      const bg = 60 + ((i * 37) % 90), r = 170 + ((i * 23) % 60), hair = 20 + ((i * 17) % 50), shirt = (i * 53) % 200;
      const skin = inEllipse(0.5, 0.5, 0.25 + (i % 4) * 0.012, 0.33), hairE = inEllipse(0.5, 0.36, 0.3, 0.3);
      const eyes = `(${inEllipse(0.4, 0.48, 0.035, 0.022)}+${inEllipse(0.6, 0.48, 0.035, 0.022)}+${inEllipse(0.5, 0.68, 0.075, 0.014)})`;
      const body = inEllipse(0.5, 1.05, 0.46, 0.27);
      const ch = (s, k, b) => `if(${eyes},40,if(${skin},${s}-30*X/W,if(${hairE},${hair},if(${body},${k},${b}-40*Y/H))))`;
      await ff('-f', 'lavfi', '-i', 'color=c=black:s=160x160,format=gbrp', '-vf',
        `geq=r='${ch(r, shirt, bg)}':g='${ch(r - 34, 90, bg + 6)}':b='${ch(r - 58, 200 - shirt, bg + 10)}',noise=alls=9:allf=t`,
        '-frames:v', '1', '-q:v', '4', f);
    }
    faces.push(await readFile(f));
  }
  const segment = path.join(dir, 'segment.mp4');
  if (!existsSync(segment)) {
    console.log('mock: rendering a 60 s sample segment');
    await ff(...inputs(dir, false), '-filter_complex', graph('REC %{pts\\:hms}'), '-map', '[o]', '-t', '60',
      '-c:v', 'libx264', '-preset', 'veryfast', '-crf', '30', '-g', '30', '-movflags', '+faststart', segment);
  }
  // Recordings are cut from the sample at 0 and at 25 s, where the figure is mid-walk,
  // so consecutive files show movement across the join.
  const clips = new Map();
  for (const [from, max] of [[0, 25], [25, 35]]) for (let n = 5; n <= max; n += 5) {
    const f = path.join(dir, `clip${from}-${n}.mp4`);
    if (!existsSync(f)) await ff('-ss', String(from), '-i', segment, '-t', String(n), '-c', 'copy', '-movflags', '+faststart', f);
    clips.set(`${from}-${n}`, { file: f, bytes: (await stat(f)).size });
  }
  const shots = [];
  for (const at of [3, 5, 7, 9, 23, 25, 27, 29]) {
    const f = path.join(dir, `shot${at}.jpg`);
    if (!existsSync(f)) await ff('-ss', String(at), '-i', segment, '-frames:v', '1', '-q:v', '4', f);
    shots.push(await readFile(f));
  }
  const thumbs = [];
  for (const at of [15, 3, 5, 7, 9, 23, 25, 27, 29]) {
    const f = path.join(dir, `thumb${at}.jpg`);
    if (!existsSync(f)) await ff('-ss', String(at), '-i', segment, '-frames:v', '1', '-vf', 'scale=320:-2', '-q:v', '6', f);
    thumbs.push(await readFile(f));
  }
  return { faces, shots, thumbs, clips };
}

const box = (b, o) => ({ size: b.readUInt32BE(o), type: b.toString('latin1', o + 4, o + 8) });
function child(b, start, end, type) {
  for (let o = start; o + 8 <= end;) {
    const { size, type: t } = box(b, o);
    if (t === type) return [o + 8, o + size];
    if (size < 8) break;
    o += size;
  }
  return null;
}
/** Whether a moof starts on a sync sample. */
function isKey(moof) {
  const traf = child(moof, 8, moof.length, 'traf');
  if (!traf) return false;
  const trun = child(moof, traf[0], traf[1], 'trun'), tfhd = child(moof, traf[0], traf[1], 'tfhd');
  const tf = moof.readUInt32BE(trun[0]) & 0xffffff;
  let o = trun[0] + 8 + (tf & 1 ? 4 : 0), flags;
  if (tf & 4) flags = moof.readUInt32BE(o);
  else if (tf & 0x400) flags = moof.readUInt32BE(o + (tf & 0x100 ? 4 : 0) + (tf & 0x200 ? 4 : 0));
  else {
    const f = moof.readUInt32BE(tfhd[0]) & 0xffffff;
    o = tfhd[0] + 8 + (f & 1 ? 8 : 0) + (f & 2 ? 4 : 0) + (f & 8 ? 4 : 0) + (f & 0x10 ? 4 : 0);
    flags = f & 0x20 ? moof.readUInt32BE(o) : 0;
  }
  return !(flags & 0x10000);
}

/** Emits `init` ({codec, data}) and `chunk` ({key, data}); `startedAt` is media time zero. */
export class LiveEncoder extends EventEmitter {
  init = null;
  startedAt = 0;
  constructor(dir) { super(); this.setMaxListeners(0); this.dir = dir; this.start(); }
  start() {
    this.init = null;
    let buf = Buffer.alloc(0), ftyp = null, moof = null;
    this.proc = spawn('ffmpeg', ['-v', 'error', ...inputs(this.dir, true), '-filter_complex',
      graph('LIVE %{localtime\\:%H\\\\\\:%M\\\\\\:%S}'), '-map', '[o]', '-c:v', 'libx264', '-preset', 'ultrafast', '-tune', 'zerolatency',
      '-profile:v', 'baseline', '-b:v', '3M', '-g', '30', '-f', 'mp4', '-frag_duration', '100000',
      '-movflags', '+empty_moov+default_base_moof+frag_keyframe', '-flush_packets', '1', 'pipe:1'], { stdio: ['ignore', 'pipe', 'inherit'] });
    this.proc.stdout.on('data', (d) => {
      buf = Buffer.concat([buf, d]);
      while (buf.length >= 8) {
        const { size, type } = box(buf, 0);
        if (buf.length < size) break;
        const b = buf.subarray(0, size);
        buf = buf.subarray(size);
        if (type === 'ftyp') ftyp = b;
        else if (type === 'moov') {
          const c = b.indexOf('avcC');
          this.init = { codec: `avc1.${b.toString('hex', c + 5, c + 8)}`, data: Buffer.concat([ftyp, b]) };
          this.emit('init');
        } else if (type === 'moof') moof = b;
        else if (type === 'mdat' && moof) {
          if (!this.startedAt) this.startedAt = Date.now() - 100;
          this.emit('chunk', { key: isKey(moof), data: Buffer.concat([moof, b]) });
          moof = null;
        }
      }
    });
    this.proc.on('exit', () => { this.startedAt = 0; if (!this.stopped) { this.emit('restart'); setTimeout(() => this.start(), 800); } });
  }
  restart() { this.proc.kill('SIGKILL'); }
  stop() { this.stopped = true; this.proc.kill('SIGKILL'); }
}
