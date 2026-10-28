//! Stateless JSON-RPC MCP transport. No discovery method performs a purchase.
use super::{NewPurchase, PurchaseView};
use crate::auth::IdentityProvider;
use crate::hostrpc::HostRpc;
use crate::http::App;
use crate::principal::Principal;
use crate::{Error, Result};
use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
fn result(id: Value, value: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":value})
}

pub(super) async fn respond<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    who: &Principal,
    thread: Uuid,
    body: &[u8],
) -> Response {
    let message = match serde_json::from_slice::<Value>(body) {
        Ok(v) => v,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(error(Value::Null, -32700, "Parse error")),
            )
                .into_response();
        }
    };
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    if message["jsonrpc"] != "2.0"
        || !message["method"].is_string()
        || (!id.is_string() && !id.is_number() && !id.is_null())
    {
        return Json(error(id, -32600, "Invalid Request")).into_response();
    }
    // JSON-RPC notifications never trigger paid effects.
    if message.get("id").is_none() {
        return StatusCode::ACCEPTED.into_response();
    }
    let params = &message["params"];
    let reply = match message["method"].as_str().unwrap_or_default() {
        "initialize" => {
            let requested = params["protocolVersion"].as_str().unwrap_or_default();
            let version =
                if ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"].contains(&requested) {
                    requested
                } else {
                    "2025-11-25"
                };
            result(
                id,
                json!({"protocolVersion":version,"capabilities":{"tools":{"listChanged":false}},"serverInfo":{"name":"hearth-paid-tools","version":env!("CARGO_PKG_VERSION")}}),
            )
        }
        "ping" => result(id, json!({})),
        "tools/list" => match super::http::broker(app).catalog() {
            Ok(catalog) => {
                let tools=catalog["services"].as_array().into_iter().flatten().map(|s|json!({"name":s["id"],"description":format!("{} ({}, {}, {} atomic units maximum)",s["name"].as_str().unwrap_or_default(),s["mode"].as_str().unwrap_or_default(),s["protocol"].as_str().unwrap_or_default(),s["max_amount"].as_str().unwrap_or_default()),"inputSchema":{"type":"object","properties":{"purchase_id":{"type":"string","format":"uuid"},"wallet_id":{"type":"string","format":"uuid"},"arguments":{"type":"object"}},"required":["purchase_id","wallet_id","arguments"],"additionalProperties":false}})).collect::<Vec<_>>();
                result(id, json!({"tools":tools}))
            }
            Err(_) => error(id, -32603, "Payment service configuration is unavailable"),
        },
        "tools/call" => match call(app, who, thread, params).await {
            Ok(Call::Value(v)) => result(id, v),
            Ok(Call::Mpp(challenge)) => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32042,"message":"Payment required","data":challenge}})
            }
            Err(Error::Invalid(m)) => error(id, -32602, &m),
            Err(Error::Denied(_)) => error(id, -32001, "Purchase permission denied"),
            Err(Error::NotFound(_)) => error(id, -32602, "Unknown purchase or tool"),
            Err(Error::Conflict(m)) => result(
                id,
                json!({"isError":true,"content":[{"type":"text","text":m}]}),
            ),
            Err(_) => error(
                id,
                -32603,
                "Paid tool operation failed; inspect the purchase before retrying",
            ),
        },
        _ => error(id, -32601, "Method not found"),
    };
    Json(reply).into_response()
}

enum Call {
    Value(Value),
    Mpp(Value),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    purchase_id: Uuid,
    wallet_id: Uuid,
    arguments: Value,
}
async fn call<R: HostRpc, P: IdentityProvider>(
    app: &App<R, P>,
    who: &Principal,
    thread: Uuid,
    params: &Value,
) -> Result<Call> {
    let service = params["name"]
        .as_str()
        .ok_or_else(|| Error::Invalid("tool name is required".into()))?;
    let args: Arguments = serde_json::from_value(params["arguments"].clone()).map_err(|_| {
        Error::Invalid("tool arguments require purchase_id, wallet_id and arguments".into())
    })?;
    let broker = super::http::broker(app);
    let view = broker
        .create(
            &app.control,
            &app.threads,
            who,
            thread,
            NewPurchase {
                id: args.purchase_id,
                service_id: service.into(),
                wallet_id: args.wallet_id,
                arguments: args.arguments,
            },
        )
        .await?;
    if matches!(view.state.as_str(), "completed" | "failed" | "cancelled") {
        return Ok(Call::Value(outcome(view)));
    }
    let metadata = &params["_meta"];
    let proof = if let Some(payment) = metadata.get("x402/payment") {
        Some(json!({"payment":payment}))
    } else {
        metadata
            .get("org.paymentauth/credential")
            .map(|credential| json!({"credential":credential}))
    };
    // Approval is the person's journaled decision in Hearth
    // (POST /api/v1/purchases/{id}/approve). A payment proof is evidence for
    // the submission only: submit refuses a purchase that was not approved.
    if let Some(proof) = proof {
        return Ok(Call::Value(outcome(
            broker
                .submit(&app.control, &app.threads, who, args.purchase_id, proof)
                .await?,
        )));
    }
    let Some(challenge) = broker
        .challenge(&app.control, &app.threads, who, args.purchase_id)
        .await?
    else {
        return Ok(Call::Value(if view.state == "quoted" {
            awaiting_approval(&view)
        } else {
            outcome(view)
        }));
    };
    if view.protocol == "mpp" {
        Ok(Call::Mpp(challenge))
    } else {
        Ok(Call::Value(
            json!({"isError":true,"content":[{"type":"text","text":challenge.to_string()}],"structuredContent":challenge}),
        ))
    }
}
fn awaiting_approval(view: &PurchaseView) -> Value {
    let text = format!(
        "Purchase {} needs the person's approval in Hearth before payment. No payment was requested.",
        view.id
    );
    json!({"isError":true,"content":[{"type":"text","text":text}],"_meta":{"hearth/purchase_id":view.id,"hearth/payment_state":view.state,"hearth/purchase_state":view.state}})
}
fn outcome(view: PurchaseView) -> Value {
    let success = view.state == "completed";
    let text = if let Some(value) = &view.result {
        value
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| value.to_string())
    } else {
        view.error.clone().unwrap_or_else(|| {
            format!(
                "Purchase {} is {}. It will not be executed again automatically.",
                view.id, view.state
            )
        })
    };
    let payment = if view.receipt.is_some() {
        "settled"
    } else {
        view.state.as_str()
    };
    let mut metadata = json!({"hearth/purchase_id":view.id,"hearth/payment_state":payment,"hearth/purchase_state":view.state});
    if let Some(receipt) = view.receipt {
        metadata[if view.protocol == "x402" {
            "x402/payment-response"
        } else {
            "org.paymentauth/receipt"
        }] = receipt;
    }
    json!({"isError":!success,"content":[{"type":"text","text":text}],"_meta":metadata})
}
