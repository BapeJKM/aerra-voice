use crate::engines::{
    GIGAAM_FILES, GIGAAM_ID, PARAKEET_FILES, PARAKEET_ID, PARAKEET_REDUX_FILES,
    PARAKEET_PSY2_ID, PARAKEET_REDUX_ID, PARAKEET_ULTRA_ID, WHISPER_FILE,
};
use reqwest::{
    header::{ACCEPT_ENCODING, CONTENT_RANGE, RANGE},
    redirect, Client, StatusCode, Url,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fmt::Write as _,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::watch;

const DOWNLOAD_FAILED: &str = "download_failed";
const CHECKSUM_MISMATCH: &str = "checksum_mismatch";
const CANCELLED: &str = "cancelled";
const UNKNOWN_MODEL: &str = "unknown_model";
const MODEL_IN_USE: &str = "model_in_use";
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const WHISPER_REPO: &str = "ggerganov/whisper.cpp";
const WHISPER_REV: &str = "fb5ed9369c26eaf08392504d8446da431e0fffb9";
const PARAKEET_REPO: &str = "csukuangfj/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8";
const PARAKEET_REV: &str = "ed5d745623472f97cfc2e6c2916ee248798fc5a8";

type ModelResult<T> = Result<T, &'static str>;
type EventSink = Arc<dyn Fn(ModelEvent) + Send + Sync>;

#[derive(Debug, Serialize)]
pub struct ModelInfo {
    pub id: &'static str,
    pub size_bytes: u64,
    pub installed: bool,
    pub checking: bool,
    pub recommended: bool,
    pub downloading: bool,
}

#[derive(Debug)]
pub enum ModelEvent {
    Progress {
        id: String,
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    Done {
        id: String,
    },
    Failed {
        id: String,
        error_key: &'static str,
    },
}

struct Model {
    id: &'static str,
    repo: &'static str,
    rev: &'static str,
    files: &'static [ModelFile],
}

impl Model {
    fn size_bytes(&self) -> u64 {
        if self.id == "ribbon-1" {
            return RIBBON_ARCHIVE.size;
        }
        self.files.iter().map(|file| file.size).sum()
    }
}

struct ModelFile {
    source_name: &'static str,
    name: &'static str,
    size: u64,
    sha256: &'static str,
}

const fn whisper(id: &'static str, files: &'static [ModelFile; 1]) -> Model {
    Model {
        id,
        repo: WHISPER_REPO,
        rev: WHISPER_REV,
        files,
    }
}

const fn whisper_file(source_name: &'static str, size: u64, sha256: &'static str) -> ModelFile {
    ModelFile {
        source_name,
        name: WHISPER_FILE,
        size,
        sha256,
    }
}

const fn parakeet_file(name: &'static str, size: u64, sha256: &'static str) -> ModelFile {
    ModelFile {
        source_name: name,
        name,
        size,
        sha256,
    }
}

// Byte sizes and LFS SHA-256 values come from the Hugging Face /tree API at
// the pinned commits above. The small non-LFS tokens.txt was hashed directly.
const RIBBON_ARCHIVE: ModelFile = ModelFile {
    source_name: "onnx/sherpa-onnx-ribbon-1-int8.tar.bz2",
    name: "ribbon.tar.bz2",
    size: 508471871,
    sha256: "fddc7856f0d0bba14ce162963c0cb56001d0f1358c6fb56eb475161bf5e1c39c",
};
static MODELS: &[Model] = &[
    Model {
        id: "translategemma-4b",
        repo: "mradermacher/translategemma-4b-it-GGUF",
        rev: "d37868f759d2f817a43d28dd80cf9f982ffa62fd",
        files: &[ModelFile {
            name: "model.gguf",
            source_name: "translategemma-4b-it.Q4_K_M.gguf",
            size: 2489909760,
            sha256: "81200d03e843d2ec1ece6eeafe7d13cb6e5211e1fcd336ade55790b683a08330",
        }],
    },
    Model {
        id: "translategemma-12b",
        repo: "mradermacher/translategemma-12b-it-GGUF",
        rev: "41d7c8aa650b26791225ad9d0597e674e680da96",
        files: &[ModelFile {
            name: "model.gguf",
            source_name: "translategemma-12b-it.Q4_K_M.gguf",
            size: 7300794112,
            sha256: "b7aac4b4be7ab0c49b6556c29c4467e74313df7f1e95d9f9676bb2adf0afa528",
        }],
    },
    Model {
        id: "translategemma-27b",
        repo: "mradermacher/translategemma-27b-it-GGUF",
        rev: "22fb50537007ccd41c41a0f0f0482e0fdb3335ab",
        files: &[ModelFile {
            name: "model.gguf",
            source_name: "translategemma-27b-it.Q4_K_M.gguf",
            size: 16546704480,
            sha256: "7f1e67c4ecfec676b38c1ea2ef85c46fafe2f02d3c050fb9540e51787405d8a3",
        }],
    },
    Model {
        id: "ribbon-1",
        repo: "OpenWhispr/ribbon-1",
        rev: "54e728bc1eaa755c71c825240fd751088f534d08",
        files: &[
            parakeet_file(
                "encoder.int8.onnx",
                653577477,
                "d38a080073022f4a68680afda4dbdf145b04948a74ccfadee41c0c4e971ee032",
            ),
            parakeet_file(
                "decoder.int8.onnx",
                11921134,
                "95a3cc2e4e6188c24cd51995de12683c7f37865d9c8373981065188d90e8180a",
            ),
            parakeet_file(
                "joiner.int8.onnx",
                6393839,
                "f95b9cd7934ca580a2d8fe5f9ee3eaa2258cd05170321aa2828ba2ab5a927745",
            ),
            parakeet_file(
                "tokens.txt",
                93982,
                "3fba64a109a97f2bbf093c69c7e8f2ba3ab768f37ce34bfadc53f6190ddcbf25",
            ),
        ],
    },
    Model {
        id: "nemotron-35",
        repo: "csukuangfj2/sherpa-onnx-nemotron-3.5-asr-streaming-0.6b-560ms-int8-2026-06-11",
        rev: "ab43d895f5985b1bbab8b6eac8607fcdc05343f3",
        files: &[
            parakeet_file(
                "encoder.int8.onnx",
                657601403,
                "012e9321373af99021415e0b0eb3ec827b4be3153be6f30d9b448fe65e896e68",
            ),
            parakeet_file(
                "decoder.int8.onnx",
                14978075,
                "19f9c98fc6d0a2c33a65a43b36fdb2e914c26c0aa9764be3aebc502a1e982fb0",
            ),
            parakeet_file(
                "joiner.int8.onnx",
                9504438,
                "4101c7c679a0bc30483794b27a059e34e79232aa2068d78d51231a22c8b0d7ce",
            ),
            parakeet_file(
                "tokens.txt",
                131440,
                "729cc103155bafa785f9cd45746cd41cabe97eab7182fc04d594129587958f8a",
            ),
        ],
    },
    Model {
        id: "edit-ow-08",
        repo: "OpenWhispr/openwhispr-text-edit-0.8b-GGUF",
        rev: "10d3c105d746f24f3ea7e18b151fef77ef62a39b",
        files: &[ModelFile {
            name: "editor.gguf",
            source_name: "openwhispr-text-edit-0.8b-v1-Q8_0.gguf",
            size: 811843616,
            sha256: "679ae96080489d6f97fd50222d59f9b25a7401973325ae383e700e127ecf989b",
        }],
    },
    Model {
        id: "edit-ow-2",
        repo: "OpenWhispr/openwhispr-text-edit-2b-GGUF",
        rev: "c4bd05d030210d4da0389a15e17e991e0d932c1b",
        files: &[ModelFile {
            name: "editor.gguf",
            source_name: "openwhispr-text-edit-2b-v1-Q4_K_M.gguf",
            size: 1274396960,
            sha256: "2e5df29a27a68d005b2fc32cc65c879f36b0f3cedf1d38f2e82bc838b6723f98",
        }],
    },
    Model {
        id: "edit-ow-4",
        repo: "OpenWhispr/openwhispr-text-edit-4b-GGUF",
        rev: "eb4ff9bb5187ff4f2b29f2fd26b8d2096a773d80",
        files: &[ModelFile {
            name: "editor.gguf",
            source_name: "openwhispr-text-edit-4b-v1-Q4_K_M.gguf",
            size: 2708804800,
            sha256: "a277a013b8861eca54726d38bb5bfa81e1f6aebeb8318e0e73cec3e9a66bdc86",
        }],
    },
    Model {
        id: "edit-qwen-2",
        repo: "unsloth/Qwen3.5-2B-GGUF",
        rev: "f6d5376be1edb4d416d56da11e5397a961aca8ae",
        files: &[ModelFile {
            name: "editor.gguf",
            source_name: "Qwen3.5-2B-Q4_K_M.gguf",
            size: 1280835840,
            sha256: "aaf42c8b7c3cab2bf3d69c355048d4a0ee9973d48f16c731c0520ee914699223",
        }],
    },
    Model {
        id: "edit-qwen-4",
        repo: "unsloth/Qwen3.5-4B-GGUF",
        rev: "e87f176479d0855a907a41277aca2f8ee7a09523",
        files: &[ModelFile {
            name: "editor.gguf",
            source_name: "Qwen3.5-4B-Q4_K_M.gguf",
            size: 2740937888,
            sha256: "00fe7986ff5f6b463e62455821146049db6f9313603938a70800d1fb69ef11a4",
        }],
    },
    whisper(
        "large-v3-turbo",
        &[whisper_file(
            "ggml-large-v3-turbo-q5_0.bin",
            574_041_195,
            "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2",
        )],
    ),
    // GigaAM Multilingual v2 (MIT, ai-sage) exported to sherpa-onnx's NeMo transducer format
    // with the e2e head: cased, punctuated text; the language is chosen inside the graph.
    Model {
        id: GIGAAM_ID,
        repo: "mercxry/sherpa-onnx-gigaam-multilingual-v2-e2e-int8",
        rev: "9a5fe011966fc4a9292e800bd00522a9ebb75de0",
        files: &[
            parakeet_file(
                GIGAAM_FILES[0],
                777_709_751,
                "bc67832ad5d1a8ede9950e91227c6545bdea9d9f8fb3b1590280e8a674fdd912",
            ),
            parakeet_file(
                GIGAAM_FILES[1],
                8_442_683,
                "0aa0e1987a497ba6c4350728128045bf1938470a61b182531bd6292b528226a7",
            ),
            parakeet_file(
                GIGAAM_FILES[2],
                6_895_150,
                "e752fc91d782eccec993ce1e9fc8b3edc100cc3c0e0a1e796189ac6122fc4234",
            ),
            parakeet_file(
                GIGAAM_FILES[3],
                40_401,
                "0d6873073f5ba056dcd2ecd57654f27ff84c2474c7b399b6d39a9dfecdf533f1",
            ),
        ],
    },
    Model {
        id: PARAKEET_ULTRA_ID,
        repo: "mldecode/parakeet-ultra-onnx-int8",
        rev: "3282a6e32885b431c1543d58c7710e6e3412eac0",
        files: &[
            parakeet_file(
                PARAKEET_FILES[0],
                611_879_344,
                "181382735a719c75076d13658dc4418de4b566aef39935ca0f8f55da16928f4e",
            ),
            parakeet_file(
                PARAKEET_FILES[1],
                12_257_685,
                "0ba8ace2de04bb2d9a6b20ed2d67138c23df4a385f268438df0ff200502de77a",
            ),
            parakeet_file(
                PARAKEET_FILES[2],
                5_281_747,
                "20ae4350c2484ba607d94f08ef25ae3ead762d8aaf70753758ffcc504e255ebb",
            ),
            parakeet_file(
                PARAKEET_FILES[3],
                93_939,
                "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
            ),
        ],
    },
    // TranscribePsy2 0.6B (Apache 2.0, qvac), a Parakeet TDT 0.6B v3 fine-tune, in a community
    // sherpa-onnx INT8 conversion with the same file layout as Parakeet V3.
    Model {
        id: PARAKEET_PSY2_ID,
        repo: "mujoosmanovic/sherpa-onnx-transcribepsy2-0.6b-int8",
        rev: "baa9bdcd8521cbe1f3885c204c16646502872a74",
        files: &[
            parakeet_file(
                PARAKEET_FILES[0],
                652_282_342,
                "9c151ac1f44186614aa364ecaabe2f17c8a0990768b45e19c14d9927cb9f1b42",
            ),
            parakeet_file(
                PARAKEET_FILES[1],
                11_851_674,
                "88e64520b7532c838bddc4e16a988e802fe4f26fa010c33ed8e221c6f25eb576",
            ),
            parakeet_file(
                PARAKEET_FILES[2],
                6_361_717,
                "caad1696d3048085b9d4fcd731204f7bd3fa9200b1d6c687629f4df266e39ada",
            ),
            parakeet_file(
                PARAKEET_FILES[3],
                94_018,
                "7950792005582ef269b6aeead5753899b6f87d40b006abdc7729141325fe9927",
            ),
        ],
    },
    Model {
        id: PARAKEET_REDUX_ID,
        repo: "cohearo/sherpa-onnx-nemo-parakeet-redux",
        rev: "5168f843ba8f01bf24594f58e5d21f28f63fbb44",
        files: &[
            parakeet_file(
                PARAKEET_REDUX_FILES[0],
                343_842_409,
                "e0bad06465fac0b7023231d9cab78bcebb4c295fb3f3c4e45fae6f1162b90cb1",
            ),
            parakeet_file(
                PARAKEET_REDUX_FILES[1],
                47_249_584,
                "326f1b9070b4b530ec39fe897fb28b505aa9cea135b7e17ede50926872730677",
            ),
            parakeet_file(
                PARAKEET_REDUX_FILES[2],
                25_285_351,
                "0d98c1c102143ea272af9730ac376e7f4591c7ad9839bfff6fa52587ce83d721",
            ),
            parakeet_file(
                PARAKEET_REDUX_FILES[3],
                93_939,
                "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
            ),
        ],
    },
    Model {
        id: PARAKEET_ID,
        repo: PARAKEET_REPO,
        rev: PARAKEET_REV,
        files: &[
            parakeet_file(
                PARAKEET_FILES[0],
                652_282_294,
                "1afbe69c1ffdabee94755f42e4daf1d93549131a3da11356bda84fcef0f2c479",
            ),
            parakeet_file(
                PARAKEET_FILES[1],
                11_845_274,
                "0222a86147299d4dee90edf95b6d13827edb42ad8b7c9cf0b2582f030937c0b5",
            ),
            parakeet_file(
                PARAKEET_FILES[2],
                6_355_277,
                "cbd02f3696e9944970111fb439d9c3fd365a80374565f13f2b9c7007d253fc98",
            ),
            parakeet_file(
                PARAKEET_FILES[3],
                93_939,
                "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
            ),
        ],
    },
    whisper(
        "large-v3",
        &[whisper_file(
            "ggml-large-v3-q5_0.bin",
            1_081_140_203,
            "d75795ecff3f83b5faa89d1900604ad8c780abd5739fae406de19f23ecd98ad1",
        )],
    ),
    whisper(
        "medium",
        &[whisper_file(
            "ggml-medium-q5_0.bin",
            539_212_467,
            "19fea4b380c3a618ec4723c3eef2eb785ffba0d0538cf43f8f235e7b3b34220f",
        )],
    ),
    whisper(
        "small",
        &[whisper_file(
            "ggml-small-q5_1.bin",
            190_085_487,
            "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
        )],
    ),
    whisper(
        "base",
        &[whisper_file(
            "ggml-base-q5_1.bin",
            59_707_625,
            "422f1ae452ade6f30a004d7e5c6a43195e4433bc370bf23fac9cc591f01a8898",
        )],
    ),
    whisper(
        "tiny",
        &[whisper_file(
            "ggml-tiny-q5_1.bin",
            32_152_673,
            "818710568da3ca15689e31a743197b520007872ff9576237bda97bd1b469c3d7",
        )],
    ),
];

fn find_model(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|model| model.id == id)
}

pub fn editor(id: &str) -> bool {
    id.starts_with("edit-") && find_model(id).is_some()
}

pub fn translator(id: &str) -> bool {
    id.starts_with("translategemma-") && find_model(id).is_some()
}

pub fn is_known(id: &str) -> bool {
    !id.starts_with("edit-") && !translator(id) && find_model(id).is_some()
}

#[derive(Clone, PartialEq, Eq)]
struct FileStamp {
    size: u64,
    modified: SystemTime,
}

type VerificationCache = HashMap<&'static str, (Vec<FileStamp>, bool)>;

/// The files of one model, open so that nobody can replace or change them. Their content is not
/// trusted before `verify`.
#[cfg(any(windows, target_os = "macos"))]
pub(crate) struct LockedFiles {
    /// The folders above the model. Held only to keep them in place.
    _folders: Vec<File>,
    files: Vec<(File, &'static ModelFile)>,
}

#[cfg(any(windows, target_os = "macos"))]
impl LockedFiles {
    pub(crate) fn verify(&self, check: impl Fn() -> ModelResult<()>) -> ModelResult<()> {
        for (file, asset) in &self.files {
            if !matches_sha256(hash_prefix(file, asset.size, &check)?, asset.sha256) {
                return Err(CHECKSUM_MISMATCH);
            }
        }
        Ok(())
    }

    /// Checks the content while `load` already reads the same locked files, which saves the time
    /// of the check. What was loaded is dropped unless the content is right, and wrong content is
    /// the answer even when `load` failed because of it.
    pub(crate) fn verify_while<T, E: From<&'static str>>(
        &self,
        check: impl Fn() -> ModelResult<()> + Send,
        load: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, E> {
        thread::scope(|scope| {
            let content = scope.spawn(|| self.verify(check));
            let loaded = load();
            content.join().unwrap_or(Err(CHECKSUM_MISMATCH))?;
            loaded
        })
    }
}

#[derive(Clone)]
pub struct ModelStore {
    root: PathBuf,
    jobs: Arc<Mutex<HashMap<&'static str, watch::Sender<bool>>>>,
    verified: Arc<Mutex<VerificationCache>>,
    // The tray, startup and settings can request the same large files concurrently.
    checks: Arc<Mutex<HashMap<&'static str, Arc<Mutex<()>>>>>,
}

impl ModelStore {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            jobs: Arc::default(),
            verified: Arc::default(),
            checks: Arc::default(),
        }
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn editor_path(&self, id: &str) -> Option<PathBuf> {
        if translator(id) {
            Some(self.root.join(id).join("model.gguf"))
        } else {
            editor(id).then(|| self.root.join(id).join("editor.gguf"))
        }
    }
    #[cfg(feature = "desktop")]
    pub(crate) fn installed_speech(&self) -> Vec<&'static str> {
        // Bound startup disk traffic to two readers. The foreground catalog can
        // reuse their checks through the existing per-model lock.
        let scan = |offset| {
            MODELS.iter().filter(|m| is_known(m.id)).skip(offset).step_by(2)
                .for_each(|m| { self.is_installed(m.id); });
        };
        thread::scope(|scope| {
            let other = scope.spawn(|| scan(1));
            scan(0);
            other.join().unwrap();
        });
        MODELS.iter().filter(|m| is_known(m.id) && self.is_verified(m.id))
            .map(|m| m.id).collect()
    }

    pub fn list(&self, editing: Option<bool>) -> Vec<ModelInfo> {
        self.catalog(editing, false)
    }

    pub fn catalog(&self, editing: Option<bool>, preview: bool) -> Vec<ModelInfo> {
        self.filtered_catalog(editing, preview, false)
    }

    pub fn filtered_catalog(&self, editing: Option<bool>, preview: bool, translating: bool) -> Vec<ModelInfo> {
        MODELS
            .iter()
            .filter(|model| translator(model.id) == translating)
            .filter(|model| translating || editing.is_none_or(|editing| editor(model.id) == editing))
            .map(|model| {
                let (installed, checking) = if preview {
                    let result = self.checked(model);
                    (result.is_ok(), result == Err("model_checking"))
                } else {
                    (self.installed(model, || Ok(())), false)
                };
                let downloading = self.jobs.lock().unwrap().contains_key(model.id);
                ModelInfo {
                    id: model.id,
                    size_bytes: model.size_bytes(),
                    installed,
                    checking,
                    downloading,
                    recommended: matches!(
                        model.id,
                        "large-v3-turbo"
                            | PARAKEET_ULTRA_ID
                            | PARAKEET_PSY2_ID
                            | "ribbon-1"
                            | GIGAAM_ID
                    ),
                }
            })
            .collect()
    }

    pub fn is_installed(&self, id: &str) -> bool {
        find_model(id).is_some_and(|model| self.installed(model, || Ok(())))
    }

    pub fn is_verified(&self, id: &str) -> bool {
        self.readiness(id).is_ok()
    }

    pub(crate) fn readiness(&self, id: &str) -> ModelResult<()> {
        self.checked(find_model(id).ok_or("model_missing")?)
    }

    fn checked(&self, model: &Model) -> ModelResult<()> {
        let stamps = model_stamps(&self.root.join(model.id), model).ok_or("model_missing")?;
        match self.verified.lock().unwrap().get(model.id) {
            Some((cached, valid)) if *cached == stamps => {
                if *valid { Ok(()) } else { Err(CHECKSUM_MISMATCH) }
            }
            _ => Err("model_checking"),
        }
    }

    /// Opens the files of a model and keeps others from changing them. Their content is still unchecked.
    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) fn lock_files(&self, id: &str) -> ModelResult<LockedFiles> {
        self.lock_model(find_model(id).ok_or(UNKNOWN_MODEL)?)
    }

    #[cfg(target_os = "macos")]
    fn lock_model(&self, model: &'static Model) -> ModelResult<LockedFiles> {
        use std::os::unix::fs::OpenOptionsExt;
        let directory = self.root.join(model.id);
        if directory.is_symlink() || self.root.is_symlink() {
            return Err("model_missing");
        }
        let files = model
            .files
            .iter()
            .map(|asset| {
                let file = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                    .open(directory.join(asset.name))
                    .map_err(|_| "model_missing")?;
                let metadata = file.metadata().map_err(|_| "model_missing")?;
                if !metadata.is_file() || metadata.len() != asset.size {
                    return Err(CHECKSUM_MISMATCH);
                }
                Ok((file, asset))
            })
            .collect::<ModelResult<_>>()?;
        Ok(LockedFiles { _folders: Vec::new(), files })
    }

    #[cfg(windows)]
    fn lock_model(&self, model: &'static Model) -> ModelResult<LockedFiles> {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        const REPARSE: u32 = 0x400;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let directory = self.root.join(model.id);
        let (mut folders, mut files) = (Vec::new(), Vec::new());
        let ancestors: Vec<_> = directory
            .ancestors()
            .filter(|path| path.file_name().is_some())
            .collect();
        for path in ancestors.into_iter().rev() {
            let handle = OpenOptions::new()
                .read(true)
                .share_mode(3)
                .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
                .open(path)
                .map_err(|_| "model_missing")?;
            let metadata = handle.metadata().map_err(|_| "model_missing")?;
            if !metadata.is_dir() || metadata.file_attributes() & REPARSE != 0 {
                return Err(CHECKSUM_MISMATCH);
            }
            folders.push(handle);
        }
        for asset in model.files {
            // Share only read access while native recognizers open the same path.
            let file = OpenOptions::new()
                .read(true)
                .share_mode(1)
                .custom_flags(OPEN_REPARSE_POINT)
                .open(directory.join(asset.name))
                .map_err(|_| "model_missing")?;
            let metadata = file.metadata().map_err(|_| "model_missing")?;
            if !metadata.is_file()
                || metadata.file_attributes() & REPARSE != 0
                || metadata.len() != asset.size
            {
                return Err(CHECKSUM_MISMATCH);
            }
            files.push((file, asset));
        }
        Ok(LockedFiles { _folders: folders, files })
    }

    fn installed(&self, model: &Model, check: impl Fn() -> ModelResult<()>) -> bool {
        // Wait only on the same model. Re-read file stamps after the previous check.
        let gate = self.checks.lock().unwrap().entry(model.id).or_default().clone();
        let _guard = gate.lock().unwrap();
        if check().is_err() {
            return false;
        }
        let directory = self.root.join(model.id);
        let Some(stamps) = model_stamps(&directory, model) else {
            self.verified.lock().unwrap().remove(model.id);
            return false;
        };

        // Avoid hashing unchanged files every time the app checks model readiness.
        if let Some((cached, valid)) = self.verified.lock().unwrap().get(model.id) {
            if cached == &stamps {
                return *valid;
            }
        }

        let valid = model.files.iter().all(|asset| {
            File::open(directory.join(asset.name))
                .map_err(|_| DOWNLOAD_FAILED)
                .and_then(|file| hash_prefix(&file, asset.size, &check))
                .is_ok_and(|hash| matches_sha256(hash, asset.sha256))
        });
        if check().is_err() {
            return false;
        }
        let mut verified = self.verified.lock().unwrap();
        if model_stamps(&directory, model).as_ref() != Some(&stamps) {
            verified.remove(model.id);
            return false;
        }

        verified.insert(model.id, (stamps, valid));
        valid
    }

    fn staging_path(&self, id: &str) -> PathBuf {
        self.root.join(format!(".{id}.partial"))
    }

    pub fn download(&self, id: &str, sink: EventSink) -> ModelResult<()> {
        let model = find_model(id).ok_or(UNKNOWN_MODEL)?;
        self.start_download(model, sink)
    }

    fn start_download(&self, model: &'static Model, sink: EventSink) -> ModelResult<()> {
        let mut jobs = self.jobs.lock().unwrap();
        if let Some(cancel) = jobs.get(model.id) {
            return if *cancel.borrow() {
                Err(MODEL_IN_USE)
            } else {
                Ok(())
            };
        }
        let (sender, receiver) = watch::channel(false);
        jobs.insert(model.id, sender);
        let store = self.clone();
        let worker = thread::Builder::new()
            .name(format!("model-{}", model.id))
            .spawn(move || {
                let result = store.run_download(model, receiver, &sink);
                sink(match result {
                    Ok(()) => ModelEvent::Done {
                        id: model.id.into(),
                    },
                    Err(error_key) => ModelEvent::Failed {
                        id: model.id.into(),
                        error_key,
                    },
                });
            });
        if worker.is_err() {
            jobs.remove(model.id);
            return Err(DOWNLOAD_FAILED);
        }
        Ok(())
    }

    fn run_download(
        &self,
        model: &Model,
        mut cancel: watch::Receiver<bool>,
        sink: &EventSink,
    ) -> ModelResult<()> {
        let staging = self.staging_path(model.id);
        let staged = if self.installed(model, || check_cancelled(&cancel)) {
            Ok(None)
        } else {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| DOWNLOAD_FAILED)
                .and_then(|runtime| {
                    let flag = cancel.clone();
                    runtime.block_on(async {
                        tokio::select! {
                            biased;
                            _ = cancel.changed() => Err(CANCELLED),
                            result = download_files(model, &staging, &flag, sink) => result.map(Some),
                        }
                    })
                })
        };

        // Commit and cancellation both take this lock. The partial directory can
        // be removed or published only after the downloader has dropped its handles.
        let mut jobs = self.jobs.lock().unwrap();
        let result = if *cancel.borrow() {
            remove_directory(&staging).and(Err(CANCELLED))
        } else {
            staged.and_then(|stamps| match stamps {
                Some(stamps) => self.publish(model, &staging, stamps),
                None => remove_directory(&staging),
            })
        };
        jobs.remove(model.id);
        result
    }

    fn publish(&self, model: &Model, staging: &Path, stamps: Vec<FileStamp>) -> ModelResult<()> {
        let destination = self.root.join(model.id);
        remove_directory(&destination)?;
        fs::rename(staging, destination).map_err(|_| DOWNLOAD_FAILED)?;
        self.verified
            .lock()
            .unwrap()
            .insert(model.id, (stamps, true));
        Ok(())
    }

    pub fn cancel(&self, id: &str) -> ModelResult<()> {
        let model = find_model(id).ok_or(UNKNOWN_MODEL)?;
        let jobs = self.jobs.lock().unwrap();
        if let Some(cancel) = jobs.get(model.id) {
            cancel.send_replace(true);
            return Ok(());
        }
        remove_directory(&self.staging_path(model.id))
    }

    pub fn delete(&self, id: &str) -> ModelResult<()> {
        let model = find_model(id).ok_or(UNKNOWN_MODEL)?;
        let jobs = self.jobs.lock().unwrap();
        if jobs.contains_key(model.id) {
            return Err(MODEL_IN_USE);
        }

        remove_directory(&self.staging_path(model.id))?;
        remove_directory(&self.root.join(model.id))?;
        self.verified.lock().unwrap().remove(model.id);
        Ok(())
    }
}

async fn download_files(
    model: &Model,
    staging: &Path,
    cancel: &watch::Receiver<bool>,
    sink: &EventSink,
) -> ModelResult<Vec<FileStamp>> {
    fs::create_dir_all(staging).map_err(|_| DOWNLOAD_FAILED)?;
    if !directory_is_real(staging) {
        return Err(DOWNLOAD_FAILED);
    }
    let client = public_download_client()?;
    let mut progress = DownloadProgress {
        id: model.id,
        sink,
        total: model.size_bytes(),
        emitted_at: None,
    };
    // A verified copy another app already keeps is linked instead of downloaded again.
    let reused = reuse_copies(model.files, &other_app_roots(), staging, || {
        check_cancelled(cancel)
    })?;
    if reused.len() == model.files.len() {
        progress.emit(progress.total);
        return model_stamps(staging, model).ok_or(DOWNLOAD_FAILED);
    }
    let assets = if model.id == "ribbon-1" {
        std::slice::from_ref(&RIBBON_ARCHIVE)
    } else {
        model.files
    };
    let mut completed = 0;
    for asset in assets {
        if reused.contains(&asset.name) {
            completed += asset.size;
            continue;
        }
        let url = format!(
            "https://huggingface.co/{}/resolve/{}/{}",
            model.repo, model.rev, asset.source_name
        );

        let path = staging.join(asset.name);
        let result = fetch_file(&client, &url, &path, asset, cancel, |bytes| {
            progress.emit(completed + bytes);
        })
        .await;
        if result == Err(CHECKSUM_MISMATCH) {
            fs::remove_file(&path).map_err(|_| DOWNLOAD_FAILED)?;
        }
        result?;
        completed += asset.size;
    }
    if model.id == "ribbon-1" {
        extract_ribbon(model, staging, cancel)?;
    }
    model_stamps(staging, model).ok_or(DOWNLOAD_FAILED)
}

/// Folders where other dictation apps keep the same model files (OpenWhispr's cache).
fn other_app_roots() -> Vec<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    home.map(|home| vec![PathBuf::from(home).join(".cache").join("openwhispr")])
        .unwrap_or_default()
}

fn files_of_size(root: &Path, size: u64, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if is_link(&meta) {
            continue;
        }
        if meta.is_dir() && depth > 0 {
            files_of_size(&path, size, depth - 1, found);
        } else if meta.is_file() && meta.len() == size {
            found.push(path);
        }
    }
}

/// Hard-links each asset that already exists under `roots` with the catalog size and SHA-256
/// into `staging`. A hard link is the same file under a second name: no second copy on disk,
/// and either app deleting its own name leaves the other working. A copy on another volume
/// cannot be linked and is downloaded as before. Returns the linked asset names.
fn reuse_copies(
    assets: &'static [ModelFile],
    roots: &[PathBuf],
    staging: &Path,
    mut check: impl FnMut() -> ModelResult<()>,
) -> ModelResult<Vec<&'static str>> {
    let mut linked = Vec::new();
    for asset in assets {
        let mut found = Vec::new();
        for root in roots {
            files_of_size(root, asset.size, 3, &mut found);
        }
        for path in found {
            let Ok(mut file) = File::open(&path) else {
                continue;
            };
            let hash = match hash_prefix(&mut file, asset.size, &mut check) {
                Ok(hash) => hash,
                Err(CANCELLED) => return Err(CANCELLED),
                Err(_) => continue,
            };
            drop(file);
            if !matches_sha256(hash, asset.sha256) {
                continue;
            }
            let dest = staging.join(asset.name);
            if let Ok(meta) = fs::symlink_metadata(&dest) {
                if !meta.is_file() || is_link(&meta) || fs::remove_file(&dest).is_err() {
                    continue;
                }
            }
            if fs::hard_link(&path, &dest).is_ok() {
                linked.push(asset.name);
                break;
            }
        }
    }
    Ok(linked)
}

// Extract only the fixed filenames from the authenticated archive.
fn extract_ribbon(
    model: &Model,
    staging: &Path,
    cancel: &watch::Receiver<bool>,
) -> ModelResult<()> {
    let path = staging.join(RIBBON_ARCHIVE.name);
    let extract = || -> io::Result<()> {
        let mut archive = tar::Archive::new(bzip2::read::BzDecoder::new(File::open(&path)?));
        let mut count = 0;
        for entry in archive.entries()? {
            let mut entry = entry?;
            let Some(asset) = model.files.iter().find(|f| {
                entry
                    .path()
                    .ok()
                    .and_then(|p| p.file_name().map(|x| x == f.name))
                    == Some(true)
            }) else {
                continue;
            };
            if !entry.header().entry_type().is_file() || entry.size() != asset.size {
                return Err(io::Error::other("invalid asset"));
            }
            let dest = staging.join(asset.name);
            if let Ok(meta) = fs::symlink_metadata(&dest) {
                if !meta.is_file() || is_link(&meta) {
                    return Err(io::Error::other("invalid destination"));
                }
                fs::remove_file(&dest)?;
            }
            let mut file = File::create_new(dest)?;
            let mut hash = Sha256::new();
            let mut buf = vec![0; 128 * 1024];
            loop {
                if *cancel.borrow() {
                    return Err(io::Error::other(CANCELLED));
                }
                let n = entry.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                file.write_all(&buf[..n])?;
                hash.update(&buf[..n]);
            }
            if !matches_sha256(hash, asset.sha256) {
                return Err(io::Error::other(CHECKSUM_MISMATCH));
            }
            count += 1;
        }
        if count != model.files.len() {
            return Err(io::Error::other("missing asset"));
        }
        Ok(())
    };
    let result = extract();
    check_cancelled(cancel)?;
    result.map_err(|_| DOWNLOAD_FAILED)?;
    fs::remove_file(path).map_err(|_| DOWNLOAD_FAILED)
}

struct DownloadProgress<'a> {
    id: &'static str,
    sink: &'a EventSink,
    total: u64,
    emitted_at: Option<Instant>,
}

impl DownloadProgress<'_> {
    fn emit(&mut self, downloaded: u64) {
        let now = Instant::now();
        if self
            .emitted_at
            .is_none_or(|last| now.duration_since(last) >= PROGRESS_INTERVAL)
        {
            self.emitted_at = Some(now);
            (self.sink)(ModelEvent::Progress {
                id: self.id.into(),
                downloaded_bytes: downloaded,
                total_bytes: self.total,
            });
        }
    }
}

async fn fetch_file(
    client: &Client,
    url: &str,
    path: &Path,
    asset: &ModelFile,
    cancel: &watch::Receiver<bool>,
    mut progress: impl FnMut(u64),
) -> ModelResult<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() || is_link(&meta) => return Err(DOWNLOAD_FAILED),
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return Err(DOWNLOAD_FAILED),
    }

    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|_| DOWNLOAD_FAILED)?;

    let offset = file.metadata().map_err(|_| DOWNLOAD_FAILED)?.len();
    if offset == asset.size {
        let hash = hash_prefix(&mut file, offset, || check_cancelled(cancel))?;
        progress(offset);
        return if matches_sha256(hash, asset.sha256) {
            file.sync_all().map_err(|_| DOWNLOAD_FAILED)
        } else {
            Err(CHECKSUM_MISMATCH)
        };
    }

    let requested = if offset < asset.size { offset } else { 0 };
    let mut request = client.get(url).header(ACCEPT_ENCODING, "identity");
    if requested > 0 {
        request = request.header(RANGE, format!("bytes={requested}-"));
    }
    // A resumed request may return 200 when a CDN ignores Range. Truncate
    // instead of appending the full response to the existing bytes.
    let mut response = request.send().await.map_err(|_| DOWNLOAD_FAILED)?;
    let content_range = response
        .headers()
        .get(CONTENT_RANGE)
        .and_then(|value| value.to_str().ok());
    let mut written = response_offset(response.status(), content_range, requested, asset.size)?;
    if response
        .content_length()
        .is_some_and(|len| len != asset.size - written)
    {
        return Err(DOWNLOAD_FAILED);
    }

    if written == 0 {
        file.set_len(0).map_err(|_| DOWNLOAD_FAILED)?;
    }
    let mut hash = hash_prefix(&mut file, written, || check_cancelled(cancel))?;
    progress(written);

    while let Some(chunk) = response.chunk().await.map_err(|_| DOWNLOAD_FAILED)? {
        check_cancelled(cancel)?;
        written += chunk.len() as u64;
        if written > asset.size {
            return Err(CHECKSUM_MISMATCH);
        }
        file.write_all(&chunk).map_err(|_| DOWNLOAD_FAILED)?;
        hash.update(&chunk);
        progress(written);
    }

    if written != asset.size {
        return Err(DOWNLOAD_FAILED);
    }
    if !matches_sha256(hash, asset.sha256) {
        return Err(CHECKSUM_MISMATCH);
    }
    file.sync_all().map_err(|_| DOWNLOAD_FAILED)
}

fn response_offset(
    status: StatusCode,
    range: Option<&str>,
    requested: u64,
    total: u64,
) -> ModelResult<u64> {
    if status == StatusCode::OK && range.is_none() {
        return Ok(0);
    }
    if status == StatusCode::PARTIAL_CONTENT && requested > 0 && requested < total {
        let expected = format!("bytes {requested}-{}/{total}", total - 1);
        if range == Some(expected.as_str()) {
            return Ok(requested);
        }
    }
    Err(DOWNLOAD_FAILED)
}

fn public_download_client() -> ModelResult<Client> {
    Client::builder()
        .https_only(true)
        .referer(false)
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || !trusted_download_url(attempt.url()) {
                attempt.error("untrusted model redirect")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|_| DOWNLOAD_FAILED)
}

fn trusted_download_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|host| {
            matches!(
                host,
                "huggingface.co"
                    | "cdn-lfs.huggingface.co"
                    | "cdn-lfs.hf.co"
                    | "cdn-lfs-us-1.hf.co"
                    | "cdn-lfs-eu-1.hf.co"
                    | "cas-bridge.xethub.hf.co"
            ) || host.ends_with(".cdn.hf.co")
        })
}

fn check_cancelled(cancel: &watch::Receiver<bool>) -> ModelResult<()> {
    if *cancel.borrow() {
        Err(CANCELLED)
    } else {
        Ok(())
    }
}

fn hash_prefix(
    mut file: &File,
    mut length: u64,
    mut check: impl FnMut() -> ModelResult<()>,
) -> ModelResult<Sha256> {
    let mut hasher = Sha256::new();
    if length == 0 {
        return Ok(hasher);
    }
    file.seek(SeekFrom::Start(0)).map_err(|_| DOWNLOAD_FAILED)?;
    let mut buffer = vec![0; 128 * 1024];
    while length > 0 {
        check()?;
        let limit = length.min(buffer.len() as u64) as usize;
        let n = file
            .read(&mut buffer[..limit])
            .map_err(|_| DOWNLOAD_FAILED)?;
        if n == 0 {
            return Err(DOWNLOAD_FAILED);
        }
        hasher.update(&buffer[..n]);
        length -= n as u64;
    }
    Ok(hasher)
}

fn matches_sha256(hash: Sha256, expected: &str) -> bool {
    let mut actual = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(actual, "{byte:02x}").expect("writing to a String is infallible");
    }
    actual == expected
}

fn directory_is_real(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !is_link(&meta))
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn model_stamps(directory: &Path, model: &Model) -> Option<Vec<FileStamp>> {
    if !directory_is_real(directory) {
        return None;
    }
    model
        .files
        .iter()
        .map(|asset| {
            let meta = fs::symlink_metadata(directory.join(asset.name)).ok()?;
            if !meta.is_file() || is_link(&meta) || meta.len() != asset.size {
                return None;
            }
            Some(FileStamp {
                size: meta.len(),
                modified: meta.modified().ok()?,
            })
        })
        .collect()
}

fn remove_directory(path: &Path) -> ModelResult<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(DOWNLOAD_FAILED),
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn gigaam_is_a_pinned_automatic_language_model() {
        let model = find_model(GIGAAM_ID).unwrap();
        assert!(is_known(GIGAAM_ID));
        let names: Vec<_> = model.files.iter().map(|f| f.name).collect();
        assert_eq!(names, GIGAAM_FILES);
        assert_eq!(model.rev.len(), 40);
        assert!(crate::engines::automatic_language(GIGAAM_ID));
        assert!(crate::engines::automatic_language("ribbon-1"));
        assert!(!crate::engines::automatic_language("large-v3-turbo"));
    }

    #[test]
    fn verified_copy_from_another_app_is_linked_instead_of_downloaded() {
        static ASSETS: [ModelFile; 1] = [ModelFile {
            source_name: "other-name.gguf",
            name: "editor.gguf",
            size: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        }];
        let other = tempfile::tempdir().unwrap();
        let nested = other.path().join("models");
        fs::create_dir_all(&nested).unwrap();
        // Same size, wrong bytes: never linked.
        fs::write(other.path().join("decoy.bin"), b"abd").unwrap();
        fs::write(nested.join("other-name.gguf"), b"abc").unwrap();
        let staging = tempfile::tempdir().unwrap();
        fs::write(staging.path().join("editor.gguf"), b"a").unwrap();

        let linked =
            reuse_copies(&ASSETS, &[other.path().to_path_buf()], staging.path(), || Ok(())).unwrap();
        assert_eq!(linked, ["editor.gguf"]);
        assert_eq!(fs::read(staging.path().join("editor.gguf")).unwrap(), b"abc");
        // Deleting Aerra's name leaves the other app's file in place.
        fs::remove_file(staging.path().join("editor.gguf")).unwrap();
        assert_eq!(fs::read(nested.join("other-name.gguf")).unwrap(), b"abc");

        fs::remove_file(nested.join("other-name.gguf")).unwrap();
        let linked =
            reuse_copies(&ASSETS, &[other.path().to_path_buf()], staging.path(), || Ok(())).unwrap();
        assert!(linked.is_empty());
        assert!(!staging.path().join("editor.gguf").exists());
        assert_eq!(
            reuse_copies(&ASSETS, &[other.path().to_path_buf()], staging.path(), || Err(CANCELLED)),
            Err(CANCELLED)
        );
    }
    use super::*;
    use std::sync::{mpsc, Barrier};

    const EVENT_TIMEOUT: Duration = Duration::from_secs(5);

    #[test]
    fn resumed_response_must_start_at_requested_byte() {
        assert_eq!(
            response_offset(StatusCode::PARTIAL_CONTENT, Some("bytes 3-9/10"), 4, 10),
            Err(DOWNLOAD_FAILED)
        );
        assert_eq!(
            response_offset(StatusCode::PARTIAL_CONTENT, Some("bytes 4-9/10"), 4, 10),
            Ok(4)
        );
    }

    #[test]
    fn server_ignoring_range_restarts_file() {
        assert_eq!(response_offset(StatusCode::OK, None, 4, 10), Ok(0));
    }

    #[test]
    fn redirect_requires_hugging_face_https_host() {
        assert!(trusted_download_url(
            &Url::parse("https://us.aws.cdn.hf.co").unwrap()
        ));
        assert!(!trusted_download_url(
            &Url::parse("http://huggingface.co").unwrap()
        ));
        assert!(!trusted_download_url(
            &Url::parse("https://huggingface.co:80").unwrap()
        ));
        assert!(!trusted_download_url(
            &Url::parse("https://huggingface.co.example.org").unwrap()
        ));
        assert!(!trusted_download_url(
            &Url::parse("https://name@huggingface.co").unwrap()
        ));
    }

    static TEST_MODEL: Model = Model {
        id: "base",
        repo: "",
        rev: "",
        files: &[
            ModelFile {
                name: "encoder",
                source_name: "encoder",
                size: 3,
                sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            },
            ModelFile {
                name: "tokens",
                source_name: "tokens",
                size: 3,
                sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            },
        ],
    };

    /// Serves "abc" in parts: each connection gets the next scripted answer and is then closed.
    fn file_server(answers: &'static [&'static str]) -> (String, thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let served = thread::spawn(move || answers.iter().map(|answer| {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            stream.write_all(answer.as_bytes()).unwrap();
            String::from_utf8(request).unwrap().to_lowercase()
        }).collect());
        (url, served)
    }

    #[test]
    fn interrupted_download_resumes_and_a_damaged_one_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("encoder");
        let asset = &TEST_MODEL.files[0];
        let (_keep, cancel) = watch::channel(false);
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let client = Client::builder().no_proxy().build().unwrap();
        let (url, served) = file_server(&[
            // The connection drops after one byte of three.
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\na",
            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 1-2/3\r\nContent-Length: 2\r\nConnection: close\r\n\r\nbc",
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabd",
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ]);
        let fetch = || runtime.block_on(fetch_file(&client, &url, &path, asset, &cancel, |_| {}));

        assert_eq!(fetch(), Err(DOWNLOAD_FAILED));
        assert_eq!(fs::read(&path).unwrap(), b"a");
        assert_eq!(fetch(), Ok(()));
        assert_eq!(fs::read(&path).unwrap(), b"abc");

        fs::remove_file(&path).unwrap();
        assert_eq!(fetch(), Err(CHECKSUM_MISMATCH));
        // The caller deletes a damaged file; if it survived, it is refused again without a request.
        assert_eq!(fetch(), Err(CHECKSUM_MISMATCH));
        fs::remove_file(&path).unwrap();
        assert_eq!(fetch(), Err(DOWNLOAD_FAILED));

        let requests = served.join().unwrap();
        assert!(!requests[0].contains("range:"));
        assert!(requests[1].contains("range: bytes=1-"));
        // Offline: nothing listens any more.
        assert_eq!(fetch(), Err(DOWNLOAD_FAILED));
    }

    #[test]
    fn preview_never_claims_unverified_files_are_installed() {
        let root = tempfile::tempdir().unwrap();
        let store = ModelStore::new(root.path().to_owned());
        let model = find_model("tiny").unwrap();
        let dir = root.path().join(model.id);
        fs::create_dir(&dir).unwrap();
        for asset in model.files {
            File::create(dir.join(asset.name)).unwrap().set_len(asset.size).unwrap();
        }
        let preview = || store.catalog(Some(false), true).into_iter().find(|m| m.id == model.id).unwrap();
        assert!(preview().checking && !preview().installed);
        assert!(store.verified.lock().unwrap().is_empty());
        assert!(!store.is_installed(model.id));
        assert!(!preview().checking && !preview().installed);
    }

    #[test]
    fn model_family_filter_partitions_the_catalog_before_verification() {
        let root = tempfile::tempdir().unwrap();
        let store = ModelStore::new(root.path().to_path_buf());
        let speech = store.list(Some(false));
        let editing = store.list(Some(true));
        assert!(!speech.is_empty() && speech.iter().all(|m| is_known(m.id)));
        assert!(!editing.is_empty() && editing.iter().all(|m| editor(m.id)));
        assert_eq!(speech.len() + editing.len(), store.list(None).len());
        let local = store.filtered_catalog(None, true, true);
        assert_eq!(local.len(), 3);
        assert!(local.iter().all(|m| translator(m.id) && !is_known(m.id) && !editor(m.id)));
        assert_eq!(MODELS.len(), local.len() + store.list(None).len());
    }

    #[test]
    fn turbo_ultra_psy2_ribbon_and_gigaam_are_recommended() {
        let root = tempfile::tempdir().unwrap();
        let store = ModelStore::new(root.path().to_path_buf());
        let mut ids: Vec<_> = store
            .list(None)
            .into_iter()
            .filter(|model| model.recommended)
            .map(|model| model.id)
            .collect();
        ids.sort_unstable();
        let mut want = [
            "large-v3-turbo",
            PARAKEET_ULTRA_ID,
            PARAKEET_PSY2_ID,
            "ribbon-1",
            GIGAAM_ID,
        ];
        want.sort_unstable();
        assert_eq!(ids, want);
    }

    #[test]
    fn concurrent_checks_share_one_checksum_pass() {
        use std::sync::{atomic::{AtomicUsize, Ordering}, Barrier};
        let root = tempfile::tempdir().unwrap();
        let store = ModelStore::new(root.path().to_path_buf());
        let installed = root.path().join("base");
        fs::create_dir(&installed).unwrap();
        for name in ["encoder", "tokens"] {
            fs::write(installed.join(name), b"abc").unwrap();
        }
        let start = Barrier::new(4);
        let readers = AtomicUsize::new(0);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    start.wait();
                    let checks = AtomicUsize::new(0);
                    assert!(store.installed(&TEST_MODEL, || {
                        checks.fetch_add(1, Ordering::Relaxed);
                        Ok(())
                    }));
                    if checks.load(Ordering::Relaxed) > 1 {
                        readers.fetch_add(1, Ordering::Relaxed);
                    }
                });
            }
        });
        assert_eq!(readers.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn only_a_complete_verified_model_is_reported_as_installed() {
        let root = tempfile::tempdir().unwrap();
        let store = ModelStore::new(root.path().to_path_buf());
        let installed = root.path().join("base");
        fs::create_dir(&installed).unwrap();
        fs::write(installed.join("encoder"), b"abc").unwrap();
        assert!(!store.installed(&TEST_MODEL, || Ok(())));
        assert_eq!(store.checked(&TEST_MODEL), Err("model_missing"));
        fs::write(installed.join("tokens"), b"abd").unwrap();
        assert_eq!(store.checked(&TEST_MODEL), Err("model_checking"));
        assert!(!store.installed(&TEST_MODEL, || Ok(())));
        assert_eq!(store.checked(&TEST_MODEL), Err(CHECKSUM_MISMATCH));
        fs::remove_file(installed.join("tokens")).unwrap();
        assert!(!store.installed(&TEST_MODEL, || Ok(())));
        fs::write(installed.join("tokens"), b"abc").unwrap();
        assert!(store.installed(&TEST_MODEL, || Ok(())));
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn a_model_loads_next_to_its_check_and_wrong_content_never_gets_through() {
        let root = tempfile::tempdir().unwrap();
        let store = ModelStore::new(root.path().to_path_buf());
        let installed = root.path().join("base");
        fs::create_dir(&installed).unwrap();
        fs::write(installed.join("encoder"), b"abc").unwrap();
        fs::write(installed.join("tokens"), b"abc").unwrap();
        let read = || fs::read(installed.join("tokens")).map_err(|_| "recognition_failed");
        let locked = store.lock_model(&TEST_MODEL).unwrap();
        assert_eq!(locked.verify_while(|| Ok(()), read), Ok(b"abc".to_vec()));
        assert_eq!(locked.verify_while(|| Ok(()), || Err::<(), _>("recognition_failed")), Err("recognition_failed"));
        assert_eq!(locked.verify_while(|| Err("cancelled"), read), Err("cancelled"));
        // Nobody changes the files between the check and the end of loading.
        #[cfg(windows)]
        assert!(fs::write(installed.join("tokens"), b"abd").is_err());
        drop(locked);
        fs::write(installed.join("tokens"), b"abd").unwrap();
        let locked = store.lock_model(&TEST_MODEL).unwrap();
        assert_eq!(locked.verify_while(|| Ok(()), read), Err(CHECKSUM_MISMATCH));
        assert_eq!(locked.verify_while(|| Ok(()), || Err::<(), _>("recognition_failed")), Err(CHECKSUM_MISMATCH));
        drop(locked);
        fs::write(installed.join("tokens"), b"ab").unwrap();
        assert_eq!(store.lock_model(&TEST_MODEL).err(), Some(CHECKSUM_MISMATCH));
    }

    #[test]
    fn cancelling_an_inactive_download_removes_resumable_files() {
        let root = tempfile::tempdir().unwrap();
        let store = ModelStore::new(root.path().to_path_buf());
        let partial = store.staging_path("base");
        fs::create_dir(&partial).unwrap();
        fs::write(partial.join(WHISPER_FILE), b"abc").unwrap();
        assert_eq!(store.cancel("base"), Ok(()));
        assert!(!partial.exists());
    }

    #[test]
    fn publishes_all_verified_files_together() {
        let root = tempfile::tempdir().unwrap();
        let store = ModelStore::new(root.path().to_path_buf());
        let staging = store.staging_path("base");
        fs::create_dir(&staging).unwrap();
        fs::write(staging.join("encoder"), b"abc").unwrap();
        fs::write(staging.join("tokens"), b"abc").unwrap();
        let (send, receive) = mpsc::channel();
        store
            .start_download(
                &TEST_MODEL,
                Arc::new(move |event| send.send(event).unwrap()),
            )
            .unwrap();
        assert!(matches!(
            receive.recv_timeout(EVENT_TIMEOUT).unwrap(),
            ModelEvent::Progress { id, total_bytes: 6, .. } if id == "base"
        ));
        let terminal = loop {
            let event = receive.recv_timeout(EVENT_TIMEOUT).unwrap();
            if !matches!(event, ModelEvent::Progress { .. }) {
                break event;
            }
        };
        assert!(matches!(terminal, ModelEvent::Done { id } if id == "base"));
        assert!(store.installed(&TEST_MODEL, || Ok(())));
        assert!(!staging.exists());
    }

    #[test]
    fn cancelling_an_active_download_discards_staging() {
        let root = tempfile::tempdir().unwrap();
        let store = ModelStore::new(root.path().to_path_buf());
        let staging = store.staging_path("base");
        fs::create_dir(&staging).unwrap();
        fs::write(staging.join("encoder"), b"abc").unwrap();
        fs::write(staging.join("tokens"), b"abc").unwrap();
        let (send, receive) = mpsc::channel();
        let release = Arc::new(Barrier::new(2));
        let on_progress = Arc::clone(&release);
        store
            .start_download(
                &TEST_MODEL,
                Arc::new(move |event| {
                    let progress = matches!(event, ModelEvent::Progress { .. });
                    send.send(event).unwrap();
                    if progress {
                        on_progress.wait();
                    }
                }),
            )
            .unwrap();
        assert!(matches!(
            receive.recv_timeout(EVENT_TIMEOUT).unwrap(),
            ModelEvent::Progress { .. }
        ));
        let deletion = store.delete("base");
        let cancellation = store.cancel("base");
        release.wait();
        assert_eq!(deletion, Err(MODEL_IN_USE));
        assert_eq!(cancellation, Ok(()));
        assert!(matches!(
            receive.recv_timeout(EVENT_TIMEOUT).unwrap(),
            ModelEvent::Failed { id, error_key: CANCELLED } if id == "base"
        ));
        assert!(!staging.exists());
        assert!(!root.path().join("base").exists());
    }
}
