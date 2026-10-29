//! Skills (docs/plans/skills.md, phases 1 and 2): a team's procedures for a
//! kind of task. People write versions; a version is published only with a
//! passing `improve` eval run whose candidate adds it (migration 46's
//! trigger). A thread is given the team's published index once, as it
//! starts: one line per skill joins its frozen notes block, so its prompt
//! prefix never changes, and `thread_skills` names the versions. The `skill`
//! tool returns the body of a version that index named.

use serde_json::{Value, json};
use uuid::Uuid;

use crate::db::GenericClient;
use crate::tools::Outcome;
use crate::{Error, Result};

pub const NAME_MAX: usize = 64;
pub const DESCRIPTION_MAX: usize = 200;
pub const BODY_MAX: usize = 20_000;
/// Characters the index may hold, its header included.
pub const INDEX_CAP: usize = 3_000;

/// The index's first line. It also marks a frozen block as holding an index.
pub const INDEX_HEADER: &str = "Skills your team keeps (procedures people published; load one with the skill tool when its task comes up):";

/// A version as written: a valid name, a one-line description and a body.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub name: String,
    pub description: String,
    pub body: String,
}

/// Check and normalize a draft the way migration 46 checks it, so a refusal
/// is a clear message rather than a constraint name.
pub fn check_draft(name: &str, description: &str, body: &str) -> Result<Draft> {
    let name = check_name(name)?;
    let description = description.trim();
    if description.is_empty() || description.chars().count() > DESCRIPTION_MAX {
        return Err(Error::Invalid(format!(
            "a skill's description has 1 to {DESCRIPTION_MAX} characters, saying when to use it"
        )));
    }
    if description.chars().any(char::is_control) {
        return Err(Error::Invalid(
            "a skill's description is one line, with no control characters".into(),
        ));
    }
    let body = body.trim_end();
    if body.trim().is_empty() || body.chars().count() > BODY_MAX {
        return Err(Error::Invalid(format!(
            "a skill's body has 1 to {BODY_MAX} characters"
        )));
    }
    if body.contains('\0') {
        return Err(Error::Invalid("a skill's body holds no NUL".into()));
    }
    Ok(Draft {
        name,
        description: description.to_owned(),
        body: body.to_owned(),
    })
}

/// Agent Skills' name rule: lower case letters and digits, single hyphens
/// between them, at most [`NAME_MAX`] characters.
pub fn check_name(name: &str) -> Result<String> {
    let name = name.trim();
    let valid = !name.is_empty()
        && name.len() <= NAME_MAX
        && name.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    if !valid {
        return Err(Error::Invalid(format!(
            "a skill's name is lower case letters and digits joined by single hyphens, at most {NAME_MAX} characters"
        )));
    }
    Ok(name.to_owned())
}

/// The index line for one skill.
pub fn index_line(name: &str, description: &str) -> String {
    format!("- {name}: {description}")
}

/// Render an index from published versions in name order, and the ones that
/// fit under [`INDEX_CAP`]. `None` when there is none.
pub fn render_index(published: &[(Uuid, String, String)]) -> Option<(String, Vec<Uuid>)> {
    if published.is_empty() {
        return None;
    }
    let mut text = INDEX_HEADER.to_owned();
    let mut ids = Vec::new();
    for (id, name, description) in published {
        let line = index_line(name, description);
        if text.chars().count() + 1 + line.chars().count() > INDEX_CAP {
            break;
        }
        text.push('\n');
        text.push_str(&line);
        ids.push(*id);
    }
    (!ids.is_empty()).then_some((text, ids))
}

/// A frozen block with an index after its notes; the index alone when the
/// thread has no notes.
pub fn with_index(block: Option<&str>, index: &str) -> String {
    match block {
        Some(block) => format!("{block}\n\n{index}"),
        None => index.to_owned(),
    }
}

/// Whether a frozen block holds an index, so its thread is offered the
/// `skill` tool.
pub fn has_index(block: Option<&str>) -> bool {
    block.is_some_and(|b| index_start(b).is_some())
}

fn index_start(block: &str) -> Option<usize> {
    if block.starts_with(INDEX_HEADER) {
        return Some(0);
    }
    block.find(&format!("\n\n{INDEX_HEADER}")).map(|i| i + 2)
}

/// The names a block's index lists, in order.
pub fn index_names(block: Option<&str>) -> Vec<String> {
    let Some(block) = block else {
        return Vec::new();
    };
    let Some(start) = index_start(block) else {
        return Vec::new();
    };
    block[start..]
        .lines()
        .skip(1)
        .map_while(|line| line.strip_prefix("- "))
        .filter_map(|line| line.split_once(": ").map(|(name, _)| name.to_owned()))
        .collect()
}

/// A block with one more skill in its index: what an eval's candidate sends
/// when it tests a skill. A skill of the same name already listed is
/// replaced, since the candidate stands for its next version.
pub fn with_candidate(block: Option<&str>, name: &str, description: &str) -> String {
    let line = index_line(name, description);
    let Some(block) = block else {
        return format!("{INDEX_HEADER}\n{line}");
    };
    let Some(start) = index_start(block) else {
        return with_index(Some(block), &format!("{INDEX_HEADER}\n{line}"));
    };
    let (before, index) = block.split_at(start);
    let mut lines: Vec<String> = index.lines().skip(1).map(str::to_owned).collect();
    let prefix = format!("- {name}: ");
    lines.retain(|l| !l.starts_with(&prefix));
    lines.push(line);
    lines.sort();
    format!("{before}{INDEX_HEADER}\n{}", lines.join("\n"))
}

/// What the eval gate found for one version (`Threads::skill_check`): the
/// passing `improve` run, and the candidate digest it judged. Only the gate
/// makes one, and publishing checks it is for that very version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillCheck {
    pub(crate) id: Uuid,
    pub(crate) run: Uuid,
    pub(crate) candidate: String,
}

impl SkillCheck {
    /// The run the version is published on.
    pub fn run(&self) -> Uuid {
        self.run
    }
}

/// The name a `skill` call asks for.
pub fn requested_name(arguments: &Value) -> &str {
    arguments.get("name").and_then(Value::as_str).unwrap_or("")
}

/// What the `skill` tool returns for `name`, given the body the thread's
/// index named, or `None` when it named no such skill. The eval runner's
/// load-then-grade answers with this same function, so a verdict measures
/// what threads are given.
pub fn tool_output(name: &str, body: Option<&str>) -> Outcome {
    match body {
        Some(body) => Outcome::ok(format!("Skill {name}:\n\n{body}")),
        None => Outcome::error(format!(
            "no skill {name:?} in this thread's index: load one of the names it lists"
        )),
    }
}

/// Of the loads an arm's index allows, as (name, body), the one whose
/// `skill` output is longest: the call after it is the largest the runner can
/// make. A name with no body counts too, since the runner answers it with an
/// error and still makes that call.
pub fn heaviest_load(loads: Vec<(String, Option<String>)>) -> Option<(String, Option<String>)> {
    loads
        .into_iter()
        .max_by_key(|(name, body)| tool_output(name, body.as_deref()).text.len())
}

/// The team's published versions, by name: (id, name, description).
pub async fn published(
    client: &impl GenericClient,
    team: Uuid,
) -> Result<Vec<(Uuid, String, String)>> {
    Ok(client
        .query(
            "SELECT id, name, description FROM skills
              WHERE team_id = $1 AND state = 'published' ORDER BY name",
            &[&team],
        )
        .await?
        .iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect())
}

/// The body of `name` as the thread's index named it, if it did.
pub async fn thread_body(
    client: &impl GenericClient,
    thread: Uuid,
    name: &str,
) -> Result<Option<String>> {
    Ok(client
        .query_opt(
            "SELECT s.body FROM thread_skills t JOIN skills s ON s.id = t.skill_id
              WHERE t.thread_id = $1 AND s.name = $2",
            &[&thread, &name],
        )
        .await?
        .map(|r| r.get(0)))
}

/// Every version of the team's skills, newest first within each name, as
/// listed: with who wrote and decided it, and how it was published.
pub async fn listing(client: &impl GenericClient, team: Uuid) -> Result<Value> {
    let rows = client
        .query(
            "SELECT s.id, s.name, s.version, s.description, s.body, s.state,
                    extract(epoch FROM s.created_at)::bigint,
                    coalesce(c.display_name, c.email), s.eval_run,
                    extract(epoch FROM s.published_at)::bigint,
                    coalesce(p.display_name, p.email),
                    extract(epoch FROM s.retired_at)::bigint
               FROM skills s
               LEFT JOIN users c ON c.id = s.created_by
               LEFT JOIN users p ON p.id = s.published_by
              WHERE s.team_id = $1
              ORDER BY s.name, s.version DESC",
            &[&team],
        )
        .await?;
    let skills: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<_, Uuid>(0),
                "name": r.get::<_, String>(1),
                "version": r.get::<_, i32>(2),
                "description": r.get::<_, String>(3),
                "body": r.get::<_, String>(4),
                "state": r.get::<_, String>(5),
                "created_at_unix": r.get::<_, i64>(6),
                "created_by": r.get::<_, Option<String>>(7),
                "eval_run": r.get::<_, Option<Uuid>>(8),
                "published_at_unix": r.get::<_, Option<i64>>(9),
                "published_by": r.get::<_, Option<String>>(10),
                "retired_at_unix": r.get::<_, Option<i64>>(11),
            })
        })
        .collect();
    let index = render_index(&published(client, team).await?);
    let listed = index.as_ref().map(|(_, ids)| ids.len()).unwrap_or(0);
    let published_count = skills.iter().filter(|s| s["state"] == "published").count();
    Ok(json!({
        "skills": skills,
        "index_cap": INDEX_CAP,
        "index_used": index.as_ref().map(|(t, _)| t.chars().count()).unwrap_or(0),
        "index_omitted": published_count - listed,
    }))
}

/// Write a draft as the next version of its name. Versions of one name are
/// numbered under a lock held until the caller's transaction ends, so two
/// drafts written at once cannot share one. Commit on success and roll back
/// on error.
pub async fn create_draft(
    client: &deadpool_postgres::Transaction<'_>,
    team: Uuid,
    by: Option<Uuid>,
    draft: &Draft,
) -> Result<(Uuid, i32)> {
    client
        .execute(
            "SELECT pg_advisory_xact_lock(hashtextextended('hearth-skills:' || $1::uuid::text || ':' || $2::text, 0))",
            &[&team, &draft.name],
        )
        .await?;
    let version: i32 = client
        .query_one(
            "SELECT coalesce(max(version), 0) + 1 FROM skills WHERE team_id = $1 AND name = $2",
            &[&team, &draft.name],
        )
        .await?
        .get(0);
    let id = Uuid::new_v4();
    client
        .execute(
            "INSERT INTO skills (id, team_id, name, version, description, body, created_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
            &[
                &id,
                &team,
                &draft.name,
                &version,
                &draft.description,
                &draft.body,
                &by,
            ],
        )
        .await?;
    Ok((id, version))
}

/// One version of the team's skills.
pub async fn version(client: &impl GenericClient, team: Uuid, id: Uuid) -> Result<(Draft, String)> {
    let row = client
        .query_opt(
            "SELECT name, description, body, state FROM skills WHERE team_id = $1 AND id = $2",
            &[&team, &id],
        )
        .await?
        .ok_or_else(|| Error::NotFound(format!("no skill version {id}")))?;
    Ok((
        Draft {
            name: row.get(0),
            description: row.get(1),
            body: row.get(2),
        },
        row.get(3),
    ))
}

/// Publish a draft on the run the eval gate found for it, retiring the
/// version of the same name it replaces, in the caller's transaction.
pub async fn publish(
    client: &impl GenericClient,
    team: Uuid,
    id: Uuid,
    run: Uuid,
    candidate: &str,
    by: Option<Uuid>,
) -> Result<()> {
    let (draft, state) = version(client, team, id).await?;
    if state != "draft" {
        return Err(Error::Conflict(format!(
            "only a draft is published; this version is {state}"
        )));
    }
    client
        .execute(
            "UPDATE skills SET state = 'retired', retired_at = clock_timestamp(), retired_by = $3
              WHERE team_id = $1 AND name = $2 AND state = 'published'",
            &[&team, &draft.name, &by],
        )
        .await?;
    client
        .execute(
            "UPDATE skills SET state = 'published', eval_run = $3, eval_candidate = $4,
                    published_at = clock_timestamp(), published_by = $5
              WHERE team_id = $1 AND id = $2",
            &[&team, &id, &run, &candidate, &by],
        )
        .await?;
    Ok(())
}

/// Retire a draft or a published version; a retired one stays retired.
pub async fn retire(
    client: &impl GenericClient,
    team: Uuid,
    id: Uuid,
    by: Option<Uuid>,
) -> Result<()> {
    let (_, state) = version(client, team, id).await?;
    if state == "retired" {
        return Err(Error::Conflict("this version is already retired".into()));
    }
    client
        .execute(
            "UPDATE skills SET state = 'retired', retired_at = clock_timestamp(), retired_by = $3
              WHERE team_id = $1 AND id = $2",
            &[&team, &id, &by],
        )
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_heaviest_load_counts_names_without_a_body() {
        let error = heaviest_load(vec![("deploy".into(), None)]);
        assert_eq!(
            error,
            Some(("deploy".into(), None)),
            "a name with no body still leads to a second call"
        );
        let longest = heaviest_load(vec![
            ("a".into(), Some("short".into())),
            ("b".into(), Some("x".repeat(500))),
            ("c".into(), None),
        ]);
        assert_eq!(longest, Some(("b".into(), Some("x".repeat(500)))));
        assert_eq!(heaviest_load(Vec::new()), None);
    }

    #[test]
    fn names_follow_the_agent_skills_rule() {
        assert_eq!(check_name("db-migrations").unwrap(), "db-migrations");
        assert_eq!(check_name("x2").unwrap(), "x2");
        for bad in ["", "Db", "a--b", "-a", "a-", "a_b", "a b", &"a".repeat(65)] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn an_index_lists_names_in_order_under_its_cap() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let (text, ids) = render_index(&[
            (a, "alpha".into(), "when alpha".into()),
            (b, "beta".into(), "when beta".into()),
        ])
        .unwrap();
        assert_eq!(ids, vec![a, b]);
        assert_eq!(
            text,
            format!("{INDEX_HEADER}\n- alpha: when alpha\n- beta: when beta")
        );
        let many: Vec<_> = (0..100)
            .map(|i| (Uuid::new_v4(), format!("skill-{i:03}"), "d".repeat(150)))
            .collect();
        let (text, ids) = render_index(&many).unwrap();
        assert!(text.chars().count() <= INDEX_CAP);
        assert!(
            ids.len() < many.len(),
            "the rest is left out, not cut mid-line"
        );
    }

    #[test]
    fn a_block_with_an_index_lists_its_names_and_a_candidate_joins_it() {
        assert!(!has_index(None));
        assert!(!has_index(Some("Notes your team keeps")));
        let block = with_index(Some("notes"), &format!("{INDEX_HEADER}\n- beta: b"));
        assert!(has_index(Some(&block)));
        assert_eq!(index_names(Some(&block)), vec!["beta".to_owned()]);
        let more = with_candidate(Some(&block), "alpha", "a");
        assert_eq!(
            index_names(Some(&more)),
            vec!["alpha".to_owned(), "beta".to_owned()]
        );
        assert!(more.starts_with("notes\n\n"));
        let replaced = with_candidate(Some(&more), "beta", "b2");
        assert!(replaced.ends_with("- alpha: a\n- beta: b2"), "{replaced}");
        assert_eq!(
            with_candidate(None, "alpha", "a"),
            format!("{INDEX_HEADER}\n- alpha: a")
        );
    }
}
