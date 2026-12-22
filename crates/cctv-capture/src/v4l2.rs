//! Minimal V4L2 MJPEG streaming. Hand-written because the needed subset is
//! small and the common crates panic on drop when the device has vanished.
use anyhow::{Context, Result, bail, ensure};
use std::{
    fs::{File, OpenOptions},
    io,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::Path,
    time::{Duration, Instant},
};

pub const CAPTURE: u32 = 1;
const MMAP: u32 = 1;
const FIELD_NONE: u32 = 1;
pub const MJPG: u32 = u32::from_le_bytes(*b"MJPG");
const CAP_VIDEO_CAPTURE: u32 = 0x1;
const CAP_STREAMING: u32 = 0x0400_0000;
const CAP_DEVICE_CAPS: u32 = 0x8000_0000;
const BUF_ERROR: u32 = 0x40;
const TS_MASK: u32 = 0xe000;
const TS_MONOTONIC: u32 = 0x2000;
const BUFFERS: u32 = 8;

#[repr(C)]
struct Capability {
    driver: [u8; 16],
    card: [u8; 32],
    bus: [u8; 32],
    version: u32,
    capabilities: u32,
    device_caps: u32,
    reserved: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PixFormat {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    rest: [u32; 8],
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
union FormatBody {
    pix: PixFormat,
    raw: [u8; 200],
}

#[repr(C)]
struct Format {
    kind: u32,
    body: FormatBody,
}

#[repr(C)]
struct StreamParm {
    kind: u32,
    capability: u32,
    mode: u32,
    numerator: u32,
    denominator: u32,
    rest: [u32; 46],
}

#[repr(C)]
struct RequestBuffers {
    count: u32,
    kind: u32,
    memory: u32,
    capabilities: u32,
    flags: u32,
}

#[repr(C)]
struct Buffer {
    index: u32,
    kind: u32,
    bytesused: u32,
    flags: u32,
    field: u32,
    timestamp: libc::timeval,
    timecode: [u32; 4],
    sequence: u32,
    memory: u32,
    offset: libc::c_ulong,
    length: u32,
    reserved2: u32,
    request_fd: u32,
}

const _: () = {
    assert!(size_of::<Capability>() == 104);
    assert!(size_of::<Format>() == 208);
    assert!(size_of::<StreamParm>() == 204);
    assert!(size_of::<RequestBuffers>() == 20);
    assert!(size_of::<Buffer>() == 88);
};

pub const fn code<T>(dir: u64, nr: u64) -> u64 {
    dir << 30 | (size_of::<T>() as u64) << 16 | (b'V' as u64) << 8 | nr
}
pub const R: u64 = 2;
pub const W: u64 = 1;
const QUERYCAP: u64 = code::<Capability>(R, 0);
const G_FMT: u64 = code::<Format>(R | W, 4);
const S_FMT: u64 = code::<Format>(R | W, 5);
const REQBUFS: u64 = code::<RequestBuffers>(R | W, 8);
const QUERYBUF: u64 = code::<Buffer>(R | W, 9);
const QBUF: u64 = code::<Buffer>(R | W, 15);
const DQBUF: u64 = code::<Buffer>(R | W, 17);
const STREAMON: u64 = code::<i32>(W, 18);
const STREAMOFF: u64 = code::<i32>(W, 19);
const S_PARM: u64 = code::<StreamParm>(R | W, 22);

pub fn zeroed<T>() -> T {
    // SAFETY: only used with the plain integer structs of the V4L2 API.
    unsafe { std::mem::zeroed() }
}

pub fn ioctl<T>(file: &File, request: u64, arg: &mut T) -> io::Result<()> {
    loop {
        // SAFETY: every request constant is derived from the size of the
        // struct it is called with, and `arg` is exclusively borrowed.
        if unsafe { libc::ioctl(file.as_raw_fd(), request as _, arg as *mut T) } == 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
}

struct Mapping {
    ptr: *mut libc::c_void,
    len: usize,
}
// SAFETY: plain shared memory, only read through `Camera`.
unsafe impl Send for Mapping {}
impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: created by mmap with this length, unmapped once.
        unsafe { libc::munmap(self.ptr, self.len) };
    }
}

pub struct FrameInfo {
    /// Driver frame counter; gaps are frames lost before reaching us.
    pub sequence: u32,
    /// CLOCK_MONOTONIC, or None if the driver uses another clock.
    pub monotonic_us: Option<i64>,
    /// The driver flagged the payload as damaged.
    pub damaged: bool,
}

pub struct Camera {
    file: File,
    maps: Vec<Mapping>,
    pub width: u32,
    pub height: u32,
    pub card: String,
}

pub fn open_node(path: &Path) -> Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .with_context(|| format!("opening camera {}", path.display()))
}

/// Name of a device that can stream video.
pub fn capture_name(file: &File) -> Result<String> {
    let mut cap: Capability = zeroed();
    ioctl(file, QUERYCAP, &mut cap).context("not a V4L2 device")?;
    let caps = if cap.capabilities & CAP_DEVICE_CAPS != 0 {
        cap.device_caps
    } else {
        cap.capabilities
    };
    ensure!(
        caps & CAP_VIDEO_CAPTURE != 0 && caps & CAP_STREAMING != 0,
        "device cannot stream video"
    );
    Ok(c_string(&cap.card))
}

/// Whether some process holds the stream. Setting the format a device already
/// has is refused only in that case.
pub fn is_streaming(file: &File) -> bool {
    let mut fmt: Format = zeroed();
    fmt.kind = CAPTURE;
    ioctl(file, G_FMT, &mut fmt).is_ok()
        && ioctl(file, S_FMT, &mut fmt).is_err_and(|e| e.kind() == io::ErrorKind::ResourceBusy)
}

pub fn c_string(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes.split(|&b| b == 0).next().unwrap_or(&[])).into_owned()
}

impl Camera {
    /// Fails if the camera would use any other size or rate than asked for.
    pub fn open(path: &Path, width: u32, height: u32, fps: u32) -> Result<Self> {
        let file = open_node(path)?;
        let card = capture_name(&file)?;

        let mut fmt: Format = zeroed();
        fmt.kind = CAPTURE;
        fmt.body.pix = PixFormat {
            width,
            height,
            pixelformat: MJPG,
            field: FIELD_NONE,
            rest: [0; 8],
        };
        ioctl(&file, S_FMT, &mut fmt).context("setting MJPEG format")?;
        // SAFETY: the driver filled the pix member for a capture format.
        let pix = unsafe { fmt.body.pix };
        ensure!(pix.pixelformat == MJPG, "camera does not offer MJPEG");
        ensure!(
            (pix.width, pix.height) == (width, height),
            "camera does not offer {width}x{height}; nearest is {}x{}",
            pix.width,
            pix.height
        );

        let mut parm: StreamParm = zeroed();
        parm.kind = CAPTURE;
        (parm.numerator, parm.denominator) = (1, fps);
        ioctl(&file, S_PARM, &mut parm).context("setting frame rate")?;
        let actual = parm.denominator as f64 / parm.numerator.max(1) as f64;
        ensure!(
            actual.round() == fps as f64,
            "camera does not offer {fps} fps at {width}x{height}; nearest is {actual:.1}"
        );

        let mut req: RequestBuffers = zeroed();
        (req.count, req.kind, req.memory) = (BUFFERS, CAPTURE, MMAP);
        ioctl(&file, REQBUFS, &mut req).context("requesting buffers")?;
        ensure!(req.count >= 2, "driver granted {} buffers", req.count);

        let mut cam = Self {
            file,
            maps: Vec::new(),
            width: pix.width,
            height: pix.height,
            card,
        };
        for index in 0..req.count {
            let mut buf = cam.buffer(index);
            ioctl(&cam.file, QUERYBUF, &mut buf).context("querying buffer")?;
            // SAFETY: offset and length come from the driver for this fd.
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    buf.length as usize,
                    libc::PROT_READ,
                    libc::MAP_SHARED,
                    cam.file.as_raw_fd(),
                    buf.offset as libc::off_t,
                )
            };
            if ptr == libc::MAP_FAILED {
                return Err(io::Error::last_os_error()).context("mapping buffer");
            }
            cam.maps.push(Mapping {
                ptr,
                len: buf.length as usize,
            });
            ioctl(&cam.file, QBUF, &mut buf).context("queueing buffer")?;
        }
        ioctl(&cam.file, STREAMON, &mut (CAPTURE as i32)).context("starting stream")?;
        Ok(cam)
    }

    fn buffer(&self, index: u32) -> Buffer {
        let mut buf: Buffer = zeroed();
        (buf.index, buf.kind, buf.memory) = (index, CAPTURE, MMAP);
        buf
    }

    /// Waits up to `timeout` for a frame and lends it to `f`. `None` on
    /// timeout; an error means the stream is dead and must be reopened.
    pub fn next<T>(
        &mut self,
        timeout: Duration,
        f: impl FnOnce(FrameInfo, &[u8]) -> T,
    ) -> Result<Option<T>> {
        let deadline = Instant::now() + timeout;
        let mut buf = self.buffer(0);
        loop {
            match ioctl(&self.file, DQBUF, &mut buf) {
                Ok(()) => break,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e).context("reading from camera"),
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            let mut p = libc::pollfd {
                fd: self.file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd.
            let n = unsafe { libc::poll(&mut p, 1, left.as_millis() as i32 + 1) };
            if n > 0 && p.revents & libc::POLLIN == 0 {
                bail!("camera disconnected or stream stopped");
            }
        }
        let map = self
            .maps
            .get(buf.index as usize)
            .context("driver returned an unknown buffer")?;
        let len = (buf.bytesused as usize).min(map.len);
        // SAFETY: the buffer is dequeued, so the driver does not write to it
        // until the QBUF below.
        let data = unsafe { std::slice::from_raw_parts(map.ptr as *const u8, len) };
        let info = FrameInfo {
            sequence: buf.sequence,
            monotonic_us: (buf.flags & TS_MASK == TS_MONOTONIC)
                .then(|| buf.timestamp.tv_sec * 1_000_000 + buf.timestamp.tv_usec),
            damaged: buf.flags & BUF_ERROR != 0,
        };
        let out = f(info, data);
        let mut again = self.buffer(buf.index);
        ioctl(&self.file, QBUF, &mut again).context("returning buffer to camera")?;
        Ok(Some(out))
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        // Fails harmlessly when the device is gone.
        let _ = ioctl(&self.file, STREAMOFF, &mut (CAPTURE as i32));
    }
}
