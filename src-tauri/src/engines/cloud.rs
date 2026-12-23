use crate::{
    audio::SAMPLE_RATE,
    secrets,
    settings::{atomic_write, OutputMode, Provider, Settings},
};
use base64::prelude::{Engine as _, BASE64_STANDARD};
use chrono::{NaiveDate, Utc};
use reqwest::blocking::{Client, Response};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs::File,
    io,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, SystemTime},
};
use url::Url;

const OPENROUTER: &str = "https://openrouter.ai/api/v1";
const TRANSCRIPTIONS: &str = "https://openrouter.ai/api/v1/audio/transcriptions";
const TRANSCRIPTION_PATH: &str = "/api/v1/audio/transcriptions";
const CATALOG_TIMEOUT: Duration = Duration::from_secs(8);
const CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);

type CloudResult<T> = Result<T, &'static str>;

pub fn client() -> CloudResult<&'static Client> {
    static CLIENT: OnceLock<CloudResult<Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .connect_timeout(CATALOG_TIMEOUT)
                .timeout(Duration::from_secs(30))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| "network_error")
        })
        .as_ref()
        .map_err(|error| *error)
}

fn checked(response: reqwest::Result<Response>) -> CloudResult<Response> {
    let response = response.map_err(|_| "network_error")?;
    check_status(response.status()).map(|()| response)
}

fn check_status(status: reqwest::StatusCode) -> CloudResult<()> {
    match status.as_u16() {
        200..=299 => Ok(()),
        401 | 403 => Err("invalid_key"),
        402 => Err("balance_empty"),
        413 => Err("audio_too_large"),
        429 => Err("rate_limited"),
        _ => Err("network_error"),
    }
}

pub(crate) fn transcription_client() -> CloudResult<&'static reqwest::Client> {
    static CLIENT: OnceLock<CloudResult<reqwest::Client>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .connect_timeout(CATALOG_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| "network_error")
        })
        .as_ref()
        .map_err(|error| *error)
}

pub(crate) fn wait_for_http<T>(
    request: impl std::future::Future<Output = CloudResult<T>>,
    ensure_active: impl Fn() -> CloudResult<()>,
) -> CloudResult<T> {
    static RUNTIME: OnceLock<CloudResult<tokio::runtime::Runtime>> = OnceLock::new();
    let runtime = RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .map_err(|_| "network_error")
        })
        .as_ref()
        .map_err(|error| *error)?;
    ensure_active()?;
    runtime.block_on(async {
        tokio::select! {
            biased;
            stopped = async {
                loop {
                    ensure_active()?;
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            } => stopped,
            result = request => result,
        }
    })
}

fn key() -> CloudResult<String> {
    secrets::get(Provider::Openrouter)?.ok_or("key_missing")
}

/// Spend and limit of the saved key, as OpenRouter's `/key` reports them. Dollars.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct KeyLimit {
    pub limit: Option<f64>,
    pub remaining: Option<f64>,
    /// "daily", "weekly" or "monthly" when the limit resets; None for a total limit.
    pub reset: Option<String>,
    pub monthly: Option<f64>,
}

impl KeyLimit {
    /// Reads `{ data: { limit, limit_remaining, limit_reset, usage_monthly } }`; missing or
    /// non-numeric fields stay None, so a changed response never fails the key check.
    pub fn from_response(body: &serde_json::Value) -> Self {
        let data = &body["data"];
        let num = |name: &str| data[name].as_f64().filter(|v| v.is_finite());
        Self {
            limit: num("limit"),
            remaining: num("limit_remaining"),
            reset: data["limit_reset"].as_str().map(str::to_owned),
            monthly: num("usage_monthly"),
        }
    }
}

pub fn check_key() -> CloudResult<KeyLimit> {
    let key = key()?;
    let request = client()?
        .get(format!("{OPENROUTER}/key"))
        .bearer_auth(key)
        .timeout(CATALOG_TIMEOUT);
    let response = checked(request.send())?;
    Ok(response
        .json::<serde_json::Value>()
        .map(|body| KeyLimit::from_response(&body))
        .unwrap_or_default())
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct CloudModel {
    pub id: String,
    pub name: String,
    pub price_label: Option<String>,
    pub latency_ms: Option<u64>,
    /// Reasoning levels a text model takes, lowest first; "none" only when reasoning can be off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    /// The model's own default level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SpeechModel {
    pub id: String,
    pub name: String,
    pub format: crate::settings::SpeechFormat,
    pub voices: Vec<String>,
}

#[derive(Clone)]
pub struct Cloud {
    speech: Arc<Cache<Vec<SpeechModel>>>,
    stt_catalog: Arc<Cache<Vec<SttModel>>>,
    model_list: Arc<Cache<Vec<CatalogModel>>>,
    editors: Arc<Cache<Vec<CloudModel>>>,
    /// Why the last speech request was refused, for the log.
    rejection: Arc<Mutex<Option<String>>>,
}

/// Providers refuse very short clips: Alibaba answers 400 "Audio length must be between 1s and 300s".
/// Live typing cuts phrases of about half a second, so short audio gets silence at the end.
const MIN_AUDIO_SAMPLES: usize = SAMPLE_RATE as usize * 5 / 4;

fn long_enough(audio: &[f32]) -> std::borrow::Cow<'_, [f32]> {
    if audio.len() >= MIN_AUDIO_SAMPLES {
        return audio.into();
    }
    let mut padded = audio.to_vec();
    padded.resize(MIN_AUDIO_SAMPLES, 0.0);
    padded.into()
}

/// Status, error codes and audio length of a refused request. Never the message: a provider may
/// quote the request in it.
fn rejection(status: u16, body: &Value, audio_ms: u64) -> String {
    let error = &body["error"];
    let raw = &error["metadata"]["raw"];
    let raw = raw.as_str().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_else(|| raw.clone());
    let codes = [&error["code"], &error["metadata"]["provider_name"], &raw["code"], &raw["error"]["code"]]
        .into_iter()
        .filter_map(|v| v.as_str())
        .filter(|s| s.len() <= 60 && s.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)))
        .map(|s| format!(" {s}"))
        .collect::<String>();
    format!("audio_ms={audio_ms} status={status}{codes}")
}

impl Cloud {
    #[cfg(feature = "desktop")]
    pub(crate) fn take_rejection(&self) -> Option<String> {
        self.rejection.lock().ok()?.take()
    }

    pub fn new(root: PathBuf) -> Self {
        Self {
            speech: Arc::new(Cache::new(root.join("openrouter-speech-models.json"))),
            editors: Arc::new(Cache::new(root.join("openrouter-cleanup-models.json"))),
            stt_catalog: Arc::new(Cache::new(root.join("openrouter-stt-catalog.json"))),
            model_list: Arc::new(Cache::new(root.join("openrouter-model-list.json"))),
            rejection: Arc::default(),
        }
    }

    #[cfg(feature = "desktop")]
    pub(crate) fn cached_models(&self, saved: &str) -> Option<Vec<CloudModel>> {
        self.model_list
            .try_cached()
            .map(|catalog| visible_models(&catalog, saved, Utc::now().date_naive()))
    }

    pub fn cached_speech_format(&self, id: &str) -> Option<crate::settings::SpeechFormat> {
        self.speech.try_cached()?.iter().find(|m| m.id == id).map(|m| m.format)
    }

    pub fn list_speech_models(&self) -> CloudResult<Vec<SpeechModel>> {
        let models = self.speech.get(|| {
            let entries: Vec<Value> = get_data(client()?.get(format!("{OPENROUTER}/audio/speech/models")))?;
            let mut list: Vec<_> = entries.iter().filter_map(speech_model).collect();
            if list.is_empty() {
                return Err("network_error");
            }
            list.sort_by_cached_key(|m| m.name.to_lowercase());
            Ok(list)
        })?;
        Ok(models.as_ref().clone())
    }

    pub fn list_cleanup_models(&self) -> CloudResult<Vec<CloudModel>> {
        let models = self.editors.get(|| {
            let entries: Vec<Value> = get_data(client()?.get(format!("{OPENROUTER}/models")))?;
            let mut list: Vec<_> = entries.iter().filter_map(text_model).collect();
            if list.is_empty() {
                return Err("network_error");
            }
            list.sort_by_cached_key(|m| m.name.to_lowercase());
            Ok(list)
        })?;
        Ok(models.as_ref().clone())
    }

    pub fn list_cloud_models(&self, saved: &str) -> CloudResult<(Vec<CloudModel>, bool)> {
        let (catalog, partial) = self.model_list.get_partial(|| self.refresh_models())?;
        Ok((
            visible_models(&catalog, saved, Utc::now().date_naive()),
            partial,
        ))
    }

    pub fn finalize(
        &self,
        audio: &[f32],
        settings: &Settings,
        cancelled: &AtomicBool,
    ) -> CloudResult<String> {
        self.finalize_while(audio, settings, || {
            if cancelled.load(Ordering::Acquire) {
                Err("cancelled")
            } else {
                Ok(())
            }
        })
    }

    pub fn finalize_while(
        &self,
        audio: &[f32],
        settings: &Settings,
        ensure_active: impl Fn() -> CloudResult<()>,
    ) -> CloudResult<String> {
        ensure_active()?;
        let key = key()?;
        // A metadata outage must not prevent dictation. Omit unverified hints.
        let catalog = settings.spelling(true)
            .iter()
            .any(|term| !term.trim().is_empty())
            .then(|| {
                if settings.output_mode == OutputMode::Type {
                    self.stt_catalog.try_cached()
                } else {
                    self.stt_catalog.get(fetch_stt_catalog).ok()
                }
            })
            .flatten();
        let model = catalog
            .as_ref()
            .and_then(|models| models.iter().find(|model| model.id == settings.cloud_model));
        let body = request_body(
            &long_enough(audio),
            &settings.cloud_model,
            &settings.language,
            settings.spelling(true),
            model,
        )?;
        let audio_ms = audio.len() as u64 * 1000 / u64::from(SAMPLE_RATE);
        let timeout = Duration::from_secs(30) + Duration::from_millis(audio_ms / 10);
        let client = transcription_client()?;
        let request = client
            .post(TRANSCRIPTIONS)
            .bearer_auth(key)
            .json(&body)
            .timeout(timeout)
            .build()
            .map_err(|_| "network_error")?;
        wait_for_http(
            async {
                let response = client.execute(request).await.map_err(|_| "network_error")?;
                if response.status() == reqwest::StatusCode::NOT_FOUND {
                    return Err("unknown_model");
                }
                if matches!(response.status().as_u16(), 400 | 422) {
                    let status = response.status().as_u16();
                    let body = response.json::<Value>().await.unwrap_or_default();
                    if let Ok(mut last) = self.rejection.lock() {
                        *last = Some(rejection(status, &body, audio_ms));
                    }
                    return Err("request_rejected");
                }
                check_status(response.status())?;
                let result: Transcript = response.json().await.map_err(|_| "network_error")?;
                Ok(result.text.trim().to_owned())
            },
            ensure_active,
        )
    }

    fn refresh_models(&self) -> CloudResult<(Vec<CatalogModel>, bool)> {
        let stt = self.stt_catalog.get(fetch_stt_catalog)?;
        let metadata: Vec<ModelMetadata> = get_data(client()?.get(format!(
            "{OPENROUTER}/models?output_modalities=transcription"
        )))?;
        let metadata: HashMap<_, _> = metadata
            .iter()
            .map(|model| (model.id.as_str(), model))
            .collect();
        let today = Utc::now().date_naive();
        let mut partial = false;
        let mut models = Vec::with_capacity(stt.len());
        // Limit concurrency while avoiding a serial network request for every model.
        for group in stt.chunks(8) {
            let hydrated = thread::scope(|scope| {
                let requests: Vec<_> = group
                    .iter()
                    .map(|model| {
                        let details = metadata.get(model.id.as_str()).copied();
                        scope.spawn(move || {
                            let endpoints = if serves_transcription(&model.id, details)
                                && unexpired(
                                    details.and_then(|model| model.expiration_date.as_deref()),
                                    today,
                                ) {
                                fetch_endpoints(&model.id)?
                            } else {
                                Vec::new()
                            };
                            CloudResult::Ok(CatalogModel::new(model, details, &endpoints))
                        })
                    })
                    .collect();
                requests
                    .into_iter()
                    .map(|request| request.join().unwrap_or(Err("network_error")))
                    .collect::<Vec<_>>()
            });
            for result in hydrated {
                match result {
                    Ok(model) => models.push(model),
                    Err(_) => partial = true,
                }
            }
        }
        if partial && !models.iter().any(|m| m.available) {
            return Err("network_error");
        }
        Ok((models, partial))
    }
}

struct Cache<T> {
    path: PathBuf,
    entry: Mutex<Option<(SystemTime, Arc<T>)>>,
}

impl<T: DeserializeOwned + Serialize> Cache<T> {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            entry: Mutex::new(None),
        }
    }

    fn cached(&self, entry: &mut Option<(SystemTime, Arc<T>)>) -> Option<Arc<T>> {
        if let Some((_, data)) = entry.as_ref().filter(|(at, _)| fresh(*at)) {
            return Some(Arc::clone(data));
        }
        if let Ok(file) = File::open(&self.path) {
            if let Ok(at) = file.metadata().and_then(|meta| meta.modified()) {
                if fresh(at) {
                    if let Ok(data) = serde_json::from_reader(file) {
                        let data = Arc::new(data);
                        *entry = Some((at, Arc::clone(&data)));
                        return Some(data);
                    }
                }
            }
        }
        None
    }

    fn try_cached(&self) -> Option<Arc<T>> {
        let mut entry = self.entry.try_lock().ok()?;
        self.cached(&mut entry)
    }

    fn get(&self, fetch: impl FnOnce() -> CloudResult<T>) -> CloudResult<Arc<T>> {
        self.get_partial(|| fetch().map(|value| (value, false)))
            .map(|(data, _)| data)
    }

    fn get_partial(
        &self,
        fetch: impl FnOnce() -> CloudResult<(T, bool)>,
    ) -> CloudResult<(Arc<T>, bool)> {
        let mut entry = self.entry.lock().map_err(|_| "network_error")?;
        if let Some(data) = self.cached(&mut entry) {
            return Ok((data, false));
        }
        let (value, partial) = fetch()?;
        let data = Arc::new(value);
        if partial {
            return Ok((data, true));
        }
        let at = SystemTime::now();
        let _ = atomic_write(&self.path, |file| {
            serde_json::to_writer(file, data.as_ref()).map_err(io::Error::other)
        });
        *entry = Some((at, Arc::clone(&data)));
        Ok((data, false))
    }
}

fn fresh(at: SystemTime) -> bool {
    at.elapsed().is_ok_and(|age| age < CACHE_TTL)
}

#[derive(Deserialize)]
struct Data<T> {
    data: T,
}

#[derive(Deserialize, Serialize)]
struct SttModel {
    id: String,
    name: String,
    #[serde(default)]
    output_modalities: Vec<Modality>,
    #[serde(default)]
    endpoints: Vec<SttEndpoint>,
}

#[derive(Deserialize, Serialize)]
struct Modality {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    supported_parameters: Value,
}

#[derive(Deserialize, Serialize)]
struct SttEndpoint {
    provider_slug: String,
    #[serde(default)]
    output_modalities: Vec<Modality>,
}

#[derive(Deserialize)]
struct ModelMetadata {
    id: String,
    expiration_date: Option<String>,
    #[serde(default)]
    endpoints: Vec<String>,
}

#[derive(Deserialize)]
struct ModelEndpoints {
    endpoints: Vec<Endpoint>,
}

#[derive(Deserialize)]
struct Endpoint {
    status: Option<u32>,
    uptime_last_1d: Option<f64>,
    #[serde(default)]
    perf_last_30m_by_workload: Value,
}

impl Endpoint {
    fn healthy(&self) -> bool {
        self.status == Some(0) && self.uptime_last_1d.is_some_and(|uptime| uptime >= 95.0)
    }

    fn stt_latency(&self) -> Option<f64> {
        self.perf_last_30m_by_workload["stt"]["latency"]["p50"]
            .as_f64()
            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
    }
}

#[derive(Deserialize, Serialize)]
struct CatalogModel {
    model: CloudModel,
    available: bool,
    expiration_date: Option<String>,
    latency_seconds: Option<f64>,
}

impl CatalogModel {
    fn new(model: &SttModel, details: Option<&ModelMetadata>, endpoints: &[Endpoint]) -> Self {
        let healthy = || endpoints.iter().filter(|endpoint| endpoint.healthy());
        let available = serves_transcription(&model.id, details) && healthy().next().is_some();
        let latency_seconds = available
            .then(|| {
                healthy()
                    .filter_map(Endpoint::stt_latency)
                    .min_by(f64::total_cmp)
            })
            .flatten();
        Self {
            model: CloudModel {
                id: model.id.clone(),
                name: model.name.clone(),
                // The public STT catalog has no typed price units.
                price_label: None,
                latency_ms: latency_seconds.map(|seconds| (seconds * 1000.0).round() as u64),
                efforts: Vec::new(),
                effort: None,
            },
            available,
            expiration_date: details.and_then(|model| model.expiration_date.clone()),
            latency_seconds,
        }
    }
}

fn serves_transcription(id: &str, details: Option<&ModelMetadata>) -> bool {
    !id.ends_with(":batch")
        && details.is_some_and(|model| {
            model
                .endpoints
                .iter()
                .any(|route| route == TRANSCRIPTION_PATH)
        })
}

fn unexpired(expiration: Option<&str>, today: NaiveDate) -> bool {
    match expiration.map(str::trim) {
        None | Some("") => true,
        Some(date) => date.parse::<NaiveDate>().is_ok_and(|date| date > today),
    }
}

fn visible_models(catalog: &[CatalogModel], saved: &str, today: NaiveDate) -> Vec<CloudModel> {
    let mut visible: Vec<_> = catalog
        .iter()
        .filter(|entry| {
            entry.model.id == saved
                || (entry.available && unexpired(entry.expiration_date.as_deref(), today))
        })
        .collect();
    visible.sort_by(|left, right| {
        left.latency_seconds
            .unwrap_or(f64::INFINITY)
            .total_cmp(&right.latency_seconds.unwrap_or(f64::INFINITY))
            .then_with(|| left.model.id.cmp(&right.model.id))
    });
    let mut models: Vec<_> = visible
        .into_iter()
        .map(|entry| entry.model.clone())
        .collect();
    if !saved.is_empty() && !models.iter().any(|model| model.id == saved) {
        models.push(CloudModel {
            id: saved.to_owned(),
            name: saved.to_owned(),
            price_label: None,
            latency_ms: None,
            efforts: Vec::new(),
            effort: None,
        });
    }
    models
}

fn public_request(request: reqwest::blocking::RequestBuilder) -> CloudResult<Response> {
    request
        .timeout(CATALOG_TIMEOUT)
        .send()
        .map_err(|_| "network_error")
}

fn response_data<T: DeserializeOwned>(response: Response) -> CloudResult<T> {
    if !response.status().is_success() {
        return Err("network_error");
    }
    response
        .json::<Data<T>>()
        .map(|data| data.data)
        .map_err(|_| "network_error")
}

fn get_data<T: DeserializeOwned>(request: reqwest::blocking::RequestBuilder) -> CloudResult<T> {
    response_data(public_request(request)?)
}

fn speech_model(value: &Value) -> Option<SpeechModel> {
    use crate::settings::{speech_voice_id, translator_id, SpeechFormat};
    let id = value["id"].as_str().filter(|id| translator_id(id))?;
    let speech = value["output_modalities"].as_array()?.iter().find(|m| m["type"] == "speech")?;
    let params = &speech["supported_parameters"];
    let formats = params["response_format"]["values"].as_array()?;
    let format = if formats.iter().any(|f| f == "mp3") {
        SpeechFormat::Mp3
    } else if formats.iter().any(|f| f == "wav") {
        SpeechFormat::Wav
    } else {
        return None;
    };
    let voice = &params["voice"];
    let voices = if voice["type"] == "enum" {
        voice["values"].as_array().into_iter().flatten()
            .filter_map(Value::as_str).filter(|v| speech_voice_id(v)).map(str::to_owned).collect()
    } else {
        Vec::new()
    };
    Some(SpeechModel { id: id.into(), name: value["name"].as_str().unwrap_or(id).into(), format, voices })
}

#[test]
fn speech_catalog_requires_playable_audio_and_safe_voices() {
    use crate::settings::SpeechFormat;
    let model = |formats: Value| json!({"id":"a/b","output_modalities":[{"type":"speech",
        "supported_parameters":{"response_format":{"values":formats},"voice":{"type":"enum","values":["V.1",null,"<>"]}}}]});
    assert!(speech_model(&model(json!(["pcm"]))).is_none());
    let wav = speech_model(&model(json!(["pcm","wav"]))).unwrap();
    assert_eq!(wav.format, SpeechFormat::Wav);
    assert_eq!(wav.voices, ["V.1"]);
    assert_eq!(speech_model(&model(json!(["wav","mp3"]))).unwrap().format, SpeechFormat::Mp3);
}

#[test]
#[ignore = "requires live public OpenRouter catalog"]
fn live_speech_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let list = Cloud::new(dir.path().into()).list_speech_models().unwrap();
    println!("Available speech models: {}", list.len());
    assert!(list.iter().any(|m| !m.voices.is_empty()));
}

fn text_model(value: &Value) -> Option<CloudModel> {
    let id = value["id"].as_str()?;
    let arch = &value["architecture"];
    if !crate::settings::valid_editor_id(id)
        || !unexpired(value["expiration_date"].as_str(), Utc::now().date_naive())
        || !arch["input_modalities"]
            .as_array()?
            .iter()
            .any(|v| v == "text")
        || arch["output_modalities"] != json!(["text"])
        || !value["endpoints"]
            .as_array()?
            .iter()
            .any(|v| v == "/api/v1/chat/completions")
    {
        return None;
    }
    let (efforts, effort) = reasoning_levels(&value["reasoning"]);
    Some(CloudModel {
        id: id.into(),
        name: value["name"].as_str().unwrap_or(id).into(),
        price_label: None,
        latency_ms: None,
        efforts,
        effort,
    })
}

/// OpenRouter's per-model reasoning object, read like the translator's src/catalog.ts:
/// supported_efforts null means every level, a missing field means no choice; xhigh and max are left out.
fn reasoning_levels(r: &Value) -> (Vec<String>, Option<String>) {
    let Some(named) = r.get("supported_efforts") else {
        return (vec![], None);
    };
    let mut efforts: Vec<String> = crate::settings::REASONING_LEVELS
        .iter()
        .filter(|&&e| e != "none" && (named.is_null() || named.as_array().is_some_and(|a| a.iter().any(|v| v == e))))
        .map(|&e| e.to_owned())
        .collect();
    if r["mandatory"] != true {
        efforts.insert(0, "none".into());
    }
    if efforts.is_empty() {
        return (vec![], None);
    }
    let default = if r["default_enabled"] == false { Some("none") } else { r["default_effort"].as_str() };
    let effort = default.filter(|d| efforts.iter().any(|e| e == d)).map(str::to_owned);
    (efforts, effort)
}

#[test]
fn text_models_carry_the_reasoning_levels_they_take() {
    let mut m = json!({"id":"openai/gpt-x","name":"GPT X","architecture":{"input_modalities":["text"],"output_modalities":["text"]},"endpoints":["/api/v1/chat/completions"],
        "reasoning":{"supported_efforts":["xhigh","high","low"],"default_effort":"low","default_enabled":true,"mandatory":false}});
    let model = text_model(&m).unwrap();
    assert_eq!(model.efforts, ["none", "low", "high"]);
    assert_eq!(model.effort.as_deref(), Some("low"));
    m["reasoning"] = json!({"supported_efforts":null,"default_enabled":false,"mandatory":true});
    let model = text_model(&m).unwrap();
    assert_eq!(model.efforts, ["minimal", "low", "medium", "high"]);
    assert_eq!(model.effort, None);
    m.as_object_mut().unwrap().remove("reasoning");
    assert!(text_model(&m).unwrap().efforts.is_empty());
}

#[test]
fn cleanup_filters_batch_and_non_text_models() {
    let mut m = json!({"id":"~openai/gpt-luna-latest","architecture":{"input_modalities":["image","text"],"output_modalities":["text"]},"endpoints":["/api/v1/chat/completions"]});
    assert!(text_model(&m).is_some());
    m["architecture"]["output_modalities"] = json!(["audio"]);
    assert!(text_model(&m).is_none());
    m["architecture"]["output_modalities"] = json!(["text"]);
    m["endpoints"] = json!(["/api/v1/batches"]);
    assert!(text_model(&m).is_none());
}

fn fetch_stt_catalog() -> CloudResult<Vec<SttModel>> {
    get_data(client()?.get(format!("{TRANSCRIPTIONS}/models")))
}

fn fetch_endpoints(id: &str) -> CloudResult<Vec<Endpoint>> {
    let (author, slug) = id.split_once('/').ok_or("network_error")?;
    let mut url = Url::parse(OPENROUTER).map_err(|_| "network_error")?;
    url.path_segments_mut()
        .map_err(|_| "network_error")?
        .extend(["models", author, slug, "endpoints"]);
    let response = public_request(client()?.get(url))?;
    if response.status().as_u16() == 404 {
        // The model disappeared between the catalog request and this request.
        return Ok(Vec::new());
    }
    Ok(response_data::<ModelEndpoints>(response)?.endpoints)
}

#[derive(Deserialize)]
struct Transcript {
    text: String,
}

fn request_body(
    audio: &[f32],
    model_id: &str,
    language: &str,
    dictionary: &[String],
    model: Option<&SttModel>,
) -> CloudResult<Value> {
    let mut body = json!({
        "model": model_id,
        "input_audio": {
            "data": BASE64_STANDARD.encode(wav(audio)?),
            "format": "wav",
        },
    });
    if language != "auto" {
        body["language"] = json!(language);
    }
    if let Some(model) = model {
        add_dictionary(&mut body, model, dictionary);
    }
    Ok(body)
}

fn transcription_parameter<'a>(modalities: &'a [Modality], name: &str) -> Option<&'a Value> {
    modalities
        .iter()
        .find(|modality| modality.kind == "transcription")?
        .supported_parameters
        .get(name)
        .filter(|parameter| parameter.is_object())
}

fn add_dictionary(body: &mut Value, model: &SttModel, dictionary: &[String]) {
    let terms = || {
        dictionary
            .iter()
            .map(|term| term.trim())
            .filter(|term| !term.is_empty())
    };
    for parameter in ["keyterms", "prompt"] {
        if transcription_parameter(&model.output_modalities, parameter).is_none() {
            continue;
        }
        let supported: Vec<_> = model
            .endpoints
            .iter()
            .filter_map(|endpoint| {
                let support = transcription_parameter(&endpoint.output_modalities, parameter)?;
                Some((endpoint.provider_slug.as_str(), support))
            })
            .collect();
        if supported.is_empty() {
            continue;
        }
        if parameter == "keyterms" {
            let limit = supported
                .iter()
                .filter_map(|(_, support)| support["max_items"].as_u64())
                .min()
                .unwrap_or(1000)
                .min(1000) as usize;
            let keyterms: Vec<_> = terms()
                .filter(|term| term.chars().count() <= 100)
                .take(limit)
                .collect();
            if keyterms.is_empty() {
                continue;
            }
            body["keyterms"] = json!(keyterms);
        } else {
            let prompt = terms().take(32).collect::<Vec<_>>().join(", ");
            if prompt.is_empty() {
                return;
            }
            body["prompt"] = json!(prompt);
        }
        if supported.len() < model.endpoints.len() {
            let providers: Vec<_> = supported.iter().map(|(slug, _)| *slug).collect();
            body["provider"] = json!({ "only": providers });
        }
        return;
    }
}

fn wav(audio: &[f32]) -> CloudResult<Vec<u8>> {
    let bytes = u32::try_from(audio.len())
        .ok()
        .and_then(|samples| samples.checked_mul(2))
        .filter(|bytes| *bytes <= u32::MAX - 36)
        .ok_or("network_error")?;
    let mut out = Vec::with_capacity(bytes as usize + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(bytes + 36).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    out.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    out.extend_from_slice(&(2 * SAMPLE_RATE).to_le_bytes());
    out.extend_from_slice(b"\x02\0\x10\0data");
    out.extend_from_slice(&bytes.to_le_bytes());
    for sample in audio {
        out.extend_from_slice(&((*sample * 32767.0) as i16).to_le_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_request_is_never_polled() {
        let result: CloudResult<()> =
            wait_for_http(async { panic!("dispatched after cancellation") }, || {
                Err("cancelled")
            });
        assert_eq!(result, Err("cancelled"));
    }

    #[test]
    fn http_wait_returns_on_cancellation_even_when_request_is_pending() {
        use std::{sync::atomic::AtomicBool, time::Instant};
        let cancelled = AtomicBool::new(false);
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(40));
                cancelled.store(true, std::sync::atomic::Ordering::Release);
            });
            let started = Instant::now();
            let result = wait_for_http(std::future::pending::<CloudResult<()>>(), || {
                if cancelled.load(Ordering::Acquire) {
                    Err("cancelled")
                } else {
                    Ok(())
                }
            });
            assert_eq!(result, Err("cancelled"));
            assert!(started.elapsed() < Duration::from_secs(2));
        });
    }

    fn catalog_model(
        id: &str,
        expiration: Option<&str>,
        routes: &[&str],
        endpoints: Value,
    ) -> CatalogModel {
        let stt = SttModel {
            id: id.into(),
            name: format!("Model {id}"),
            output_modalities: vec![],
            endpoints: vec![],
        };
        let details = ModelMetadata {
            id: id.into(),
            expiration_date: expiration.map(str::to_owned),
            endpoints: routes.iter().map(|route| (*route).to_owned()).collect(),
        };
        let endpoints: Vec<Endpoint> = serde_json::from_value(endpoints).unwrap();
        CatalogModel::new(&stt, Some(&details), &endpoints)
    }

    #[test]
    fn list_filters_routes_expiration_and_health_and_sorts_by_best_healthy_latency() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
        let healthy = json!([{"status": 0, "uptime_last_1d": 95.0}]);
        let models = [
            catalog_model(
                "a/unknown-latency",
                None,
                &[TRANSCRIPTION_PATH],
                healthy.clone(),
            ),
            catalog_model(
                "a/slow",
                None,
                &[TRANSCRIPTION_PATH],
                json!([
                    {"status": 1, "uptime_last_1d": 100.0, "perf_last_30m_by_workload": {"stt": {"latency": {"p50": 0.01}}}},
                    {"status": 0, "uptime_last_1d": 100.0, "perf_last_30m_by_workload": {"stt": {"latency": {"p50": 0.32}}}}
                ]),
            ),
            catalog_model(
                "a/fast",
                Some("2026-12-12"),
                &[TRANSCRIPTION_PATH],
                json!([
                    {"status": 0, "uptime_last_1d": 100.0, "perf_last_30m_by_workload": {"stt": {"latency": {"p50": null}}}},
                    {"status": 0, "uptime_last_1d": 100.0, "perf_last_30m_by_workload": {"stt": {"latency": {"p50": 0.2}}}},
                    {"status": 0, "uptime_last_1d": 100.0, "perf_last_30m_by_workload": {"stt": {"latency": {"p50": 0.15}}}}
                ]),
            ),
            catalog_model(
                "a/expired",
                Some("2026-12-11"),
                &[TRANSCRIPTION_PATH],
                healthy.clone(),
            ),
            catalog_model(
                "a/batch:batch",
                None,
                &[TRANSCRIPTION_PATH],
                healthy.clone(),
            ),
            catalog_model("a/no-route", None, &["/api/v1/batches"], healthy),
            catalog_model(
                "a/low-uptime",
                None,
                &[TRANSCRIPTION_PATH],
                json!([{"status": 0, "uptime_last_1d": 94.99}]),
            ),
            catalog_model(
                "a/no-uptime",
                None,
                &[TRANSCRIPTION_PATH],
                json!([{"status": 0}]),
            ),
            catalog_model(
                "a/no-status",
                None,
                &[TRANSCRIPTION_PATH],
                json!([{"uptime_last_1d": 100.0}]),
            ),
        ];
        let list = visible_models(&models, "a/expired", today);
        let entries: Vec<_> = list
            .iter()
            .map(|model| (model.id.as_str(), model.latency_ms))
            .collect();
        assert_eq!(
            entries,
            [
                ("a/fast", Some(150)),
                ("a/slow", Some(320)),
                ("a/expired", None),
                ("a/unknown-latency", None),
            ]
        );
        assert_eq!(list[2].name, "Model a/expired");
        assert_eq!(visible_models(&[], "a/saved", today)[0].id, "a/saved");
    }

    #[test]
    fn dictionary_uses_only_advertised_transcription_parameters() {
        let model: SttModel = serde_json::from_value(json!({
            "id": "a/model",
            "name": "Model",
            "output_modalities": [{"type": "transcription", "supported_parameters": {"keyterms": {"max_items": 1000}}}],
            "endpoints": [
                {"provider_slug": "yes", "output_modalities": [
                    {"type": "transcription", "supported_parameters": {"keyterms": {"max_items": 2}}}
                ]},
                {"provider_slug": "no", "output_modalities": [
                    {"type": "text", "supported_parameters": {"keyterms": {"max_items": 1000}}},
                    {"type": "transcription"}
                ]}
            ]
        })).unwrap();
        let terms = vec![
            " aerra ".into(),
            " ".into(),
            "тест".into(),
            "discarded".into(),
        ];
        let body = request_body(&[0.0], "a/model", "auto", &terms, Some(&model)).unwrap();
        assert_eq!(body["keyterms"], json!(["aerra", "тест"]));
        assert_eq!(body["provider"]["only"], json!(["yes"]));
        assert!(body.get("prompt").is_none());
        assert!(body.get("language").is_none());
        let body = request_body(&[0.0], "a/model", "uk", &terms, None).unwrap();
        assert_eq!(body["language"], "uk");
        assert!(body.get("keyterms").is_none());
        assert!(body.get("provider").is_none());
    }

    #[test]
    fn prompt_is_sent_when_both_model_and_endpoint_advertise_it() {
        let mut model: SttModel = serde_json::from_value(json!({
            "id": "a/model",
            "name": "Model",
            "output_modalities": [{"type": "transcription", "supported_parameters": {"prompt": {}}}],
            "endpoints": [
                {"provider_slug": "yes", "output_modalities": [
                    {"type": "transcription", "supported_parameters": {"prompt": {}}}
                ]}
            ]
        })).unwrap();
        let terms = vec![" aerra ".into(), "".into(), "Whisper".into()];
        let body = request_body(&[0.0], "a/model", "auto", &terms, Some(&model)).unwrap();
        assert_eq!(body["prompt"], "aerra, Whisper");
        assert!(body.get("provider").is_none());
        model.endpoints[0].output_modalities.clear();
        let body = request_body(&[0.0], "a/model", "auto", &terms, Some(&model)).unwrap();
        assert!(body.get("prompt").is_none());
    }

    #[test]
    fn partial_catalog_is_retried_and_http_failures_are_distinct() {
        let directory = tempfile::tempdir().unwrap();
        let cache = Cache::new(directory.path().join("catalog.json"));
        let (list, partial) = cache.get_partial(|| Ok((vec![1], true))).unwrap();
        assert!(partial);
        assert_eq!(*list, vec![1]);
        assert_eq!(*cache.get(|| Ok(vec![1, 2])).unwrap(), vec![1, 2]);
        assert_eq!(
            check_status(reqwest::StatusCode::PAYMENT_REQUIRED),
            Err("balance_empty")
        );
        assert_eq!(
            check_status(reqwest::StatusCode::PAYLOAD_TOO_LARGE),
            Err("audio_too_large")
        );
        assert_eq!(
            check_status(reqwest::StatusCode::TOO_MANY_REQUESTS),
            Err("rate_limited")
        );
    }

    #[test]
    fn catalog_cache_persists_and_expired_data_does_not_hide_network_errors() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("catalog.json");
        let cache = Cache::new(path.clone());
        assert_eq!(
            *cache.get(|| Ok(vec!["model".to_owned()])).unwrap(),
            ["model"]
        );
        assert_eq!(
            *Cache::<Vec<String>>::new(path.clone())
                .get(|| Err("network_error"))
                .unwrap(),
            ["model"]
        );
        let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - CACHE_TTL - Duration::from_secs(1))
            .unwrap();
        assert_eq!(
            Cache::<Vec<String>>::new(path).get(|| Err("network_error")),
            Err("network_error")
        );
    }

    #[test]
    fn short_clips_reach_the_provider_minimum() {
        let half_second = vec![0.5; 8_000];
        let padded = long_enough(&half_second);
        assert!(padded.len() > SAMPLE_RATE as usize);
        assert_eq!(padded[..8_000], half_second[..]);
        assert!(padded[8_000..].iter().all(|s| *s == 0.0));
        let long = vec![0.5; MIN_AUDIO_SAMPLES + 1];
        assert_eq!(long_enough(&long).len(), long.len());
    }

    #[test]
    fn a_rejection_names_codes_and_never_the_message() {
        let body = json!({"error": {"code": 400, "message": "said secret words", "metadata": {
            "provider_name": "Alibaba",
            "raw": "{\"code\":\"InvalidFile.AudioLengthError\",\"message\":\"secret\"}"}}});
        assert_eq!(rejection(400, &body, 512), "audio_ms=512 status=400 Alibaba InvalidFile.AudioLengthError");
        let odd = json!({"error": {"code": "said secret words"}});
        assert_eq!(rejection(422, &odd, 900), "audio_ms=900 status=422");
        assert_eq!(rejection(400, &Value::Null, 900), "audio_ms=900 status=400");
    }

    #[test]
    fn request_contains_16_khz_mono_wav() {
        let body = request_body(&[0.0, 0.5], "a/model", "en", &[], None).unwrap();
        assert_eq!(body["model"], "a/model");
        assert_eq!(body["input_audio"]["format"], "wav");
        let bytes = BASE64_STANDARD
            .decode(body["input_audio"]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(&bytes[..4], b"RIFF");
        assert_eq!(&bytes[22..24], &1_u16.to_le_bytes());
        assert_eq!(&bytes[24..28], &16_000_u32.to_le_bytes());
        assert_eq!(&bytes[36..44], b"data\x04\0\0\0");
        assert_eq!(bytes.len(), 48);
    }
}

#[test]
#[ignore = "requires live public OpenRouter catalog"]
fn live_cleanup_catalog() {
    let dir = tempfile::tempdir().unwrap();
    let cloud = Cloud::new(dir.path().into());
    let list = cloud.list_cleanup_models().unwrap();
    println!("Available text models: {}", list.len());
    assert!(list.iter().any(|m| m.id == crate::settings::DEFAULT_EDITOR));
    assert!(list.iter().all(|m| !m.id.ends_with(":batch")));
}

#[cfg(test)]
mod key_limit_tests {
    use super::KeyLimit;

    #[test]
    fn reads_limit_fields() {
        let body = serde_json::json!({"data": {
            "limit": 5.0, "limit_remaining": 3.2, "limit_reset": "monthly", "usage_monthly": 1.8
        }});
        assert_eq!(KeyLimit::from_response(&body), KeyLimit {
            limit: Some(5.0), remaining: Some(3.2), reset: Some("monthly".into()), monthly: Some(1.8),
        });
    }

    #[test]
    fn missing_limit_stays_empty() {
        let body = serde_json::json!({"data": {"limit": null, "usage_monthly": 0.4}});
        let parsed = KeyLimit::from_response(&body);
        assert_eq!(parsed.limit, None);
        assert_eq!(parsed.remaining, None);
        assert_eq!(parsed.monthly, Some(0.4));
        assert_eq!(KeyLimit::from_response(&serde_json::json!({})), KeyLimit::default());
    }
}
