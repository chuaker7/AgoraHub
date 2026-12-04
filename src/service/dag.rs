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

/// 新建单个任务节点（支持常规创建、在某步骤前插入、在某步骤后串联/并行插入）。
pub async fn create_task(
    state: &AppState,
    project_id: &str,
    input: NewTaskInput,
) -> AppResult<Task> {
    let before = input
        .insert_before
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let after = input
        .insert_after
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    match (before, after) {
        (Some(_), Some(_)) => Err(AppError::BadRequest(
            "不能同时指定 insert_before 与 insert_after".into(),
        )),
        (Some(target_id), None) => insert_before_task(state, project_id, &target_id, input).await,
        (None, Some(target_id)) => insert_after_task(state, project_id, &target_id, input).await,
        (None, None) => {
            let mut created = propose_subtasks(state, project_id, vec![input]).await?;
            created
                .pop()
                .ok_or_else(|| AppError::Internal("创建任务未返回结果".into()))
        }
    }
}

fn build_task_entity(
    project_id: &str,
    id: String,
    input: NewTaskInput,
    deps: Vec<String>,
    status: TaskStatus,
    now: i64,
) -> AppResult<Task> {
    let title = input.title.trim();
    if title.is_empty() {
        return Err(AppError::BadRequest("任务标题不能为空".into()));
    }
    Ok(Task {
        id,
        project_id: project_id.to_string(),
        title: title.to_string(),
        instruction: input.instruction,
        human_prompt: input.human_prompt,
        instruction_version: 1,
        deps,
        status,
        assignee: None,
        dispatch_token: None,
        lock_epoch: 0,
        dispatched_at: None,
        role_hint: input.role_hint,
        scope_hint: input.scope_hint,
        priority: input.priority,
        lease_until: None,
        lease_remaining: None,
        lease_paused_at: None,
        attempts: 0,
        fail_reason: None,
        output_artifact_key: None,
        created_at: now,
        updated_at: now,
    })
}

async fn insert_before_task(
    state: &AppState,
    project_id: &str,
    target_id: &str,
    input: NewTaskInput,
) -> AppResult<Task> {
    let now = state.now_ms();
    let (created, updated_target) = {
        let _guard = state.write_lock.lock().await;
        project_repo::find_by_id(&state.db, project_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("项目 {project_id} 不存在")))?;

        let existing = task_repo::list_by_project(&state.db, project_id).await?;
        let target = existing
            .iter()
            .find(|t| t.id == target_id)
            .cloned()
            .ok_or_else(|| AppError::NotFound(format!("基准步骤 {target_id} 不存在")))?;

        if target.status == TaskStatus::Done {
            return Err(AppError::Conflict(format!(
                "步骤 {target_id} 已完成（DONE），无法在其前面插入阻塞步骤"
            )));
        }

        let new_id = match input.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(custom) => custom.to_string(),
            None => Uuid::now_v7().to_string(),
        };
        if existing.iter().any(|t| t.id == new_id) {
            return Err(AppError::BadRequest(format!("任务 ID 已存在：{new_id}")));
        }

        let done_set: HashSet<&str> = existing
            .iter()
            .filter(|t| t.status == TaskStatus::Done)
            .map(|t| t.id.as_str())
            .collect();
        let new_deps = target.deps.clone();
        let new_status = if new_deps.iter().all(|d| done_set.contains(d.as_str())) {
            TaskStatus::Ready
        } else {
            TaskStatus::Blocked
        };

        let task = build_task_entity(project_id, new_id.clone(), input, new_deps, new_status, now)?;
        let target_new_status = if target.status == TaskStatus::Ready {
            Some(TaskStatus::Blocked)
        } else {
            None
        };

        let mut tx = state.db.begin().await?;
        task_repo::insert_task_tx(&mut tx, &task).await?;
        task_repo::update_deps_and_status_tx(
            &mut tx,
            project_id,
            &target.id,
            std::slice::from_ref(&new_id),
            target_new_status,
            now,
        )
        .await?;
        tx.commit().await?;

        (
            task,
            (
                target.id,
                target_new_status.unwrap_or(target.status),
                target.assignee,
                target.lock_epoch,
            ),
        )
    };

    state.publish_event(ServerEvent::TaskUpdated {
        project_id: created.project_id.clone(),
        task_id: created.id.clone(),
        status: created.status.as_str().to_string(),
        assignee: None,
        lock_epoch: 0,
    });
    state.publish_event(ServerEvent::TaskUpdated {
        project_id: project_id.to_string(),
        task_id: updated_target.0,
        status: updated_target.1.as_str().to_string(),
        assignee: updated_target.2,
        lock_epoch: updated_target.3,
    });

    Ok(created)
}

async fn insert_after_task(
    state: &AppState,
    project_id: &str,
    target_id: &str,
    input: NewTaskInput,
) -> AppResult<Task> {
    let now = state.now_ms();
    let rewire = input.rewire_downstream;

    let (created, rewired_events) = {
        let _guard = state.write_lock.lock().await;
        project_repo::find_by_id(&state.db, project_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("项目 {project_id} 不存在")))?;

        let existing = task_repo::list_by_project(&state.db, project_id).await?;
        let target = existing
            .iter()
            .find(|t| t.id == target_id)
            .cloned()
            .ok_or_else(|| AppError::NotFound(format!("基准步骤 {target_id} 不存在")))?;

        let new_id = match input.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(custom) => custom.to_string(),
            None => Uuid::now_v7().to_string(),
        };
        if existing.iter().any(|t| t.id == new_id) {
            return Err(AppError::BadRequest(format!("任务 ID 已存在：{new_id}")));
        }

        let new_status = if target.status == TaskStatus::Done {
            TaskStatus::Ready
        } else {
            TaskStatus::Blocked
        };
        let task = build_task_entity(
            project_id,
            new_id.clone(),
            input,
            vec![target.id.clone()],
            new_status,
            now,
        )?;

        let mut tx = state.db.begin().await?;
        task_repo::insert_task_tx(&mut tx, &task).await?;

        let mut changed = Vec::new();
        if rewire {
            for d in existing
                .iter()
                .filter(|t| t.status != TaskStatus::Done && t.deps.iter().any(|x| x == &target.id))
            {
                let mut next_deps: Vec<String> = Vec::with_capacity(d.deps.len());
                for dep in &d.deps {
                    let mapped = if dep == &target.id { &new_id } else { dep };
                    if !next_deps.iter().any(|x| x == mapped) {
                        next_deps.push(mapped.clone());
                    }
                }
                let next_status = if d.status == TaskStatus::Ready {
                    Some(TaskStatus::Blocked)
                } else {
                    None
                };
                task_repo::update_deps_and_status_tx(
                    &mut tx,
                    project_id,
                    &d.id,
                    &next_deps,
                    next_status,
                    now,
                )
                .await?;
                changed.push((
                    d.id.clone(),
                    next_status.unwrap_or(d.status),
                    d.assignee.clone(),
                    d.lock_epoch,
                ));
            }
        }

        tx.commit().await?;
        (task, changed)
    };

    state.publish_event(ServerEvent::TaskUpdated {
        project_id: created.project_id.clone(),
        task_id: created.id.clone(),
        status: created.status.as_str().to_string(),
        assignee: None,
        lock_epoch: 0,
    });
    for (tid, st, assignee, epoch) in rewired_events {
        state.publish_event(ServerEvent::TaskUpdated {
            project_id: project_id.to_string(),
            task_id: tid,
            status: st.as_str().to_string(),
            assignee,
            lock_epoch: epoch,
        });
    }

    Ok(created)
}

/// 删除指定步骤节点，并自动将其下游任务的依赖桥接到被删节点的前置依赖（必要时自动解锁 READY）。
pub async fn delete_task(
    state: &AppState,
    project_id: &str,
    task_id: &str,
) -> AppResult<Vec<String>> {
    let now = state.now_ms();
    let updated_events = {
        let _guard = state.write_lock.lock().await;
        project_repo::find_by_id(&state.db, project_id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("项目 {project_id} 不存在")))?;

        let existing = task_repo::list_by_project(&state.db, project_id).await?;
        let target = existing
            .iter()
            .find(|t| t.id == task_id)
            .cloned()
            .ok_or_else(|| AppError::NotFound(format!("任务 {task_id} 不存在")))?;

        let done_set: HashSet<&str> = existing
            .iter()
            .filter(|t| t.id != task_id && t.status == TaskStatus::Done)
            .map(|t| t.id.as_str())
            .collect();

        let mut tx = state.db.begin().await?;
        let mut updated = Vec::new();

        for d in existing
            .iter()
            .filter(|t| t.id != task_id && t.deps.iter().any(|x| x == task_id))
        {
            let mut next_deps: Vec<String> = Vec::new();
            for dep in &d.deps {
                if dep == task_id {
                    for parent_dep in &target.deps {
                        if parent_dep != &d.id && !next_deps.iter().any(|x| x == parent_dep) {
                            next_deps.push(parent_dep.clone());
                        }
                    }
                } else if !next_deps.iter().any(|x| x == dep) {
                    next_deps.push(dep.clone());
                }
            }

            let next_status = if d.status == TaskStatus::Blocked
                && next_deps.iter().all(|x| done_set.contains(x.as_str()))
            {
                Some(TaskStatus::Ready)
            } else {
                None
            };

            task_repo::update_deps_and_status_tx(
                &mut tx,
                project_id,
                &d.id,
                &next_deps,
                next_status,
                now,
            )
            .await?;

            updated.push((
                d.id.clone(),
                next_status.unwrap_or(d.status),
                d.assignee.clone(),
                d.lock_epoch,
            ));
        }

        let deleted = task_repo::delete_task_tx(&mut tx, project_id, task_id).await?;
        if !deleted {
            tx.rollback().await?;
            return Err(AppError::NotFound(format!("任务 {task_id} 不存在")));
        }

        tx.commit().await?;
        updated
    };

    let updated_ids: Vec<String> = updated_events.iter().map(|x| x.0.clone()).collect();
    state.publish_event(ServerEvent::TaskUpdated {
        project_id: project_id.to_string(),
        task_id: task_id.to_string(),
        status: "DELETED".to_string(),
        assignee: None,
        lock_epoch: 0,
    });
    for (tid, st, assignee, epoch) in updated_events {
        state.publish_event(ServerEvent::TaskUpdated {
            project_id: project_id.to_string(),
            task_id: tid,
            status: st.as_str().to_string(),
            assignee,
            lock_epoch: epoch,
        });
    }

    Ok(updated_ids)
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
