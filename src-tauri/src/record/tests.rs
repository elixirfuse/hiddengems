use super::meter::loudness;
use super::*;

#[test]
fn the_clock_agrees_with_the_transcript_after_a_pause() {
    let mut clock = MeetingClock::started();
    clock.pause();
    let shown = clock.elapsed();
    std::thread::sleep(Duration::from_millis(30));
    clock.pause();
    assert_eq!(clock.elapsed(), shown, "stands still, even if paused twice");
    clock.resume();
    assert!(clock.elapsed() >= Duration::from_millis(30), "caught up");
}

#[test]
fn loudness_spans_silence_to_speech() {
    assert_eq!(loudness(&[]), 0.0);
    assert_eq!(loudness(&[0.0; 512]), 0.0);
    assert_eq!(loudness(&[1.0; 512]), 1.0);
    let quiet = loudness(&[0.01; 512]);
    let speech = loudness(&[0.1; 512]);
    assert!(0.0 < quiet && quiet < speech && speech < 1.0);
}

#[test]
fn paused_time_does_not_count() {
    let mut clock = MeetingClock::started();
    clock.pause();
    let at_pause = clock.elapsed();
    std::thread::sleep(Duration::from_millis(5));
    assert_eq!(clock.elapsed(), at_pause);
    clock.resume();
    std::thread::sleep(Duration::from_millis(5));
    assert!(clock.elapsed() >= at_pause + Duration::from_millis(5));
}

#[test]
fn the_page_learns_what_became_of_system_sound() {
    use hiddengems_audio::capture::Channel;
    use hiddengems_audio::capture::synthetic::{Span, SyntheticCapture};

    let (early, late) = (Duration::from_secs(2), Duration::from_secs(9));
    let play = |span: Span| {
        let meter = Arc::new(Meter::default());
        let source = Metered {
            source: Box::new(
                SyntheticCapture::new(1)
                    .with_channel(Channel::Remote)
                    .with_script(vec![span]),
            ),
            meter: Arc::clone(&meter),
        };
        (source, meter)
    };
    assert_eq!(SystemSound::of(None, early), SystemSound::Off);

    let (mut source, meter) = play(Span::noise(40, 0.0));
    source.next_frame();
    assert_eq!(SystemSound::of(Some(&meter), early), SystemSound::On);
    assert_eq!(SystemSound::of(Some(&meter), late), SystemSound::Quiet);

    let (mut source, meter) = play(Span::tone(40, 440.0));
    source.next_frame();
    assert_eq!(SystemSound::of(Some(&meter), late), SystemSound::On);
    while source.next_frame().is_some() {}
    assert_eq!(SystemSound::of(Some(&meter), late), SystemSound::Off);
}

#[test]
fn a_notice_says_what_is_wrong_and_what_becomes_of_the_audio() {
    use hiddengems::meetings::Trouble;
    use hiddengems_audio::error::AsrError;

    let failing = |error: AsrError, audio_kept| {
        unwritten::notice(Trouble::Failing {
            error: Arc::new(error.into()),
            audio_kept,
        })
    };
    let gone = failing(
        AsrError::Unreachable {
            server: "localhost:8000".into(),
            message: "connection refused".into(),
        },
        true,
    );
    assert_eq!(gone.kind, "unreachable");
    assert!(gone.message.starts_with("localhost:8000 did not answer."));
    assert!(gone.message.contains("stays on this computer"));
    let refused = AsrError::Request {
        status: 401,
        body: "wrong key".into(),
    };
    let lost = failing(refused, false).message;
    assert!(
        lost.contains("wrong key. ") && lost.contains("is lost"),
        "{lost}"
    );
    assert_eq!(unwritten::notice(Trouble::Late).kind, "late");
}

/// A meeting whose last words are still being transcribed after Stop: the session ends when
/// the returned sender is used.
fn meeting(app: &App, event_id: &str) -> tokio::sync::oneshot::Sender<()> {
    let (end, ended) = tokio::sync::oneshot::channel::<()>();
    let id = event_id.to_owned();
    *app.active() = crate::state::MeetingSlot::Active(ActiveMeeting {
        event_id: event_id.to_owned(),
        name: "Standup".to_owned(),
        control: Arc::new(Control::new()),
        progress: Arc::default(),
        microphone: Arc::default(),
        system: None,
        clock: MeetingClock::started(),
        completed: Arc::default(),
        session: tauri::async_runtime::spawn(async move {
            let _ = ended.await;
            Ok(SessionSummary {
                event_id: id,
                started_at: 0,
                ended_at: 0,
                segments_persisted: 0,
                transcript: String::new(),
                audio_ms: 0,
                channels_ended: 1,
                segments_waiting: 0,
                errors: Vec::new(),
            })
        }),
    });
    end
}

fn app(dir: &std::path::Path) -> Arc<App> {
    Arc::new(App::with_config(Ok(Config {
        data_dir: dir.to_owned(),
        ..Config::default()
    })))
}

const SOON: Duration = Duration::from_secs(20);

/// Stop frees the microphone at once, while the last sentence takes seconds. Quitting in
/// that time used to find no meeting and cut the sentence off.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_meeting_holds_up_quitting_until_it_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    assert!(!app.has_unsaved_meeting());
    let end = meeting(&app, "m-1");
    assert!(app.has_unsaved_meeting());

    let stopping = tokio::spawn({
        let app = Arc::clone(&app);
        async move { finish(&app).await }
    });
    while app.recording_event().is_some() {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(app.has_unsaved_meeting(), "stopped is not saved");
    assert!(app.is_unsaved("m-1") && !app.is_unsaved("m-0"));

    let quitting = tokio::spawn({
        let app = Arc::clone(&app);
        async move { crate::quit::finish_meetings(&app).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!quitting.is_finished(), "quitting waits");

    end.send(()).unwrap();
    tokio::time::timeout(SOON, quitting).await.unwrap().unwrap();
    assert!(!app.has_unsaved_meeting());
    let finished = stopping.await.unwrap().unwrap().unwrap();
    assert_eq!(finished.event_id, "m-1");
}

#[tokio::test(flavor = "multi_thread")]
async fn quitting_ends_a_running_meeting_even_if_its_session_crashed() {
    let dir = tempfile::tempdir().unwrap();
    let app = app(dir.path());
    let _end = meeting(&app, "m-1");
    if let Some(active) = app.active().as_mut() {
        active.session.abort();
    }
    let quitting = crate::quit::finish_meetings(&app);
    tokio::time::timeout(SOON, quitting).await.unwrap();
    assert!(!app.has_unsaved_meeting());
}

/// The transcript of a recording that broke off is stored, so Stop must not lose sight of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_recording_that_broke_off_is_reported_and_searchable() {
    use hiddengems_core::store::{EventRow, SegmentRow};

    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        data_dir: dir.path().to_owned(),
        ..Config::default()
    };
    let options = hiddengems::EngineOptions {
        fake_search_model: true,
        ..Default::default()
    };
    let app = Arc::new(App::new(Ok(config), options));
    let store = app.store().unwrap();
    store
        .upsert_event(&EventRow {
            event_id: "m-1".into(),
            name: "Standup".into(),
            started_at: 1_000,
            ended_at: None,
            attendees: Vec::new(),
        })
        .unwrap();
    store
        .insert_segment(&SegmentRow {
            id: None,
            event_id: "m-1".into(),
            channel: "Microphone".into(),
            start_ms: 0,
            end_ms: 900,
            text: "We ship on Friday.".into(),
            speaker: "Microphone".into(),
            confidence: None,
        })
        .unwrap();
    let _end = meeting(&app, "m-1");
    if let Some(active) = app.active().as_mut() {
        active.session.abort();
    }
    let finished = finish(&app).await.unwrap().unwrap();
    assert_eq!(finished.event_id, "m-1");
    assert!(finished.problem.is_some());
    let transcript = hiddengems::meetings::transcript_document(&store, "m-1").unwrap();
    assert!(transcript.is_some(), "what was said can be found");

    // Answers cite the name in the search index.
    rename(&app, "m-1".into(), " Planning ".into())
        .await
        .unwrap();
    let cited = store.document_name(&transcript.unwrap()).unwrap();
    assert_eq!(cited.as_deref(), Some("Planning"));
}
