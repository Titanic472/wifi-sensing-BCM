use std::sync::Arc;

use serde_json::json;
use wifi_sensing::detectors::presence::PresenceDetector;
use wifi_sensing::detectors::Detector;
use wifi_sensing::model::{EventData, Frame, State};

const SUBCARRIERS: usize = 8;
const WINDOW: usize = 10;
const STEP: usize = 2;
const FRAME_PERIOD_S: f64 = 0.1;

fn calibrated_detector() -> PresenceDetector {
    let mut detector = PresenceDetector::default();
    detector
        .load_calibration(&json!({
            "window": WINDOW,
            "step": STEP,
            "profile": vec![1.0; SUBCARRIERS],
            "std": vec![0.01; SUBCARRIERS],
            "motion_threshold": 0.05,
            "deviation_threshold": 2.0,
            "packets_per_s": 10.0,
            "n_frames": 100,
        }))
        .expect("well-formed test calibration");
    detector
}

fn profile(time: f64, amplitudes: Vec<f64>) -> Frame {
    Frame::new(
        time,
        Arc::from("presence-robustness-test"),
        (time * 1_000.0) as i64,
        vec![0; amplitudes.len() * 2],
        amplitudes,
    )
}

fn empty_frame(time: f64) -> Frame {
    profile(time, vec![1.0; SUBCARRIERS])
}

fn static_frame(time: f64) -> Frame {
    profile(time, vec![1.4, 0.6, 1.4, 0.6, 1.4, 0.6, 1.4, 0.6])
}

fn alternating_frame(time: f64, phase: usize) -> Frame {
    let high_first = phase % 2 == 0;
    let amplitudes = (0..SUBCARRIERS)
        .map(|index| {
            if (index % 2 == 0) == high_first { 1.4 } else { 0.6 }
        })
        .collect();
    profile(time, amplitudes)
}

fn feed(detector: &mut PresenceDetector, frames: impl IntoIterator<Item = Frame>) {
    for frame in frames {
        detector.process(&frame);
    }
}

fn assert_empty_throughout(detector: &mut PresenceDetector, frames: impl IntoIterator<Item = Frame>) {
    for frame in frames {
        let events = detector.process(&frame);
        assert!(
            !events.iter().any(|event| matches!(&event.data, EventData::StateChange { .. })),
            "unexpected state change at t={}",
            frame.time
        );
        assert_eq!(detector.snapshot().state, State::Empty, "at t={}", frame.time);
    }
}

fn regular_frames(
    count: usize,
    start_time: f64,
    make_frame: impl Fn(f64, usize) -> Frame,
) -> Vec<Frame> {
    (0..count)
        .map(|index| make_frame(start_time + index as f64 * FRAME_PERIOD_S, index))
        .collect()
}

#[test]
fn long_empty_sequence_stays_empty() {
    let mut detector = calibrated_detector();
    feed(
        &mut detector,
        regular_frames(250, 1_000.0, |time, _| empty_frame(time)),
    );

    assert_eq!(detector.snapshot().state, State::Empty);
}

#[test]
fn isolated_and_minority_shape_outliers_do_not_create_static_presence() {
    for outliers in [1, 3] {
        let mut detector = calibrated_detector();
        let start = 2_000.0;
        let outlier_start = start + 30.0 * FRAME_PERIOD_S;
        let empty_start = outlier_start + outliers as f64 * FRAME_PERIOD_S;
        let mut frames = regular_frames(30, start, |time, _| empty_frame(time));
        frames.extend(regular_frames(outliers, outlier_start, |time, _| static_frame(time)));
        frames.extend(regular_frames(80, empty_start, |time, _| empty_frame(time)));

        assert_empty_throughout(&mut detector, frames);
    }
}

#[test]
fn sustained_static_presence_is_detected_and_clears_after_return_to_empty() {
    let mut detector = calibrated_detector();
    feed(
        &mut detector,
        regular_frames(100, 3_000.0, |time, _| static_frame(time)),
    );
    assert_eq!(detector.snapshot().state, State::Static);

    feed(
        &mut detector,
        regular_frames(120, 3_010.0, |time, _| empty_frame(time)),
    );
    assert_eq!(detector.snapshot().state, State::Empty);
}

#[test]
fn sustained_motion_enters_presence_and_settles_to_static() {
    let mut detector = calibrated_detector();
    feed(
        &mut detector,
        regular_frames(100, 5_000.0, alternating_frame),
    );
    assert_eq!(detector.snapshot().state, State::Motion);

    feed(
        &mut detector,
        regular_frames(100, 5_010.0, |time, _| static_frame(time)),
    );
    assert_eq!(detector.snapshot().state, State::Static);
}

#[test]
fn long_gap_discards_partial_candidate_and_rewarms_before_confirmation() {
    let mut detector = calibrated_detector();

    // Two qualifying evaluations are deliberately insufficient on their own.
    feed(
        &mut detector,
        regular_frames(13, 7_000.0, |time, _| static_frame(time)),
    );
    assert_eq!(detector.snapshot().state, State::Empty);

    // This exceeds twice the calibrated window duration (2 * 10 / 10 seconds).
    feed(
        &mut detector,
        regular_frames(11, 7_005.0, |time, _| static_frame(time)),
    );
    assert_eq!(detector.snapshot().state, State::Empty);

    feed(
        &mut detector,
        regular_frames(50, 7_006.1, |time, _| static_frame(time)),
    );
    assert_eq!(detector.snapshot().state, State::Static);
}

#[test]
fn backward_timestamp_discards_partial_candidate_and_rewarms() {
    let mut detector = calibrated_detector();

    feed(
        &mut detector,
        regular_frames(13, 10_000.0, |time, _| static_frame(time)),
    );
    assert_eq!(detector.snapshot().state, State::Empty);

    // A backward timestamp starts a fresh sequence; the state remains confirmed Empty.
    feed(
        &mut detector,
        regular_frames(11, 9_000.0, |time, _| static_frame(time)),
    );
    assert_eq!(detector.snapshot().state, State::Empty);

    feed(
        &mut detector,
        regular_frames(50, 9_001.1, |time, _| static_frame(time)),
    );
    assert_eq!(detector.snapshot().state, State::Static);
}

#[test]
fn nonfinite_amplitudes_and_timestamps_are_ignored() {
    let mut detector = calibrated_detector();
    feed(
        &mut detector,
        regular_frames(10, 8_000.0, |time, _| empty_frame(time)),
    );

    detector.process(&profile(8_001.0, vec![-1.0; SUBCARRIERS]));
    detector.process(&profile(8_001.1, vec![-1.0; SUBCARRIERS]));
    detector.process(&profile(8_001.2, vec![f64::NAN; SUBCARRIERS]));
    detector.process(&profile(8_001.3, vec![f64::INFINITY; SUBCARRIERS]));
    let invalid_time = profile(f64::NAN, vec![1.4, 0.6, 1.4, 0.6, 1.4, 0.6, 1.4, 0.6]);
    detector.process(&invalid_time);

    let snapshot = detector.snapshot();
    assert_eq!(snapshot.state, State::Empty);
    assert!(snapshot.motion_score.is_finite());
    assert!(snapshot.deviation_score.is_finite());
    assert_eq!(snapshot.motion_score, 0.0);
    assert_eq!(snapshot.deviation_score, 0.0);
}

#[test]
fn repeated_timestamp_does_not_fill_window_or_confirm_presence() {
    let mut detector = calibrated_detector();
    let duplicate = static_frame(9_000.0);
    for _ in 0..(WINDOW * 5) {
        detector.process(&duplicate);
    }

    assert_eq!(detector.snapshot().state, State::Empty);

    feed(
        &mut detector,
        regular_frames(50, 9_001.0, |time, _| static_frame(time)),
    );
    assert_eq!(detector.snapshot().state, State::Static);
}
