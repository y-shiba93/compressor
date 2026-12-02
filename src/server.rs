use axum::{
    body::{Body, HttpBody},
    extract::{rejection::QueryRejection, Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use image_compressor::{convert_image, optimize_image, replace_image_color, ConvertOptions, ImageResult, OptimizeOptions, ReplaceColorOptions};
use serde::Deserialize;
use std::sync::Arc;
use tokio::sync::Semaphore;

pub const MAX_UPLOAD_BYTES: usize = 50 * 1024 * 1024;

/// Limits live CPU jobs, including jobs whose HTTP client has disconnected.
pub fn router() -> Router {
    router_with_concurrency(std::thread::available_parallelism().map_or(1, |n| n.get().min(2)))
}

pub fn router_with_concurrency(concurrency: usize) -> Router {
    Router::new()
        .route("/", get(|| async { asset(include_bytes!("../public/index.html"), "text/html; charset=utf-8") }))
        .route("/styles.css", get(|| async { asset(include_bytes!("../public/styles.css"), "text/css; charset=utf-8") }))
        .route("/app.js", get(|| async { asset(include_bytes!("../public/app.js"), "text/javascript; charset=utf-8") }))
        .route("/favicon.webp", get(|| async { asset(include_bytes!("../public/favicon.webp"), "image/webp") }))
        .route("/api/health", get(|| async { Json(serde_json::json!({"ok": true})) }))
        .route("/api/compress", post(process))
        .route("/api/convert", post(process))
        .route("/api/replace-color", post(process))
        .fallback(|| async { failure(StatusCode::NOT_FOUND, "Not found") })
        .method_not_allowed_fallback(|| async { failure(StatusCode::NOT_FOUND, "Not found") })
        .with_state(Arc::new(Semaphore::new(concurrency.max(1))))
}

fn asset(bytes: &'static [u8], mime: &'static str) -> Response {
    ([(header::CONTENT_TYPE, mime)], bytes).into_response()
}

fn failure(status: StatusCode, message: impl ToString) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json; charset=utf-8")], Json(serde_json::json!({"error": message.to_string()}))).into_response()
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Parameters {
    filename: Option<String>,
    format: Option<String>,
    source_color: Option<String>,
    target_color: Option<String>,
    tolerance: Option<String>,
}

async fn process(
    State(semaphore): State<Arc<Semaphore>>,
    query: Result<Query<Parameters>, QueryRejection>,
    request: Request,
) -> Response {
    let params = match query {
        Ok(Query(params)) => params,
        Err(error) => return failure(StatusCode::BAD_REQUEST, error),
    };
    let path = request.uri().path().to_owned();
    let nonempty = |value: &Option<String>| value.as_ref().is_some_and(|s| !s.is_empty());
    let missing = match path.as_str() {
        "/api/convert" if !nonempty(&params.filename) || !nonempty(&params.format) => Some("filenameとformatが必要です"),
        "/api/replace-color" if !nonempty(&params.filename) || !nonempty(&params.source_color) || !nonempty(&params.target_color) => Some("filename、sourceColor、targetColorが必要です"),
        _ if !nonempty(&params.filename) => Some("filenameが必要です"),
        _ => None,
    };
    if let Some(message) = missing { return failure(StatusCode::BAD_REQUEST, message); }
    let tolerance = match params.tolerance.as_deref().unwrap_or("0").parse::<u8>() {
        Ok(value) if value <= 100 => value,
        _ if path != "/api/replace-color" => 0,
        _ => return failure(StatusCode::BAD_REQUEST, "toleranceは0〜100の整数で指定してください"),
    };
    if request.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).is_some_and(|size| size > MAX_UPLOAD_BYTES as u64) {
        return failure(StatusCode::PAYLOAD_TOO_LARGE, "画像は50MB以下にしてください");
    }
    // Acquire before buffering so waiting uploads do not retain 50 MiB each.
    let permit = match semaphore.acquire_owned().await {
        Ok(permit) => permit,
        Err(error) => return failure(StatusCode::BAD_REQUEST, error),
    };
    let mut body = request.into_body();
    let mut input = Vec::new();
    while let Some(frame) = std::future::poll_fn(|cx| std::pin::Pin::new(&mut body).poll_frame(cx)).await {
        let frame = match frame {
            Ok(frame) => frame,
            Err(error) => return failure(StatusCode::BAD_REQUEST, error),
        };
        if let Ok(data) = frame.into_data() {
            if data.len() > MAX_UPLOAD_BYTES - input.len() {
                return failure(StatusCode::PAYLOAD_TOO_LARGE, "画像は50MB以下にしてください");
            }
            input.extend_from_slice(&data);
        }
    }
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let filename = params.filename.as_deref().unwrap_or_default();
        match path.as_str() {
            "/api/convert" => convert_image(&input, filename, params.format.as_deref().unwrap_or_default(), &ConvertOptions::default()),
            "/api/replace-color" => replace_image_color(&input, filename, &ReplaceColorOptions {
                source_color: params.source_color.unwrap_or_default(),
                target_color: params.target_color.unwrap_or_default(),
                tolerance,
                output_format: params.format.unwrap_or_else(|| "png".into()),
                ..Default::default()
            }),
            _ => optimize_image(&input, filename, &OptimizeOptions::default()),
        }
    }).await;
    match result {
        Ok(Ok(result)) => image_response(result),
        Ok(Err(error)) => failure(StatusCode::BAD_REQUEST, error),
        Err(error) => failure(StatusCode::BAD_REQUEST, error),
    }
}

// JavaScript encodeURIComponent: unlike form encoding, spaces are %20, not +.
pub fn encode_uri_component(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(byte as char);
        } else {
            use std::fmt::Write;
            write!(encoded, "%{byte:02X}").expect("writing to String cannot fail");
        }
    }
    encoded
}

fn image_response(result: ImageResult) -> Response {
    // JS's non-Unicode regex replaces each UTF-16 code unit separately.
    let fallback: String = result.filename.encode_utf16().map(|c| {
        if c <= 127 && ((c as u8).is_ascii_alphanumeric() || b"._-".contains(&(c as u8))) { char::from(c as u8) } else { '_' }
    }).collect();
    let encoded = encode_uri_component(&result.filename);
    let mut headers = vec![
        ("content-type", result.mime_type),
        ("content-disposition", format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")),
        ("content-length", result.output_bytes.to_string()),
        ("x-output-filename", encoded),
        ("x-original-bytes", result.original_bytes.to_string()),
        ("x-output-bytes", result.output_bytes.to_string()),
    ];
    let mut exposed = "x-output-filename,x-original-bytes,x-output-bytes".to_owned();
    if let Some(value) = result.optimized {
        headers.push(("x-image-optimized", value.to_string()));
        headers.push(("x-target-reached", result.target_reached.unwrap_or(false).to_string()));
        exposed.push_str(",x-image-optimized,x-target-reached");
    }
    if let Some(value) = result.matched_pixels {
        headers.push(("x-matched-pixels", value.to_string()));
        exposed.push_str(",x-matched-pixels");
    }
    headers.push(("access-control-expose-headers", exposed));
    let mut response = Response::new(Body::from(result.buffer));
    for (name, value) in headers {
        match HeaderValue::from_str(&value) {
            Ok(value) => { response.headers_mut().insert(name, value); }
            Err(error) => return failure(StatusCode::BAD_REQUEST, error),
        }
    }
    response
}

pub async fn serve(host: &str, port: u16) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind((host, port)).await?;
    println!("画像圧縮・変換UI: http://{}", listener.local_addr()?);
    axum::serve(listener, router()).with_graceful_shutdown(async { let _ = tokio::signal::ctrl_c().await; }).await
}
