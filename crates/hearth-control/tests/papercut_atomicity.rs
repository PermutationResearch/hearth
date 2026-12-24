use crate::common;

use common::TestDb;
use hearth_control::papercuts::{self, Sighting};
use uuid::Uuid;

fn sighting(team: Uuid, detail: &str) -> Sighting<'_> {
    Sighting {
        team,
        machine: None,
        thread: None,
        seq: None,
        kind: "fixture",
        category: "tool",
        summary: "same issue",
        detail,
        by_agent: true,
    }
}

#[tokio::test]
async fn rejected_occurrence_does_not_create_or_increment_its_aggregate() {
    let db = TestDb::new().await;
    let team = Uuid::new_v4();
    let client = db.pool.get().await.unwrap();
    client
        .execute(
            "INSERT INTO teams (id,slug,name) VALUES ($1,'fixture','Fixture')",
            &[&team],
        )
        .await
        .unwrap();
    assert!(
        papercuts::record(&*client, sighting(team, "bad\0detail"))
            .await
            .is_err()
    );
    let count: i64 = client
        .query_one("SELECT count(*) FROM papercuts WHERE team_id=$1", &[&team])
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        count, 0,
        "a rejected first occurrence cannot leave an aggregate"
    );

    let id = papercuts::record(&*client, sighting(team, "valid"))
        .await
        .unwrap();
    assert_eq!(
        papercuts::record(&*client, sighting(team, "another"))
            .await
            .unwrap(),
        id
    );
    assert!(
        papercuts::record(&*client, sighting(team, "bad\0detail"))
            .await
            .is_err()
    );
    let row = client.query_one("SELECT occurrences, (SELECT count(*) FROM papercut_occurrences WHERE papercut_id=$1) FROM papercuts WHERE id=$1", &[&id]).await.unwrap();
    assert_eq!(row.get::<_, i64>(0), 2);
    assert_eq!(row.get::<_, i64>(1), 2);
    drop(client);
    db.drop_db().await;
}
