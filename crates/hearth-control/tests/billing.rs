//! Billing records end to end (migration 31): minute samples that count once,
//! a month's statement from samples and the model ledger, prices applied
//! exactly, and who may read statements.
use crate::common;

use std::time::Duration;

use common::agent::world;
use hearth_control::billing::{self, Month, Prices};
use hearth_testmodel::Reply;
use serde_json::json;

#[tokio::test]
async fn usage_is_metered_once_a_minute_and_priced_by_the_month() {
    let w = world(vec![Reply::text("done")], Duration::from_secs(30)).await;
    let thread = w.start("work", json!({})).await;
    w.settled(&thread).await;
    let client = w.h.db.connect().await;

    // Every instance may sample; a minute counts once per machine.
    w.h.app.control.meter_usage().await.unwrap();
    w.h.app.control.meter_usage().await.unwrap();
    let most: i64 = client
        .query_one(
            "SELECT max(n) FROM (SELECT count(*) AS n FROM usage_samples GROUP BY minute) m",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(most, 1, "one machine, one row per minute");

    // A known September: dev ran 90 minutes on 2 vCPUs and 1.5 GiB, and
    // existed (10 GiB) for those minutes and 30 more, stopped.
    let (team, machine): (uuid::Uuid, uuid::Uuid) = {
        let r = client
            .query_one("SELECT team_id, id FROM machines WHERE name = 'dev'", &[])
            .await
            .unwrap();
        (r.get(0), r.get(1))
    };
    client
        .execute(
            "INSERT INTO usage_samples (machine_id, team_id, minute, running, vcpus, mem_mib, disk_gib)
             SELECT $1, $2, timestamptz '2026-09-10 00:00Z' + make_interval(mins => g), g < 90, 2, 1536, 10
               FROM generate_series(0, 119) g",
            &[&machine, &team],
        )
        .await
        .unwrap();
    // And a model call finished in September at a recorded price.
    client
        .execute(
            "INSERT INTO model_calls (started_at, finished_at, thread_id, team_id, machine_id, user_id,
                                      purpose, model, owner, outcome, cost_micros)
             SELECT timestamptz '2026-09-10 01:00Z', timestamptz '2026-09-10 01:01Z', id, team_id,
                    machine_id, started_by, 'turn', 'chat', 'test', 'ok', 2500
               FROM threads WHERE id = $1::text::uuid",
            &[&thread],
        )
        .await
        .unwrap();
    let september: Month = "2026-09".parse().unwrap();
    let metered = billing::meter(&client, team, september).await.unwrap();
    assert_eq!(metered.machines, 1);
    assert_eq!(metered.running_minutes, 90);
    assert_eq!(metered.vcpu_minutes, 180);
    assert_eq!(metered.mem_mib_minutes, 1536 * 90);
    assert_eq!(metered.disk_gib_minutes, 10 * 120);
    assert_eq!(metered.minutes_in_month, 30 * 24 * 60);
    assert_eq!((metered.model_calls, metered.model_micros), (1, 2500));
    let prices = Prices {
        currency: "EUR".into(),
        vcpu_hour_micros: 12_000,
        mem_gib_hour_micros: 3_000,
        disk_gib_month_micros: 43_200_000,
    };
    let statement = billing::statement("acme", september, &metered, &prices);
    let amounts: Vec<i64> = statement["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["amount_micros"].as_i64().unwrap())
        .collect();
    // 3 vCPU-hours, 2.25 GiB-hours, 1200 GiB-minutes of a 43200-minute month.
    assert_eq!(amounts, vec![36_000, 6_750, 1_200_000, 2_500]);
    assert_eq!(
        statement["total_micros"],
        36_000 + 6_750 + 1_200_000 + 2_500
    );
    // The month of the real run: its model calls count, unpriced.
    let now: Month = jiff::Timestamp::now()
        .strftime("%Y-%m")
        .to_string()
        .parse()
        .unwrap();
    let current = billing::meter(&client, team, now).await.unwrap();
    assert!(
        current.model_calls >= 1 && current.unpriced_model_calls >= 1,
        "{current:?}"
    );

    // Samples are records: never changed.
    let changed = client
        .execute("UPDATE usage_samples SET vcpus = 1", &[])
        .await;
    assert!(changed.is_err());
}

#[tokio::test]
async fn statements_are_for_team_admins_and_instance_admins() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let (status, _) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/billing?month=2026-09",
            None,
        )
        .await;
    assert_eq!(status.as_u16(), 403, "a member");
    let (status, body) = w
        .call(
            &w.carol,
            "GET",
            "/api/v1/teams/acme/billing?month=2026-09",
            None,
        )
        .await;
    assert!(status.is_success(), "{body}");
    assert_eq!(body["month"], "2026-09");
    assert_eq!(body["lines"].as_array().unwrap().len(), 4);
    let (status, _) = w
        .call(
            &w.carol,
            "GET",
            "/api/v1/teams/acme/billing?month=2026-13",
            None,
        )
        .await;
    assert_eq!(status.as_u16(), 400);
    let (status, _) = w.call(&w.carol, "GET", "/api/v1/billing", None).await;
    assert_eq!(status.as_u16(), 403, "every team's: instance admins only");
    let (status, all) = w
        .call(&w.admin, "GET", "/api/v1/billing?month=2026-09", None)
        .await;
    assert!(status.is_success(), "{all}");
    assert!(all.as_array().unwrap().iter().any(|s| s["team"] == "acme"));
}
