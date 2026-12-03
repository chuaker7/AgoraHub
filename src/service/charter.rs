//! 项目创建与章程治理服务。

use uuid::Uuid;

use crate::domain::{CharterRevision, Project, ProjectSummary};
use crate::error::{AppError, AppResult};
use crate::repo::project_repo;
use crate::state::{AppState, ServerEvent};

/// 创建新的独立协同项目，生成唯一 UUIDv7 ID 与独立 `access_token`。
pub async fn create_project(
    state: &AppState,
    name: &str,
    charter_content: &str,
) -> AppResult<Project> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(AppError::BadRequest("项目名称不能为空".into()));
    }

    let now = state.now_ms();
    let project = Project {
        id: Uuid::now_v7().to_string(),
        name: trimmed.to_string(),
        charter_content: charter_content.to_string(),
        charter_version: 1,
        access_token: format!("prj_{}", Uuid::new_v4().simple()),
        created_at: now,
        updated_at: now,
    };

    {
        let _guard = state.write_lock.lock().await;
        project_repo::insert_project(&state.db, &project, "HUMAN:admin").await?;
    }

    Ok(project)
}

/// 列出全部独立项目摘要。
pub async fn list_projects(state: &AppState) -> AppResult<Vec<ProjectSummary>> {
    Ok(project_repo::list_project_summaries(&state.db).await?)
}

/// 获取单个项目详情。
pub async fn get_project(state: &AppState, project_id: &str) -> AppResult<Project> {
    project_repo::find_by_id(&state.db, project_id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("项目 {project_id} 不存在")))
}

/// 按项目令牌查找项目（供接口鉴权）。
pub async fn find_by_token(state: &AppState, token: &str) -> AppResult<Option<Project>> {
    Ok(project_repo::find_by_token(&state.db, token).await?)
}

/// 更新项目章程：版本号递增 + 记录修订历史 + 广播 CharterUpdated。
pub async fn update_charter(
    state: &AppState,
    project_id: &str,
    new_content: &str,
    editor_name: &str,
) -> AppResult<Project> {
    let now = state.now_ms();
    let updated = {
        let _guard = state.write_lock.lock().await;
        project_repo::update_charter_and_revision(
            &state.db,
            project_id,
            new_content,
            editor_name,
            now,
        )
        .await?
    };

    let project = updated.ok_or_else(|| AppError::NotFound(format!("项目 {project_id} 不存在")))?;

    state.publish_event(ServerEvent::CharterUpdated {
        project_id: project.id.clone(),
        version: project.charter_version,
    });

    Ok(project)
}

/// 查询某项目的章程变更历史。
pub async fn list_revisions(state: &AppState, project_id: &str) -> AppResult<Vec<CharterRevision>> {
    let _ = get_project(state, project_id).await?;
    Ok(project_repo::list_charter_revisions(&state.db, project_id).await?)
}
