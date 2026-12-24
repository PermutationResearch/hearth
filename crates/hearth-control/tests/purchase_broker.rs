//! Public broker contracts with a deterministic external protocol-helper seam.
use crate::common;
use axum::http::StatusCode;
use common::TempDir;
use common::harness::{Harness, ORIGIN};
use hearth_control::commerce::{PaymentService, PaymentsConfig};
use serde_json::{Value, json};
use std::path::PathBuf;
use uuid::Uuid;

const WALLET: &str = "0x1111111111111111111111111111111111111111";
const ASSET: &str = "0x2222222222222222222222222222222222222222";
const RECIPIENT: &str = "0x3333333333333333333333333333333333333333";

#[test]
fn configured_mcp_resource_is_a_bounded_uri_separate_from_the_request_endpoint() {
    let service: PaymentService = serde_json::from_value(json!({
        "id":"vendor", "name":"Vendor", "mode":"direct", "protocol":"x402",
        "network":"eip155:84532", "asset":ASSET, "recipient":RECIPIENT,
        "max_amount":"100", "url":"https://vendor.example/mcp", "transport":"mcp",
        "tool_name":"research", "rpc_url":"https://rpc.example"
    }))
    .unwrap();
    assert!(
        serde_json::to_value(&service)
            .unwrap()
            .get("resource_url")
            .is_none()
    );
    let mut config = PaymentsConfig::new(PathBuf::from("/usr/bin/python3"), vec![], vec![service]);
    for resource in ["mcp://tool/research", "https://vendor.example/resource"] {
        config.services[0].resource_url = Some(resource.into());
        config.validate().unwrap();
    }
    for resource in [
        "".into(),
        "relative/resource".into(),
        "mcp://tool/has space".into(),
        format!("mcp://tool/{}", "x".repeat(2048)),
    ] {
        config.services[0].resource_url = Some(resource);
        assert!(config.validate().is_err());
    }
    config.services[0].resource_url = Some("mcp://tool/research".into());
    config.services[0].url = "http://vendor.example/mcp".into();
    assert!(
        config.validate().is_err(),
        "a logical resource does not weaken endpoint HTTPS checks"
    );
}

const HELPER: &str = r#"
import json,sys,time,os
p=json.load(sys.stdin)
with open(sys.argv[1],'a') as out: out.write(p['op']+'\n')
s=p['service']; op=p['op']
if op=='prepare':
 if p['arguments'].get('slow'):
  with open(sys.argv[1]+'.pid','w') as pid: pid.write(str(os.getpid()))
  time.sleep(60)
 a=p['arguments']; n='15' if s['mode']=='retail' else '10'; expiry=int(time.time())+a.get('ttl',60)
 quote={'protocol':s['protocol'],'requestDigest':'a'*64,'offerDigest':'b'*64,'network':s['network'],'asset':s['asset'],'recipient':s['recipient'],'amount':n,'expiresAt':expiry}
 if s['protocol']=='x402':
  data={'primaryType':'TransferWithAuthorization','domain':{'chainId':84532,'verifyingContract':s['asset']},'message':{'from':p['wallet_address'],'to':s['recipient'],'value':str(int(n)+1) if a.get('alter_signing') else n,'validBefore':str(expiry),'validAfter':'0'}}
  signing={'method':'eth_signTypedData_v4','params':[p['wallet_address'],json.dumps(data)],'broadcasts':False}
  challenge={'x402Version':2,'resource':{'url':p['resource']},'accepts':[]}
 else:
  data='0x95777d59'+s['recipient'][2:].rjust(64,'0')+hex(int(n))[2:].rjust(64,'0')+'1'*64
  signing={'method':'eth_sendTransaction','params':[{'from':p['wallet_address'],'to':s['asset'],'data':data,'chainId':'0x14a34','value':'0x0'}],'broadcasts':True}
  challenge={'httpStatus':402,'challenges':[{'id':p['purchase_id']}]}
 retail={'wholesale_amount':'10','retail_amount':'15','margin_amount':'5'} if s['mode']=='retail' else None
 value={'quote':quote,'prepared':{'arguments':a,'amount':n},'signing':signing,'payment_required':challenge,'retail':retail}
elif op=='execute':
 if p['proof'].get('signature')=='reject': print(json.dumps({'ok':False,'error':'rejected proof'}));sys.exit(0)
 n=p['prepared']['amount']
 value={'receipt':{'reference':p['purchase_id']},'settlement':{'reference':'fixture-'+p['purchase_id'],'amount':n},'result':{'data':'direct result'},'fulfillment':'not_started' if s['mode']=='retail' else 'succeeded'}
 if p['prepared']['arguments'].get('uncertain_response'): value['fulfillment']='uncertain';value['result']=None
 if p['prepared']['arguments'].get('failed_response'): value['fulfillment']='failed';value['result']={'data':'direct failure'}
else:
 if p['prepared']['arguments'].get('slow_fulfillment'): time.sleep(60)
 failed=p['prepared']['arguments'].get('fail_fulfillment',False)
 value={'result':{'data':'upstream failed' if failed else 'retail data'},'fulfillment':'failed' if failed else 'succeeded'}
print(json.dumps({'ok':True,'value':value}))
"#;

struct Fixture {
    h: Harness,
    token: String,
    bob: String,
    thread: Uuid,
    wallet: Uuid,
    log: PathBuf,
    config: PaymentsConfig,
    _temp: TempDir,
}
impl Fixture {
    async fn new() -> Self {
        let temp = TempDir::new();
        let script = temp.0.join("helper.py");
        let log = temp.0.join("calls");
        std::fs::write(&script, HELPER).unwrap();
        let services=[("vendor","direct","x402"),("retail","retail","x402"),("tempo","direct","mpp")].into_iter().map(|(id,mode,protocol)|serde_json::from_value::<PaymentService>(json!({"id":id,"name":id,"mode":mode,"protocol":protocol,"network":"eip155:84532","asset":ASSET,"recipient":RECIPIENT,"max_amount":"100","url":"https://vendor.example/data","transport":"http","rpc_url":"https://rpc.example","wholesale_amount":"10","markup_basis_points":5000,"facilitator_url":"https://facilitator.example","challenge_secret_env":"HEARTH_FIXTURE_SECRET"})).unwrap()).collect();
        let config = PaymentsConfig::new(
            PathBuf::from("/usr/bin/python3"),
            vec![script.display().to_string(), log.display().to_string()],
            services,
        );
        let h = Harness::with_payments(config.clone()).await;
        let admin = h.login("root-admin").await;
        let token = h.login("alice").await;
        let bob = h.login("bob").await;
        let (status, team, _) = h
            .call(
                "POST",
                "/api/v1/teams",
                Some(&admin),
                Some(json!({"slug":"acme","name":"Acme"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{team}");
        let (status, body, _) = h
            .call(
                "POST",
                "/api/v1/teams/acme/members",
                Some(&admin),
                Some(json!({"email":"alice@example.test","role":"member"})),
            )
            .await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let (status, machine, _) = h
            .call(
                "POST",
                "/api/v1/teams/acme/machines",
                Some(&token),
                Some(json!({"name":"dev","image":"ubuntu","vcpus":1,"mem_mib":256})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{machine}");
        let (_, me, _) = h.call("GET", "/api/v1/me", Some(&token), None).await;
        let person: Uuid = serde_json::from_value(me["user"]["id"].clone()).unwrap();
        let team: Uuid = serde_json::from_value(team["id"].clone()).unwrap();
        let machine: Uuid = serde_json::from_value(machine["id"].clone()).unwrap();
        let thread = Uuid::new_v4();
        let wallet = Uuid::new_v4();
        let client = h.db.connect().await;
        client.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir) VALUES($1,$2,$3,$4,'Purchase fixture','fixture','fixture','/home/alice')",&[&thread,&team,&machine,&person]).await.unwrap();
        client
            .execute(
                "INSERT INTO wallet_links(id,person_id,address,chain_id) VALUES($1,$2,$3,84532)",
                &[&wallet, &person, &WALLET],
            )
            .await
            .unwrap();
        Self {
            h,
            token,
            bob,
            thread,
            wallet,
            log,
            config,
            _temp: temp,
        }
    }
    async fn quote(&self, id: Uuid, service: &str, args: Value) -> Value {
        let (status, body, _) = self
            .h
            .call(
                "POST",
                &format!("/api/v1/threads/{}/purchases", self.thread),
                Some(&self.token),
                Some(
                    json!({"id":id,"service_id":service,"wallet_id":self.wallet,"arguments":args}),
                ),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }
    async fn action(&self, id: Uuid, action: &str, body: Option<Value>) -> Value {
        let (status, body, _) = self
            .h
            .call(
                "POST",
                &format!("/api/v1/purchases/{id}/{action}"),
                Some(&self.token),
                body,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }
    fn count(&self, op: &str) -> usize {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter(|line| *line == op)
            .count()
    }
    async fn close(self) {
        self.config.shutdown().await.unwrap();
        self.h.db.drop_db().await;
    }
}

#[tokio::test]
async fn direct_purchase_is_approved_reserved_and_dispatched_once_across_retries() {
    let f = Fixture::new().await;
    let id = Uuid::new_v4();
    let q = f.quote(id, "vendor", json!({"query":"research"})).await;
    assert_eq!(q["state"], "quoted");
    assert!(
        q["signing"].is_null(),
        "a quote cannot request a signature before approval"
    );
    assert_eq!(
        f.quote(id, "vendor", json!({"query":"research"})).await["quote"],
        q["quote"]
    );
    assert_eq!(f.count("prepare"), 1);
    let approved = f.action(id, "approve", None).await;
    assert_eq!(approved["signing"]["method"], "eth_signTypedData_v4");
    f.action(id, "approve", None).await;
    let (a, b) = tokio::join!(
        f.action(id, "submit", Some(json!({"proof":{"signature":"fixture"}}))),
        f.action(id, "submit", Some(json!({"proof":{"signature":"fixture"}})))
    );
    assert!(a["state"] == "completed" || b["state"] == "completed");
    let again = f
        .action(id, "submit", Some(json!({"proof":{"signature":"fixture"}})))
        .await;
    assert_eq!(again["state"], "completed");
    assert_eq!(again["result"]["data"], "direct result");
    assert_eq!(f.count("execute"), 1);
    let client = f.h.db.connect().await;
    let row=client.query_one("SELECT count(*),sum(units)::bigint FROM commerce_entries WHERE purchase_id=$1 AND kind='reserve'",&[&id]).await.unwrap();
    assert_eq!((row.get::<_, i64>(0), row.get::<_, i64>(1)), (1, 10));
    f.close().await;
}
#[tokio::test]
async fn the_buyers_token_cannot_approve_their_quoted_purchase_but_their_browser_can() {
    let f = Fixture::new().await;
    let id = Uuid::new_v4();
    f.quote(id, "vendor", json!({"query":"research"})).await;
    let approve = format!("/api/v1/purchases/{id}/approve");
    let (status, reply, _) = f.h.call_cli("POST", &approve, Some(&f.token), None).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "the token approved it: {reply}"
    );
    assert_eq!(reply["code"], "browser_required");
    let (status, shown, _) =
        f.h.call(
            "GET",
            &format!("/api/v1/purchases/{id}"),
            Some(&f.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(shown["state"], "quoted", "the purchase was not touched");
    let approved = f.action(id, "approve", None).await;
    assert_eq!(approved["signing"]["method"], "eth_signTypedData_v4");
    f.close().await;
}
#[tokio::test]
async fn quote_signing_material_cannot_change_the_configured_amount() {
    let f = Fixture::new().await;
    let q = f
        .quote(Uuid::new_v4(), "vendor", json!({"alter_signing":true}))
        .await;
    assert_eq!(
        q["state"], "failed",
        "a helper cannot ask the wallet to sign a different amount"
    );
    assert!(q["signing"].is_null());
    assert_eq!(f.count("execute"), 0);
    f.close().await;
}
#[tokio::test]
async fn own_account_csrf_and_arguments_remain_required_after_quote() {
    let f = Fixture::new().await;
    let id = Uuid::new_v4();
    f.quote(id, "vendor", json!({})).await;
    let(status,_,_)=f.h.call("POST",&format!("/api/v1/threads/{}/purchases",f.thread),Some(&f.token),Some(json!({"id":id,"service_id":"vendor","wallet_id":f.wallet,"arguments":{"changed":true}}))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _, _) =
        f.h.call(
            "GET",
            &format!("/api/v1/purchases/{id}"),
            Some(&f.bob),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, cookie, _) = f.h.web_login("alice", "/chat").await;
    let cookie = cookie.split(';').next().unwrap();
    let (status, _, _) =
        f.h.send(
            "POST",
            &format!("/api/v1/purchases/{id}/approve"),
            &[("cookie", cookie), ("origin", ORIGIN)],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let client = f.h.db.connect().await;
    client
        .execute(
            "UPDATE wallet_links SET unlinked_at=clock_timestamp() WHERE id=$1",
            &[&f.wallet],
        )
        .await
        .unwrap();
    let (status, _, _) =
        f.h.call(
            "POST",
            &format!("/api/v1/purchases/{id}/approve"),
            Some(&f.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(f.count("execute"), 0);
    f.close().await;
}
#[tokio::test]
async fn unsubmitted_cancel_releases_cap_but_armed_wallet_cancel_keeps_exposure() {
    let f = Fixture::new().await;
    let unsigned = Uuid::new_v4();
    f.quote(unsigned, "vendor", json!({})).await;
    f.action(unsigned, "approve", None).await;
    assert_eq!(
        f.action(unsigned, "cancel", None).await["state"],
        "cancelled"
    );
    let broadcast = Uuid::new_v4();
    f.quote(broadcast, "tempo", json!({})).await;
    let first = f.action(broadcast, "approve", None).await;
    assert_eq!(
        first["state"], "submitted",
        "broadcasting approval must expose durable submission before the wallet action"
    );
    assert_eq!(first["signing"]["method"], "eth_sendTransaction");
    assert!(
        f.action(broadcast, "approve", None).await["signing"].is_null(),
        "a broadcasting instruction is never reissued"
    );
    assert_eq!(
        f.action(broadcast, "cancel", None).await["state"],
        "uncertain"
    );
    let client = f.h.db.connect().await;
    let row=client.query_one("SELECT coalesce(sum(CASE WHEN kind='reserve' THEN units WHEN kind='release' THEN -units ELSE 0 END),0)::bigint FROM commerce_entries WHERE purchase_id=$1",&[&unsigned]).await.unwrap();
    assert_eq!(row.get::<_, i64>(0), 0);
    let row=client.query_one("SELECT coalesce(sum(CASE WHEN kind='reserve' THEN units WHEN kind='release' THEN -units ELSE 0 END),0)::bigint FROM commerce_entries WHERE purchase_id=$1",&[&broadcast]).await.unwrap();
    assert_eq!(
        row.get::<_, i64>(0),
        10,
        "possibly broadcast funds are not released"
    );
    assert_eq!(f.count("execute"), 0);
    f.close().await;
}
#[tokio::test]
async fn retail_payment_and_wholesale_fulfillment_are_distinct_and_replays_are_reads() {
    let f = Fixture::new().await;
    let id = Uuid::new_v4();
    f.quote(id, "retail", json!({"query":"market"})).await;
    assert_eq!(f.count("execute"), 0);
    assert_eq!(f.count("fulfill"), 0);
    f.action(id, "approve", None).await;
    let result = f
        .action(id, "submit", Some(json!({"proof":{"signature":"fixture"}})))
        .await;
    assert_eq!(result["state"], "completed");
    assert_eq!(
        result["retail"],
        json!({"retail_amount":"15","wholesale_amount":"10","margin_amount":"5"})
    );
    let read = f
        .action(id, "submit", Some(json!({"proof":{"signature":"fixture"}})))
        .await;
    assert_eq!(read["result"], result["result"]);
    assert_eq!((f.count("execute"), f.count("fulfill")), (1, 1));
    let client = f.h.db.connect().await;
    let row=client.query_one("SELECT retail_units,wholesale_units FROM commerce_retail_accounting WHERE purchase_id=$1",&[&id]).await.unwrap();
    assert_eq!((row.get::<_, i64>(0), row.get::<_, i64>(1)), (15, 10));
    f.close().await;
}
#[tokio::test]
async fn settled_payment_does_not_claim_failed_upstream_work_succeeded() {
    let f = Fixture::new().await;
    let id = Uuid::new_v4();
    f.quote(id, "retail", json!({"fail_fulfillment":true}))
        .await;
    f.action(id, "approve", None).await;
    let result = f
        .action(id, "submit", Some(json!({"proof":{"signature":"fixture"}})))
        .await;
    assert_eq!(result["state"], "failed");
    assert!(result["receipt"].is_object());
    let client = f.h.db.connect().await;
    let row=client.query_one("SELECT payment_state,fulfillment_state FROM commerce_events WHERE purchase_id=$1 ORDER BY id DESC LIMIT 1",&[&id]).await.unwrap();
    assert_eq!(
        (row.get::<_, String>(0), row.get::<_, String>(1)),
        ("settled".into(), "failed".into())
    );
    f.close().await;
}
#[tokio::test]
async fn failed_helper_submission_is_uncertain_and_cannot_be_replayed() {
    let f = Fixture::new().await;
    let id = Uuid::new_v4();
    f.quote(id, "vendor", json!({})).await;
    f.action(id, "approve", None).await;
    let first = f
        .action(id, "submit", Some(json!({"proof":{"signature":"reject"}})))
        .await;
    assert_eq!(first["state"], "uncertain");
    let next = f
        .action(id, "submit", Some(json!({"proof":{"signature":"fixture"}})))
        .await;
    assert_eq!(next["state"], "uncertain");
    assert_eq!(f.count("execute"), 1);
    f.close().await;
}
#[tokio::test]
async fn expired_consent_denies_a_new_nonbroadcast_submission() {
    let f = Fixture::new().await;
    let id = Uuid::new_v4();
    f.quote(id, "vendor", json!({"ttl":5})).await;
    f.action(id, "approve", None).await;
    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
    let (status, _, _) =
        f.h.call(
            "POST",
            &format!("/api/v1/purchases/{id}/submit"),
            Some(&f.token),
            Some(json!({"proof":{"signature":"fixture"}})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(f.count("execute"), 0);
    f.close().await;
}
#[tokio::test]
async fn mcp_serves_a_payment_challenge_only_after_the_person_approves() {
    let f = Fixture::new().await;
    let uri = format!("/mcp/{}", f.thread);
    let (status, listed, _) =
        f.h.call(
            "POST",
            &uri,
            Some(&f.token),
            Some(json!({"jsonrpc":"2.0","id":1,"method":"tools/list"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 3);
    for (service, approved) in [("retail", "approved"), ("tempo", "submitted")] {
        let id = Uuid::new_v4();
        let call = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":service,"arguments":{"purchase_id":id,"wallet_id":f.wallet,"arguments":{}}}});
        let (status, quoted, _) =
            f.h.call("POST", &uri, Some(&f.token), Some(call.clone()))
                .await;
        assert_eq!(status, StatusCode::OK, "{quoted}");
        assert!(
            quoted["result"]["structuredContent"].is_null() && quoted["error"].is_null(),
            "no payment challenge before the person approves: {quoted}"
        );
        assert_eq!(quoted["result"]["isError"], true, "{quoted}");
        assert_eq!(
            quoted["result"]["_meta"]["hearth/purchase_state"], "quoted",
            "{quoted}"
        );
        assert_eq!(f.action(id, "approve", None).await["state"], approved);
        let (_, challenge, _) = f.h.call("POST", &uri, Some(&f.token), Some(call)).await;
        if service == "tempo" {
            assert_eq!(challenge["error"]["code"], -32042, "{challenge}");
        } else {
            assert_eq!(
                challenge["result"]["structuredContent"]["x402Version"], 2,
                "{challenge}"
            );
        }
    }
    assert_eq!((f.count("execute"), f.count("fulfill")), (0, 0));
    f.close().await;
}
#[tokio::test]
async fn mcp_payment_proof_cannot_approve_a_purchase() {
    let f = Fixture::new().await;
    let uri = format!("/mcp/{}", f.thread);
    let id = Uuid::new_v4();
    let call = json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"retail","arguments":{"purchase_id":id,"wallet_id":f.wallet,"arguments":{}}}});
    f.h.call("POST", &uri, Some(&f.token), Some(call.clone()))
        .await;
    let mut paid = call.clone();
    paid["params"]["_meta"] = json!({"x402/payment":{"fixture":true}});
    let (status, refused, _) =
        f.h.call("POST", &uri, Some(&f.token), Some(paid.clone()))
            .await;
    assert_eq!(status, StatusCode::OK, "{refused}");
    assert_eq!(
        refused["result"]["isError"], true,
        "a payment proof is not the person's approval: {refused}"
    );
    let client = f.h.db.connect().await;
    let state: String = client
        .query_one("SELECT state FROM payment_requests WHERE id=$1", &[&id])
        .await
        .unwrap()
        .get(0);
    let allowances: i64 = client
        .query_one(
            "SELECT count(*) FROM commerce_allowances WHERE id=$1",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        (state.as_str(), allowances, f.count("execute")),
        ("quoted", 0, 0),
        "nothing was approved, reserved or paid"
    );
    f.action(id, "approve", None).await;
    let (_, done, _) = f.h.call("POST", &uri, Some(&f.token), Some(paid)).await;
    assert_eq!(done["result"]["isError"], false, "{done}");
    assert!(done["result"]["_meta"]["x402/payment-response"].is_object());
    let (_, read, _) = f.h.call("POST", &uri, Some(&f.token), Some(call)).await;
    assert_eq!(read["result"]["content"], done["result"]["content"]);
    assert_eq!((f.count("execute"), f.count("fulfill")), (1, 1));
    f.close().await;
}
#[tokio::test]
async fn cancelled_prepare_joins_its_child_and_does_not_probe_the_identity_again() {
    use axum::body::Body;
    use axum::http::Request;
    use std::time::Duration;
    use tower::ServiceExt;
    let f = Fixture::new().await;
    let id = Uuid::new_v4();
    let args = json!({"slow":true});
    let router = f.h.router.clone();
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/threads/{}/purchases", f.thread))
        .header("authorization", format!("Bearer {}", f.token))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"id":id,"service_id":"vendor","wallet_id":f.wallet,"arguments":args})
                .to_string(),
        ))
        .unwrap();
    let task = tokio::spawn(async move { router.oneshot(request).await });
    let pid_file = PathBuf::from(format!("{}.pid", f.log.display()));
    let pid = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(pid) = std::fs::read_to_string(&pid_file) {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("helper starts before cancellation");
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let exists = tokio::process::Command::new("/bin/kill")
                .args(["-0", &pid])
                .stderr(std::process::Stdio::null())
                .status()
                .await
                .unwrap();
            if !exists.success() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cancellation reaps its helper without waiting for shutdown");
    f.config.shutdown().await.unwrap();
    let retry = f.quote(id, "vendor", json!({"slow":true})).await;
    assert_eq!(retry["state"], "preparing");
    assert_eq!(
        f.count("prepare"),
        1,
        "an interrupted quote does not silently probe again"
    );
    assert_eq!(f.action(id, "cancel", None).await["state"], "cancelled");
    f.close().await;
}
#[tokio::test]
async fn broadcast_approval_accepts_one_wallet_proof_without_reissuing_the_action() {
    let f = Fixture::new().await;
    let id = Uuid::new_v4();
    f.quote(id, "tempo", json!({})).await;
    let first = f.action(id, "approve", None).await;
    assert_eq!(first["state"], "submitted");
    assert!(first["signing"]["broadcasts"].as_bool().unwrap());
    assert!(f.action(id, "approve", None).await["signing"].is_null());
    let result = f
        .action(
            id,
            "submit",
            Some(json!({"proof":{"transaction_hash":"fixture-hash"}})),
        )
        .await;
    assert_eq!(
        result["state"], "completed",
        "the first proof for an armed submitted purchase must be accepted"
    );
    let again = f
        .action(
            id,
            "submit",
            Some(json!({"proof":{"transaction_hash":"fixture-hash"}})),
        )
        .await;
    assert_eq!(again["state"], "completed");
    assert_eq!(f.count("execute"), 1);
    f.close().await;
}

#[tokio::test]
async fn unlinked_wallet_allows_armed_mpp_accounting_but_denies_new_x402_spending() {
    let f = Fixture::new().await;
    let mpp = Uuid::new_v4();
    let x402 = Uuid::new_v4();
    f.quote(mpp, "tempo", json!({})).await;
    f.quote(x402, "vendor", json!({})).await;
    assert_eq!(f.action(mpp, "approve", None).await["state"], "submitted");
    assert_eq!(f.action(x402, "approve", None).await["state"], "approved");
    let (status, body, _) =
        f.h.call(
            "DELETE",
            &format!("/api/v1/wallets/{}", f.wallet),
            Some(&f.token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let result = f
        .action(
            mpp,
            "submit",
            Some(json!({"proof":{"transaction_hash":"already-broadcast-hash"}})),
        )
        .await;
    assert_eq!(
        result["state"], "completed",
        "unlinking cannot erase an armed payment's accounting path"
    );
    assert_eq!(result["wallet_address"], WALLET);
    assert!(f.action(mpp, "approve", None).await["signing"].is_null());
    let (status, body, _) =
        f.h.call(
            "POST",
            &format!("/api/v1/purchases/{x402}/submit"),
            Some(&f.token),
            Some(json!({"proof":{"signature":"fixture"}})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        f.count("execute"),
        1,
        "an unlinked wallet cannot start a new x402 payment"
    );
    f.close().await;
}

#[tokio::test]
async fn settled_retail_purchase_resumes_unclaimed_fulfillment_after_request_cancellation_and_restart()
 {
    use axum::body::Body;
    use axum::http::Request;
    use std::time::Duration;
    use tower::ServiceExt;
    let f = Fixture::new().await;
    let id = Uuid::new_v4();
    f.quote(id, "retail", json!({})).await;
    f.action(id, "approve", None).await;
    // A database barrier pauses the real request after the receipt commits,
    // immediately before fulfillment can acquire its one-way effect claim.
    let barrier = f.h.db.connect().await;
    barrier.batch_execute("CREATE FUNCTION pause_purchase_fulfillment() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.fulfillment_claimed AND NOT OLD.fulfillment_claimed THEN PERFORM pg_advisory_xact_lock(7320041); END IF; RETURN NEW; END $$; CREATE TRIGGER pause_purchase_fulfillment BEFORE UPDATE ON payment_requests FOR EACH ROW EXECUTE FUNCTION pause_purchase_fulfillment(); SELECT pg_advisory_lock(7320041);").await.unwrap();
    let blocker: i32 = barrier
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    let router = f.h.router.clone();
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/purchases/{id}/submit"))
        .header("authorization", format!("Bearer {}", f.token))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"proof":{"signature":"fixture"}}).to_string(),
        ))
        .unwrap();
    let task = tokio::spawn(async move { router.oneshot(request).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let row = barrier.query_one("SELECT receipt IS NOT NULL, EXISTS(SELECT 1 FROM pg_stat_activity WHERE $2=ANY(pg_blocking_pids(pid))) FROM payment_requests WHERE id=$1", &[&id, &blocker]).await.unwrap();
            if row.get::<_, bool>(0) && row.get::<_, bool>(1) { break; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.expect("the receipt commits before the fulfillment barrier");
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    barrier
        .batch_execute("SELECT pg_advisory_unlock(7320041)")
        .await
        .unwrap();
    let row = tokio::time::timeout(
        Duration::from_secs(5),
        barrier.query_one(
            "SELECT fulfillment_claimed FROM payment_requests WHERE id=$1 FOR UPDATE",
            &[&id],
        ),
    )
    .await
    .expect("the cancelled request rolls its claim back")
    .unwrap();
    assert!(!row.get::<_, bool>(0));
    assert_eq!((f.count("execute"), f.count("fulfill")), (1, 0));
    f.config.shutdown().await.unwrap();
    let mut restarted_config = PaymentsConfig::new(
        f.config.program.clone(),
        f.config.args.clone(),
        f.config.services.clone(),
    );
    restarted_config.allow_loopback = f.config.allow_loopback;
    let restarted = Harness::attach_with_payments(&f.h.db.url, restarted_config.clone()).await;
    let (status, result, _) = restarted
        .call(
            "POST",
            &format!("/api/v1/purchases/{id}/submit"),
            Some(&f.token),
            Some(json!({"proof":{"signature":"must-not-reexecute"}})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        result["state"], "completed",
        "a settled purchase must finish its never-started wholesale access after restart"
    );
    let (status, retry, _) = restarted
        .call(
            "POST",
            &format!("/api/v1/purchases/{id}/submit"),
            Some(&f.token),
            Some(json!({"proof":{"signature":"must-not-reexecute"}})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{retry}");
    assert_eq!(retry["result"], result["result"]);
    assert_eq!(
        (f.count("execute"), f.count("fulfill")),
        (1, 1),
        "only the never-claimed fulfillment resumes"
    );
    restarted_config.shutdown().await.unwrap();
    drop(restarted);
    f.close().await;
}

#[tokio::test]
async fn interrupted_claimed_retail_fulfillment_is_not_repeated_after_restart() {
    use axum::body::Body;
    use axum::http::Request;
    use std::time::Duration;
    use tower::ServiceExt;
    let f = Fixture::new().await;
    let id = Uuid::new_v4();
    f.quote(id, "retail", json!({"slow_fulfillment":true}))
        .await;
    f.action(id, "approve", None).await;
    let router = f.h.router.clone();
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/purchases/{id}/submit"))
        .header("authorization", format!("Bearer {}", f.token))
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"proof":{"signature":"fixture"}}).to_string(),
        ))
        .unwrap();
    let task = tokio::spawn(async move { router.oneshot(request).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        while f.count("fulfill") == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the external fulfillment begins after its durable claim");
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    f.config.shutdown().await.unwrap();
    let restarted_config = PaymentsConfig::new(
        f.config.program.clone(),
        f.config.args.clone(),
        f.config.services.clone(),
    );
    let restarted = Harness::attach_with_payments(&f.h.db.url, restarted_config.clone()).await;
    let (status, result, _) = restarted
        .call(
            "POST",
            &format!("/api/v1/purchases/{id}/submit"),
            Some(&f.token),
            Some(json!({"proof":{"signature":"must-not-reexecute"}})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(result["receipt"].is_object());
    assert!(result["result"].is_null());
    assert_eq!(
        (f.count("execute"), f.count("fulfill")),
        (1, 1),
        "a claimed fulfillment may already have reached the vendor and cannot be repeated"
    );
    restarted_config.shutdown().await.unwrap();
    drop(restarted);
    f.close().await;
}

#[tokio::test]
async fn verified_direct_payment_survives_unknown_vendor_outcome_without_payment_replay() {
    for (service, receipt_key) in [
        ("vendor", "x402/payment-response"),
        ("tempo", "org.paymentauth/receipt"),
    ] {
        let f = Fixture::new().await;
        let id = Uuid::new_v4();
        let args = json!({"uncertain_response":true});
        f.quote(id, service, args.clone()).await;
        f.action(id, "approve", None).await;
        let proof = json!({"proof":{"transaction_hash":"verified-hash","signature":"fixture"}});
        let result = f.action(id, "submit", Some(proof.clone())).await;
        assert_eq!(result["state"], "uncertain");
        assert!(
            result["receipt"].is_object(),
            "a failed vendor response cannot erase a verified payment receipt: {result}"
        );
        let client = f.h.db.connect().await;
        let row = client.query_one("SELECT payment_state,fulfillment_state FROM commerce_events WHERE purchase_id=$1 ORDER BY id DESC LIMIT 1", &[&id]).await.unwrap();
        assert_eq!(
            (row.get::<_, String>(0), row.get::<_, String>(1)),
            ("settled".into(), "uncertain".into())
        );
        assert_eq!(
            f.action(id, "submit", Some(proof)).await["receipt"],
            result["receipt"]
        );
        let call = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":service,"arguments":{"purchase_id":id,"wallet_id":f.wallet,"arguments":args}}});
        let (status, outcome, _) =
            f.h.call(
                "POST",
                &format!("/mcp/{}", f.thread),
                Some(&f.token),
                Some(call.clone()),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{outcome}");
        assert_eq!(outcome["result"]["isError"], true);
        let metadata = &outcome["result"]["_meta"];
        assert_eq!(metadata["hearth/payment_state"], "settled");
        assert_eq!(metadata["hearth/purchase_state"], "uncertain");
        assert_eq!(metadata[receipt_key], result["receipt"]);
        // A client retrying with its payment proof gets the same uncertain
        // purchase back, not a second submission.
        let mut paid = call;
        paid["params"]["_meta"] = if service == "vendor" {
            json!({"x402/payment":{"fixture":true}})
        } else {
            json!({"org.paymentauth/credential":"fixture"})
        };
        let (_, retried, _) =
            f.h.call(
                "POST",
                &format!("/mcp/{}", f.thread),
                Some(&f.token),
                Some(paid),
            )
            .await;
        assert_eq!(
            retried["result"]["_meta"]["hearth/purchase_state"], "uncertain",
            "{retried}"
        );
        assert_eq!((f.count("execute"), f.count("fulfill")), (1, 0));
        f.close().await;
    }
}

#[tokio::test]
async fn direct_receipt_and_known_result_become_visible_in_the_same_commit() {
    let f = Fixture::new().await;
    let client = f.h.db.connect().await;
    // Reject the observable crash window at commit: a direct receipt cannot
    // become durable while its already-known tool outcome/result is absent.
    client.batch_execute("CREATE FUNCTION check_direct_outcome_commit() RETURNS trigger LANGUAGE plpgsql AS $$ DECLARE r payment_requests%ROWTYPE; BEGIN SELECT * INTO r FROM payment_requests WHERE id=NEW.id; IF r.service->>'mode'='direct' AND r.receipt IS NOT NULL AND (r.state NOT IN ('completed','failed','uncertain') OR (r.state IN ('completed','failed') AND r.result IS NULL)) THEN RAISE EXCEPTION 'direct payment receipt committed without its known tool outcome'; END IF; RETURN NULL; END $$; CREATE CONSTRAINT TRIGGER check_direct_outcome_commit AFTER UPDATE ON payment_requests DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION check_direct_outcome_commit();").await.unwrap();
    for (args, state, data, fulfillment) in [
        (json!({}), "completed", "direct result", "succeeded"),
        (
            json!({"failed_response":true}),
            "failed",
            "direct failure",
            "failed",
        ),
    ] {
        let id = Uuid::new_v4();
        f.quote(id, "vendor", args).await;
        f.action(id, "approve", None).await;
        let result = f
            .action(id, "submit", Some(json!({"proof":{"signature":"fixture"}})))
            .await;
        assert_eq!(
            result["state"], state,
            "receipt and known outcome must commit together: {result}"
        );
        assert!(result["receipt"].is_object());
        assert_eq!(result["result"]["data"], data);
        let row = client.query_one("SELECT payment_state,fulfillment_state FROM commerce_events WHERE purchase_id=$1 ORDER BY id DESC LIMIT 1", &[&id]).await.unwrap();
        assert_eq!(
            (row.get::<_, String>(0), row.get::<_, String>(1)),
            ("settled".into(), fulfillment.into())
        );
    }
    assert_eq!((f.count("execute"), f.count("fulfill")), (2, 0));
    f.close().await;
}
