//! Voice notes and audio as words, through a local Whisper model.
//!
//! Nothing leaves the machine: whisper.cpp runs in-process on a ggml model
//! the owner put in a folder. One transcription runs at a time, on a blocking
//! thread, and gives up after [`TIMEOUT`]. Transcript text is never logged.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::Semaphore;

/// Whisper's sample rate.
pub const RATE: u32 = 16_000;
/// The longest audio transcribed, in seconds.
pub const LONGEST_SECONDS: usize = 15 * 60;
/// How long one transcription may take.
pub const TIMEOUT: Duration = Duration::from_secs(180);

/// Model families, best first, by the start of a whisper.cpp model's file name.
const FAMILIES: [&str; 3] = ["ggml-large-v3-turbo", "ggml-medium", "ggml-small"];

/// Where models are looked for, first folder first: BlazeFast's own data
/// folder, then the one whisper.cpp's tools use.
pub fn model_dirs(state: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![state.join("whisper")];
    if let Some(home) = directories::BaseDirs::new() {
        dirs.push(home.home_dir().join(".local/share/whisper"));
    }
    dirs
}

/// The model to use: in the first folder that has any, the best family.
pub fn find_model(dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().find_map(|dir| {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .ok()?
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().is_file())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name.ends_with(".bin"))
            .collect();
        names.sort();
        FAMILIES.iter().find_map(|family| {
            names
                .iter()
                .find(|name| name.starts_with(family))
                .map(|name| dir.join(name))
        })
    })
}

/// 48 kHz mono samples as Whisper's 16 kHz, each three averaged into one.
pub fn to_whisper_rate(samples: &[f32]) -> Vec<f32> {
    samples
        .chunks(3)
        .map(|chunk| chunk.iter().sum::<f32>() / chunk.len() as f32)
        .collect()
}

/// A file's sound as 16 kHz mono, at most [`LONGEST_SECONDS`] of it.
pub fn decode(path: &Path) -> Result<Vec<f32>, String> {
    let samples = crate::audio::decode_file(path)?;
    let mut samples = to_whisper_rate(&samples);
    samples.truncate(RATE as usize * LONGEST_SECONDS);
    Ok(samples)
}

/// `dir` with the owner's home folder written as `~`, so an agent is not
/// told the account's name.
fn without_home(dir: &Path) -> String {
    let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
    match home.and_then(|home| dir.strip_prefix(home).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => dir.display().to_string(),
    }
}

/// Tells a running model to stop when dropped, however the call that
/// started it ends.
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// What a model heard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heard {
    pub text: String,
    /// The detected language's code, such as `en`.
    pub language: Option<String>,
}

/// Runs a model. `abort` turns true once the time is up, and the engine
/// stops at its next chance: whisper.cpp looks between 30-second windows of
/// audio, so the slot stays taken until the window under way is done.
pub trait Engine: Send + Sync {
    fn run(&self, model: &Path, samples: &[f32], abort: &AtomicBool) -> Result<Heard, String>;
}

/// The outcome agents are given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Heard {
        heard: Heard,
        /// The model file's name.
        model: String,
    },
    /// Why there is no transcript, said to the agent.
    Unavailable(String),
}

/// One transcription at a time, on the model found in `dirs`.
pub struct Transcriber {
    dirs: Vec<PathBuf>,
    engine: Option<Arc<dyn Engine>>,
    slot: Arc<Semaphore>,
    timeout: Duration,
}

impl Transcriber {
    pub fn new(dirs: Vec<PathBuf>, engine: Option<Arc<dyn Engine>>, timeout: Duration) -> Self {
        Self {
            dirs,
            engine,
            slot: Arc::new(Semaphore::new(1)),
            timeout,
        }
    }

    /// whisper.cpp when this build has it, looking in `dirs`.
    pub fn local(dirs: Vec<PathBuf>) -> Self {
        Self::new(dirs, whisper::engine(), TIMEOUT)
    }

    pub fn set_dirs(&mut self, dirs: Vec<PathBuf>) {
        self.dirs = dirs;
    }

    /// The model a transcription would use now.
    pub fn model(&self) -> Option<PathBuf> {
        find_model(&self.dirs)
    }

    fn missing(&self) -> String {
        let places: Vec<String> = self.dirs.iter().map(|dir| without_home(dir)).collect();
        format!(
            "No speech model found. The owner can put a ggml Whisper model, such as ggml-large-v3-turbo-q5_0.bin, in {}.",
            places.join(" or ")
        )
    }

    /// The words in the audio at `path`, waiting for any transcription
    /// already under way. Gives up after the timeout, the wait included.
    pub async fn transcribe(&self, path: PathBuf) -> Outcome {
        let Some(engine) = self.engine.clone() else {
            return Outcome::Unavailable(
                "This build of BlazeFast has no speech recognition.".into(),
            );
        };
        let Some(model) = self.model() else {
            return Outcome::Unavailable(self.missing());
        };
        let deadline = tokio::time::Instant::now() + self.timeout;
        let permit =
            match tokio::time::timeout_at(deadline, self.slot.clone().acquire_owned()).await {
                Ok(Ok(permit)) => permit,
                _ => {
                    return Outcome::Unavailable(
                        "Another transcription is still running. Try again later.".into(),
                    );
                }
            };
        let abort = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&abort);
        let _stop_on_drop = StopOnDrop(abort);
        let name = model
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let work = tokio::task::spawn_blocking(move || {
            // The slot stays taken until the model has really stopped.
            let _permit = permit;
            let samples = decode(&path)?;
            if samples.is_empty() {
                return Ok(Heard {
                    text: String::new(),
                    language: None,
                });
            }
            engine.run(&model, &samples, &stop)
        });
        match tokio::time::timeout_at(deadline, work).await {
            Ok(Ok(Ok(heard))) => Outcome::Heard { heard, model: name },
            Ok(Ok(Err(error))) => {
                log::warn!("a transcription failed: {error}");
                Outcome::Unavailable("The audio could not be transcribed.".into())
            }
            Ok(Err(_)) => Outcome::Unavailable("The audio could not be transcribed.".into()),
            Err(_) => Outcome::Unavailable(
                "Transcribing took too long and was stopped. Try a shorter recording.".into(),
            ),
        }
    }
}

#[cfg(feature = "transcription")]
mod whisper {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

    use super::{Engine, Heard};

    /// whisper.cpp, keeping the last model loaded: loading one takes seconds.
    #[derive(Default)]
    struct Whisper {
        loaded: Mutex<Option<(PathBuf, WhisperContext)>>,
    }

    unsafe extern "C" fn stop(flag: *mut std::ffi::c_void) -> bool {
        // SAFETY: the pointer is the `AtomicBool` `run` borrows for `full`.
        unsafe { (*(flag as *const AtomicBool)).load(Ordering::SeqCst) }
    }

    pub(super) fn engine() -> Option<Arc<dyn Engine>> {
        // Without this, whisper.cpp prints what it does, and with
        // `print_realtime` what it hears, to the terminal.
        whisper_rs::install_logging_hooks();
        Some(Arc::new(Whisper::default()))
    }

    impl Engine for Whisper {
        fn run(&self, model: &Path, samples: &[f32], abort: &AtomicBool) -> Result<Heard, String> {
            let mut loaded = self.loaded.lock().unwrap_or_else(|p| p.into_inner());
            if loaded.as_ref().is_none_or(|(path, _)| path != model) {
                *loaded = None;
                let path = model.to_str().ok_or("the model's path is not UTF-8")?;
                let context =
                    WhisperContext::new_with_params(path, WhisperContextParameters::default())
                        .map_err(|error| format!("the model could not be loaded: {error}"))?;
                *loaded = Some((model.to_owned(), context));
            }
            let Some((_, context)) = loaded.as_ref() else {
                return Err("no model".into());
            };
            let mut state = context
                .create_state()
                .map_err(|error| format!("no whisper state: {error}"))?;
            let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            params.set_language(Some("auto"));
            params.set_translate(false);
            params.set_print_special(false);
            params.set_print_progress(false);
            params.set_print_realtime(false);
            params.set_print_timestamps(false);
            params.set_no_context(true);
            let threads = std::thread::available_parallelism()
                .map(|count| count.get().clamp(1, 8))
                .unwrap_or(4);
            params.set_n_threads(threads as i32);
            // whisper-rs 0.16's `set_abort_callback_safe` hands whisper.cpp a
            // pointer its trampoline reads as the wrong type, so every run
            // aborts in the encoder. This callback reads the flag itself.
            // SAFETY: `abort` outlives `full`, the only call that runs the
            // callback, and is only read through an atomic.
            unsafe {
                params.set_abort_callback(Some(stop));
                params.set_abort_callback_user_data(
                    abort as *const AtomicBool as *mut std::ffi::c_void,
                );
            }
            state
                .full(params, samples)
                .map_err(|error| format!("whisper failed: {error}"))?;
            if abort.load(Ordering::SeqCst) {
                return Err("stopped".into());
            }
            let mut text = String::new();
            for segment in state.as_iter() {
                if let Ok(words) = segment.to_str_lossy() {
                    text.push_str(&words);
                }
            }
            let language =
                whisper_rs::get_lang_str(state.full_lang_id_from_state()).map(str::to_owned);
            Ok(Heard {
                text: text.trim().to_owned(),
                language,
            })
        }
    }
}

#[cfg(not(feature = "transcription"))]
mod whisper {
    pub(super) fn engine() -> Option<std::sync::Arc<dyn super::Engine>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;

    impl Engine for Echo {
        fn run(&self, model: &Path, samples: &[f32], _: &AtomicBool) -> Result<Heard, String> {
            Ok(Heard {
                text: format!("{} samples", samples.len()),
                language: model.file_name().map(|_| "en".into()),
            })
        }
    }

    /// Runs until told to stop, as a model on a long recording would.
    struct Endless(Arc<AtomicBool>);

    impl Engine for Endless {
        fn run(&self, _: &Path, _: &[f32], abort: &AtomicBool) -> Result<Heard, String> {
            while !abort.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            self.0.store(true, Ordering::SeqCst);
            Err("stopped".into())
        }
    }

    fn touch(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(name), b"model").unwrap();
    }

    fn voice_note(dir: &Path, seconds: f32) -> PathBuf {
        let samples: Vec<f32> = (0..(crate::voice::RATE as f32 * seconds) as usize)
            .map(|i| (i as f32 * 0.05).sin() * 0.3)
            .collect();
        let path = dir.join("note.ogg");
        std::fs::write(&path, crate::voice::encode(&samples).unwrap()).unwrap();
        path
    }

    #[test]
    fn the_first_folder_with_a_model_wins_and_the_best_family_in_it() {
        let root = tempfile::tempdir().unwrap();
        let own = root.path().join("own");
        let shared = root.path().join("shared");
        let dirs = vec![own.clone(), shared.clone()];
        assert_eq!(find_model(&dirs), None);
        touch(&shared, "ggml-small-q5_1.bin");
        touch(&shared, "ggml-large-v3-turbo-q5_0.bin");
        touch(&shared, "ggml-medium-q5_0.bin");
        touch(&shared, "notes.txt");
        assert_eq!(
            find_model(&dirs),
            Some(shared.join("ggml-large-v3-turbo-q5_0.bin"))
        );
        touch(&own, "ggml-small-q5_1.bin");
        assert_eq!(find_model(&dirs), Some(own.join("ggml-small-q5_1.bin")));
        touch(&own, "ggml-medium-q5_0.bin");
        assert_eq!(find_model(&dirs), Some(own.join("ggml-medium-q5_0.bin")));
    }

    #[test]
    fn a_voice_note_decodes_to_sixteen_kilohertz_mono() {
        assert_eq!(to_whisper_rate(&[0.3, 0.3, 0.3, 0.6, 0.0]), vec![0.3, 0.3]);
        let dir = tempfile::tempdir().unwrap();
        let samples = decode(&voice_note(dir.path(), 2.0)).unwrap();
        let expected = 2 * RATE as usize;
        assert!(
            samples.len().abs_diff(expected) < RATE as usize / 10,
            "{} samples",
            samples.len()
        );
    }

    #[tokio::test]
    async fn without_a_model_the_agent_is_told_where_to_put_one() {
        let dir = tempfile::tempdir().unwrap();
        let transcriber = Transcriber::new(
            vec![dir.path().join("whisper")],
            Some(Arc::new(Echo)),
            TIMEOUT,
        );
        let Outcome::Unavailable(note) = transcriber.transcribe(dir.path().join("x.ogg")).await
        else {
            panic!("transcribed without a model");
        };
        assert!(note.starts_with("No speech model found"), "{note}");
        assert!(note.contains("whisper"), "{note}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_note_is_heard_by_the_model_found() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("whisper");
        touch(&models, "ggml-small-q5_1.bin");
        let transcriber = Transcriber::new(vec![models], Some(Arc::new(Echo)), TIMEOUT);
        let outcome = transcriber.transcribe(voice_note(dir.path(), 1.0)).await;
        let Outcome::Heard { heard, model } = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(model, "ggml-small-q5_1.bin");
        assert_eq!(heard.language.as_deref(), Some("en"));
        assert!(heard.text.ends_with("samples"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_transcription_that_runs_too_long_is_stopped_and_frees_its_slot() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("whisper");
        touch(&models, "ggml-small-q5_1.bin");
        let stopped = Arc::new(AtomicBool::new(false));
        let transcriber = Transcriber::new(
            vec![models],
            Some(Arc::new(Endless(Arc::clone(&stopped)))),
            Duration::from_millis(300),
        );
        let note = voice_note(dir.path(), 0.5);
        let Outcome::Unavailable(said) = transcriber.transcribe(note.clone()).await else {
            panic!("an endless run finished");
        };
        assert!(said.contains("too long"), "{said}");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !stopped.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(stopped.load(Ordering::SeqCst), "the model was not stopped");
        // The slot is free again: the next one gets its own full time.
        let Outcome::Unavailable(again) = transcriber.transcribe(note).await else {
            panic!("an endless run finished");
        };
        assert!(again.contains("too long"), "{again}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_call_that_is_dropped_still_stops_the_model() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("whisper");
        touch(&models, "ggml-small-q5_1.bin");
        let stopped = Arc::new(AtomicBool::new(false));
        let transcriber = Transcriber::new(
            vec![models],
            Some(Arc::new(Endless(Arc::clone(&stopped)))),
            Duration::from_secs(60),
        );
        let note = voice_note(dir.path(), 0.5);
        let dropped =
            tokio::time::timeout(Duration::from_millis(200), transcriber.transcribe(note)).await;
        assert!(dropped.is_err());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !stopped.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(stopped.load(Ordering::SeqCst), "the model kept running");
    }

    #[test]
    fn the_note_names_folders_under_home_without_it() {
        let Some(home) = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_owned()) else {
            return;
        };
        let dirs = vec![home.join(".blazefast-test-no-such-folder/whisper")];
        let note = Transcriber::new(dirs, None, TIMEOUT).missing();
        assert!(
            note.contains("~/.blazefast-test-no-such-folder/whisper"),
            "{note}"
        );
        assert!(!note.contains(&*home.to_string_lossy()), "{note}");
    }

    /// Runs the real model on a short synthetic note when one is installed.
    #[cfg(feature = "transcription")]
    #[test]
    #[ignore = "needs a ggml Whisper model in ~/.local/share/whisper"]
    fn a_real_model_runs_when_one_is_installed() {
        let dir = tempfile::tempdir().unwrap();
        let Some(model) = find_model(&model_dirs(dir.path())) else {
            return;
        };
        let samples = decode(&voice_note(dir.path(), 2.0)).unwrap();
        let engine = whisper::engine().unwrap();
        let heard = engine.run(&model, &samples, &AtomicBool::new(false));
        assert!(heard.is_ok(), "{heard:?}");
        // whisper.cpp looks at the flag between 30-second windows, so a
        // short note stops only after its one window.
        let stopped = engine.run(&model, &samples, &AtomicBool::new(true));
        assert!(stopped.is_err());
    }
}
