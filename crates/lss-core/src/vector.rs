use reqwest::Client;
use ring::digest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::config::{Config, NetworkConfig, QdrantConfig};
use crate::error::{LssError, Result};
use crate::http::{service_body, service_client, service_json};
use crate::ingest::{IngestOptions, ingest_target};
use crate::proxy::ProxyPool;
use crate::security::{UNTRUSTED_DATA_NOTICE, sanitize_external_text};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexResult {
    pub ok: bool,
    pub collection: String,
    pub source: String,
    pub title: String,
    pub format: String,
    pub points_upserted: usize,
    pub hybrid_dense: bool,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecallHit {
    pub score: f64,
    pub source: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    pub chunk_index: usize,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecallResult {
    pub safety_notice: String,
    pub collection: String,
    pub query: String,
    pub hybrid_dense: bool,
    pub total_hits: usize,
    pub elapsed_ms: u64,
    pub hits: Vec<RecallHit>,
}

/// Probe Qdrant REST API health (`GET /readyz` or `/collections`).
pub async fn check_qdrant_health(cfg: &QdrantConfig) -> bool {
    let Some(base) = cfg.url.as_deref().filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    let net = NetworkConfig {
        allow_private_urls: true,
        timeout_secs: 3,
        ..Default::default()
    };
    let Ok(client) = service_client(&net) else {
        return false;
    };
    let base = base.trim_end_matches('/');
    for suffix in ["/readyz", "/collections"] {
        let mut req = client
            .get(format!("{base}{suffix}"))
            .timeout(Duration::from_secs(2));
        if let Some(key) = cfg.api_key.as_deref().filter(|s| !s.is_empty()) {
            req = req.header("api-key", key);
        }
        if let Ok(resp) = req.send().await
            && service_body(resp, net.max_body_bytes).await.is_some()
        {
            return true;
        }
    }
    false
}

/// Ingest any local file or URL (PDF/OCR/EPUB/DOCX/CSV/HTML) and upsert its chunks into Qdrant
/// with Qdrant native IDF sparse BM25 vectors plus optional dense embeddings (`LSS_EMBED_URL`).
pub async fn index_target_into_qdrant(
    target: &str,
    collection_override: Option<&str>,
    cfg: &Config,
    proxy_pool: Option<&ProxyPool>,
    ingest_opts: &IngestOptions,
) -> Result<IndexResult> {
    let started = Instant::now();
    let (base, collection) = collection_route(&cfg.qdrant, collection_override)?;

    let mut full_ingest = ingest_opts.clone();
    full_ingest.top_chunks = 256;
    let doc = ingest_target(target, cfg, proxy_pool, &full_ingest).await?;
    if doc.chunks.is_empty() {
        return Err(LssError::Parse {
            source_name: "index input".into(),
            message: "document yielded zero text chunks to index".to_string(),
        });
    }

    let client = service_client(&cfg.network)?;

    // Optional dense embeddings if LSS_EMBED_URL is configured (e.g. llama-server --embeddings).
    let texts: Vec<String> = doc.chunks.iter().map(|c| c.text.clone()).collect();
    let dense_vecs = embeddings(&client, cfg, &texts).await?;
    let dense_dim = dense_vecs
        .as_ref()
        .and_then(|v| v.first())
        .map(Vec::len)
        .filter(|&d| d > 0);

    ensure_collection(
        &client,
        base,
        collection,
        cfg.qdrant.api_key.as_deref(),
        dense_dim,
        cfg.network.max_body_bytes,
    )
    .await?;

    let mut points = Vec::with_capacity(doc.chunks.len());
    for (idx, chunk) in doc.chunks.iter().enumerate() {
        let point_id = deterministic_uuid(&format!("{}#{}", doc.source, chunk.index));
        let (indices, values) = text_to_sparse_bm25(&chunk.text);
        let mut vector_obj = serde_json::Map::new();
        vector_obj.insert(
            "bm25".to_string(),
            json!({ "indices": indices, "values": values }),
        );
        if let Some(dvecs) = dense_vecs.as_ref()
            && let Some(dv) = dvecs.get(idx)
        {
            vector_obj.insert("dense".to_string(), json!(dv));
        }

        points.push(json!({
            "id": point_id,
            "vector": Value::Object(vector_obj),
            "payload": {
                "source": doc.source,
                "title": doc.title,
                "format": doc.format,
                "heading": chunk.heading,
                "chunk_index": chunk.index,
                "text": chunk.text
            }
        }));
    }

    let upsert_url = format!("{base}/collections/{collection}/points?wait=true");
    let mut req = client.put(&upsert_url).json(&json!({ "points": points }));
    if let Some(key) = cfg.qdrant.api_key.as_deref().filter(|s| !s.is_empty()) {
        req = req.header("api-key", key);
    }
    let resp = req.send().await.map_err(|_| LssError::Upstream {
        provider: "qdrant".to_string(),
        message: "failed to upsert points into Qdrant".into(),
    })?;
    #[derive(Deserialize)]
    struct Update {
        status: String,
    }
    let Object(update): Object<Update> = qdrant_result(resp, cfg.network.max_body_bytes).await?;
    if update.status != "completed" {
        return Err(unconfirmed());
    }

    Ok(IndexResult {
        ok: true,
        collection: collection.to_string(),
        source: doc.source,
        title: doc.title,
        format: doc.format,
        points_upserted: doc.chunks.len(),
        hybrid_dense: dense_dim.is_some(),
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

/// Hybrid recall against Qdrant using Universal Query API (`POST /collections/{name}/points/query`):
/// runs native RRF fusion over dense cosine + sparse BM25 when embeddings are configured,
/// or pure sparse BM25 IDF search with zero embedding model needed.
pub async fn recall_from_qdrant(
    query: &str,
    collection_override: Option<&str>,
    source_filter: Option<&str>,
    limit: usize,
    cfg: &Config,
) -> Result<RecallResult> {
    let started = Instant::now();
    let (base, collection) = collection_route(&cfg.qdrant, collection_override)?;

    let client = service_client(&cfg.network)?;

    let (indices, values) = text_to_sparse_bm25(query);
    let dense_q = embeddings(&client, cfg, &[query.to_string()])
        .await?
        .and_then(|mut v| v.pop());
    let hybrid_dense = dense_q.is_some();

    let mut body = if let Some(dv) = dense_q {
        json!({
            "prefetch": [
                {
                    "query": { "indices": indices, "values": values },
                    "using": "bm25",
                    "limit": (limit * 3).clamp(10, 60)
                },
                {
                    "query": dv,
                    "using": "dense",
                    "limit": (limit * 3).clamp(10, 60)
                }
            ],
            "query": { "fusion": "rrf" },
            "limit": limit.clamp(1, 50),
            "with_payload": true
        })
    } else {
        json!({
            "query": { "indices": indices, "values": values },
            "using": "bm25",
            "limit": limit.clamp(1, 50),
            "with_payload": true
        })
    };

    if let Some(src) = source_filter.filter(|s| !s.trim().is_empty())
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert(
            "filter".to_string(),
            json!({
                "must": [{ "key": "source", "match": { "value": src } }]
            }),
        );
    }

    let query_url = format!("{base}/collections/{collection}/points/query");
    let mut req = client.post(&query_url).json(&body);
    if let Some(key) = cfg.qdrant.api_key.as_deref().filter(|s| !s.is_empty()) {
        req = req.header("api-key", key);
    }
    let resp = req.send().await.map_err(|_| LssError::Upstream {
        provider: "qdrant".to_string(),
        message: "Qdrant query failed".into(),
    })?;
    let result: Value = qdrant_result(resp, cfg.network.max_body_bytes).await?;
    let points = result
        .get("points")
        .unwrap_or(&result)
        .as_array()
        .ok_or_else(unconfirmed)?;

    let mut hits = Vec::new();
    for pt in points {
        let score = pt.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let payload = pt.get("payload").and_then(|v| v.as_object());
        let text = payload
            .and_then(|p| p.get("text"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if text.is_empty() {
            continue;
        }
        hits.push(RecallHit {
            score: (score * 10_000.0).round() / 10_000.0,
            source: payload
                .and_then(|p| p.get("source"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            title: sanitize_external_text(
                payload
                    .and_then(|p| p.get("title"))
                    .and_then(|v| v.as_str())
                    .unwrap_or(""),
                200,
            ),
            heading: payload
                .and_then(|p| p.get("heading"))
                .and_then(|v| v.as_str())
                .map(|s| sanitize_external_text(s, 180)),
            chunk_index: payload
                .and_then(|p| p.get("chunk_index"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as usize,
            text: sanitize_external_text(text, 2400),
        });
    }

    Ok(RecallResult {
        safety_notice: UNTRUSTED_DATA_NOTICE.to_string(),
        collection: collection.to_string(),
        query: query.to_string(),
        hybrid_dense,
        total_hits: hits.len(),
        elapsed_ms: started.elapsed().as_millis() as u64,
        hits,
    })
}

fn collection_route<'a>(
    cfg: &'a QdrantConfig,
    name: Option<&'a str>,
) -> Result<(&'a str, &'a str)> {
    let base = require_qdrant_url(cfg)?;
    let name = name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&cfg.collection);
    // The same collection must receive the probe and write, including wait=true.
    if base.contains(['?', '#'])
        || name.trim() != name
        || matches!(name, "" | "." | "..")
        || name.contains(['/', '\\', '?', '#', '%'])
        || name.chars().any(char::is_control)
    {
        return Err(LssError::Config(
            "Expected a Qdrant base URL and one collection name".into(),
        ));
    }
    Ok((base, name))
}

fn require_qdrant_url(cfg: &QdrantConfig) -> Result<&str> {
    cfg.url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches('/'))
        .ok_or_else(|| LssError::Config(
            "Qdrant is not configured: set LSS_QDRANT_URL=http://127.0.0.1:6333 (or [qdrant].url in config.toml)".to_string(),
        ))
}

fn unconfirmed() -> LssError {
    LssError::Upstream {
        provider: "qdrant".into(),
        message: "Qdrant did not confirm the requested operation".into(),
    }
}

// Derived structs also accept positional JSON arrays. Require named fields
// without losing duplicate-field checks by collecting into a generic Value.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: serde::Deserializer<'de>>(de: D) -> std::result::Result<Self, D::Error> {
        use serde::de::{MapAccess, Visitor, value::MapAccessDeserializer};
        struct Fields<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Fields<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<M: MapAccess<'de>>(
                self,
                map: M,
            ) -> std::result::Result<Self::Value, M::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }
        de.deserialize_map(Fields(std::marker::PhantomData))
    }
}

async fn qdrant_result<T: serde::de::DeserializeOwned>(
    resp: reqwest::Response,
    cap: usize,
) -> Result<T> {
    #[derive(Deserialize)]
    struct Reply<T> {
        status: String,
        result: T,
    }
    if resp.status() != reqwest::StatusCode::OK {
        return Err(unconfirmed());
    }
    let Object(reply): Object<Reply<T>> = service_json(resp, "qdrant", cap).await?;
    if reply.status != "ok" {
        return Err(unconfirmed());
    }
    Ok(reply.result)
}

async fn ensure_collection(
    client: &Client,
    base: &str,
    collection: &str,
    api_key: Option<&str>,
    dense_dim: Option<usize>,
    cap: usize,
) -> Result<()> {
    #[derive(Deserialize)]
    struct Collection {
        exists: bool,
    }

    let url = format!("{base}/collections/{collection}");
    let exists = || async {
        let mut check = client.get(format!("{url}/exists"));
        if let Some(key) = api_key.filter(|s| !s.is_empty()) {
            check = check.header("api-key", key);
        }
        let response = check.send().await.map_err(|_| unconfirmed())?;
        qdrant_result::<Object<Collection>>(response, cap)
            .await
            .map(|Object(value)| value)
    };
    if exists().await?.exists {
        return Ok(());
    }

    let mut body = json!({
        "sparse_vectors": {
            "bm25": { "modifier": "idf" }
        }
    });
    if let Some(dim) = dense_dim
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert(
            "vectors".to_string(),
            json!({
                "dense": { "size": dim, "distance": "Cosine" }
            }),
        );
    }

    let mut create = client.put(&url).json(&body);
    if let Some(key) = api_key.filter(|s| !s.is_empty()) {
        create = create.header("api-key", key);
    }
    let resp = create.send().await.map_err(|_| unconfirmed())?;
    // Another writer may have created it after our first read. Recheck once.
    let confirmed = if resp.status() == reqwest::StatusCode::CONFLICT {
        exists().await?.exists
    } else {
        qdrant_result::<bool>(resp, cap).await?
    };
    confirmed.then_some(()).ok_or_else(unconfirmed)
}

async fn embeddings(
    client: &Client,
    cfg: &Config,
    texts: &[String],
) -> Result<Option<Vec<Vec<f32>>>> {
    if cfg
        .qdrant
        .embed_url
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
    {
        return Ok(None);
    }
    fetch_embeddings_batch(client, &cfg.qdrant, texts, cfg.network.max_body_bytes)
        .await
        .map(Some)
        .ok_or_else(|| LssError::Upstream {
            provider: "embeddings".into(),
            message: "Configured embeddings unavailable or incomplete".into(),
        })
}

async fn fetch_embeddings_batch(
    client: &Client,
    cfg: &QdrantConfig,
    texts: &[String],
    cap: usize,
) -> Option<Vec<Vec<f32>>> {
    let embed_url = cfg.embed_url.as_deref()?.trim();
    if embed_url.is_empty() || texts.is_empty() {
        return None;
    }
    let endpoint = if embed_url.ends_with("/embeddings") {
        embed_url.to_string()
    } else {
        format!("{}/v1/embeddings", embed_url.trim_end_matches('/'))
    };
    let mut req = client
        .post(&endpoint)
        .json(&json!({
            "model": cfg.embed_model,
            "input": texts
        }))
        .timeout(Duration::from_secs(20));
    if let Some(key) = cfg.embed_api_key.as_deref().filter(|s| !s.is_empty()) {
        req = req.bearer_auth(key);
    }
    let resp = req.send().await.ok()?;
    let val: Value = service_json(resp, "embeddings", cap).await.ok()?;
    let arr = val.get("data")?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let vec: Vec<f32> = item
            .get("embedding")?
            .as_array()?
            .iter()
            .map(|n| n.as_f64().map(|f| f as f32).filter(|v| v.is_finite()))
            .collect::<Option<_>>()?;
        if vec.is_empty()
            || out
                .first()
                .is_some_and(|first: &Vec<f32>| first.len() != vec.len())
        {
            return None;
        }
        out.push(vec);
    }
    (out.len() == texts.len()).then_some(out)
}

/// Deterministic feature-hashed sparse BM25 term-frequency vector compatible with Qdrant `modifier: "idf"`.
pub fn text_to_sparse_bm25(text: &str) -> (Vec<u32>, Vec<f32>) {
    let mut tf: BTreeMap<u32, u32> = BTreeMap::new();
    for tok in text
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| t.len() >= 2 && !is_stopword(t))
    {
        let idx = fnv1a_u32(tok.as_bytes()) & 0x000F_FFFF; // 1M sparse vocabulary slots
        *tf.entry(idx).or_insert(0) += 1;
    }
    let mut indices = Vec::with_capacity(tf.len());
    let mut values = Vec::with_capacity(tf.len());
    for (idx, count) in tf {
        indices.push(idx);
        values.push(1.0 + (count as f32).ln());
    }
    (indices, values)
}

fn fnv1a_u32(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in bytes {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// Deterministic UUIDv4-formatted point ID from SHA-256 so re-indexing the same chunk is idempotent.
pub fn deterministic_uuid(seed: &str) -> String {
    let hash = digest::digest(&digest::SHA256, seed.as_bytes());
    let b = hash.as_ref();
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        (b[6] & 0x0f) | 0x40,
        b[7],
        (b[8] & 0x3f) | 0x80,
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

fn is_stopword(t: &str) -> bool {
    matches!(
        t,
        "the"
            | "and"
            | "for"
            | "with"
            | "that"
            | "this"
            | "from"
            | "have"
            | "are"
            | "was"
            | "were"
            | "will"
            | "into"
            | "not"
            | "but"
            | "all"
            | "any"
            | "has"
            | "had"
            | "their"
            | "there"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_bm25_and_uuid_are_deterministic() {
        let (idx1, val1) = text_to_sparse_bm25("LightOnOCR-3 and GLM-OCR parse complex tables");
        let (idx2, val2) = text_to_sparse_bm25("LightOnOCR-3 and GLM-OCR parse complex tables");
        assert_eq!(idx1, idx2);
        assert_eq!(val1, val2);
        assert!(!idx1.is_empty());

        let u1 = deterministic_uuid("https://example.org/doc#0");
        let u2 = deterministic_uuid("https://example.org/doc#0");
        assert_eq!(u1, u2);
        assert_eq!(u1.len(), 36);
    }
}
