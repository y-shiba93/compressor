#[allow(dead_code)]
#[path = "../src/server.rs"]
mod server;

use axum::{body::Body, http::{Request, StatusCode}, response::Response};
use http_body_util::{BodyExt, Full};
use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use std::io::Cursor;
use tower::ServiceExt;

fn png() -> Vec<u8> {
    let mut output = Cursor::new(Vec::new());
    DynamicImage::ImageRgba8(RgbaImage::from_pixel(32, 24, Rgba([221, 107, 69, 255])))
        .write_to(&mut output, ImageFormat::Png).unwrap();
    output.into_inner()
}

async fn request(method: &str, uri: &str, body: impl Into<Body>) -> Response {
    server::router().oneshot(Request::builder().method(method).uri(uri).body(body.into()).unwrap()).await.unwrap()
}

async fn bytes(response: Response) -> Vec<u8> {
    response.into_body().collect().await.unwrap().to_bytes().to_vec()
}

async fn assert_error(response: Response, status: StatusCode) {
    assert_eq!(response.status(), status);
    assert_eq!(response.headers()["content-type"], "application/json; charset=utf-8");
    let value: serde_json::Value = serde_json::from_slice(&bytes(response).await).unwrap();
    assert!(value["error"].as_str().is_some_and(|s| !s.is_empty()));
}

#[tokio::test]
async fn embedded_assets_health_and_not_found() {
    for (path, mime, expected) in [
        ("/", "text/html; charset=utf-8", include_bytes!("../public/index.html").as_slice()),
        ("/styles.css", "text/css; charset=utf-8", include_bytes!("../public/styles.css").as_slice()),
        ("/app.js", "text/javascript; charset=utf-8", include_bytes!("../public/app.js").as_slice()),
        ("/favicon.webp", "image/webp", include_bytes!("../public/favicon.webp").as_slice()),
    ] {
        let response = request("GET", &format!("{path}?cache=1"), Body::empty()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], mime);
        assert_eq!(bytes(response).await, expected);
    }
    let html = String::from_utf8(bytes(request("GET", "/", Body::empty()).await).await).unwrap();
    for text in ["画像を、投稿にちょうどいい軽さへ", "data-mode=\"convert\"", "data-mode=\"color\"", "id=\"conversion-options\"", "id=\"color-options\"", "href=\"/favicon.webp\""] {
        assert!(html.contains(text), "missing UI marker: {text}");
    }
    let health = request("GET", "/api/health", Body::empty()).await;
    assert_eq!(health.status(), StatusCode::OK);
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes(health).await).unwrap(), serde_json::json!({"ok": true}));
    for (method, path) in [("GET", "/missing"), ("POST", "/"), ("GET", "/api/compress"), ("POST", "/api/health")] {
        assert_error(request(method, path, Body::empty()).await, StatusCode::NOT_FOUND).await;
    }
}

#[tokio::test]
async fn compression_conversion_and_color_replacement() {
    let input = png();
    for (path, mime, filename, format) in [
        ("/api/compress?filename=sample.png", "image/webp", "sample.webp", ImageFormat::WebP),
        ("/api/convert?filename=sample.png&format=jpeg", "image/jpeg", "sample.jpg", ImageFormat::Jpeg),
        ("/api/replace-color?filename=sample.png&sourceColor=%23dd6b45&targetColor=%23000000&tolerance=0&format=png", "image/png", "sample.color.png", ImageFormat::Png),
    ] {
        let response = request("POST", path, input.clone()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], mime);
        assert_eq!(response.headers()["x-output-filename"], filename);
        assert_eq!(response.headers()["x-original-bytes"], input.len().to_string());
        assert_eq!(response.headers()["content-disposition"], format!("attachment; filename=\"{filename}\"; filename*=UTF-8''{filename}"));
        let output_size: usize = response.headers()["x-output-bytes"].to_str().unwrap().parse().unwrap();
        assert_eq!(response.headers()["content-length"], output_size.to_string());
        let exposed = response.headers()["access-control-expose-headers"].to_str().unwrap();
        if path.starts_with("/api/compress") {
            assert_eq!(response.headers()["x-image-optimized"], "true");
            assert_eq!(response.headers()["x-target-reached"], "true");
            assert_eq!(exposed, "x-output-filename,x-original-bytes,x-output-bytes,x-image-optimized,x-target-reached");
        } else if path.starts_with("/api/replace-color") {
            assert_eq!(response.headers()["x-matched-pixels"], "768");
            assert_eq!(exposed, "x-output-filename,x-original-bytes,x-output-bytes,x-matched-pixels");
        } else {
            assert_eq!(exposed, "x-output-filename,x-original-bytes,x-output-bytes");
        }
        let output = bytes(response).await;
        assert_eq!(output.len(), output_size);
        assert_eq!(image::guess_format(&output).unwrap(), format);
        let decoded = image::load_from_memory(&output).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (32, 24));
        if path.starts_with("/api/replace-color") {
            assert_eq!(decoded.to_rgba8().get_pixel(0, 0).0, [0, 0, 0, 255]);
        }
    }
}

#[tokio::test]
async fn uri_encoding_and_passthrough_headers() {
    let filename = "料理 😀 !'()*.svg";
    let encoded = server::encode_uri_component(filename);
    assert_eq!(encoded, "%E6%96%99%E7%90%86%20%F0%9F%98%80%20!'()*.svg");
    let input = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>".to_vec();
    let response = request("POST", &format!("/api/compress?filename={encoded}"), input.clone()).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["x-output-filename"], encoded);
    assert_eq!(response.headers()["content-disposition"], format!("attachment; filename=\"___________.svg\"; filename*=UTF-8''{encoded}"));
    assert_eq!(response.headers()["x-image-optimized"], "false");
    assert_eq!(bytes(response).await, input);
}

#[tokio::test]
async fn invalid_parameters_and_images_are_json_400() {
    for uri in [
        "/api/compress", "/api/compress?filename=", "/api/convert?filename=sample.png",
        "/api/convert?format=png", "/api/convert?filename=sample.png&format=bmp",
        "/api/replace-color?filename=sample.png", "/api/replace-color?filename=sample.png&sourceColor=bad&targetColor=%23000000",
        "/api/replace-color?filename=sample.png&sourceColor=%23dd6b45&targetColor=%23000000&tolerance=101",
        "/api/replace-color?filename=sample.png&sourceColor=%23dd6b45&targetColor=%23000000&tolerance=no",
    ] {
        assert_error(request("POST", uri, png()).await, StatusCode::BAD_REQUEST).await;
    }
    for input in [Vec::new(), b"not an image".to_vec()] {
        for uri in ["/api/compress?filename=sample.png", "/api/convert?filename=sample.png&format=png", "/api/replace-color?filename=sample.png&sourceColor=%23dd6b45&targetColor=%23000000"] {
            assert_error(request("POST", uri, input.clone()).await, StatusCode::BAD_REQUEST).await;
        }
    }
}

#[tokio::test]
async fn upload_limit_is_json_413_with_and_without_content_length() {
    for path in ["/api/compress?filename=x.png", "/api/convert?filename=x.png&format=png", "/api/replace-color?filename=x.png&sourceColor=%23000000&targetColor=%23ffffff"] {
        let response = server::router().oneshot(Request::builder().method("POST").uri(path)
            .header("content-length", server::MAX_UPLOAD_BYTES + 1).body(Body::empty()).unwrap()).await.unwrap();
        assert_error(response, StatusCode::PAYLOAD_TOO_LARGE).await;
    }
    let body = Full::new(axum::body::Bytes::from(vec![0; server::MAX_UPLOAD_BYTES + 1]));
    assert_error(request("POST", "/api/compress?filename=x.svg", Body::new(body)).await, StatusCode::PAYLOAD_TOO_LARGE).await;
    // Exactly 50 MiB is accepted, not rejected by an off-by-one check.
    let response = request("POST", "/api/compress?filename=x.svg", vec![b' '; server::MAX_UPLOAD_BYTES]).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(bytes(response).await.len(), server::MAX_UPLOAD_BYTES);
}

#[tokio::test]
async fn single_permit_is_released_after_errors_and_success() {
    let app = server::router_with_concurrency(1);
    let requests = (0..4).map(|i| {
        let app = app.clone();
        tokio::spawn(async move {
            app.oneshot(Request::builder().method("POST").uri("/api/convert?filename=x.png&format=png")
                .body(Body::from(if i % 2 == 0 { png() } else { vec![] })).unwrap()).await.unwrap().status()
        })
    }).collect::<Vec<_>>();
    for (i, job) in requests.into_iter().enumerate() {
        let status = tokio::time::timeout(std::time::Duration::from_secs(10), job).await.unwrap().unwrap();
        assert_eq!(status, if i % 2 == 0 { StatusCode::OK } else { StatusCode::BAD_REQUEST });
    }
}
