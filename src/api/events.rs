//! SSE 实时事件流接口（按项目严格隔离）。

use std::convert::Infallible;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;

use crate::api::auth::require_admin;
use crate::error::AppResult;
use crate::service::charter;
use crate::state::AppState;

/// `GET /p/{project_id}/events` — 订阅指定项目的实时任务/会话/章程变更事件。
pub async fn project_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<String>,
) -> AppResult<Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>>> {
    require_admin(&headers, &state)?;
    let _ = charter::get_project(&state, &project_id).await?;

    let rx = state.events.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(move |msg| match msg {
        Ok(event) if event.project_id() == project_id => {
            let json = serde_json::to_string(&event).ok()?;
            Some(Ok(Event::default().data(json)))
        }
        _ => None,
    });

    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}
