use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

use super::*;
use crate::capture::reader::{Broken, Chunk};
use crate::capture::resample::RateConverter;
use crate::error::CaptureError;

type Device = (Sender<Chunk>, Broken);

/// An opener that hands out devices running at `rates`, in order, and fails where there
/// is none, plus the other end of each device.
fn opener(
    rates: Vec<Option<u32>>,
) -> (
    impl FnMut() -> Result<Opened> + Send,
    Arc<Mutex<Vec<Device>>>,
) {
    let devices = Arc::new(Mutex::new(Vec::new()));
    let opened = devices.clone();
    let mut rates = rates.into_iter();
    let open = move || {
        let Some(rate) = rates.next().flatten() else {
            return Err(CaptureError::NoInputDevice.into());
        };
        let (tx, rx) = channel();
        let broken = Broken::default();
        opened.lock().unwrap().push((tx, broken.clone()));
        let converter = RateConverter::new(rate)?;
        Ok(Opened {
            reader: Reader::new(converter, rx, broken, "test mic".into()),
            _stream: Box::new(()),
            stale: None,
        })
    };
    (open, devices)
}

#[test]
fn a_new_device_continues_where_the_time_is() {
    let (open, devices) = opener(vec![Some(48_000), None, Some(16_000)]);
    let mut mic = Lasting::new(Channel::Microphone, open).unwrap();
    let begun = Instant::now();
    {
        let devices = devices.lock().unwrap();
        devices[0].0.send(Chunk::now(vec![0.5; 4_800])).unwrap();
        devices[0].1.set("unplugged".into()).unwrap();
    }
    let mut end_ms = 0;
    let mut next = |mic: &mut Lasting<_>| {
        let frame = mic.next_frame().unwrap().unwrap();
        assert!(frame.start_ms.abs_diff(end_ms) <= 1, "no hole, no overlap");
        end_ms = frame.start_ms + frame.duration_ms();
        frame
    };
    while devices.lock().unwrap().len() < 2 {
        next(&mut mic);
    }
    let back_ms = begun.elapsed().as_millis() as u64;
    assert!(back_ms >= 1000, "the second attempt waits");
    devices.lock().unwrap()[1]
        .0
        .send(Chunk::now(vec![0.25; 160]))
        .unwrap();
    let speech = loop {
        let frame = next(&mut mic);
        if frame.samples.contains(&0.25) {
            break frame;
        }
    };
    assert_eq!(speech.samples.len(), 160);
    assert!(
        speech.start_ms.abs_diff(back_ms) < 300,
        "{speech:?} at {back_ms} ms"
    );
}

#[test]
fn a_microphone_that_stays_away_is_reported_once() {
    let (open, devices) = opener(vec![Some(48_000)]);
    let mut mic = Lasting::new(Channel::Microphone, open).unwrap();
    mic.patience = Duration::from_millis(600);
    let unplugged = || devices.lock().unwrap()[0].1.set("unplugged".into());
    unplugged().unwrap();
    let error = loop {
        match mic.next_frame().expect("the error comes before the end") {
            Ok(frame) => assert!(frame.samples.iter().all(|sample| *sample == 0.0)),
            Err(error) => break error.to_string(),
        }
    };
    assert!(error.contains("unplugged"), "{error}");
    assert!(mic.next_frame().is_none());
}

/// Reads until `done`, and checks that the frames leave no hole and do not overlap.
fn read_until(
    source: &mut impl CaptureSource,
    mut done: impl FnMut(&AudioFrame) -> bool,
) -> AudioFrame {
    let mut end_ms = None;
    loop {
        let frame = source.next_frame().unwrap().unwrap();
        assert!(end_ms.is_none_or(|end| frame.start_ms.abs_diff(end) <= 1));
        end_ms = Some(frame.start_ms + frame.duration_ms());
        if done(&frame) {
            return frame;
        }
    }
}

#[test]
fn system_sound_keeps_its_place_after_a_quiet_time() {
    let (open, devices) = opener(vec![Some(16_000)]);
    let mut system = Lasting::new(Channel::Remote, open).unwrap();
    // Patience is for devices that are gone. This one only has nothing to play.
    system.patience = Duration::ZERO;
    let begun = system.started;
    let play = || {
        let chunk = Chunk::now(vec![0.25; 160]);
        devices.lock().unwrap()[0].0.send(chunk).unwrap();
        begun.elapsed().as_millis() as u64
    };
    for quiet in [600, 180] {
        std::thread::sleep(Duration::from_millis(quiet));
        let played_ms = play();
        let sound = read_until(&mut system, |frame| frame.samples.contains(&0.25));
        assert_eq!(sound.samples.len(), 160);
        assert!(
            sound.start_ms.abs_diff(played_ms) <= 110,
            "{sound:?} at {played_ms} ms"
        );
    }
}

#[test]
fn a_source_opened_later_starts_with_the_time_it_missed() {
    let (open, _devices) = opener(vec![Some(16_000)]);
    let since = Instant::now() - Duration::from_secs(25);
    let mut system = Lasting::new(Channel::Remote, open).unwrap().starting(since);
    let end = |frame: &AudioFrame| frame.start_ms + frame.duration_ms();
    let caught_up = read_until(&mut system, |frame| end(frame) >= 24_900);
    assert!(end(&caught_up) < 26_000, "{caught_up:?}");
}

#[test]
fn system_sound_moves_to_the_new_output_device() {
    let (mut open, devices) = opener(vec![Some(48_000), Some(16_000)]);
    let mut system = Lasting::new(Channel::Remote, move || {
        let mut device = open()?;
        device.stale = Some(Box::new(|| true));
        Ok(device)
    })
    .unwrap();
    read_until(&mut system, |_| devices.lock().unwrap().len() == 2);
    assert!(system.failure.is_none(), "a change is not a failure");
}

#[test]
fn a_late_reader_adds_no_silence_to_sound_that_waited() {
    let (open, devices) = opener(vec![Some(48_000)]);
    let mut system = Lasting::new(Channel::Remote, open).unwrap();
    // Small callbacks: the converter returns nothing for some of them.
    for _ in 0..60 {
        let chunk = Chunk::now(vec![0.25; 480]);
        devices.lock().unwrap()[0].0.send(chunk).unwrap();
        std::thread::sleep(Duration::from_millis(10));
    }
    let played_ms = system.started.elapsed().as_millis() as u64;
    std::thread::sleep(Duration::from_millis(400));
    let (mut sound, mut end_ms) = (0, 0);
    // The converter keeps the last few samples.
    while sound < 50 * 160 {
        let frame = system.next_frame().unwrap().unwrap();
        sound += frame.samples.iter().filter(|s| **s != 0.0).count();
        end_ms = frame.start_ms + frame.duration_ms();
    }
    assert!(end_ms <= played_ms, "{end_ms} ms from {played_ms} ms");
}

/// A laptop that slept, or a device that hung before it failed.
#[test]
fn a_device_lost_after_a_long_stall_is_opened_again() {
    let (open, devices) = opener(vec![Some(48_000), Some(16_000)]);
    let mut mic = Lasting::new(Channel::Microphone, open).unwrap();
    mic.patience = Duration::from_millis(300);
    std::thread::sleep(Duration::from_millis(400));
    devices.lock().unwrap()[0].1.set("gone".into()).unwrap();
    let frame = read_until(&mut mic, |_| devices.lock().unwrap().len() == 2);
    assert!(frame.samples.iter().all(|sample| *sample == 0.0));
}

#[test]
fn a_device_that_comes_back_without_sound_does_not_restart_the_wait() {
    let (open, devices) = opener(vec![Some(48_000), Some(16_000)]);
    let mut mic = Lasting::new(Channel::Microphone, open).unwrap();
    mic.patience = Duration::from_millis(600);
    let fail = |index: usize| {
        let devices = devices.lock().unwrap();
        devices[index].1.set("unplugged".into()).unwrap();
    };
    fail(0);
    read_until(&mut mic, |_| devices.lock().unwrap().len() == 2);
    let begun = Instant::now();
    std::thread::sleep(Duration::from_millis(400));
    fail(1);
    let error = loop {
        if let Err(error) = mic.next_frame().expect("the error comes before the end") {
            break error.to_string();
        }
    };
    assert!(error.contains("unplugged"), "{error}");
    assert!(begun.elapsed() < Duration::from_millis(950));
}

#[test]
fn the_time_it_takes_to_open_a_microphone_is_not_lost() {
    let (mut open, devices) = opener(vec![Some(16_000), Some(16_000)]);
    let mut first = true;
    let mut mic = Lasting::new(Channel::Microphone, move || {
        if !std::mem::take(&mut first) {
            std::thread::sleep(Duration::from_millis(900));
        }
        open()
    })
    .unwrap();
    devices.lock().unwrap()[0]
        .1
        .set("unplugged".into())
        .unwrap();
    read_until(&mut mic, |_| devices.lock().unwrap().len() == 2);
    let said_ms = mic.started.elapsed().as_millis() as u64;
    let chunk = Chunk::now(vec![0.25; 160]);
    devices.lock().unwrap()[1].0.send(chunk).unwrap();
    let speech = read_until(&mut mic, |frame| frame.samples.contains(&0.25));
    assert!(
        speech.start_ms.abs_diff(said_ms) <= 510,
        "{} ms, said at {said_ms} ms",
        speech.start_ms
    );
}

#[test]
fn a_microphone_that_is_a_little_late_gets_no_silence() {
    let (open, devices) = opener(vec![Some(16_000)]);
    let mut mic = Lasting::new(Channel::Microphone, open).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    let chunk = Chunk::now(vec![0.25; 160]);
    devices.lock().unwrap()[0].0.send(chunk).unwrap();
    let speech = mic.next_frame().unwrap().unwrap();
    assert_eq!((speech.start_ms, speech.samples.len()), (0, 160));
}

#[test]
fn the_rest_is_what_was_heard_and_not_read() {
    let (open, devices) = opener(vec![Some(48_000)]);
    let mut mic = Lasting::new(Channel::Microphone, open).unwrap();
    // 100 ms, which is not a whole number of converter blocks.
    let chunk = Chunk::now(vec![0.25; 4_800]);
    devices.lock().unwrap()[0].0.send(chunk).unwrap();
    let rest = mic.rest().unwrap().unwrap();
    assert_eq!((rest.start_ms, rest.samples.len()), (0, 1_600));
    assert!(mic.rest().is_none());
}
