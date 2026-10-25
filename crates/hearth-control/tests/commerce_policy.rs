use hearth_control::commerce::{AtomicAmount, PurchaseQuote, SpendPolicy, authorize, retail_price};
use serde_json::json;
use uuid::Uuid;

fn amount(value: &str) -> AtomicAmount {
    AtomicAmount::parse(value).unwrap()
}

fn purchase() -> (SpendPolicy, PurchaseQuote) {
    let quote = PurchaseQuote {
        protocol: "x402".into(),
        request_digest: "a".repeat(64),
        offer_digest: "b".repeat(64),
        network: "eip155:8453".into(),
        asset: "USDC".into(),
        recipient: "merchant".into(),
        amount: amount("10000"),
        expires_at: 200,
    };
    let policy = SpendPolicy {
        payer: Uuid::new_v4(),
        thread: Uuid::new_v4(),
        protocol: quote.protocol.clone(),
        network: quote.network.clone(),
        asset: quote.asset.clone(),
        recipient: quote.recipient.clone(),
        available: amount("15000"),
        expires_at: 300,
        revoked: false,
    };
    (policy, quote)
}

#[test]
fn retail_prices_keep_atomic_precision_and_round_the_markup_once() {
    assert_eq!(
        retail_price(amount("10000"), 5000, amount("0")).unwrap(),
        amount("15000")
    );
    assert_eq!(
        retail_price(amount("1"), 1, amount("3")).unwrap(),
        amount("5")
    );
    assert!(retail_price(amount("9223372036854775807"), 1, amount("0")).is_err());
    for invalid in ["", "-1", "01", "1.5", "1e6", "9223372036854775808"] {
        assert!(AtomicAmount::parse(invalid).is_err(), "accepted {invalid}");
    }
    assert_eq!(
        serde_json::to_value(amount("9007199254740993")).unwrap(),
        json!("9007199254740993")
    );
}

#[test]
fn permits_expire_with_the_quote_and_keep_its_exact_amount() {
    let (policy, quote) = purchase();
    let id = Uuid::new_v4();
    let permit = authorize(&policy, policy.payer, policy.thread, &quote, id, 100).unwrap();
    assert_eq!(permit.purchase_id, id);
    assert_eq!(permit.max_amount, quote.amount);
    assert_eq!(permit.expires_at, 200);
    assert!(authorize(&policy, policy.payer, policy.thread, &quote, id, 200).is_err());
}

#[test]
fn another_person_or_thread_cannot_use_the_allowance() {
    let (policy, quote) = purchase();
    let id = Uuid::new_v4();
    assert!(authorize(&policy, Uuid::new_v4(), policy.thread, &quote, id, 100).is_err());
    assert!(authorize(&policy, policy.payer, Uuid::new_v4(), &quote, id, 100).is_err());
}

#[test]
fn changed_payment_terms_need_new_consent() {
    let (policy, quote) = purchase();
    let mut variants = vec![quote.clone(); 5];
    variants[0].recipient = "another merchant".into();
    variants[1].asset = "another token".into();
    variants[2].network = "another network".into();
    variants[3].amount = amount("15001");
    variants[4].protocol = "mpp".into();
    for changed in variants {
        assert!(
            authorize(
                &policy,
                policy.payer,
                policy.thread,
                &changed,
                Uuid::new_v4(),
                100
            )
            .is_err(),
            "changed terms accepted: {changed:?}"
        );
    }
}

#[test]
fn revoked_authority_stops_a_previously_valid_purchase() {
    let (mut policy, quote) = purchase();
    policy.revoked = true;
    assert!(
        authorize(
            &policy,
            policy.payer,
            policy.thread,
            &quote,
            Uuid::new_v4(),
            100
        )
        .is_err()
    );
}
