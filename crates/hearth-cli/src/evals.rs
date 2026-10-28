//! `hearth eval …`: the eval harness (docs/plans/eval-harness.md). A suite
//! holds cases rebuilt from the team's threads; a run compares a candidate
//! configuration with the baseline on them and gives a verdict. Held-out
//! cases are counted, never shown.

use serde_json::{Value, json};

use crate::session::Session;
use crate::{Result, done, positional, s, seg, take_flag, take_num, take_switch};

/// How often `run --wait` asks how far the run is.
const POLL: std::time::Duration = std::time::Duration::from_secs(5);

fn read_json(path: &str) -> Result<Value> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("{path}: not JSON: {e}"))
}

fn suite_path(team: &str, suite: &str) -> String {
    format!("/api/v1/teams/{}/evals/{}", seg(team), seg(suite))
}

pub async fn eval(mut args: Vec<String>) -> Result<()> {
    let session = Session::load()?;
    let command = positional(&mut args, "eval command")?;
    match command.as_str() {
        "suites" => {
            let team = positional(&mut args, "<team>")?;
            done(&args)?;
            let suites = session
                .request(
                    reqwest::Method::GET,
                    &format!("/api/v1/teams/{}/evals", seg(&team)),
                    None,
                )
                .await?;
            outln!(
                "{:<40} {:>7} {:>9} {:>9}",
                "SUITE",
                "VERSION",
                "DEV",
                "HELD OUT"
            );
            for suite in suites.as_array().into_iter().flatten() {
                outln!(
                    "{:<40} {:>7} {:>9} {:>9}",
                    s(suite, "name"),
                    suite["version"],
                    suite["dev_cases"],
                    suite["held_out_cases"]
                );
            }
        }
        "suite" => {
            let team = positional(&mut args, "<team>")?;
            let name = positional(&mut args, "<name>")?;
            done(&args)?;
            session
                .request(
                    reqwest::Method::POST,
                    &format!("/api/v1/teams/{}/evals", seg(&team)),
                    Some(json!({"name": name})),
                )
                .await?;
            outln!("created suite {name}");
        }
        "cases" => {
            let team = positional(&mut args, "<team>")?;
            let suite = positional(&mut args, "<suite>")?;
            done(&args)?;
            let listed = session
                .request(
                    reqwest::Method::GET,
                    &format!("{}/cases", suite_path(&team, &suite)),
                    None,
                )
                .await?;
            outln!(
                "{:<40} {:<36} {:>8} {:>5} MUST PASS",
                "CASE",
                "THREAD",
                "TURN",
                "STEP"
            );
            for case in listed["cases"].as_array().into_iter().flatten() {
                outln!(
                    "{:<40} {:<36} {:>8} {:>5} {}",
                    s(case, "name"),
                    s(case, "thread"),
                    case["turn"],
                    case["step"],
                    if case["must_pass"] == true {
                        "yes"
                    } else {
                        "no"
                    }
                );
            }
            outln!(
                "suite version {}; {} held-out case(s) are not shown",
                listed["version"],
                listed["held_out_cases"]
            );
        }
        "add" => {
            let team = positional(&mut args, "<team>")?;
            let suite = positional(&mut args, "<suite>")?;
            let file = positional(&mut args, "<case.json>")?;
            done(&args)?;
            let case = read_json(&file)?;
            let view = session
                .request(
                    reqwest::Method::POST,
                    &format!("{}/cases", suite_path(&team, &suite)),
                    Some(case),
                )
                .await?;
            outln!("added; suite {suite} is at version {}", view["version"]);
        }
        "rm" => {
            let team = positional(&mut args, "<team>")?;
            let suite = positional(&mut args, "<suite>")?;
            let name = positional(&mut args, "<case>")?;
            done(&args)?;
            let view = session
                .request(
                    reqwest::Method::DELETE,
                    &format!("{}/cases/{}", suite_path(&team, &suite), seg(&name)),
                    None,
                )
                .await?;
            outln!("removed; suite {suite} is at version {}", view["version"]);
        }
        "run" => {
            let team = positional(&mut args, "<team>")?;
            let suite = positional(&mut args, "<suite>")?;
            let mode =
                take_flag(&mut args, "--mode")?.ok_or("--mode improve|hold|trim is required")?;
            let budget = take_num(&mut args, "--budget")?.ok_or("--budget TOKENS is required")?;
            let candidate = take_flag(&mut args, "--candidate")?
                .map(|path| read_json(&path))
                .transpose()?;
            let model = take_flag(&mut args, "--model")?;
            let repeats = take_num(&mut args, "--repeats")?;
            let wait = take_switch(&mut args, "--wait");
            done(&args)?;
            let mut body = json!({"mode": mode, "budget_tokens": budget});
            if let Some(candidate) = candidate {
                body["candidate"] = candidate;
            }
            if let Some(model) = model {
                body["model"] = json!(model);
            }
            if let Some(repeats) = repeats {
                body["repeats"] = json!(repeats);
            }
            let run = session
                .request(
                    reqwest::Method::POST,
                    &format!("{}/runs", suite_path(&team, &suite)),
                    Some(body),
                )
                .await?;
            outln!(
                "run {} queued: about {} tokens of {}",
                s(&run, "id"),
                run["estimate_tokens"],
                run["budget_tokens"]
            );
            if wait {
                let path = format!("{}/runs/{}", suite_path(&team, &suite), seg(s(&run, "id")));
                loop {
                    let shown = session.request(reqwest::Method::GET, &path, None).await?;
                    if !matches!(s(&shown, "state"), "queued" | "running") {
                        return report(&shown);
                    }
                    errln!("{} of {} results", shown["done"], shown["total"]);
                    tokio::time::sleep(POLL).await;
                }
            }
        }
        "show" => {
            let team = positional(&mut args, "<team>")?;
            let suite = positional(&mut args, "<suite>")?;
            let run = positional(&mut args, "<run>")?;
            done(&args)?;
            let shown = session
                .request(
                    reqwest::Method::GET,
                    &format!("{}/runs/{}", suite_path(&team, &suite), seg(&run)),
                    None,
                )
                .await?;
            show(&shown);
        }
        "verdict" => {
            let team = positional(&mut args, "<team>")?;
            let suite = positional(&mut args, "<suite>")?;
            let candidate =
                take_flag(&mut args, "--candidate")?.ok_or("--candidate DIGEST is required")?;
            let model = take_flag(&mut args, "--model")?.ok_or("--model NAME is required")?;
            let grading = take_flag(&mut args, "--grading")?;
            let save = take_flag(&mut args, "--save")?;
            done(&args)?;
            let shown = session
                .request(
                    reqwest::Method::GET,
                    &format!(
                        "{}/verdict?candidate={}&model={}{}",
                        suite_path(&team, &suite),
                        seg(&candidate),
                        seg(&model),
                        grading
                            .map(|g| format!("&grading={}", seg(&g)))
                            .unwrap_or_default()
                    ),
                    None,
                )
                .await?;
            show(&shown);
            // The record a prompt change commits (docs/verification/evals/).
            if let Some(path) = save {
                let text = serde_json::to_string_pretty(&shown).map_err(|e| e.to_string())?;
                std::fs::write(&path, text + "\n").map_err(|e| format!("{path}: {e}"))?;
                outln!("saved {path}");
            }
        }
        "recheck" => {
            let team = positional(&mut args, "<team>")?;
            let suite = positional(&mut args, "<suite>")?;
            let dry_run = take_switch(&mut args, "--dry-run");
            done(&args)?;
            let recheck = session
                .request(
                    reqwest::Method::POST,
                    &format!("{}/recheck", suite_path(&team, &suite)),
                    Some(json!({"dry_run": dry_run})),
                )
                .await?;
            let stale = recheck["stale"].as_array().cloned().unwrap_or_default();
            if stale.is_empty() {
                outln!("no verdict of suite {suite} is stale");
            }
            for verdict in &stale {
                outln!(
                    "stale: run {}  mode {}  model {}  candidate {}",
                    s(verdict, "run"),
                    s(verdict, "mode"),
                    s(verdict, "model"),
                    s(verdict, "candidate")
                );
            }
            for run in recheck["queued"].as_array().into_iter().flatten() {
                outln!(
                    "queued run {}: about {} tokens of {}",
                    s(run, "id"),
                    run["estimate_tokens"],
                    run["budget_tokens"]
                );
            }
        }
        other => {
            return Err(format!(
                "unknown eval command {other:?} (see hearth --help)"
            ));
        }
    }
    Ok(())
}

/// A run: its state, its dev cases and its verdict.
fn show(run: &Value) {
    outln!(
        "run {}  {}  {} of {} results  mode {}  model {}",
        s(run, "id"),
        s(run, "state"),
        run["done"],
        run["total"],
        s(run, "mode"),
        s(run, "model")
    );
    outln!("candidate {}", s(run, "candidate"));
    outln!("baseline  {}", s(run, "baseline"));
    if let Some(grading) = run["grading"].as_str() {
        outln!("grading   {grading}");
    }
    outln!(
        "tools: about {} tokens in the baseline, {} in the candidate (held-out cases)",
        run["baseline_tool_tokens"],
        run["candidate_tool_tokens"]
    );
    let dropped = &run["dropped"];
    let dropped_dev: Vec<&str> = dropped["dev"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if !dropped_dev.is_empty() || dropped["held_out"].as_i64().unwrap_or(0) > 0 {
        outln!(
            "expect a tool the candidate dropped: {} held-out case(s){}",
            dropped["held_out"],
            if dropped_dev.is_empty() {
                String::new()
            } else {
                format!(", dev {}", dropped_dev.join(", "))
            }
        );
    }
    let dev = run["dev"].as_array().cloned().unwrap_or_default();
    if !dev.is_empty() {
        outln!(
            "{:<40} {:>8} {:>8} {:>9}  REASONS",
            "DEV CASE",
            "BASELINE",
            "REPLICA",
            "CANDIDATE"
        );
        for case in &dev {
            let reasons: Vec<&str> = case["reasons"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            outln!(
                "{:<40} {:>8} {:>8} {:>9}  {}",
                s(case, "case"),
                case["baseline"],
                case["replica"],
                case["candidate"],
                reasons.join(", ")
            );
        }
    }
    let v = &run["verdict"];
    if v.is_object() {
        let p = v["p_value"]
            .as_f64()
            .map(|p| format!(", p {p:.4}"))
            .unwrap_or_default();
        outln!(
            "verdict: {}{}  held out {} case(s): baseline {}, replica {}, candidate {}, floor {}{p}",
            if v["pass"] == true { "pass" } else { "fail" },
            v["reason"]
                .as_str()
                .map(|r| format!(" ({r})"))
                .unwrap_or_default(),
            v["held_out_cases"],
            v["baseline"],
            v["replica"],
            v["candidate"],
            v["floor"]
        );
    }
    let input = &v["measured_input"];
    if input.is_object() {
        outln!(
            "input tokens the provider reported (mean, held out): baseline {}, replica {}, \
             candidate {}; {} of {} calls reported",
            input["baseline"],
            input["replica"],
            input["candidate"],
            input["reported"],
            input["calls"]
        );
    }
    if let Some(reason) = run["reason"].as_str()
        && run["state"] == "stopped"
    {
        outln!("stopped: {reason}");
    }
}

/// Show a finished run; a failed or stopped one is an error, for scripts.
fn report(run: &Value) -> Result<()> {
    show(run);
    match s(run, "state") {
        "passed" => Ok(()),
        state => Err(format!("the run {state}")),
    }
}
