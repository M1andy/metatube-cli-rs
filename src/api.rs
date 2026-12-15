/// HTTP client for MetaTube SDK backend API.
/// Communicates via REST with Bearer token auth (mirrors `route/auth.go`).
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use serde::Deserialize;
use tokio::sync::OnceCell;
use tracing::{debug, error, instrument, warn};

use crate::error::Error;

#[derive(Debug, Deserialize)]
struct ApiResponse<T> {
    data: Option<T>,
    error: Option<ApiErrorBody>,
}

#[derive(Debug, Deserialize)]
struct ApiErrorBody {
    code: u16,
    message: String,
}

/// Mirrors `model.MovieSearchResult`.
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct MovieSearchResult {
    pub id: String,
    pub number: String,
    pub title: String,
    pub provider: String,
    pub homepage: String,
    #[serde(default)]
    pub thumb_url: Option<String>,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub score: Option<f64>,
    #[serde(default)]
    pub actors: Vec<String>,
    #[serde(default)]
    pub release_date: Option<String>,
}

/// Mirrors `model.MovieInfo`.
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct MovieInfo {
    pub id: String,
    pub number: String,
    pub title: String,
    pub provider: String,
    pub homepage: String,
    #[serde(default)]
    pub actors: Vec<String>,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub maker: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub series: Option<String>,
}

/// Mirrors `model.ActorInfo`.
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct ActorInfo {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub homepage: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub images: Vec<String>,
}

/// Mirrors `model.ActorSearchResult`.
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct ActorSearchResult {
    pub id: String,
    pub name: String,
    pub provider: String,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub images: Vec<String>,
}

type ActorCache = Mutex<HashMap<String, Arc<OnceCell<Option<String>>>>>;

pub struct Client {
    inner: reqwest::Client,
    base_url: String,
    token: Option<String>,
    /// Per-process cache of resolved actress names (original → normalized).
    actor_cache: ActorCache,
}

impl Client {
    pub fn new(
        base_url: String,
        token: Option<String>,
        proxy: Option<&str>,
    ) -> Result<Self, Error> {
        let mut builder = reqwest::Client::builder().timeout(std::time::Duration::from_secs(120));
        if let Some(proxy_url) = proxy {
            let p = reqwest::Proxy::all(proxy_url)
                .map_err(|e| Error::ClientInit(format!("invalid proxy url: {}", e)))?;
            builder = builder.proxy(p);
        } else {
            builder = builder.no_proxy();
        }
        let inner = builder
            .build()
            .map_err(|e| Error::ClientInit(format!("failed to build reqwest client: {}", e)))?;
        Ok(Client {
            inner,
            base_url: base_url.trim_end_matches('/').to_string(),
            token,
            actor_cache: Mutex::new(HashMap::new()),
        })
    }

    fn request(&self, path: &str) -> reqwest::RequestBuilder {
        let url = format!("{}{}", self.base_url, path);
        let mut req = self
            .inner
            .get(&url)
            .header(CONTENT_TYPE, "application/json");
        if let Some(ref token) = self.token {
            req = req.header(AUTHORIZATION, format!("Bearer {}", token));
        }
        req
    }

    async fn get_data<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T, Error> {
        let mut last_err = None;
        for attempt in 0u32..3 {
            match self.get_data_once::<T>(path).await {
                Ok(data) => return Ok(data),
                Err(e) => {
                    let retryable = matches!(&e, Error::Http(_));
                    if !retryable || attempt >= 2 {
                        return Err(e);
                    }
                    last_err = Some(e);
                    let delay_secs = 1u64 << attempt;
                    warn!("请求失败，{}秒后重试 ({}/3)...", delay_secs, attempt + 1);
                    tokio::time::sleep(std::time::Duration::from_secs(delay_secs)).await;
                }
            }
        }
        Err(last_err.unwrap())
    }

    async fn get_data_once<T: for<'de> Deserialize<'de>>(&self, path: &str) -> Result<T, Error> {
        let response = match self.request(path).send().await {
            Ok(r) => r,
            Err(e) => {
                error!("⚠ 网络请求失败，请检查网络连接");
                return Err(e.into());
            }
        };
        let status = response.status();
        if !status.is_success() {
            if let Ok(body) = response.json::<ApiResponse<T>>().await {
                if let Some(e) = body.error {
                    return Err(Error::Api {
                        code: e.code,
                        message: e.message,
                    });
                }
            }
            return Err(Error::Api {
                code: status.as_u16(),
                message: status.to_string(),
            });
        }
        let body: ApiResponse<T> = response.json().await?;
        if let Some(e) = body.error {
            return Err(Error::Api {
                code: e.code,
                message: e.message,
            });
        }
        body.data.ok_or_else(|| Error::Api {
            code: 500,
            message: "empty data".into(),
        })
    }

    /// Search for a movie by keyword. Returns the first result.
    #[instrument(skip(self), fields(keyword = %keyword))]
    pub async fn search_movie(&self, keyword: &str) -> Result<MovieSearchResult, Error> {
        let path = format!(
            "/v1/movies/search?q={}&fallback=true",
            urlencoding::encode(keyword)
        );
        debug!("→ 搜索影片: {}", keyword);
        let results: Vec<MovieSearchResult> = self.get_data(&path).await?;
        results
            .into_iter()
            .next()
            .ok_or_else(|| Error::NoResults(keyword.to_string()))
    }

    /// Get full movie info by provider and ID.
    #[instrument(skip(self), fields(provider = %provider, id = %id))]
    pub async fn get_movie_info(&self, provider: &str, id: &str) -> Result<MovieInfo, Error> {
        let path = format!(
            "/v1/movies/{}/{}?lazy=false",
            urlencoding::encode(provider),
            urlencoding::encode(id)
        );
        // trace only - too verbose for debug
        self.get_data(&path).await
    }

    /// Get actor info from Gfriends for name normalization.
    #[instrument(skip(self), fields(name = %name))]
    pub async fn get_gfriends_actor(&self, name: &str) -> Result<ActorInfo, Error> {
        let path = format!("/v1/actors/gfriends/{}", urlencoding::encode(name));
        // trace only - too verbose for debug
        self.get_data(&path).await
    }

    /// Search actors by name, asking the server to apply the SDK's
    /// actor name normalization for this request
    /// (`is_actor_name_normalization=true`).
    #[instrument(skip(self), fields(keyword = %keyword))]
    pub async fn search_actor(&self, keyword: &str) -> Result<Vec<ActorSearchResult>, Error> {
        let path = format!(
            "/v1/actors/search?q={}&fallback=true&is_actor_name_normalization=true",
            urlencoding::encode(keyword)
        );
        debug!("→ 搜索演员: {}", keyword);
        self.get_data(&path).await
    }

    /// Resolve an actress name to her canonical stage name via the
    /// SDK's actor name normalization: exact gfriends match first
    /// (cheap, canonical by construction), then a full actor search
    /// whose results are normalized server-side (alias → gfriends
    /// canonical name > Japanese alias > format-normalized name).
    /// Falls back to the original name when both lookups fail.
    #[instrument(skip(self), fields(name = %name))]
    pub async fn normalize_actor_name(&self, name: &str) -> String {
        // 锁只保护索引；同名并发查询共享一次请求，不同演员互不阻塞。
        let entry = {
            let mut cache = self.actor_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.entry(name.to_owned()).or_default().clone()
        };
        let resolved = entry.get_or_init(|| self.resolve_actor(name)).await;
        if let Some(canonical) = resolved {
            return canonical.clone();
        }
        // 未命中时允许后续重试，避免旧请求删除刚创建的新条目。
        let mut cache = self.actor_cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache
            .get(name)
            .is_some_and(|current| Arc::ptr_eq(current, &entry))
        {
            cache.remove(name);
        }
        name.to_owned()
    }

    async fn resolve_actor(&self, name: &str) -> Option<String> {
        if let Ok(info) = self.get_gfriends_actor(name).await {
            debug!("→ 演员标准化(gfriends): {} → {}", name, info.name);
            return Some(info.name);
        }
        if let Ok(results) = self.search_actor(name).await {
            if let Some(actor) = results.into_iter().next() {
                debug!("→ 演员标准化(SDK): {} → {}", name, actor.name);
                return Some(actor.name);
            }
        }
        warn!("→ 演员未标准化: {}, 使用原始名称", name);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{ActorInfo, ActorSearchResult, Client, MovieInfo, MovieSearchResult};

    #[test]
    fn test_urlencode() {
        assert_eq!(urlencoding::encode("hello world"), "hello%20world");
        assert_eq!(urlencoding::encode("no_spaces"), "no_spaces");
        assert_eq!(urlencoding::encode(""), "");
    }

    #[test]
    fn test_urlencode_special_chars() {
        assert_eq!(urlencoding::encode("你好"), "%E4%BD%A0%E5%A5%BD");
        assert_eq!(urlencoding::encode("a+b"), "a%2Bb");
        assert_eq!(urlencoding::encode("a/b"), "a%2Fb");
        assert_eq!(urlencoding::encode("ABP-030 @test"), "ABP-030%20%40test");
    }

    #[test]
    fn test_deserialize_movie_search_result_minimal() {
        let json = r#"{
            "id": "ssis00123",
            "number": "SSIS-123",
            "title": "Test Title",
            "provider": "fanza",
            "homepage": "https://example.com"
        }"#;
        let result: MovieSearchResult = serde_json::from_str(json).unwrap();
        assert_eq!(result.id, "ssis00123");
        assert_eq!(result.number, "SSIS-123");
        assert_eq!(result.title, "Test Title");
        assert_eq!(result.provider, "fanza");
        assert_eq!(result.homepage, "https://example.com");
        assert!(result.thumb_url.is_none());
        assert!(result.cover_url.is_none());
        assert!(result.score.is_none());
        assert!(result.actors.is_empty());
        assert!(result.release_date.is_none());
    }

    #[test]
    fn test_deserialize_movie_search_result_full() {
        let json = r#"{
            "id": "midv005",
            "number": "MIDV-005",
            "title": "Another Title",
            "provider": "fanza",
            "homepage": "https://example.com/2",
            "thumb_url": "https://img.example.com/thumb.jpg",
            "cover_url": "https://img.example.com/cover.jpg",
            "score": 4.5,
            "actors": ["actress1", "actress2"],
            "release_date": "2023-01-15"
        }"#;
        let result: MovieSearchResult = serde_json::from_str(json).unwrap();
        assert_eq!(
            result.thumb_url.unwrap(),
            "https://img.example.com/thumb.jpg"
        );
        assert_eq!(
            result.cover_url.unwrap(),
            "https://img.example.com/cover.jpg"
        );
        assert_eq!(result.score.unwrap(), 4.5);
        assert_eq!(result.actors.len(), 2);
        assert_eq!(result.release_date.unwrap(), "2023-01-15");
    }

    #[test]
    fn test_deserialize_movie_info_full() {
        let json = r#"{
            "id": "ssis00123",
            "number": "SSIS-123",
            "title": "Movie Info Title",
            "provider": "fanza",
            "homepage": "https://example.com",
            "actors": ["actress_a", "actress_b"],
            "genres": ["genre1", "genre2"],
            "maker": "S1",
            "label": "S1 NO.1 STYLE",
            "series": "Series Name"
        }"#;
        let info: MovieInfo = serde_json::from_str(json).unwrap();
        assert_eq!(info.actors.len(), 2);
        assert_eq!(info.genres.len(), 2);
        assert_eq!(info.maker.unwrap(), "S1");
        assert_eq!(info.label.unwrap(), "S1 NO.1 STYLE");
        assert_eq!(info.series.unwrap(), "Series Name");
    }

    #[test]
    fn test_deserialize_movie_info_minimal() {
        let json = r#"{
            "id": "test001",
            "number": "TEST-001",
            "title": "Minimal",
            "provider": "test",
            "homepage": "https://example.com"
        }"#;
        let info: MovieInfo = serde_json::from_str(json).unwrap();
        assert!(info.actors.is_empty());
        assert!(info.genres.is_empty());
        assert!(info.maker.is_none());
        assert!(info.label.is_none());
        assert!(info.series.is_none());
    }

    #[test]
    fn test_deserialize_actor_info_full() {
        let json = r#"{
            "id": "actor_001",
            "name": "Actress Name",
            "provider": "gfriends",
            "homepage": "https://example.com/actor",
            "aliases": ["alias1", "alias2"],
            "images": ["https://img.example.com/1.jpg"]
        }"#;
        let actor: ActorInfo = serde_json::from_str(json).unwrap();
        assert_eq!(actor.id, "actor_001");
        assert_eq!(actor.name, "Actress Name");
        assert_eq!(actor.provider, "gfriends");
        assert_eq!(actor.homepage, "https://example.com/actor");
        assert_eq!(actor.aliases.len(), 2);
        assert_eq!(actor.images.len(), 1);
    }

    #[test]
    fn test_deserialize_actor_info_minimal() {
        let json = r#"{
            "id": "actor_001",
            "name": "Actress Name",
            "provider": "gfriends",
            "homepage": "https://example.com"
        }"#;
        let actor: ActorInfo = serde_json::from_str(json).unwrap();
        assert!(actor.aliases.is_empty());
        assert!(actor.images.is_empty());
    }

    #[test]
    fn test_deserialize_actor_search_result_full() {
        let json = r#"{
            "id": "1038854",
            "name": "深田えいみ",
            "provider": "av-league",
            "homepage": "https://www.av-league.com/actor/1038854",
            "aliases": ["Eimi Fukada", "ふかだえいみ"],
            "images": ["https://img.example.com/1.jpg"]
        }"#;
        let result: ActorSearchResult = serde_json::from_str(json).unwrap();
        assert_eq!(result.id, "1038854");
        assert_eq!(result.name, "深田えいみ");
        assert_eq!(result.provider, "av-league");
        assert_eq!(result.aliases.len(), 2);
        assert_eq!(result.images.len(), 1);
    }

    #[test]
    fn test_deserialize_actor_search_result_minimal() {
        let json = r#"{
            "id": "1038854",
            "name": "深田えいみ",
            "provider": "gfriends"
        }"#;
        let result: ActorSearchResult = serde_json::from_str(json).unwrap();
        assert_eq!(result.name, "深田えいみ");
        assert_eq!(result.homepage, "");
        assert!(result.aliases.is_empty());
        assert!(result.images.is_empty());
    }

    #[test]
    fn test_client_new_base_url_trim() {
        let client = Client::new("http://localhost:8080/".to_string(), None, None).unwrap();
        assert_eq!(client.base_url, "http://localhost:8080");

        let client = Client::new("http://localhost:8080".to_string(), None, None).unwrap();
        assert_eq!(client.base_url, "http://localhost:8080");
    }

    #[test]
    fn test_client_new_invalid_proxy() {
        let result = Client::new("http://localhost".to_string(), None, Some("not a url"));
        assert!(result.is_err());
    }

    #[test]
    fn test_client_request_auth_header() {
        let client =
            Client::new("http://localhost".to_string(), Some("mytoken".into()), None).unwrap();
        let req = client.request("/test");
        let headers = req.build().unwrap().headers().get("authorization").cloned();
        assert!(headers.is_some());

        let client = Client::new("http://localhost".to_string(), None, None).unwrap();
        let req = client.request("/test");
        let headers = req.build().unwrap().headers().get("authorization").cloned();
        assert!(headers.is_none());
    }
}
