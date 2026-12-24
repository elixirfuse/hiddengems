//! System sound on macOS (AUD-1): a Core Audio process tap on everything that plays, except
//! this process, read through a private aggregate device. Needs macOS 14.2.
//!
//! `cpal` has a tap too, but uses it only for outputs without inputs: with a USB headset it
//! would record the headset's microphone instead. The aggregate device below therefore
//! contains the tap and no real device.
//!
//! macOS asks the user the first time a tap starts ("System Audio Recording Only"). There is
//! no public way to read the answer, and a refusal delivers silence without an error.

use std::ffi::{CStr, c_void};
use std::ptr::{NonNull, null};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};

use objc2::runtime::AnyObject;
use objc2::{AnyThread, available};
use objc2_core_audio::*;
use objc2_core_audio_types::{AudioBufferList, AudioStreamBasicDescription, AudioTimeStamp};
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSUUID};

use super::device::QUEUE_CAPACITY;
use super::lasting::Opened;
use super::reader::{Broken, Chunk, Reader};
use super::resample::RateConverter;
use super::{Channel, TARGET_SAMPLE_RATE};
use crate::error::{CaptureError, Result};

const NAME: &str = "system sound";

pub(super) fn open() -> Result<Opened> {
    if !available!(macos = 14.2) {
        return Err(CaptureError::LoopbackUnavailable {
            platform: "macos",
            reason: "it needs macOS 14.2 or later".into(),
        }
        .into());
    }
    let output = default_output().ok_or(CaptureError::NoOutputDevice)?;
    let tap = Tap::new()?;
    let format = tap.format()?;
    let rate = format.mSampleRate as u32;
    let converter = RateConverter::new(rate)?;
    let (tx, rx) = sync_channel(QUEUE_CAPACITY);
    let dropped = Arc::new(AtomicUsize::new(0));
    let stream = Stream::start(
        Aggregate::new(tap)?,
        Queue {
            tx,
            dropped: Arc::clone(&dropped),
        },
    )?;
    tracing::info!(
        target: "audio",
        channel = Channel::Remote.label(),
        device_rate = rate,
        channels = format.mChannelsPerFrame,
        "capture opened, resampling to {TARGET_SAMPLE_RATE} Hz"
    );

    let tap = stream.aggregate.tap.0;
    Ok(Opened {
        reader: Reader::new(converter, rx, Broken::default(), NAME.into())
            .with_counters(dropped, Arc::default()),
        _stream: Box::new(stream),
        // The tap hears every output, but runs at the rate of the one it began with.
        stale: Some(Box::new(move || {
            default_output().is_some_and(|now| now != output)
                || tap_format(tap).is_ok_and(|now| now.mSampleRate as u32 != rate)
        })),
    })
}

fn check(what: &str, status: i32) -> Result<()> {
    if status == 0 {
        return Ok(());
    }
    Err(CaptureError::Device {
        device: NAME.into(),
        message: format!("{what} failed ({status})"),
    }
    .into())
}

/// Reads a property that is a plain value.
///
/// # Safety
/// `T` must be the type Core Audio documents for `selector`, valid when zeroed.
unsafe fn property<T>(
    object: AudioObjectID,
    selector: AudioObjectPropertySelector,
    qualifier: Option<&i32>,
) -> Result<T> {
    let address = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut size = size_of::<T>() as u32;
    // Safety: per the contract above, and `size` keeps Core Audio within `value`.
    unsafe {
        let mut value: T = std::mem::zeroed();
        let status = AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            qualifier.map_or(0, |_| size_of::<i32>() as u32),
            qualifier.map_or(null(), |qualifier| std::ptr::from_ref(qualifier).cast()),
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        );
        check("reading a property", status)?;
        Ok(value)
    }
}

fn default_output() -> Option<AudioObjectID> {
    let system = kAudioObjectSystemObject as AudioObjectID;
    // Safety: this property is an AudioObjectID.
    let id = unsafe { property(system, kAudioHardwarePropertyDefaultOutputDevice, None) };
    id.ok().filter(|id| *id != kAudioObjectUnknown)
}

fn tap_format(tap: AudioObjectID) -> Result<AudioStreamBasicDescription> {
    // Safety: this property is an AudioStreamBasicDescription.
    unsafe { property(tap, kAudioTapPropertyFormat, None) }
}

/// The tap itself. Private, so that no other program sees it.
struct Tap(AudioObjectID, String);

impl Tap {
    fn new() -> Result<Self> {
        let pid = std::process::id() as i32;
        let system = kAudioObjectSystemObject as AudioObjectID;
        // Safety: the property takes a pid and is an AudioObjectID.
        let own = unsafe {
            property::<AudioObjectID>(
                system,
                kAudioHardwarePropertyTranslatePIDToProcessObject,
                Some(&pid),
            )
        };
        // A process that never used audio has none, and nothing to leave out.
        let own: Vec<_> = own
            .ok()
            .filter(|id| *id != kAudioObjectUnknown)
            .into_iter()
            .collect();
        let own: Vec<_> = own.into_iter().map(NSNumber::new_u32).collect();
        let mut id = kAudioObjectUnknown;
        // Safety: plain setters on an object made here, and a valid out pointer.
        unsafe {
            let description = CATapDescription::initMonoGlobalTapButExcludeProcesses(
                CATapDescription::alloc(),
                &NSArray::from_retained_slice(&own),
            );
            description.setName(&NSString::from_str("hiddengems"));
            description.setPrivate(true);
            // What is recorded is still heard.
            description.setMuteBehavior(CATapMuteBehavior::Unmuted);
            let status = AudioHardwareCreateProcessTap(Some(&description), &mut id);
            check("opening system sound", status)?;
            Ok(Self(id, description.UUID().UUIDString().to_string()))
        }
    }

    fn format(&self) -> Result<AudioStreamBasicDescription> {
        let format = tap_format(self.0)?;
        if format.mBitsPerChannel != 32 || format.mSampleRate < 1.0 {
            return check("reading the format of system sound", -1).map(|()| format);
        }
        Ok(format)
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        // Safety: created in `new`, destroyed once.
        unsafe { AudioHardwareDestroyProcessTap(self.0) };
    }
}

/// The device a tap has to be read through. Private too.
struct Aggregate {
    id: AudioObjectID,
    /// Dropped after the device that contains it.
    tap: Tap,
}

impl Aggregate {
    fn new(tap: Tap) -> Result<Self> {
        let key = |key: &CStr| NSString::from_str(&key.to_string_lossy());
        let text = NSString::from_str;
        let yes = NSNumber::new_bool(true);
        let sub_tap = NSDictionary::<NSString, AnyObject>::from_slices::<NSString>(
            &[
                &*key(kAudioSubTapUIDKey),
                &*key(kAudioSubTapDriftCompensationKey),
            ],
            &[text(&tap.1).as_ref(), yes.as_ref()],
        );
        let taps = NSArray::from_retained_slice(&[sub_tap]);
        let description = NSDictionary::<NSString, AnyObject>::from_slices::<NSString>(
            &[
                &*key(kAudioAggregateDeviceNameKey),
                &*key(kAudioAggregateDeviceUIDKey),
                &*key(kAudioAggregateDeviceIsPrivateKey),
                &*key(kAudioAggregateDeviceTapListKey),
            ],
            &[
                text("hiddengems").as_ref(),
                NSUUID::new().UUIDString().as_ref(),
                yes.as_ref(),
                taps.as_ref(),
            ],
        );
        let mut id = kAudioObjectUnknown;
        // Safety: NSDictionary and CFDictionary are the same type to the system (toll-free
        // bridged), and the keys and values are those Core Audio documents.
        let status = unsafe {
            let description = &*std::ptr::from_ref(&*description).cast::<CFDictionary>();
            AudioHardwareCreateAggregateDevice(description, NonNull::from(&mut id))
        };
        check("opening the recording device", status)?;
        Ok(Self { id, tap })
    }
}

impl Drop for Aggregate {
    fn drop(&mut self) {
        // Safety: created in `new`, destroyed once.
        unsafe { AudioHardwareDestroyAggregateDevice(self.id) };
    }
}

/// Where the audio thread puts what it hears.
struct Queue {
    tx: SyncSender<Chunk>,
    dropped: Arc<AtomicUsize>,
}

struct Stream {
    callback: AudioDeviceIOProcID,
    aggregate: Aggregate,
    /// Used by the audio thread while the device runs.
    _queue: Box<Queue>,
}

impl Stream {
    fn start(aggregate: Aggregate, queue: Queue) -> Result<Self> {
        let queue = Box::new(queue);
        let mut callback = None;
        // Safety: the box does not move and outlives the callback, see `drop`.
        let status = unsafe {
            AudioDeviceCreateIOProcID(
                aggregate.id,
                Some(hear),
                std::ptr::from_ref(&*queue).cast_mut().cast(),
                NonNull::from(&mut callback),
            )
        };
        check("preparing to record", status)?;
        let stream = Self {
            callback,
            aggregate,
            _queue: queue,
        };
        // Safety: the callback was made for this device.
        let status = unsafe { AudioDeviceStart(stream.aggregate.id, stream.callback) };
        check("starting to record", status)?;
        Ok(stream)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // Safety: made for this device. Stopping from another thread than the audio one
        // waits for a running callback, so the queue is not in use when it goes.
        unsafe {
            AudioDeviceStop(self.aggregate.id, self.callback);
            AudioDeviceDestroyIOProcID(self.aggregate.id, self.callback);
        }
    }
}

/// Runs on the audio thread.
unsafe extern "C-unwind" fn hear(
    _device: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    _output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    queue: *mut c_void,
) -> i32 {
    // Safety: `queue` is the box in `Stream`, only shared, and `input` is valid during the call.
    let (queue, buffers) = unsafe { (&*queue.cast::<Queue>(), input.as_ref()) };
    // The tap is mono: one buffer.
    let buffer = &buffers.mBuffers[0];
    if buffers.mNumberBuffers == 0 || buffer.mData.is_null() {
        return 0;
    }
    let count = buffer.mDataByteSize as usize / size_of::<f32>();
    // Safety: Core Audio describes this memory as `mDataByteSize` bytes of 32-bit floats.
    let samples = unsafe { std::slice::from_raw_parts(buffer.mData.cast::<f32>(), count) };
    let channels = buffer.mNumberChannels.max(1) as usize;
    let mono = samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().sum::<f32>() / channels as f32)
        .collect();
    if queue.tx.try_send(Chunk::now(mono)).is_err() {
        queue.dropped.fetch_add(1, Ordering::Relaxed);
    }
    0
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    /// Plays a system sound and hears it, but not through the microphone. Run with
    /// `cargo test -p hiddengems-audio --features capture -- --ignored system_sound --nocapture`.
    /// Fails with "only silence" when the terminal may not record system audio.
    #[test]
    #[ignore = "plays a sound, and needs the System Audio Recording permission"]
    fn system_sound_is_recorded() {
        let since = Instant::now();
        let mut source = crate::capture::open_loopback(since).unwrap();
        std::thread::sleep(Duration::from_millis(700));
        let mut player = std::process::Command::new("afplay")
            .arg("/System/Library/Sounds/Submarine.aiff")
            .spawn()
            .unwrap();
        let (mut loudest, mut total, mut first_ms) = (0.0f32, 0, None);
        while since.elapsed() < Duration::from_secs(4) {
            let frame = source.next_frame().unwrap().unwrap();
            total += frame.samples.len();
            let peak = frame.samples.iter().fold(0.0f32, |a, b| a.max(b.abs()));
            if peak > 0.001 {
                first_ms.get_or_insert(frame.start_ms);
            }
            loudest = loudest.max(peak);
        }
        player.wait().unwrap();
        println!("{total} samples, peak {loudest}, first sound at {first_ms:?} ms");
        assert!((60_000..=66_000).contains(&total), "{total} samples in 4 s");
        assert!(loudest > 0.001, "only silence");
    }
}
