//! 内嵌前端静态资源路由（零外部依赖，直接编译进单二进制产物）。

use axum::Router;
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use axum::routing::get;

use crate::state::AppState;

const INDEX_HTML: &str = include_str!("../../frontend/index.html");
const TOKENS_CSS: &str = include_str!("../../frontend/tokens.css");
const APP_JS: &str = include_str!("../../frontend/app.js");

fn asset_response(content_type: &'static str, body: &'static str) -> Response {
    (StatusCode::OK, [(CONTENT_TYPE, content_type)], body).into_response()
}

async fn index_html() -> Response {
    asset_response("text/html; charset=utf-8", INDEX_HTML)
}

async fn tokens_css() -> Response {
    asset_response("text/css; charset=utf-8", TOKENS_CSS)
}

async fn app_js() -> Response {
    asset_response("application/javascript; charset=utf-8", APP_JS)
}

/// 组装前端页面与静态资源路由。
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(index_html))
        .route("/login", get(index_html))
        .route("/p/{project_id}", get(index_html))
        .route("/assets/tokens.css", get(tokens_css))
        .route("/assets/app.js", get(app_js))
}
