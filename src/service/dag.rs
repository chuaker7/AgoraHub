//! 串并行 DAG 拆解与有向图环检测服务。

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use crate::domain::{NewTaskInput, Task, TaskStatus};
use crate::error::{AppError, AppResult};
use crate::repo::{project_repo, task_repo};
use crate::state::{AppState, ServerEvent};

/// 批量拆解并追加串并行任务节点（规划即就绪：前置为空或前置均已 DONE 的节点直接进入 READY）。
pub async fn propose_subtasks(
    state: &AppState,
    project_id: &str,
    inputs: Vec<NewTaskInput>,
) -> AppResult<Vec<Task>> {
    if inputs.is_empty() {
        return Err(AppError::BadRequest("任务列表不能为空".into()));
    }

    let now = state.now_ms();
    let created = {
        let _guard = state.write_lock.lock().await;

        project_repo::find_by_id(&state.db, project_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("项目 {project_id} 不存在")))?;

        let existing = task_repo::list_by_project(&state.db, project_id).await?;
        let mut graph: HashMap<String, Vec<String>> = HashMap::new();
        let mut done_set: HashSet<String> = HashSet::new();

        for t in &existing {
            graph.insert(t.id.clone(), t.deps.clone());
            if t.status == TaskStatus::Done {
                done_set.insert(t.id.clone());
            }
        }

        // 先规范化并检查批次内 ID 唯一性
        let mut batch_tasks: Vec<Task> = Vec::with_capacity(inputs.len());
        let mut batch_ids: HashSet<String> = HashSet::new();
        for item in inputs {
            let title = item.title.trim();
            if title.is_empty() {
                return Err(AppError::BadRequest("任务标题不能为空".into()));
            }
            let id = match item.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(custom) => custom.to_string(),
                None => Uuid::now_v7().to_string(),
            };
            if graph.contains_key(&id) || !batch_ids.insert(id.clone()) {
                return Err(AppError::BadRequest(format!("任务 ID 重复或已存在：{id}")));
            }
            if item.deps.iter().any(|d| d == &id) {
                return Err(AppError::BadRequest(format!("任务 {id} 不能依赖自身")));
            }
            graph.insert(id.clone(), item.deps.clone());

            batch_tasks.push(Task {
                id,
                project_id: project_id.to_string(),
                title: title.to_string(),
                instruction: item.instruction,
                human_prompt: item.human_prompt,
                instruction_version: 1,
                deps: item.deps,
                status: TaskStatus::Blocked, // 环检测后计算真实初始状态
                assignee: None,
                dispatch_token: None,
                lock_epoch: 0,
                dispatched_at: None,
                role_hint: item.role_hint,
                scope_hint: item.scope_hint,
                priority: item.priority,
                lease_until: None,
                lease_remaining: None,
                lease_paused_at: None,
                attempts: 0,
                fail_reason: None,
                output_artifact_key: None,
                created_at: now,
                updated_at: now,
            });
        }

        // 校验全部前置依赖均存在于当前项目（已有任务或本批次）
        for t in &batch_tasks {
            for dep in &t.deps {
                if !graph.contains_key(dep) {
                    return Err(AppError::BadRequest(format!(
                        "任务 {} 引用了不存在的前置依赖 {}",
                        t.id, dep
                    )));
                }
            }
        }

        // 三色 DFS 环检测：确保合并后的项目 DAG 严格无环
        detect_cycle(&graph)?;

        // 计算新任务初始状态（前置为空或均已完成 → READY；否则 BLOCKED）
        for t in &mut batch_tasks {
            let ready = t.deps.iter().all(|d| done_set.contains(d));
            t.status = if ready {
                TaskStatus::Ready
            } else {
                TaskStatus::Blocked
            };
        }

        task_repo::insert_tasks(&state.db, &batch_tasks).await?;
        batch_tasks
    };

    for t in &created {
        state.publish_event(ServerEvent::TaskUpdated {
            project_id: t.project_id.clone(),
            task_id: t.id.clone(),
            status: t.status.as_str().to_string(),
            assignee: t.assignee.clone(),
            lock_epoch: t.lock_epoch,
        });
    }

    Ok(created)
}

/// 新建单个任务节点（复用意图完整的环检测与状态计算）。
pub async fn create_task(
    state: &AppState,
    project_id: &str,
    input: NewTaskInput,
) -> AppResult<Task> {
    let mut created = propose_subtasks(state, project_id, vec![input]).await?;
    created
        .pop()
        .ok_or_else(|| AppError::Internal("创建任务未返回结果".into()))
}

/// 列出项目全部任务。
pub async fn list_tasks(state: &AppState, project_id: &str) -> AppResult<Vec<Task>> {
    project_repo::find_by_id(&state.db, project_id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("项目 {project_id} 不存在")))?;
    Ok(task_repo::list_by_project(&state.db, project_id).await?)
}

/// 查询项目内可自由认领的 READY 任务。
pub async fn list_available_tasks(
    state: &AppState,
    project_id: &str,
    limit: i64,
) -> AppResult<Vec<Task>> {
    let limit = limit.clamp(1, 100);
    Ok(task_repo::list_ready_available(&state.db, project_id, limit).await?)
}

/// 三色 DFS 环检测（0=未访问, 1=访问中, 2=已完成）。
fn detect_cycle(graph: &HashMap<String, Vec<String>>) -> AppResult<()> {
    let mut color: HashMap<&str, u8> = HashMap::with_capacity(graph.len());

    fn dfs<'a>(
        node: &'a str,
        graph: &'a HashMap<String, Vec<String>>,
        color: &mut HashMap<&'a str, u8>,
    ) -> Result<(), String> {
        color.insert(node, 1);
        if let Some(deps) = graph.get(node) {
            for dep in deps {
                match color.get(dep.as_str()).copied().unwrap_or(0) {
                    1 => return Err(format!("{node} -> {dep}")),
                    0 => dfs(dep.as_str(), graph, color)?,
                    _ => {}
                }
            }
        }
        color.insert(node, 2);
        Ok(())
    }

    for key in graph.keys() {
        if color.get(key.as_str()).copied().unwrap_or(0) == 0
            && let Err(edge) = dfs(key.as_str(), graph, &mut color)
        {
            return Err(AppError::BadRequest(format!(
                "任务依赖存在环路（{edge}），已拒绝写入"
            )));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 环检测能识别二元与三元环() {
        let mut g = HashMap::new();
        g.insert("A".into(), vec!["B".into()]);
        g.insert("B".into(), vec!["C".into()]);
        g.insert("C".into(), vec!["A".into()]);
        assert!(detect_cycle(&g).is_err());

        let mut ok = HashMap::new();
        ok.insert("A".into(), vec![]);
        ok.insert("B".into(), vec!["A".into()]);
        ok.insert("C".into(), vec!["A".into(), "B".into()]);
        assert!(detect_cycle(&ok).is_ok());
    }
}
