//! On-device English recognition. Only the explicit setup action can download files.
//! Each utterance owns its channels, so cancelled sessions cannot publish into the next one.
use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tinyasr::{Event, Files, Models, Session, Word};

const SOURCE: &str = "https://raw.githubusercontent.com/dkaraush/tinyasr/1aeee83863b9fd795a8b994965d379735dfdab67/models";
const ASR: (&str, &str) = (
    "en.tzf.gz",
    "90099a89382206519d84202a902d818cac6779187932e2b1f4571c48ba314574",
);
const VAD: (&str, &str) = (
    "silero_vad.onnx.gz",
    "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13",
);
const MAX_BYTES: u64 = 40 << 20;
const SETUP: &str = "Download TinyASR in Settings > Voice and try again.";
type Result<T> = std::result::Result<T, String>;

fn unpack(bytes: &[u8], expected: &str) -> Result<Vec<u8>> {
    let actual: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
    if actual != expected {
        return Err("TinyASR file verification failed.".into());
    }
    let mut output = Vec::new();
    GzDecoder::new(bytes)
        .read_to_end(&mut output)
        .map_err(|e| e.to_string())?;
    Ok(output)
}

fn read_model(dir: &Path, (name, hash): (&str, &str), download: bool) -> Result<Vec<u8>> {
    if let Ok(file) = std::fs::File::open(dir.join(name)) {
        let mut bytes = Vec::new();
        if file.take(MAX_BYTES).read_to_end(&mut bytes).is_ok()
            && let Ok(data) = unpack(&bytes, hash)
        {
            return Ok(data);
        }
    }
    if !download {
        return Err(SETUP.into());
    }
    let config = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_global(Some(Duration::from_secs(180)))
        .build();
    let bytes = ureq::Agent::new_with_config(config)
        .get(format!("{SOURCE}/{name}"))
        .call()
        .and_then(|r| {
            r.into_body()
                .into_with_config()
                .limit(MAX_BYTES)
                .read_to_vec()
        })
        .map_err(|e| format!("TinyASR download failed ({e})"))?;
    let data = unpack(&bytes, hash)?;
    crate::session::write_private(dir, name, &bytes)
        .map_err(|e| format!("Could not save TinyASR ({e})"))?;
    Ok(data)
}

fn load(dir: &Path, download: bool) -> Result<Models> {
    let mut models = Models::load(Files {
        asr: &read_model(dir, ASR, download)?,
        vad: &read_model(dir, VAD, download)?,
    })?;
    models.set_threads(2);
    Ok(models)
}

fn models(download: bool) -> Result<Arc<Models>> {
    static CACHE: Mutex<Option<Arc<Models>>> = Mutex::new(None);
    let mut cache = CACHE.lock().map_err(|_| "TinyASR model unavailable.")?;
    if let Some(m) = &*cache {
        return Ok(Arc::clone(m));
    }
    let dir = crate::session::state_dir()
        .ok_or("Missing settings folder")?
        .join("tinyasr");
    let m = Arc::new(load(&dir, download)?);
    *cache = Some(m.clone());
    Ok(m)
}

pub(crate) type Setup = Arc<OnceLock<Result<()>>>;

pub(crate) fn install(ctx: egui::Context) -> Setup {
    let result = Setup::default();
    let worker = result.clone();
    if let Err(err) = std::thread::Builder::new()
        .name("tinyasr-setup".into())
        .spawn(move || {
            let _ = worker.set(models(true).map(|_| ()));
            ctx.request_repaint();
        })
    {
        let _ = result.set(Err(err.to_string()));
    }
    result
}

pub(super) enum Update {
    Partial(String),
    Final(String),
}

pub(super) struct Stream {
    tx: Sender<Option<Vec<u8>>>,
    rx: Receiver<Result<Update>>,
    cancel: Sender<()>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.cancel.try_send(());
    }
}

impl Stream {
    pub fn start() -> Result<Self> {
        // Eight seconds of 80 ms chunks. Never block the UI or drop audio silently.
        let (tx, audio) = bounded(100);
        let (out, rx) = bounded(2);
        let (cancel, cancelled) = bounded(1);
        std::thread::Builder::new()
            .name("tinyasr".into())
            .spawn(move || {
                let result = models(false).and_then(|m| recognize(&m, audio, cancelled, &out));
                let _ = out.send(result.map(Update::Final));
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { tx, rx, cancel })
    }

    pub fn send(&self, chunk: Option<Vec<u8>>) -> Result<()> {
        self.tx.try_send(chunk).map_err(|err| {
            if err.is_full() {
                "TinyASR cannot keep up with the microphone.".into()
            } else {
                self.rx
                    .try_iter()
                    .find_map(Result::err)
                    .unwrap_or_else(|| "TinyASR stopped.".into())
            }
        })
    }

    pub fn poll(&self) -> Option<Result<Update>> {
        match self.rx.try_recv() {
            Ok(update) => Some(update),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("TinyASR stopped.".into())),
        }
    }
}

fn append(text: &mut String, words: Vec<Word>) {
    for word in words {
        if !text.is_empty() && !word.join {
            text.push(' ');
        }
        text.push_str(&word.text);
    }
}

fn recognize(
    m: &Models,
    audio: Receiver<Option<Vec<u8>>>,
    cancelled: Receiver<()>,
    out: &Sender<Result<Update>>,
) -> Result<String> {
    let mut session = Session::new(m, "en-US", Default::default())?;
    let mut committed = String::new();
    let mut pcm = Vec::new();
    while let Ok(chunk) = audio.recv() {
        if cancelled.try_recv().is_ok() {
            break;
        }
        let done = chunk.is_none();
        let events = if let Some(data) = chunk {
            pcm.clear();
            pcm.extend(
                data.chunks_exact(2)
                    .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0),
            );
            session.push(&pcm)
        } else {
            session.finish()
        };
        for event in events {
            let mut preview = None;
            match event {
                Event::Commit(words) => append(&mut committed, words),
                Event::Replace(words) => {
                    committed.clear();
                    append(&mut committed, words);
                }
                Event::Partial { open, tail } => {
                    let mut text = committed.clone();
                    append(&mut text, open);
                    append(&mut text, tail);
                    preview = Some(text);
                }
                Event::Eou { .. } => continue,
            }
            if !done {
                let _ = out.try_send(Ok(Update::Partial(
                    preview.unwrap_or_else(|| committed.clone()),
                )));
            }
        }
        if done {
            return Ok(committed);
        }
    }
    Err("TinyASR cancelled.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unverified_model_before_decompression() {
        assert!(
            unpack(b"invalid", ASR.1)
                .unwrap_err()
                .contains("verification")
        );
    }

    #[test]
    fn preserves_word_boundaries_and_joined_punctuation() {
        let mut text = "Hello".to_owned();
        let word = |s: &str, join| Word {
            text: s.into(),
            join,
            start: 0.,
            end: 0.,
        };
        append(
            &mut text,
            vec![word(",", true), word("world", false), word("!", true)],
        );
        assert_eq!(text, "Hello, world!");
    }

    #[test]
    #[ignore = "Set TINYASR_MODELS and TINYASR_HELLO_PCM to verified models and 16 kHz mono signed little-endian 'Hello world' audio"]
    fn recognizes_english_offline() {
        let dir = std::env::var("TINYASR_MODELS").unwrap();
        let models = load(Path::new(&dir), false).unwrap();
        let pcm = std::fs::read(std::env::var("TINYASR_HELLO_PCM").unwrap()).unwrap();
        let (tx, audio) = crossbeam_channel::unbounded();
        for chunk in pcm.chunks(2560) {
            tx.send(Some(chunk.to_vec())).unwrap();
        }
        tx.send(None).unwrap();
        let (_cancel, cancelled) = bounded(1);
        let (updates, partials) = bounded(2);
        let text = recognize(&models, audio, cancelled, &updates).unwrap();
        assert!(
            partials
                .try_iter()
                .any(|p| matches!(p, Ok(Update::Partial(_))))
        );
        let lower = text.to_lowercase();
        assert!(lower.contains("hello") && lower.contains("world"), "{text}");
    }
}
