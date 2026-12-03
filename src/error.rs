//! 应用级错误类型与 HTTP 映射。
//!
//! 错误响应体与开发方案 §7.2 的信封保持一致：
//! `{"ok": false, "error": {"code": "...", "message": "..."}}`

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

/// 应用统一错误类型。
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("数据库错误：{0}")]
    Database(#[from] sqlx::Error),

    #[error("迁移失败：{0}")]
    Migration(#[from] sqlx::migrate::MigrateError),

    #[error("资源不存在：{0}")]
    NotFound(String),

    #[error("未授权：{0}")]
    Unauthorized(String),

    #[error("禁止访问：{0}")]
    Forbidden(String),

    #[error("请求参数错误：{0}")]
    BadRequest(String),

    #[error("冲突：{0}")]
    Conflict(String),

    #[error("独占令牌已失效：{0}")]
    TokenRevoked(String),

    #[error("配置错误：{0}")]
    Config(#[from] crate::config::ConfigError),

    #[error("内部错误：{0}")]
    Internal(String),
}

impl AppError {
    /// 对应的 HTTP 状态码。
    pub fn status(&self) -> StatusCode {
        match self {
            AppError::Database(_) | AppError::Migration(_) | AppError::Internal(_) => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
            AppError::NotFound(_) => StatusCode::NOT_FOUND,
            AppError::Unauthorized(_) => StatusCode::UNAUTHORIZED,
            AppError::Forbidden(_) => StatusCode::FORBIDDEN,
            AppError::BadRequest(_) | AppError::Config(_) => StatusCode::BAD_REQUEST,
            AppError::Conflict(_) | AppError::TokenRevoked(_) => StatusCode::CONFLICT,
        }
    }

    /// 稳定的机器可读错误码。
    pub fn code(&self) -> &'static str {
        match self {
            AppError::Database(_) => "database_error",
            AppError::Migration(_) => "migration_error",
            AppError::NotFound(_) => "not_found",
            AppError::Unauthorized(_) => "unauthorized",
            AppError::Forbidden(_) => "forbidden",
            AppError::BadRequest(_) => "bad_request",
            AppError::Conflict(_) => "conflict",
            AppError::TokenRevoked(_) => "token_revoked",
            AppError::Config(_) => "config_error",
            AppError::Internal(_) => "internal_error",
        }
    }
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = self.status();
        let code = self.code();
        let message = self.to_string();

        // 5xx 不向客户端泄漏内部细节，只记录日志；4xx 可以透出。
        if status.is_server_error() {
            tracing::error!(error = %message, "请求处理失败");
        }

        let body = if status.is_server_error() {
            json!({
                "ok": false,
                "error": { "code": code, "message": "服务器内部错误" }
            })
        } else {
            json!({
                "ok": false,
                "error": { "code": code, "message": message }
            })
        };

        (status, Json(body)).into_response()
    }
}

/// 便捷别名。
pub type AppResult<T> = Result<T, AppError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 状态码映射正确() {
        assert_eq!(
            AppError::NotFound("x".into()).status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            AppError::Unauthorized("x".into()).status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            AppError::Conflict("x".into()).status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            AppError::TokenRevoked("x".into()).status(),
            StatusCode::CONFLICT
        );
        assert_eq!(AppError::TokenRevoked("x".into()).code(), "token_revoked");
        assert_eq!(
            AppError::BadRequest("x".into()).status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            AppError::Forbidden("x".into()).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            AppError::Internal("x".into()).status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[test]
    fn 内部错误不泄漏细节() {
        let resp = AppError::Internal("磁盘路径 /secret/x 不可写".into()).into_response();
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
