//! Opt-in qualification using actual Firecracker/ZFS and person-bound SSH/vsock.
//! Both tests preserve their private database, keys, canonical disk and evidence.
//! Only the model and unused identity provider are local deterministic fixtures.
#[path = "fixtures/real_workbench_browser.rs"]
mod browser;
use crate::common;
#[path = "fixtures/real_heartbox_evidence.rs"]
mod evidence;
#[path = "fixtures/real_workbench_lab.rs"]
mod lab;
#[path = "fixtures/real_workbench_model.rs"]
mod model;
#[path = "fixtures/real_workbench_operations.rs"]
mod operations;

use futures_util::FutureExt;
use lab::Lab;
use std::panic::AssertUnwindSafe;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires explicit dedicated native host; creates canonical and two fresh standalone guests"]
async fn native_selected_files_specs_and_cancel() {
    run(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires explicit prepared Linux browser image/factory; creates a fresh canonical guest"]
async fn native_approved_integration_calls_and_cancel() {
    run(true).await;
}

async fn run(browser: bool) {
    let mut lab = Lab::new(browser).await;
    let timeout = Duration::from_secs(lab.config.timeout_secs);
    let result = AssertUnwindSafe(async {
        tokio::time::timeout(timeout, async {
            lab.prepare(browser).await;
            if browser {
                browser::qualify(&mut lab).await;
            } else {
                operations::qualify(&mut lab).await;
            }
        })
        .await
        .expect("native qualification exceeded its explicit total deadline");
    })
    .catch_unwind()
    .await;
    let cleaned = lab.close().await;
    lab.evidence.finish(result.is_ok() && cleaned);
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
    assert!(
        cleaned,
        "native cleanup is incomplete; inspect retained evidence"
    );
}
