use std::collections::VecDeque;
use std::sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc, Mutex};
use wasapi::*;

pub type Queue = Arc<Mutex<VecDeque<u8>>>;

#[derive(Clone, PartialEq)]
pub enum Source { System, App(u32), Mic(String) }

pub fn microphones() -> Vec<String> {
    let _ = initialize_mta();
    let Ok(list) = DeviceCollection::new(&Direction::Capture) else { return vec![] };
    (0..list.get_nbr_devices().unwrap_or(0))
        .filter_map(|i| list.get_device_at_index(i).ok()?.get_friendlyname().ok())
        .collect()
}

fn run(src: &Source, q: &Queue, stop: &AtomicBool) -> Result<(), Box<dyn std::error::Error>> {
    let _ = initialize_mta();
    let mut client = match src {
        Source::System => get_default_device(&Direction::Render)?.get_iaudioclient()?,
        Source::App(pid) => AudioClient::new_application_loopback_client(*pid, true)?,
        Source::Mic(name) => DeviceCollection::new(&Direction::Capture)?.get_device_with_name(name)?.get_iaudioclient()?,
    };
    let fmt = WaveFormat::new(16, 16, &SampleType::Int, 48000, 2, None);
    client.initialize_client(&fmt, 0, &Direction::Capture, &ShareMode::Shared, true)?;
    let event = client.set_get_eventhandle()?;
    let capture = client.get_audiocaptureclient()?;
    client.start_stream()?;
    while !stop.load(Relaxed) {
        let _ = event.wait_for_event(100); // timeout = sedang hening
        let mut q = q.lock().unwrap();
        capture.read_from_device_to_deque(&mut q)?;
        let extra = q.len().saturating_sub(192_000); // maks 1 detik
        q.drain(..extra);
    }
    client.stop_stream()?;
    Ok(())
}

pub fn spawn(src: Source, stop: Arc<AtomicBool>, status: Arc<Mutex<String>>) -> Queue {
    let q: Queue = Default::default();
    let out = q.clone();
    std::thread::spawn(move || {
        if let Err(e) = run(&src, &q, &stop) { *status.lock().unwrap() = format!("Audio gagal: {e}"); }
    });
    out
}
