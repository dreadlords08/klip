use crate::audio::Queue;
use std::path::{Path, PathBuf};
use std::sync::{atomic::{AtomicBool, AtomicU32, Ordering::Relaxed}, Arc, Mutex};
use std::time::{Duration, Instant};
use windows::{core::HSTRING, Foundation::TimeSpan, Media::Editing::*, Storage::*};
pub use windows_capture::capture::CaptureControl;
use windows_capture::{capture::{Context, GraphicsCaptureApiHandler}, encoder::*, frame::Frame, graphics_capture_api::InternalCaptureControl, monitor::Monitor, settings::*};

type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
const SEGMENT: Duration = Duration::from_secs(10);
pub const MAX_SECONDS: u32 = 600;

#[derive(Default)]
pub struct Shared {
    pub status: Arc<Mutex<String>>,
    pub seconds: AtomicU32,
    pub clip: AtomicBool,
    pub record: AtomicBool,
    pub running: AtomicBool,
    pub busy: AtomicBool,
    pub frames: AtomicU32,
    pub queues: Mutex<Vec<Queue>>,
}

pub struct Recorder {
    shared: Arc<Shared>,
    encoder: Option<VideoEncoder>,
    size: (u32, u32),
    dir: PathBuf,
    done: Vec<PathBuf>,
    index: u64,
    started: Instant,
    clock: Instant,
    sent: u64,
    rec_from: Option<usize>,
}

impl Recorder {
    fn open(&mut self) -> Res<()> {
        self.index += 1;
        self.encoder = Some(VideoEncoder::new(
            VideoSettingsBuilder::new(self.size.0, self.size.1).sub_type(VideoSettingsSubType::H264).frame_rate(60).bitrate(20_000_000),
            AudioSettingsBuilder::default(),
            ContainerSettingsBuilder::default(),
            self.dir.join(format!("{}.mp4", self.index)),
        )?);
        self.started = Instant::now();
        Ok(())
    }

    fn close(&mut self) -> Res<()> {
        if let Some(e) = self.encoder.take() {
            e.finish()?;
            self.done.push(self.dir.join(format!("{}.mp4", self.index)));
        }
        // drop old segments unless fully recording
        let keep = (MAX_SECONDS as u64 / SEGMENT.as_secs()) as usize + 2;
        while self.rec_from.is_none() && self.done.len() > keep {
            let _ = std::fs::remove_file(self.done.remove(0));
        }
        Ok(())
    }

    // join files; seconds = None means all
    fn export(&self, files: Vec<PathBuf>, seconds: Option<u32>) {
        // link first so pruning cannot delete them
        let tmp = self.dir.join(format!("export{}", self.index));
        let _ = std::fs::create_dir_all(&tmp);
        let copies: Vec<PathBuf> = files.iter().filter_map(|f| {
            let to = tmp.join(f.file_name()?);
            std::fs::hard_link(f, &to).ok()?;
            Some(to)
        }).collect();
        let status = self.shared.status.clone();
        std::thread::spawn(move || {
            *status.lock().unwrap() = "Saving...".into();
            *status.lock().unwrap() = match stitch(&copies, seconds) {
                Ok(name) => format!("Saved to Videos\\Klip: {name}"),
                Err(e) => format!("Save failed: {e}"),
            };
            let _ = std::fs::remove_dir_all(tmp);
        });
    }

    fn mix_audio(&mut self, timestamp: i64) -> Res<()> {
        // 192000 bytes/s, held back 100 ms so the queue can fill
        let target = (self.clock.elapsed().saturating_sub(Duration::from_millis(100)).as_secs_f64() * 48000.0) as u64 * 4;
        let len = target.saturating_sub(self.sent) as usize;
        if len == 0 { return Ok(()) }
        let mut mix = vec![0i16; len / 2];
        for q in self.shared.queues.lock().unwrap().iter() {
            let mut q = q.lock().unwrap();
            let n = len.min(q.len()) & !3;
            let bytes: Vec<u8> = q.drain(..n).collect();
            for (m, b) in mix.iter_mut().zip(bytes.chunks_exact(2)) {
                *m = m.saturating_add(i16::from_le_bytes([b[0], b[1]]));
            }
        }
        let out: Vec<u8> = mix.iter().flat_map(|s| s.to_le_bytes()).collect();
        self.sent = target;
        if let Some(e) = self.encoder.as_mut() {
            e.send_audio_buffer(&out, timestamp - (len as i64 * 10_000_000 / 192_000))?;
        }
        Ok(())
    }
}

fn stitch(files: &[PathBuf], seconds: Option<u32>) -> Res<String> {
    let comp = MediaComposition::new()?;
    let clips = comp.Clips()?;
    let mut left = seconds.map_or(i64::MAX, |s| s as i64 * 10_000_000);
    for path in files.iter().rev() {
        if left <= 0 { break }
        let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path.as_path()))?.get()?;
        let clip = MediaClip::CreateFromFileAsync(&file)?.get()?;
        let length = clip.OriginalDuration()?.Duration;
        if length > left { clip.SetTrimTimeFromStart(TimeSpan { Duration: length - left })?; }
        left -= length;
        clips.InsertAt(0, &clip)?;
    }
    let dir = output_dir();
    std::fs::create_dir_all(&dir)?;
    let folder = StorageFolder::GetFolderFromPathAsync(&HSTRING::from(dir.as_path()))?.get()?;
    let out = folder.CreateFileAsync(&HSTRING::from("klip.mp4"), CreationCollisionOption::GenerateUniqueName)?.get()?;
    comp.RenderToFileWithTrimmingPreferenceAsync(&out, MediaTrimmingPreference::Precise)?.get()?;
    Ok(out.Name()?.to_string())
}

fn output_dir() -> PathBuf {
    Path::new(&std::env::var("USERPROFILE").unwrap_or_else(|_| ".".into())).join("Videos").join("Klip")
}

impl GraphicsCaptureApiHandler for Recorder {
    type Flags = (Arc<Shared>, (u32, u32));
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn new(ctx: Context<Self::Flags>) -> Res<Self> {
        let (shared, size) = ctx.flags;
        let dir = std::env::temp_dir().join("klip-buffer");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let now = Instant::now();
        let mut r = Self { shared, encoder: None, size, dir, done: vec![], index: 0, started: now, clock: now, sent: 0, rec_from: None };
        r.open()?;
        Ok(r)
    }

    fn on_frame_arrived(&mut self, frame: &mut Frame, _: InternalCaptureControl) -> Res<()> {
        let record = self.shared.record.load(Relaxed);
        let clip = self.shared.clip.swap(false, Relaxed);
        let rec_changed = record != self.rec_from.is_some();
        if clip || rec_changed || self.started.elapsed() >= SEGMENT {
            self.close()?;
            if clip { self.export(self.done.clone(), Some(self.shared.seconds.load(Relaxed))); }
            if rec_changed {
                if record { self.rec_from = Some(self.done.len()); }
                else if let Some(from) = self.rec_from.take() { self.export(self.done[from..].to_vec(), None); }
            }
            self.open()?;
        }
        let timestamp = frame.timespan().Duration;
        self.mix_audio(timestamp)?;
        self.shared.frames.fetch_add(1, Relaxed);
        if let Some(e) = self.encoder.as_mut() { e.send_frame(frame)?; }
        Ok(())
    }
}

pub fn start(shared: Arc<Shared>) -> Res<CaptureControl<Recorder, Box<dyn std::error::Error + Send + Sync>>> {
    if !Path::new(r"C:\Windows\System32\nvEncodeAPI64.dll").exists() {
        return Err("NVIDIA GPU/driver (NVENC) not found".into());
    }
    let monitor = Monitor::primary()?;
    let size = (monitor.width()?, monitor.height()?);
    let settings = Settings::new(monitor, CursorCaptureSettings::Default, DrawBorderSettings::Default, ColorFormat::Rgba8, (shared, size));
    Ok(Recorder::start_free_threaded(settings).map_err(|e| e.to_string())?)
}
