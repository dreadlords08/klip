use crate::audio::{self, Source};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed}, Arc, Mutex};
use std::time::{Duration, Instant};

pub const W: usize = 480;
pub const H: usize = 270;
pub const MAX_SECONDS: u32 = 600;
const NO_WINDOW: u32 = 0x0800_0000;

pub struct Shared {
    pub status: Arc<Mutex<String>>,
    pub seconds: AtomicU32,
    pub fps: AtomicU32,
    /// First segment of the running recording, or u64::MAX.
    pub rec_from: AtomicU64,
}

impl Shared {
    pub fn say(&self, s: impl Into<String>) { *self.status.lock().unwrap() = s.into(); }
}

fn temp(name: &str) -> PathBuf { std::env::temp_dir().join(name) }

fn ffmpeg() -> Command {
    let exe = std::env::current_exe().ok().map(|p| p.with_file_name("ffmpeg.exe"));
    let mut c = Command::new(exe.filter(|p| p.exists()).unwrap_or_else(|| "ffmpeg".into()));
    c.creation_flags(NO_WINDOW);
    c
}

/// Finished and in-progress segments, oldest first.
fn segments() -> Vec<(u64, PathBuf)> {
    let Ok(dir) = std::fs::read_dir(temp("klip-buffer")) else { return vec![] };
    let mut v: Vec<_> = dir.flatten()
        .filter_map(|e| Some((e.path().file_stem()?.to_str()?.parse().ok()?, e.path()))).collect();
    v.sort();
    v
}

pub struct Session {
    child: Child,
    stop: Arc<AtomicBool>,
    pub frame: Arc<Mutex<Option<Vec<u8>>>>,
    pub alive: Arc<AtomicBool>,
    pub recording_buffer: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `sources` = None runs the preview only.
pub fn start(window: Option<isize>, sources: Option<Vec<Source>>, shared: Arc<Shared>, ctx: eframe::egui::Context) -> Result<Session, String> {
    let target = window.map_or("monitor_idx=0".to_string(), |h| format!("hwnd={h}"));
    let fps = shared.fps.load(Relaxed);
    let capture = format!("gfxcapture={target}:max_framerate={fps}:width=1920:height=1080:resize_mode=scale_aspect");
    let preview = format!("fps=15,hwdownload,format=bgra,scale={W}:{H},format=rgba[pv]");
    let mut c = ffmpeg();
    c.args(["-hide_banner", "-loglevel", "error"]);
    if sources.is_some() {
        c.args(["-f", "s16le", "-ar", "48000", "-ac", "2", "-i", "pipe:0"]);
        let dir = temp("klip-buffer");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        c.arg("-filter_complex").arg(format!("{capture},fps={fps},setpts=PTS-STARTPTS,split[v][p];[p]{preview}"));
        c.args(["-map", "[v]", "-map", "0:a", "-c:v", "h264_nvenc", "-b:v", "20M", "-g", &fps.to_string(), "-forced-idr", "1",
            "-c:a", "aac", "-b:a", "192k", "-f", "segment", "-segment_time", "1", "-segment_format", "mpegts", "-reset_timestamps", "1"]);
        c.arg(dir.join("%08d.ts"));
    } else {
        c.arg("-filter_complex").arg(format!("{capture},{preview}"));
    }
    c.args(["-map", "[pv]", "-f", "rawvideo", "pipe:1"]);
    let log = std::fs::File::create(temp("klip-ffmpeg.log")).map_err(|e| e.to_string())?;
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(log).spawn()
        .map_err(|e| format!("Cannot run ffmpeg.exe (keep it next to klip.exe): {e}"))?;

    let stop = Arc::new(AtomicBool::new(false));
    let alive = Arc::new(AtomicBool::new(true));
    let frame = Arc::new(Mutex::new(None));
    let mut out = child.stdout.take().ok_or("no video pipe")?;
    let (f, a, st) = (frame.clone(), alive.clone(), stop.clone());
    let sh = shared.clone();
    std::thread::spawn(move || {
        let mut buf = vec![0; W * H * 4];
        while out.read_exact(&mut buf).is_ok() {
            *f.lock().unwrap() = Some(buf.clone());
            ctx.request_repaint();
        }
        a.store(false, Relaxed);
        if !st.load(Relaxed) {
            let log = std::fs::read_to_string(temp("klip-ffmpeg.log")).unwrap_or_default();
            sh.say(format!("Capture stopped. {}", log.lines().next().unwrap_or("The window may be closed.")));
        }
        ctx.request_repaint();
    });

    let recording_buffer = sources.is_some();
    if let Some(sources) = sources {
        let mut pipe = child.stdin.take().ok_or("no audio pipe")?;
        let queues: Vec<_> = sources.into_iter().map(|s| audio::spawn(s, stop.clone(), shared.status.clone())).collect();
        let st = stop.clone();
        std::thread::spawn(move || {
            let (clock, mut sent, mut pruned) = (Instant::now(), 0u64, Instant::now());
            while !st.load(Relaxed) {
                std::thread::sleep(Duration::from_millis(10));
                // 192000 bytes/s, held back 100 ms so the queues can fill
                let due = (clock.elapsed().saturating_sub(Duration::from_millis(100)).as_secs_f64() * 48000.0) as u64 * 4;
                let len = due.saturating_sub(sent) as usize;
                let mut mix = vec![0i16; len / 2];
                for q in &queues {
                    let mut q = q.lock().unwrap();
                    let n = len.min(q.len()) & !3;
                    let bytes: Vec<u8> = q.drain(..n).collect();
                    for (m, b) in mix.iter_mut().zip(bytes.chunks_exact(2)) {
                        *m = m.saturating_add(i16::from_le_bytes([b[0], b[1]]));
                    }
                }
                let bytes: Vec<u8> = mix.iter().flat_map(|s| s.to_le_bytes()).collect();
                if pipe.write_all(&bytes).is_err() { break }
                sent = due;
                if pruned.elapsed() > Duration::from_secs(1) {
                    pruned = Instant::now();
                    let all = segments();
                    let from = shared.rec_from.load(Relaxed);
                    for (n, p) in all.iter().take(all.len().saturating_sub(MAX_SECONDS as usize + 5)) {
                        if *n < from { let _ = std::fs::remove_file(p); }
                    }
                }
            }
        });
    }
    Ok(Session { child, stop, frame, alive, recording_buffer })
}

pub fn toggle_record(shared: &Arc<Shared>) {
    let from = shared.rec_from.load(Relaxed);
    if from == u64::MAX {
        shared.rec_from.store(segments().last().map_or(0, |s| s.0), Relaxed);
        shared.say("Recording");
    } else {
        // Link the files before releasing them to the pruner.
        export(segments().into_iter().filter(|s| s.0 >= from).map(|s| s.1).collect(), shared);
        shared.rec_from.store(u64::MAX, Relaxed);
    }
}

pub fn save_clip(shared: &Arc<Shared>) {
    let mut all = segments();
    all.pop(); // still being written
    let skip = all.len().saturating_sub(shared.seconds.load(Relaxed) as usize);
    export(all.into_iter().skip(skip).map(|s| s.1).collect(), shared);
}

fn export(files: Vec<PathBuf>, shared: &Arc<Shared>) {
    if files.is_empty() { return shared.say("Nothing to save yet") }
    let stamp = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_millis());
    let tmp = temp(&format!("klip-export-{stamp}"));
    let _ = std::fs::create_dir_all(&tmp);
    let mut list = String::new();
    for f in &files {
        let Some(name) = f.file_name() else { continue };
        if std::fs::hard_link(f, tmp.join(name)).is_ok() {
            list += &format!("file '{}'\n", name.to_string_lossy());
        }
    }
    let shared = shared.clone();
    std::thread::spawn(move || {
        shared.say("Saving…");
        let dir = PathBuf::from(std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into())).join("Videos").join("Klip");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(tmp.join("list.txt"), list);
        let ok = ffmpeg().args(["-loglevel", "error", "-f", "concat", "-safe", "0", "-i"]).arg(tmp.join("list.txt"))
            .args(["-c", "copy", "-movflags", "+faststart"]).arg(dir.join(format!("klip-{stamp}.mp4")))
            .status().is_ok_and(|s| s.success());
        shared.say(if ok { format!("Saved klip-{stamp}.mp4 to Videos\\Klip") } else { "Save failed".into() });
        let _ = std::fs::remove_dir_all(tmp);
    });
}
