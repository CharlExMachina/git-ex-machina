//! The world's GitHub Actions, as far as a pull request's checks go: running a failed job
//! again, or every failed job of a workflow run. Ids are as long as GitHub's are now, twelve
//! digits for a job and eleven for a run, and each leads back to exactly one check or run, or
//! to nothing. Another app's check run has an id of its own that names no job here, as on
//! GitHub.

use serde_json::json;

use super::rest::{Answer, not_found};
use super::{CheckData, Reporter, State};

const JOBS: u64 = 400_000_000_000;
const APP_CHECKS: u64 = 500_000_000_000;
const RUNS: u64 = 30_000_000_000;

/// Workflow run `workflow` (counting from 0) of pull request `number`'s checks.
pub fn run_id(number: u64, workflow: u32) -> u64 {
    RUNS + number * 100 + u64::from(workflow)
}

/// The job that is check `index` (0-based) of pull request `number`.
pub fn job_id(number: u64, index: usize) -> u64 {
    JOBS + number * 10_000 + index as u64
}

/// The check run another app reported as check `index` of pull request `number`.
pub(super) fn app_check_id(number: u64, index: usize) -> u64 {
    APP_CHECKS + number * 10_000 + index as u64
}

fn is_job(c: &CheckData) -> bool {
    matches!(c.reporter, Reporter::Actions | Reporter::ActionsUnnumbered)
}

/// Answers the Actions paths, or None for any other request.
pub(super) fn answer(s: &mut State, method: &str, path: &str) -> Option<Answer> {
    let parts: Vec<&str> = path.split('?').next().unwrap_or(path).trim_matches('/').split('/').collect();
    let (owner, name, kind, id, verb) = match parts.as_slice() {
        ["repos", owner, name, "actions", kind @ ("jobs" | "runs"), id, verb] => (*owner, *name, *kind, *id, *verb),
        _ => return None,
    };
    let repo = format!("{owner}/{name}");
    s.asked.push((repo.clone(), format!("{kind}/{id}")));
    if method != "POST" {
        return Some(not_found());
    }
    if let Some((status, message)) = s.refuse_reruns {
        return Some((status, json!({ "message": message }).to_string()));
    }
    let Ok(id) = id.parse::<u64>() else { return Some(not_found()) };
    let Some((_, _, pulls)) = s.repos.iter_mut().find(|(o, n, _)| o == owner && n == name) else {
        return Some(not_found());
    };
    // The pull request `id` belongs to, and its checks that `id` names: one job, or a run's jobs.
    let named = pulls.iter_mut().find_map(|p| {
        let number = p.number;
        let names = |i: usize, c: &CheckData| match kind {
            "jobs" => job_id(number, i) == id,
            _ => run_id(number, c.workflow) == id,
        };
        let these: Vec<usize> =
            p.checks.iter().enumerate().filter(|(i, c)| is_job(c) && names(*i, c)).map(|(i, _)| i).collect();
        (!these.is_empty()).then_some((p, these))
    });
    let Some((p, these)) = named else { return Some(not_found()) };
    let rerun: Vec<usize> = match (kind, verb) {
        ("jobs", "rerun") if these.iter().any(|&i| p.checks[i].queued) => return Some(already_running()),
        ("jobs", "rerun") => these,
        ("runs", "rerun-failed-jobs") => {
            these.into_iter().filter(|&i| !p.checks[i].passed && !p.checks[i].queued).collect()
        }
        _ => return Some(not_found()),
    };
    if rerun.is_empty() {
        return Some(already_running());
    }
    let number = p.number;
    let names: Vec<String> = rerun
        .iter()
        .map(|&i| {
            p.checks[i].queued = true;
            p.checks[i].name.clone()
        })
        .collect();
    s.reruns.extend(names.into_iter().map(|c| (repo.clone(), number, c)));
    Some((201, json!({}).to_string()))
}

fn already_running() -> Answer {
    (403, json!({ "message": "This job is already running or has no failed jobs to re-run" }).to_string())
}
