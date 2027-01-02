// SPDX-License-Identifier: GPL-3.0-only
// Additional permission under GPLv3 section 7: see LICENSE-EXCEPTIONS
//! Behavior tests for chunked restore through the public interface.

use super::{
    blend_weights, chunk_offsets, chunk_sizes, ChunkedInference, InferenceError, Model,
    RestoreBackend, RestoreOutcome, RestoreProgress, RestoreSettings, SAMPLE_RATE,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

struct IdentityModel;

impl Model for IdentityModel {
    fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        Ok(samples.to_vec())
    }
}

struct CountingModel {
    calls: Arc<AtomicUsize>,
}

impl Model for CountingModel {
    fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(samples.to_vec())
    }
}

struct RecordingModel {
    lengths: Arc<Mutex<Vec<usize>>>,
}

impl Model for RecordingModel {
    fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        self.lengths.lock().unwrap().push(samples.len());
        Ok(samples.to_vec())
    }
}

struct AppendModel {
    extra: f32,
}

impl Model for AppendModel {
    fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        let mut output = samples.to_vec();
        output.push(self.extra);
        Ok(output)
    }
}

struct ShortModel;

impl Model for ShortModel {
    fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        Ok(samples[..samples.len() - 1].to_vec())
    }
}

struct FailModel {
    calls: Arc<AtomicUsize>,
    at: usize,
}

impl Model for FailModel {
    fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        let call = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        if call == self.at {
            Err(InferenceError::Model("boom".to_string()))
        } else {
            Ok(samples.to_vec())
        }
    }
}

struct SetOnCallModel {
    at: usize,
    offset: usize,
    value: f32,
    calls: usize,
}

impl Model for SetOnCallModel {
    fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        self.calls += 1;
        let mut output = samples.to_vec();
        if self.calls == self.at {
            output[self.offset] = self.value;
        }
        Ok(output)
    }
}

struct ShortCancellingModel {
    cancel: Arc<AtomicBool>,
}

impl Model for ShortCancellingModel {
    fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        self.cancel.store(true, Ordering::Relaxed);
        Ok(samples[..samples.len() - 1].to_vec())
    }
}

fn settings_samples(chunk: usize, overlap: usize, pad: usize) -> RestoreSettings {
    let rate = f64::from(SAMPLE_RATE);
    RestoreSettings {
        chunk_seconds: Some(chunk as f64 / rate),
        overlap_seconds: overlap as f64 / rate,
        chunk_pad_seconds: pad as f64 / rate,
    }
}

fn ramp(length: usize) -> Vec<f32> {
    (0..length)
        .map(|index| (index as f32 / length as f32) - 0.5)
        .collect()
}

fn assert_close(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len());
    for (index, (got, want)) in actual.iter().zip(expected).enumerate() {
        assert!(
            (got - want).abs() <= 1e-6,
            "index {index}: got {got}, want {want}"
        );
    }
}

fn expect_settings_phrase(result: Result<Option<super::ChunkSizes>, InferenceError>, phrase: &str) {
    match result {
        Err(InferenceError::Settings(message)) => {
            assert!(
                message.contains(phrase),
                "want phrase {phrase:?}, got {message:?}"
            );
        }
        other => panic!("want a settings error with phrase {phrase:?}, got {other:?}"),
    }
}

#[test]
fn chunk_sizes_none_skips_validation() {
    let cases = [
        (f64::NAN, -1.0),
        (f64::NEG_INFINITY, f64::NAN),
        (-1.0, f64::INFINITY),
    ];
    for (overlap, pad) in cases {
        assert_eq!(chunk_sizes(None, overlap, pad).unwrap(), None);
    }
}

#[test]
fn chunk_sizes_validation_order_and_key_phrases() {
    let cases: [(Option<f64>, f64, f64, &str); 7] = [
        (Some(-1.0), f64::NAN, -1.0, "positive finite"),
        (Some(f64::NAN), 0.0, 0.0, "positive finite"),
        (Some(1.0), f64::NAN, -1.0, "non-negative finite"),
        (Some(1.0), f64::INFINITY, 0.0, "non-negative finite"),
        (Some(1.0), 0.0, f64::INFINITY, "non-negative finite"),
        (Some(1.0), 0.0, -1.0, "non-negative finite"),
        (Some(1.0), 0.6, 0.0, "half the chunk"),
    ];
    for (chunk, overlap, pad, phrase) in cases {
        expect_settings_phrase(chunk_sizes(chunk, overlap, pad), phrase);
    }
}

#[test]
fn chunk_sizes_half_equality_passes() {
    let sizes = chunk_sizes(Some(1.0), 0.5, 0.0).unwrap().unwrap();
    assert_eq!((sizes.chunk, sizes.overlap, sizes.pad), (44100, 22050, 0));
}

#[test]
fn chunk_sizes_rounding_ties_and_sub_sample() {
    let rate = f64::from(SAMPLE_RATE);
    expect_settings_phrase(
        chunk_sizes(Some(0.5 / rate), 0.0, 0.0),
        "shorter than one sample",
    );
    let sizes = chunk_sizes(Some(2.5 / rate), 0.0, 0.0).unwrap().unwrap();
    assert_eq!(sizes.chunk, 2);
    let sizes = chunk_sizes(Some(10.0 / rate), 2.5 / rate, 1.5 / rate)
        .unwrap()
        .unwrap();
    assert_eq!((sizes.chunk, sizes.overlap, sizes.pad), (10, 2, 2));
    let sizes = chunk_sizes(Some(1.0), -0.0, 0.0).unwrap().unwrap();
    assert_eq!(sizes.overlap, 0);
}

#[test]
fn chunk_sizes_huge_chunk_saturates() {
    let sizes = chunk_sizes(Some(1.0e20), 0.0, 0.0).unwrap().unwrap();
    assert_eq!(sizes.chunk, usize::MAX);
}

#[test]
fn chunk_offsets_boundaries() {
    let cases: [(usize, usize, usize, &[usize]); 8] = [
        (0, 600, 100, &[0]),
        (0, 0, 0, &[0]),
        (100, 100, 0, &[0]),
        (101, 100, 25, &[0, 75]),
        (175, 100, 25, &[0, 75]),
        (176, 100, 25, &[0, 75, 150]),
        (50, 100, 100, &[0]),
        (50, 100, 200, &[0]),
    ];
    for (total, chunk, overlap, want) in cases {
        assert_eq!(
            chunk_offsets(total, chunk, overlap),
            want,
            "total {total}, chunk {chunk}, overlap {overlap}"
        );
    }
}

#[test]
fn blend_weights_empty_and_no_fades() {
    assert_eq!(blend_weights(0, 4, true, true), Vec::<f32>::new());
    assert_eq!(blend_weights(10, 0, true, true), vec![1.0f32; 10]);
    assert_eq!(blend_weights(10, 4, false, false), vec![1.0f32; 10]);
}

#[test]
fn blend_weights_both_fades_cases() {
    let third = 1.0 / 3.0;
    let cases: [(usize, usize, bool, bool, &[f32]); 6] = [
        (
            10,
            4,
            true,
            true,
            &[
                0.0,
                third,
                2.0 * third,
                1.0,
                1.0,
                1.0,
                1.0,
                2.0 * third,
                third,
                0.0,
            ],
        ),
        (
            6,
            4,
            true,
            true,
            &[0.0, third, 1.0, 2.0 * third, third, 0.0],
        ),
        (3, 2, true, true, &[0.0, 1.0, 0.0]),
        (2, 10, true, false, &[0.0, 1.0]),
        (2, 10, false, true, &[1.0, 0.0]),
        (2, 10, true, true, &[1.0, 0.0]),
    ];
    for (length, overlap, fade_in, fade_out, want) in cases {
        assert_eq!(
            blend_weights(length, overlap, fade_in, fade_out),
            want,
            "length {length}, overlap {overlap}, fade in {fade_in}, fade out {fade_out}"
        );
    }
}

#[test]
fn blend_weights_overlap_one_cases() {
    let fade_in = blend_weights(10, 1, true, false);
    assert_eq!(fade_in[0], 0.0);
    assert!(fade_in[1..].iter().all(|value| *value == 1.0));
    let fade_out = blend_weights(10, 1, false, true);
    assert_eq!(fade_out[9], 0.0);
    assert!(fade_out[..9].iter().all(|value| *value == 1.0));
    let both = blend_weights(10, 1, true, true);
    assert_eq!(both[0], 0.0);
    assert_eq!(both[9], 0.0);
    assert!(both[1..9].iter().all(|value| *value == 1.0));
    assert_eq!(blend_weights(1, 1, true, true), vec![0.0]);
}

#[test]
fn restore_empty_inputs_and_preset_cancel() {
    let calls = Arc::new(AtomicUsize::new(0));
    let backend = ChunkedInference::new(CountingModel {
        calls: Arc::clone(&calls),
    });
    let mut seen: Vec<RestoreProgress> = Vec::new();
    let outcome = backend
        .restore(
            &[],
            &RestoreSettings::default(),
            &mut |progress| seen.push(progress),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(outcome, RestoreOutcome::Complete(Vec::new()));
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert!(seen.is_empty());
    let outcome = backend
        .restore(
            &[],
            &RestoreSettings::default(),
            &mut |_| {},
            &AtomicBool::new(true),
        )
        .unwrap();
    assert_eq!(outcome, RestoreOutcome::Cancelled);
    assert_eq!(calls.load(Ordering::Relaxed), 0);

    let lengths = Arc::new(Mutex::new(Vec::new()));
    let backend = ChunkedInference::new(RecordingModel {
        lengths: Arc::clone(&lengths),
    });
    let mut seen: Vec<RestoreProgress> = Vec::new();
    let outcome = backend
        .restore(
            &[Vec::new()],
            &settings_samples(600, 100, 100),
            &mut |progress| seen.push(progress),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(outcome, RestoreOutcome::Complete(vec![Vec::new()]));
    assert_eq!(*lengths.lock().unwrap(), vec![0]);
    assert_eq!(
        seen,
        vec![RestoreProgress {
            chunk: 0,
            chunks: 1,
            channel: 0
        }]
    );

    let backend = ChunkedInference::new(IdentityModel);
    let outcome = backend
        .restore(
            &[vec![0.25f32]],
            &settings_samples(600, 100, 100),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(outcome, RestoreOutcome::Complete(vec![vec![0.25f32]]));

    for settings in [settings_samples(600, 100, 0), RestoreSettings::default()] {
        let calls = Arc::new(AtomicUsize::new(0));
        let backend = ChunkedInference::new(CountingModel {
            calls: Arc::clone(&calls),
        });
        let mut seen: Vec<RestoreProgress> = Vec::new();
        let outcome = backend
            .restore(
                &[ramp(1000)],
                &settings,
                &mut |progress| seen.push(progress),
                &AtomicBool::new(true),
            )
            .unwrap();
        assert_eq!(outcome, RestoreOutcome::Cancelled);
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert!(seen.is_empty(), "preset cancel must report no progress");
    }
}

fn complete_channels(outcome: RestoreOutcome) -> Vec<Vec<f32>> {
    match outcome {
        RestoreOutcome::Complete(channels) => channels,
        RestoreOutcome::Cancelled => panic!("the run must not cancel"),
    }
}

#[test]
fn restore_whole_file_progress_and_longer_output() {
    let backend = ChunkedInference::new(IdentityModel);
    let mut seen: Vec<RestoreProgress> = Vec::new();
    let outcome = backend
        .restore(
            &[ramp(1000)],
            &RestoreSettings::default(),
            &mut |progress| seen.push(progress),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(
        seen,
        vec![RestoreProgress {
            chunk: 0,
            chunks: 1,
            channel: 0
        }]
    );
    assert_eq!(complete_channels(outcome)[0].len(), 1000);

    let backend = ChunkedInference::new(AppendModel { extra: 999.0 });
    let outcome = backend
        .restore(
            &[ramp(1000)],
            &RestoreSettings::default(),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
    // A longer whole file output loses its extra sample with the mirror
    // parts. The result holds exactly the input length.
    let channels = complete_channels(outcome);
    assert_eq!(channels[0].len(), 1000);
    assert_close(&channels[0], &ramp(1000));

    // A channel that equals the chunk length now exceeds one chunk after
    // mirroring, so it takes the windowed path. Extra samples fall away.
    let backend = ChunkedInference::new(AppendModel { extra: 999.0 });
    let outcome = backend
        .restore(
            &[ramp(600)],
            &settings_samples(600, 100, 100),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_eq!(complete_channels(outcome)[0].len(), 600);

    // A non-finite extra sample past the mirrored end falls away too.
    let backend = ChunkedInference::new(AppendModel { extra: f32::NAN });
    let outcome = backend
        .restore(
            &[ramp(1000)],
            &RestoreSettings::default(),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
    assert_close(&complete_channels(outcome)[0], &ramp(1000));
}

#[test]
fn restore_chunked_longer_output_is_ignored() {
    let input = ramp(1000);
    for extra in [999.0f32, f32::NAN] {
        let backend = ChunkedInference::new(AppendModel { extra });
        let outcome = backend
            .restore(
                std::slice::from_ref(&input),
                &settings_samples(600, 100, 0),
                &mut |_| {},
                &AtomicBool::new(false),
            )
            .unwrap();
        let channels = complete_channels(outcome);
        assert_eq!(channels[0].len(), 1000);
        assert_close(&channels[0], &input);
    }
}

#[test]
fn restore_model_errors_stop_at_once() {
    let calls = Arc::new(AtomicUsize::new(0));
    let backend = ChunkedInference::new(FailModel {
        calls: Arc::clone(&calls),
        at: 1,
    });
    let mut seen: Vec<RestoreProgress> = Vec::new();
    let error = backend
        .restore(
            &[ramp(1000)],
            &settings_samples(600, 100, 0),
            &mut |progress| seen.push(progress),
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(error, InferenceError::Model("boom".to_string()));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    // The mirror adds 88200 samples, so the run plans windows over the
    // mirrored length.
    let windows = chunk_offsets(1000 + 88_200, 600, 100).len();
    assert_eq!(
        seen,
        vec![RestoreProgress {
            chunk: 0,
            chunks: windows,
            channel: 0
        }]
    );

    let calls = Arc::new(AtomicUsize::new(0));
    let backend = ChunkedInference::new(FailModel {
        calls: Arc::clone(&calls),
        at: 1,
    });
    let error = backend
        .restore(
            &[ramp(1000)],
            &RestoreSettings::default(),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(error, InferenceError::Model("boom".to_string()));
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}

#[test]
fn restore_short_output_fields() {
    let backend = ChunkedInference::new(ShortModel);
    let error = backend
        .restore(
            &[ramp(1000)],
            &settings_samples(600, 100, 0),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(
        error,
        InferenceError::ShortOutput {
            expected: 600,
            got: 599
        }
    );
    assert!(error.to_string().contains("shorter"), "got {error}");

    let backend = ChunkedInference::new(ShortModel);
    let error = backend
        .restore(
            &[ramp(1000)],
            &RestoreSettings::default(),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
    // The whole file path runs on the mirrored channel of 89200 samples.
    assert_eq!(
        error,
        InferenceError::ShortOutput {
            expected: 89_200,
            got: 89_199
        }
    );
    assert!(error.to_string().contains("shorter"), "got {error}");
}

#[test]
fn restore_cancel_wins_over_short_output() {
    for settings in [settings_samples(600, 100, 0), RestoreSettings::default()] {
        let cancel = Arc::new(AtomicBool::new(false));
        let backend = ChunkedInference::new(ShortCancellingModel {
            cancel: Arc::clone(&cancel),
        });
        let outcome = backend
            .restore(&[ramp(1000)], &settings, &mut |_| {}, &cancel)
            .unwrap();
        assert_eq!(outcome, RestoreOutcome::Cancelled);
    }
}

#[test]
fn restore_non_finite_exact_positions() {
    // Offsets name positions in the mirrored segment. The input starts
    // 44100 samples into the mirrored channel. Errors name input indices.
    let cases: [(
        SetOnCallModel,
        RestoreSettings,
        Vec<Vec<f32>>,
        InferenceError,
    ); 4] = [
        (
            SetOnCallModel {
                at: 1,
                offset: 44_105,
                value: f32::NAN,
                calls: 0,
            },
            RestoreSettings::default(),
            vec![ramp(1000)],
            InferenceError::NonFinite {
                channel: 0,
                index: 5,
            },
        ),
        (
            // Window 89 starts at mirrored sample 44500. Input sample 510
            // sits 110 samples into its segment. It runs as call 90.
            SetOnCallModel {
                at: 90,
                offset: 110,
                value: f32::NAN,
                calls: 0,
            },
            settings_samples(600, 100, 0),
            vec![ramp(1000)],
            InferenceError::NonFinite {
                channel: 0,
                index: 510,
            },
        ),
        (
            SetOnCallModel {
                at: 1,
                offset: 44_103,
                value: f32::INFINITY,
                calls: 0,
            },
            RestoreSettings::default(),
            vec![ramp(1000)],
            InferenceError::NonFinite {
                channel: 0,
                index: 3,
            },
        ),
        (
            SetOnCallModel {
                at: 2,
                offset: 44_100,
                value: f32::NAN,
                calls: 0,
            },
            RestoreSettings::default(),
            vec![ramp(1000), ramp(1000)],
            InferenceError::NonFinite {
                channel: 1,
                index: 0,
            },
        ),
    ];
    for (model, settings, channels, want) in cases {
        let backend = ChunkedInference::new(model);
        let error = backend
            .restore(&channels, &settings, &mut |_| {}, &AtomicBool::new(false))
            .unwrap_err();
        assert_eq!(error, want);
    }
}

#[test]
fn restore_overlap_zero_segments_and_output() {
    let lengths = Arc::new(Mutex::new(Vec::new()));
    let backend = ChunkedInference::new(RecordingModel {
        lengths: Arc::clone(&lengths),
    });
    let input = ramp(1000);
    let outcome = backend
        .restore(
            std::slice::from_ref(&input),
            &settings_samples(600, 0, 0),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
    // Windows run over the mirrored channel. Every segment holds 600
    // samples except the last one, which stops at the mirrored end.
    let windows = chunk_offsets(1000 + 88_200, 600, 0).len();
    let mut expected = vec![600; windows - 1];
    expected.push(400);
    assert_eq!(*lengths.lock().unwrap(), expected);
    assert_close(&complete_channels(outcome)[0], &input);
}

#[test]
fn restore_overlap_one_sample_is_uncovered_known_limit() {
    // Known limit: a one sample overlap gives both sides weight 0.0 there.
    let calls = Arc::new(AtomicUsize::new(0));
    let backend = ChunkedInference::new(CountingModel {
        calls: Arc::clone(&calls),
    });
    let mut seen: Vec<RestoreProgress> = Vec::new();
    let error = backend
        .restore(
            &[ramp(1000)],
            &settings_samples(600, 1, 0),
            &mut |progress| seen.push(progress),
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(error, InferenceError::UncoveredOutput);
    let windows = chunk_offsets(1000 + 88_200, 600, 1).len();
    assert_eq!(calls.load(Ordering::Relaxed), windows);
    let expected: Vec<RestoreProgress> = (0..windows)
        .map(|chunk| RestoreProgress {
            chunk,
            chunks: windows,
            channel: 0,
        })
        .collect();
    assert_eq!(seen, expected);
}

#[test]
fn restore_segment_lengths_at_new_point() {
    let lengths = Arc::new(Mutex::new(Vec::new()));
    let backend = ChunkedInference::new(RecordingModel {
        lengths: Arc::clone(&lengths),
    });
    let input = ramp(1000);
    let outcome = backend
        .restore(
            std::slice::from_ref(&input),
            &settings_samples(400, 100, 50),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
    // Every mirrored window segment holds the full padded length of 500.
    let windows = chunk_offsets(1000 + 88_200, 400, 100).len();
    assert_eq!(*lengths.lock().unwrap(), vec![500; windows]);
    assert_close(&complete_channels(outcome)[0], &input);
}

#[test]
fn restore_different_channel_lengths_progress() {
    let backend = ChunkedInference::new(IdentityModel);
    let mut seen: Vec<RestoreProgress> = Vec::new();
    let outcome = backend
        .restore(
            &[ramp(1000), ramp(800)],
            &settings_samples(600, 100, 0),
            &mut |progress| seen.push(progress),
            &AtomicBool::new(false),
        )
        .unwrap();
    let channels = complete_channels(outcome);
    assert_eq!(
        channels.iter().map(Vec::len).collect::<Vec<_>>(),
        vec![1000, 800]
    );
    // Each channel reports the windows of its own mirrored length.
    let mut expected = Vec::new();
    for (channel, length) in [(0usize, 1000usize), (1, 800)] {
        let windows = chunk_offsets(length + 88_200, 600, 100).len();
        expected.extend((0..windows).map(|chunk| RestoreProgress {
            chunk,
            chunks: windows,
            channel,
        }));
    }
    assert_eq!(seen, expected);
}

#[test]
fn restore_settings_failure_beats_preset_cancel() {
    let calls = Arc::new(AtomicUsize::new(0));
    let backend = ChunkedInference::new(CountingModel {
        calls: Arc::clone(&calls),
    });
    let settings = RestoreSettings {
        chunk_seconds: Some(0.0),
        overlap_seconds: 0.0,
        chunk_pad_seconds: 0.0,
    };
    let mut progress_count = 0usize;
    let error = backend
        .restore(
            &[ramp(1000)],
            &settings,
            &mut |_| progress_count += 1,
            &AtomicBool::new(true),
        )
        .unwrap_err();
    match &error {
        InferenceError::Settings(message) => {
            assert!(message.contains("positive finite"), "got {message:?}");
        }
        other => panic!("want a settings error, got {other:?}"),
    }
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(progress_count, 0);
}

#[test]
fn settings_error_does_not_fall_back_to_cpu() {
    let error = InferenceError::Settings("invalid".to_string());
    assert!(!error.falls_back_to_cpu());
}

#[test]
#[should_panic(expected = "step must be positive")]
fn chunk_offsets_zero_step_panics() {
    chunk_offsets(10_000, 1_000, 1_000);
}

struct PanicOnceModel {
    panicked: bool,
}

impl Model for PanicOnceModel {
    fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        if !self.panicked {
            self.panicked = true;
            panic!("the model panicked on purpose");
        }
        Ok(samples.to_vec())
    }
}

#[test]
fn restore_poisoned_lock_returns_model_error() {
    let backend = ChunkedInference::new(PanicOnceModel { panicked: false });
    let first = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = backend.restore(
            &[ramp(1000)],
            &RestoreSettings::default(),
            &mut |_| {},
            &AtomicBool::new(false),
        );
    }));
    assert!(first.is_err(), "the first restore must panic in the model");
    for cancel in [false, true] {
        let error = backend
            .restore(
                &[ramp(1000)],
                &RestoreSettings::default(),
                &mut |_| {},
                &AtomicBool::new(cancel),
            )
            .unwrap_err();
        assert_eq!(
            error,
            InferenceError::Model("the model lock was poisoned".to_string())
        );
    }
}

#[test]
fn restore_zero_channels_with_preset_cancel_is_cancelled() {
    let backend = ChunkedInference::new(IdentityModel);
    let outcome = backend
        .restore(
            &[],
            &RestoreSettings::default(),
            &mut |_| {},
            &AtomicBool::new(true),
        )
        .unwrap();
    assert_eq!(outcome, RestoreOutcome::Cancelled);
}

struct ErrCancellingModel {
    cancel: Arc<AtomicBool>,
}

impl Model for ErrCancellingModel {
    fn infer(&mut self, _samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        self.cancel.store(true, Ordering::Relaxed);
        Err(InferenceError::Model("boom".to_string()))
    }
}

struct ShortNaNModel;

impl Model for ShortNaNModel {
    fn infer(&mut self, samples: &[f32]) -> Result<Vec<f32>, InferenceError> {
        let mut output = samples[..samples.len() - 1].to_vec();
        if let Some(first) = output.first_mut() {
            *first = f32::NAN;
        }
        Ok(output)
    }
}

#[test]
fn restore_model_error_wins_over_cancel_in_same_call() {
    for settings in [settings_samples(600, 100, 0), RestoreSettings::default()] {
        let cancel = Arc::new(AtomicBool::new(false));
        let backend = ChunkedInference::new(ErrCancellingModel {
            cancel: Arc::clone(&cancel),
        });
        let error = backend
            .restore(&[ramp(1000)], &settings, &mut |_| {}, &cancel)
            .unwrap_err();
        assert_eq!(error, InferenceError::Model("boom".to_string()));
    }
}

#[test]
fn restore_short_output_wins_over_non_finite() {
    let backend = ChunkedInference::new(ShortNaNModel);
    let error = backend
        .restore(
            &[ramp(1000)],
            &settings_samples(600, 100, 0),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert_eq!(
        error,
        InferenceError::ShortOutput {
            expected: 600,
            got: 599
        }
    );
    let backend = ChunkedInference::new(ShortNaNModel);
    let error = backend
        .restore(
            &[ramp(1000)],
            &RestoreSettings::default(),
            &mut |_| {},
            &AtomicBool::new(false),
        )
        .unwrap_err();
    // The whole file path runs on the mirrored channel of 89200 samples.
    assert_eq!(
        error,
        InferenceError::ShortOutput {
            expected: 89_200,
            got: 89_199
        }
    );
}

#[test]
fn chunk_sizes_shorter_than_one_sample_wins_over_half() {
    let rate = f64::from(SAMPLE_RATE);
    expect_settings_phrase(
        chunk_sizes(Some(0.4 / rate), 10.0 / rate, 0.0),
        "shorter than one sample",
    );
}
