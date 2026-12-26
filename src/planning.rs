use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet, VecDeque};

use crate::agent::PlannedTask;

/// Validate the planner output as a closed, acyclic dependency graph.
pub fn validate(tasks: &[PlannedTask]) -> Result<()> {
    if tasks.is_empty() || tasks.len() > 100 {
        bail!("a plan must contain between 1 and 100 tasks");
    }
    let mut by_id = HashMap::new();
    for (index, task) in tasks.iter().enumerate() {
        let id = task.id.trim();
        if id.is_empty() || id.len() > 80
            || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            bail!("invalid plan task ID: {}", task.id);
        }
        if task.objective.trim().is_empty() {
            bail!("plan task {id} has an empty objective");
        }
        if task.acceptance_criteria.is_empty()
            || task.acceptance_criteria.iter().any(|item| item.trim().is_empty())
        {
            bail!("plan task {id} must have non-empty acceptance criteria");
        }
        if by_id.insert(id.to_string(), index).is_some() {
            bail!("duplicate plan task ID: {id}");
        }
    }

    let mut indegree = vec![0usize; tasks.len()];
    let mut outgoing: Vec<Vec<usize>> = vec![Vec::new(); tasks.len()];
    for (index, task) in tasks.iter().enumerate() {
        let mut unique = HashSet::new();
        for dependency in &task.depends_on {
            if dependency == &task.id {
                bail!("plan task {} cannot depend on itself", task.id);
            }
            if !unique.insert(dependency) {
                bail!("duplicate dependency {dependency} in task {}", task.id);
            }
            let parent = *by_id.get(dependency)
                .ok_or_else(|| anyhow::anyhow!("unknown dependency {dependency} in task {}", task.id))?;
            indegree[index] += 1;
            outgoing[parent].push(index);
        }
    }

    let mut ready = VecDeque::new();
    for (index, degree) in indegree.iter().enumerate() {
        if *degree == 0 { ready.push_back(index); }
    }
    let mut visited = 0usize;
    while let Some(node) = ready.pop_front() {
        visited += 1;
        for child in &outgoing[node] {
            indegree[*child] -= 1;
            if indegree[*child] == 0 { ready.push_back(*child); }
        }
    }
    if visited != tasks.len() {
        bail!("planner returned a cyclic dependency graph");
    }
    Ok(())
}
